//! The toolchains of `[sandbox] toolchains` (ADR `sandbox-toolchains`).
//!
//! `lg serve` finds each toolchain on its host once, at start. Each
//! sandbox runtime gets it ([`Watch`]). It adds the folders and the variables of the toolchain to
//! the owner env, and its files to `read_only` with `files = "private"`.
//! The owner keeps the last word: a folder of `path` comes first, and a
//! variable of `[sandbox.env]` wins.
//!
//! A reload does not give the sandbox a new toolchain. It only compares
//! the sysroots with the start ([`Watch::changed`]).
//!
//! A private root has no `/proc` in engine 0.11 (autumn-harvest #3082).
//! So the rustup proxies and the `$ORIGIN` lookup of `rustc` fail there.
//! The Rust toolchain goes round both: it names the `rustc` of the
//! sysroot, and runs it through the ELF loader, which takes `$ORIGIN` from
//! the path that it gets. It also turns off the `lld` wrapper, which needs
//! `/proc`, so the system `cc` links.
//!
//! Only the parts of the cargo home that a build reads enter the root, so
//! the registry tokens of the owner stay out.
//!
//! A toolchain that is not on the host is a warning, not a failed start.
//! The other code of the sandbox still runs.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use littleguy_core::{SandboxConfig, SandboxFiles, Toolchain};

/// How long a probe of a toolchain may run. A rustup proxy that wants to
/// fetch a toolchain must not hold the start of the daemon.
const PROBE_TIMEOUT: Duration = Duration::from_secs(30);

/// How long the probe of a reload may run. A reload holds the job loop, so
/// its limit is shorter. A `rustc` that does not answer in time counts as
/// gone, and the reload asks for a restart.
pub const RELOAD_PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// The flag that turns off the `lld` wrapper of a new Rust toolchain.
const NO_LLD: &str = "-Clinker-features=-lld";

/// The parts of the cargo home that an offline build reads. The rest stays
/// out of the root: `credentials.toml` holds the registry tokens of the
/// owner, and `bin` holds rustup proxies. Cargo looks for a subcommand,
/// such as `cargo clippy`, in `bin` before the `PATH`, and a proxy fails
/// without `/proc`.
const CARGO_HOME_PARTS: [&str; 4] = ["registry", "git", "config.toml", "config"];

/// The bytes of an ELF file that hold its program headers, in practice.
const ELF_HEAD_BYTES: u64 = 64 * 1024;

/// The most bytes that a toolchain file of a project needs, in practice.
const TOOLCHAIN_FILE_BYTES: u64 = 64 * 1024;

/// What a toolchain adds to a sandbox.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Found {
    /// The sysroot of the toolchain. A reload compares it with the host.
    pub sysroot: PathBuf,
    /// Folders that the code reads with `files = "private"`.
    pub read_only: Vec<PathBuf>,
    /// Folders after the `path` of the owner.
    pub path: Vec<PathBuf>,
    /// Variables. A variable of the owner wins.
    pub vars: BTreeMap<String, String>,
}

/// Where the daemon looks for a toolchain: its own `PATH`, `CARGO_HOME`
/// and `HOME`.
#[derive(Debug, Clone, Default)]
pub(super) struct Host {
    /// The `PATH` of the daemon.
    pub path: Option<OsString>,
    /// The `CARGO_HOME` of the daemon.
    pub cargo_home: Option<PathBuf>,
    /// The `HOME` of the daemon.
    pub home: Option<PathBuf>,
}

impl Host {
    /// The host of this daemon.
    pub fn of_daemon() -> Self {
        Self {
            path: std::env::var_os("PATH"),
            cargo_home: std::env::var_os("CARGO_HOME").map(PathBuf::from),
            home: std::env::var_os("HOME").map(PathBuf::from),
        }
    }

    /// The cargo home: `CARGO_HOME`, or `.cargo` in `HOME`.
    fn cargo_home(&self) -> Option<PathBuf> {
        self.cargo_home
            .clone()
            .filter(|dir| dir.is_absolute())
            .or_else(|| self.home.as_ref().map(|home| home.join(".cargo")))
    }
}

/// The toolchains of `[sandbox]` as the host gave them at start. The start
/// probes the host once, and each sandbox runtime gets what it found
/// ([`Watch::apply`]). A reload compares the sysroots with the host now.
/// When they differ, the reload names `sandbox.toolchains` as a part that
/// waits for a restart (issue #268).
#[derive(Debug, Default)]
pub struct Watch {
    /// Where the daemon looks for each toolchain.
    host: Host,
    /// Each toolchain that `[sandbox]` names, and what the host gave for
    /// it at start, or why it gave nothing.
    started: Vec<(Toolchain, Result<Found, String>)>,
}

impl Watch {
    /// The toolchains of `config` on the host of this daemon.
    #[must_use]
    pub fn start(config: Option<&SandboxConfig>) -> Self {
        Self::on(config, Host::of_daemon())
    }

    /// The toolchains of `config` on `host`.
    fn on(config: Option<&SandboxConfig>, host: Host) -> Self {
        let started = config
            .map(|config| config.env.toolchains.clone())
            .unwrap_or_default()
            .into_iter()
            .map(|toolchain| {
                let found = match toolchain {
                    Toolchain::Rust => rust(&host),
                };
                (toolchain, found)
            })
            .collect();
        Self { host, started }
    }

    /// `config` with each toolchain that the host gave at start. A missing
    /// toolchain logs a warning.
    #[must_use]
    pub fn apply(&self, config: &SandboxConfig) -> SandboxConfig {
        let mut config = config.clone();
        for (toolchain, found) in &self.started {
            match found {
                Ok(found) => {
                    tracing::info!(
                        toolchain = toolchain.name(),
                        path = ?found.path,
                        "the sandbox gets a toolchain of the host"
                    );
                    merge(&mut config, found.clone());
                }
                Err(reason) => tracing::warn!(
                    toolchain = toolchain.name(),
                    %reason,
                    "the sandbox gets no toolchain: it is not on the host"
                ),
            }
        }
        config
    }

    /// `config` with each toolchain that the host gave at start, with no log
    /// line. The start of the sandbox logged them.
    #[cfg(feature = "projects")]
    #[must_use]
    pub fn found(&self, config: &SandboxConfig) -> SandboxConfig {
        let mut config = config.clone();
        for found in self
            .started
            .iter()
            .filter_map(|(_, found)| found.as_ref().ok())
        {
            merge(&mut config, found.clone());
        }
        config
    }

    /// Logs a warning for each project in `read_only` whose toolchain file
    /// names another toolchain than the sandbox has. The probe runs from
    /// `/`, so the sandbox has the default of the host. A shell in the
    /// project gets the toolchain of the file (issue #269).
    pub fn warn_of_other_pins(&self, config: &SandboxConfig) {
        for pin in self.other_pins(config) {
            tracing::warn!(
                file = %pin.file.display(),
                names = pin.channel,
                sandbox = pin.sandbox,
                "a project names another Rust toolchain than the sandbox has; the sandbox takes the default of the host (`rustup default`)"
            );
        }
    }

    /// The projects in `read_only` of `config` that name another toolchain.
    ///
    /// It reads the file and never asks `rustc` in the project. A
    /// toolchain file can name a `path`, so that probe could run a program
    /// of the project outside the sandbox. With `RUSTC` in `[sandbox.env]`,
    /// the owner chose the compiler, so there is no pin to name.
    fn other_pins(&self, config: &SandboxConfig) -> Vec<OtherPin> {
        let SandboxFiles::Private { read_only } = &config.files else {
            return Vec::new();
        };
        if config.env.vars.contains_key("RUSTC") {
            return Vec::new();
        }
        let Some(sandbox) = self.rustup_toolchain() else {
            return Vec::new();
        };
        let files: BTreeSet<PathBuf> = read_only
            .iter()
            .filter_map(|dir| toolchain_file(dir))
            .collect();
        files
            .into_iter()
            .filter_map(|file| {
                let channel = channel_of(&file)?;
                (!littleguy_core::is_rust_channel(sandbox, &channel)).then(|| OtherPin {
                    file,
                    channel,
                    sandbox: sandbox.to_owned(),
                })
            })
            .collect()
    }

    /// The name of the rustup toolchain that the sandbox got at start.
    /// `None` for a Rust that rustup did not install, since its folder
    /// does not name its version.
    fn rustup_toolchain(&self) -> Option<&str> {
        self.started
            .iter()
            .filter(|(toolchain, _)| *toolchain == Toolchain::Rust)
            .find_map(|(_, found)| {
                let sysroot = &found.as_ref().ok()?.sysroot;
                (sysroot.parent()?.file_name()? == "toolchains").then_some(())?;
                sysroot.file_name()?.to_str()
            })
    }

    /// Whether the host now gives a different toolchain from the one at
    /// start. It compares only the sysroots, so a new folder of the cargo
    /// home is no change. Each toolchain costs one probe of at most
    /// [`RELOAD_PROBE_TIMEOUT`]. With no toolchain named, it runs no probe.
    #[must_use]
    pub fn changed(&self) -> bool {
        self.started.iter().any(|(toolchain, found)| {
            let then = found.as_ref().ok().map(|found| &found.sysroot);
            let now = match toolchain {
                Toolchain::Rust => rust_sysroot(&self.host),
            };
            now.as_ref() != then
        })
    }
}

/// A project whose toolchain file names another toolchain than the sandbox
/// has.
#[derive(Debug, Clone, PartialEq, Eq)]
struct OtherPin {
    /// The toolchain file.
    file: PathBuf,
    /// The channel that it names.
    channel: String,
    /// The toolchain folder that the sandbox has.
    sandbox: String,
}

/// The toolchain file that rustup takes for `dir`: the nearest one, from
/// `dir` up. In one folder, `rust-toolchain` wins.
fn toolchain_file(dir: &Path) -> Option<PathBuf> {
    dir.ancestors()
        .flat_map(|dir| ["rust-toolchain", "rust-toolchain.toml"].map(|name| dir.join(name)))
        .find(|file| file.is_file())
}

/// The channel that the toolchain file `file` names.
fn channel_of(file: &Path) -> Option<String> {
    let mut text = String::new();
    std::fs::File::open(file)
        .ok()?
        .take(TOOLCHAIN_FILE_BYTES)
        .read_to_string(&mut text)
        .ok()?;
    littleguy_core::rust_channel(&text)
}

/// Adds `found` to `config`. The owner keeps the last word.
pub(super) fn merge(config: &mut SandboxConfig, found: Found) {
    if let SandboxFiles::Private { read_only } = &mut config.files {
        for dir in found.read_only {
            if !read_only.contains(&dir) {
                read_only.push(dir);
            }
        }
    }
    for dir in found.path {
        if !config.env.path.contains(&dir) {
            config.env.path.push(dir);
        }
    }
    for (name, value) in found.vars {
        config.env.vars.entry(name).or_insert(value);
    }
}

/// The default Rust toolchain of `host`.
pub(super) fn rust(host: &Host) -> Result<Found, String> {
    let rustc = rustc_of(host).ok_or("no `rustc` on the PATH or in the cargo home")?;
    let (sysroot, no_lld) = sysroot(&rustc)?;
    let bin = sysroot.join("bin");
    let real_rustc = bin.join("rustc");
    if !real_rustc.is_file() {
        return Err(format!(
            "the sysroot `{}` has no bin/rustc",
            sysroot.display()
        ));
    }
    let mut found = Found {
        read_only: vec![sysroot.clone()],
        sysroot,
        path: vec![bin],
        vars: BTreeMap::new(),
    };
    found
        .vars
        .insert(String::from("RUSTC"), text(&real_rustc)?.to_owned());
    if let Some(loader) = interpreter_of(&real_rustc) {
        found
            .vars
            .insert(String::from("RUSTC_WRAPPER"), text(&loader)?.to_owned());
    } else {
        tracing::warn!(
            rustc = %real_rustc.display(),
            "rustc names no ELF loader, so it may not find its libraries in a private root"
        );
    }
    if no_lld {
        found
            .vars
            .insert(String::from("RUSTFLAGS"), String::from(NO_LLD));
    }
    if let Some(cargo_home) = host.cargo_home().and_then(|dir| dir.canonicalize().ok())
        && cargo_home.is_dir()
    {
        found
            .vars
            .insert(String::from("CARGO_HOME"), text(&cargo_home)?.to_owned());
        found.read_only.extend(
            CARGO_HOME_PARTS
                .iter()
                .map(|part| cargo_home.join(part))
                .filter(|path| path.exists()),
        );
    }
    Ok(found)
}

/// The path as UTF-8 text, for a variable.
fn text(path: &Path) -> Result<&str, String> {
    path.to_str()
        .ok_or_else(|| format!("`{}` is not UTF-8", path.display()))
}

/// The first `rustc` of `host`: on its `PATH`, then in its cargo home.
fn rustc_of(host: &Host) -> Option<PathBuf> {
    let on_path = host
        .path
        .iter()
        .flat_map(std::env::split_paths)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join("rustc"));
    let in_home = host
        .cargo_home()
        .into_iter()
        .map(|home| home.join("bin").join("rustc"));
    on_path.chain(in_home).find(|path| path.is_file())
}

/// The sysroot of the default Rust toolchain of `host` now, in one probe
/// of at most [`RELOAD_PROBE_TIMEOUT`]. `None` when the host has none.
fn rust_sysroot(host: &Host) -> Option<PathBuf> {
    let rustc = rustc_of(host)?;
    let out = probe(&rustc, &["--print", "sysroot"], RELOAD_PROBE_TIMEOUT).ok()?;
    sysroot_of(&out).ok()
}

/// The sysroot of `rustc`, and whether it takes [`NO_LLD`]. An older
/// `rustc` refuses the flag, and links with `cc` already.
fn sysroot(rustc: &Path) -> Result<(PathBuf, bool), String> {
    if let Ok(out) = probe(rustc, &[NO_LLD, "--print", "sysroot"], PROBE_TIMEOUT) {
        return Ok((sysroot_of(&out)?, true));
    }
    let out = probe(rustc, &["--print", "sysroot"], PROBE_TIMEOUT)?;
    Ok((sysroot_of(&out)?, false))
}

/// The sysroot in the output of `rustc --print sysroot`.
fn sysroot_of(out: &str) -> Result<PathBuf, String> {
    let path = PathBuf::from(out.trim());
    if !path.is_absolute() {
        return Err(format!("`{}` is not an absolute sysroot", out.trim()));
    }
    path.canonicalize()
        .map_err(|error| format!("the sysroot `{}`: {error}", path.display()))
}

/// The stdout of `program args` when it exits with 0 in `limit`.
fn probe(program: &Path, args: &[&str], limit: Duration) -> Result<String, String> {
    let mut child = Command::new(program)
        .args(args)
        .current_dir("/")
        .env("RUSTUP_AUTO_INSTALL", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("`{}` does not start: {error}", program.display()))?;
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if start.elapsed() < limit => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Ok(None) => {
                // The kill can fail only when the child exits first.
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "`{}` runs for more than {} s",
                    program.display(),
                    limit.as_secs()
                ));
            }
            Err(error) => return Err(format!("`{}`: {error}", program.display())),
        }
    };
    if !status.success() {
        return Err(format!("`{}` exits with {status}", program.display()));
    }
    let mut out = String::new();
    if let Some(mut stdout) = child.stdout.take() {
        stdout
            .read_to_string(&mut out)
            .map_err(|error| format!("`{}`: {error}", program.display()))?;
    }
    Ok(out)
}

/// The ELF loader that `binary` names, if it names one that exists.
fn interpreter_of(binary: &Path) -> Option<PathBuf> {
    let mut head = Vec::new();
    std::fs::File::open(binary)
        .ok()?
        .take(ELF_HEAD_BYTES)
        .read_to_end(&mut head)
        .ok()?;
    interpreter(&head).filter(|loader| loader.is_absolute() && loader.exists())
}

/// The `PT_INTERP` path of a 64-bit little-endian ELF file that starts
/// with `head`.
pub(super) fn interpreter(head: &[u8]) -> Option<PathBuf> {
    const PT_INTERP: u32 = 3;
    let u16_at = |at: usize| -> Option<usize> {
        Some(usize::from(u16::from_le_bytes(
            head.get(at..at + 2)?.try_into().ok()?,
        )))
    };
    let u32_at = |at: usize| -> Option<u32> {
        Some(u32::from_le_bytes(head.get(at..at + 4)?.try_into().ok()?))
    };
    let u64_at = |at: usize| -> Option<usize> {
        usize::try_from(u64::from_le_bytes(head.get(at..at + 8)?.try_into().ok()?)).ok()
    };
    // The magic, then class 2 (64-bit) and data 1 (little-endian).
    if head.get(..6)? != b"\x7fELF\x02\x01" {
        return None;
    }
    let table = u64_at(0x20)?;
    let size = u16_at(0x36)?;
    let count = u16_at(0x38)?;
    (0..count).find_map(|index| {
        let header = table.checked_add(index.checked_mul(size)?)?;
        if u32_at(header)? != PT_INTERP {
            return None;
        }
        let start = u64_at(header + 8)?;
        let len = u64_at(header + 32)?;
        let bytes = head.get(start..start.checked_add(len)?)?;
        let path = bytes.split(|byte| *byte == 0).next()?;
        Some(PathBuf::from(std::str::from_utf8(path).ok()?))
    })
}

/// A fake rustup for tests.
#[cfg(test)]
pub mod fake {
    use std::path::{Path, PathBuf};

    use littleguy_core::SandboxConfig;

    use super::{Host, Watch};

    /// Writes the shell script `text` to `path`, makes it run, and waits
    /// until it can run.
    ///
    /// A child that another test forks can hold the new file open for a
    /// short time. Then exec fails with ETXTBSY, so the call waits for it.
    ///
    /// # Panics
    ///
    /// When the file does not write.
    pub fn script(path: &Path, text: &str) {
        std::fs::write(path, text).unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        for _ in 0..100 {
            match std::process::Command::new(path).output() {
                Err(error) if error.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                _ => break,
            }
        }
    }

    /// A cargo home with a `rustc` that prints the sysroot of the default
    /// toolchain. Each toolchain is a folder with `bin/rustc`.
    #[derive(Debug)]
    pub struct Rustup {
        /// The cargo home.
        home: PathBuf,
    }

    impl Rustup {
        /// A rustup in `home` with no default toolchain.
        ///
        /// # Panics
        ///
        /// When a file does not write.
        #[must_use]
        pub fn new(home: &Path) -> Self {
            let bin = home.join("bin");
            std::fs::create_dir_all(&bin).unwrap();
            script(
                &bin.join("rustc"),
                "#!/bin/sh\ncat \"$(dirname \"$0\")/../default\"\n",
            );
            Self {
                home: home.to_owned(),
            }
        }

        /// Installs `name`, and makes it the default.
        ///
        /// # Panics
        ///
        /// When a file does not write.
        pub fn set_default(&self, name: &str) {
            let sysroot = self.home.join("toolchains").join(name);
            std::fs::create_dir_all(sysroot.join("bin")).unwrap();
            std::fs::write(sysroot.join("bin/rustc"), "").unwrap();
            std::fs::write(self.home.join("default"), sysroot.to_str().unwrap()).unwrap();
        }

        /// Removes `name`. The default stays.
        ///
        /// # Panics
        ///
        /// When the folder does not go.
        #[cfg(unix)]
        pub fn uninstall(&self, name: &str) {
            std::fs::remove_dir_all(self.home.join("toolchains").join(name)).unwrap();
        }

        /// A watch of `config` on this rustup.
        #[must_use]
        pub fn watch(&self, config: Option<&SandboxConfig>) -> Watch {
            let host = Host {
                path: None,
                cargo_home: Some(self.home.clone()),
                home: None,
            };
            Watch::on(config, host)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use littleguy_core::{RunEnv, SandboxApprove, SandboxBackend, SandboxLimits};

    fn config(files: SandboxFiles, env: RunEnv) -> SandboxConfig {
        SandboxConfig {
            backend: SandboxBackend::Process,
            network: false,
            approve: SandboxApprove::Local,
            files,
            limits: SandboxLimits::default(),
            env,
        }
    }

    /// The host of the test, when it has a Rust toolchain.
    fn rust_here() -> Option<Found> {
        match rust(&Host::of_daemon()) {
            Ok(found) => Some(found),
            Err(reason) => {
                eprintln!("skipped: {reason}");
                None
            }
        }
    }

    /// Issue 268: a watch sees a new default, an uninstall and an
    /// install of the Rust toolchain.
    // The fake `rustc` is a shell script.
    #[cfg(unix)]
    #[test]
    fn a_watch_sees_each_change_of_the_rust_toolchain() {
        let dir = tempfile::tempdir().unwrap();
        let rustup = fake::Rustup::new(dir.path());
        rustup.set_default("stable");
        let named = config(
            SandboxFiles::Shared,
            RunEnv {
                toolchains: vec![Toolchain::Rust],
                ..RunEnv::default()
            },
        );
        let watch = rustup.watch(Some(&named));
        assert!(!watch.changed(), "the same default");
        rustup.set_default("1.99.1");
        assert!(watch.changed(), "a new default");
        rustup.set_default("stable");
        assert!(!watch.changed(), "the old default again");
        rustup.uninstall("stable");
        assert!(watch.changed(), "the default is gone");

        let none = tempfile::tempdir().unwrap();
        let rustup = fake::Rustup::new(none.path());
        let watch = rustup.watch(Some(&named));
        rustup.set_default("stable");
        assert!(watch.changed(), "a toolchain that the start did not have");
    }

    /// A sandbox on `rustup` that reads `project`.
    #[cfg(unix)]
    fn reads(project: &Path) -> SandboxConfig {
        config(
            SandboxFiles::Private {
                read_only: vec![project.to_owned()],
            },
            RunEnv {
                toolchains: vec![Toolchain::Rust],
                ..RunEnv::default()
            },
        )
    }

    /// Issue 269: the sandbox takes the default of the host, so a project
    /// that names another toolchain gets a hint.
    // The fake `rustc` is a shell script.
    #[cfg(unix)]
    #[test]
    fn a_project_that_names_another_toolchain_is_found() {
        let dir = tempfile::tempdir().unwrap();
        let rustup = fake::Rustup::new(dir.path());
        rustup.set_default("stable-x86_64-unknown-linux-gnu");
        let project = tempfile::tempdir().unwrap();
        let file = project.path().join("rust-toolchain.toml");
        let mut config = reads(project.path());
        let watch = rustup.watch(Some(&config));
        assert_eq!(watch.other_pins(&config), [], "no toolchain file");

        std::fs::write(&file, "[toolchain]\nchannel = \"1.99.1\"\n").unwrap();
        let pin = |file: &Path, channel: &str| OtherPin {
            file: file.to_owned(),
            channel: channel.to_owned(),
            sandbox: String::from("stable-x86_64-unknown-linux-gnu"),
        };
        assert_eq!(watch.other_pins(&config), [pin(&file, "1.99.1")]);

        // A crate below the file takes the file, and one file is one hint.
        let member = project.path().join("crates/a");
        std::fs::create_dir_all(&member).unwrap();
        config.files = SandboxFiles::Private {
            read_only: vec![project.path().to_owned(), member],
        };
        assert_eq!(watch.other_pins(&config), [pin(&file, "1.99.1")]);

        // `rust-toolchain` wins in one folder.
        let old = project.path().join("rust-toolchain");
        std::fs::write(&old, "beta\n").unwrap();
        assert_eq!(watch.other_pins(&config), [pin(&old, "beta")]);
        std::fs::write(&old, "stable\n").unwrap();
        assert_eq!(watch.other_pins(&config), [], "the same toolchain");
    }

    /// The warning names the file, its channel and the toolchain of the
    /// sandbox.
    // The fake `rustc` is a shell script.
    #[cfg(unix)]
    #[test]
    fn the_warning_names_both_toolchains() {
        let project = tempfile::tempdir().unwrap();
        std::fs::write(project.path().join("rust-toolchain"), "1.99.1").unwrap();
        let config = reads(project.path());
        let dir = tempfile::tempdir().unwrap();
        let rustup = fake::Rustup::new(dir.path());
        rustup.set_default("stable");
        let watch = rustup.watch(Some(&config));

        let log = tempfile::NamedTempFile::new().unwrap();
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(std::sync::Mutex::new(log.reopen().unwrap()))
            .finish();
        tracing::subscriber::with_default(subscriber, || watch.warn_of_other_pins(&config));
        let text = std::fs::read_to_string(log.path()).unwrap();
        assert!(text.contains("WARN"), "{text}");
        for part in [
            project.path().join("rust-toolchain").to_str().unwrap(),
            "names=\"1.99.1\"",
            "sandbox=\"stable\"",
        ] {
            assert!(text.contains(part), "{part}: {text}");
        }
    }

    // The fake `rustc` is a shell script.
    #[cfg(unix)]
    #[test]
    fn a_pin_needs_a_rustup_toolchain_and_no_rustc_of_the_owner() {
        let project = tempfile::tempdir().unwrap();
        std::fs::write(project.path().join("rust-toolchain"), "1.99.1").unwrap();
        let mut config = reads(project.path());
        let dir = tempfile::tempdir().unwrap();
        let rustup = fake::Rustup::new(dir.path());
        assert_eq!(
            rustup.watch(Some(&config)).other_pins(&config),
            [],
            "no toolchain on the host"
        );
        rustup.set_default("stable");
        let watch = rustup.watch(Some(&config));
        assert_eq!(watch.other_pins(&config).len(), 1);

        let distro = Watch {
            host: Host::default(),
            started: vec![(
                Toolchain::Rust,
                Ok(Found {
                    sysroot: PathBuf::from("/usr"),
                    ..Found::default()
                }),
            )],
        };
        assert_eq!(distro.other_pins(&config), [], "a Rust of the distribution");

        config
            .env
            .vars
            .insert(String::from("RUSTC"), String::from("/opt/rustc"));
        assert_eq!(watch.other_pins(&config), [], "the owner chose rustc");
        config.env.vars.clear();
        config.files = SandboxFiles::Shared;
        assert_eq!(watch.other_pins(&config), [], "no folder is named");
    }

    // The fake `rustc` is a shell script.
    #[cfg(unix)]
    #[test]
    fn a_new_folder_of_the_cargo_home_is_no_change() {
        let dir = tempfile::tempdir().unwrap();
        let rustup = fake::Rustup::new(dir.path());
        rustup.set_default("stable");
        let named = config(
            SandboxFiles::Private {
                read_only: Vec::new(),
            },
            RunEnv {
                toolchains: vec![Toolchain::Rust],
                ..RunEnv::default()
            },
        );
        let watch = rustup.watch(Some(&named));
        std::fs::create_dir(dir.path().join("git")).unwrap();
        assert!(!watch.changed());
        let applied = watch.apply(&named);
        assert_eq!(
            applied.env.path,
            [dir.path()
                .join("toolchains/stable/bin")
                .canonicalize()
                .unwrap()]
        );
    }

    #[test]
    fn a_watch_of_no_toolchain_never_changes() {
        let dir = tempfile::tempdir().unwrap();
        let rustup = fake::Rustup::new(dir.path());
        rustup.set_default("stable");
        let watch = rustup.watch(Some(&config(SandboxFiles::Shared, RunEnv::default())));
        rustup.set_default("1.99.1");
        assert!(!watch.changed());
        assert!(!rustup.watch(None).changed());
    }

    #[test]
    fn the_owner_keeps_the_last_word() {
        let mut config = config(
            SandboxFiles::Private {
                read_only: vec![PathBuf::from("/opt/a")],
            },
            RunEnv {
                path: vec![PathBuf::from("/opt/a/bin")],
                vars: [(String::from("RUSTFLAGS"), String::from("-Copt-level=1"))].into(),
                toolchains: vec![Toolchain::Rust],
            },
        );
        merge(
            &mut config,
            Found {
                sysroot: PathBuf::from("/opt/rust"),
                read_only: vec![PathBuf::from("/opt/a"), PathBuf::from("/opt/rust")],
                path: vec![PathBuf::from("/opt/rust/bin"), PathBuf::from("/opt/a/bin")],
                vars: [
                    (String::from("RUSTFLAGS"), String::from(NO_LLD)),
                    (String::from("RUSTC"), String::from("/opt/rust/bin/rustc")),
                ]
                .into(),
            },
        );
        assert_eq!(
            config.files,
            SandboxFiles::Private {
                read_only: vec![PathBuf::from("/opt/a"), PathBuf::from("/opt/rust")],
            }
        );
        assert_eq!(
            config.env.path,
            [PathBuf::from("/opt/a/bin"), PathBuf::from("/opt/rust/bin")]
        );
        assert_eq!(config.env.vars["RUSTFLAGS"], "-Copt-level=1");
        assert_eq!(config.env.vars["RUSTC"], "/opt/rust/bin/rustc");
    }

    #[test]
    fn shared_files_get_no_read_only_folders() {
        let mut config = config(SandboxFiles::Shared, RunEnv::default());
        merge(
            &mut config,
            Found {
                sysroot: PathBuf::from("/opt/rust"),
                read_only: vec![PathBuf::from("/opt/rust")],
                path: vec![PathBuf::from("/opt/rust/bin")],
                vars: BTreeMap::new(),
            },
        );
        assert_eq!(config.files, SandboxFiles::Shared);
        assert_eq!(config.env.path, [PathBuf::from("/opt/rust/bin")]);
    }

    #[test]
    fn a_host_without_rust_finds_nothing_and_keeps_the_config() {
        let empty = tempfile::tempdir().unwrap();
        let host = Host {
            path: Some(empty.path().as_os_str().to_owned()),
            cargo_home: None,
            home: Some(empty.path().to_owned()),
        };
        assert!(rust(&host).unwrap_err().contains("no `rustc`"));
        let config = config(
            SandboxFiles::Private {
                read_only: Vec::new(),
            },
            RunEnv {
                toolchains: vec![Toolchain::Rust],
                ..RunEnv::default()
            },
        );
        assert_eq!(Watch::on(Some(&config), host).apply(&config), config);
    }

    // The fake `rustc` is a shell script.
    #[cfg(unix)]
    #[test]
    fn a_rustc_that_fails_is_no_toolchain() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        fake::script(&bin.join("rustc"), "#!/bin/sh\nexit 3\n");
        let host = Host {
            path: None,
            cargo_home: Some(dir.path().to_owned()),
            home: None,
        };
        assert!(rust(&host).unwrap_err().contains("exits with"));
    }

    #[test]
    fn only_the_build_parts_of_the_cargo_home_enter_the_root() {
        let Some(sysroot) = rust_here().map(|found| found.read_only[0].clone()) else {
            return;
        };
        let home = tempfile::tempdir().unwrap();
        for part in ["registry", "git", "bin"] {
            std::fs::create_dir(home.path().join(part)).unwrap();
        }
        std::fs::write(home.path().join("credentials.toml"), "token = \"x\"").unwrap();
        std::fs::write(home.path().join("config.toml"), "").unwrap();
        let host = Host {
            path: Some(sysroot.join("bin").into_os_string()),
            cargo_home: Some(home.path().to_owned()),
            home: None,
        };
        let found = rust(&host).unwrap();
        let home = home.path().canonicalize().unwrap();
        assert_eq!(
            found.read_only,
            [
                sysroot,
                home.join("registry"),
                home.join("git"),
                home.join("config.toml")
            ]
        );
        assert_eq!(found.vars["CARGO_HOME"], home.to_str().unwrap());
    }

    #[test]
    fn a_relative_sysroot_is_refused() {
        assert!(sysroot_of("toolchains/stable\n").is_err());
        assert!(sysroot_of("/no/such/sysroot\n").is_err());
    }

    #[test]
    fn the_rust_toolchain_of_the_host_is_found() {
        let Some(found) = rust_here() else { return };
        let sysroot = &found.read_only[0];
        assert_eq!(found.path, [sysroot.join("bin")]);
        assert_eq!(
            found.vars["RUSTC"],
            sysroot.join("bin/rustc").to_str().unwrap()
        );
        if cfg!(target_os = "macos") {
            assert!(!found.vars.contains_key("RUSTC_WRAPPER"));
        } else {
            let loader = Path::new(&found.vars["RUSTC_WRAPPER"]);
            assert!(loader.is_absolute() && loader.exists(), "{loader:?}");
        }
        for name in found.vars.keys() {
            assert_eq!(littleguy_core::env_name_refusal(name), None, "{name}");
        }
    }

    #[test]
    fn the_loader_of_an_elf_file_is_read() {
        let Some(loader) = interpreter_of(Path::new("/bin/sh")) else {
            eprintln!("skipped: /bin/sh is no 64-bit ELF file with a loader");
            return;
        };
        assert!(loader.is_absolute(), "{loader:?}");
        assert_eq!(interpreter(b"#!/bin/sh\n"), None);
        assert_eq!(interpreter(b"\x7fELF\x01\x01"), None, "32-bit");
        assert_eq!(interpreter(&[0x7f, b'E', b'L', b'F', 2, 1, 0]), None);
    }

    #[test]
    fn a_made_elf_head_gives_its_loader() {
        // One program header at 0x40, PT_INTERP, with the path at 0x78.
        let path = b"/lib/ld-test.so.1\0";
        let mut head = vec![0_u8; 0x78];
        head[..6].copy_from_slice(b"\x7fELF\x02\x01");
        head[0x20..0x28].copy_from_slice(&0x40_u64.to_le_bytes());
        head[0x36..0x38].copy_from_slice(&0x38_u16.to_le_bytes());
        head[0x38..0x3a].copy_from_slice(&1_u16.to_le_bytes());
        head[0x40..0x44].copy_from_slice(&3_u32.to_le_bytes());
        head[0x48..0x50].copy_from_slice(&0x78_u64.to_le_bytes());
        let len = u64::try_from(path.len()).unwrap();
        head[0x60..0x68].copy_from_slice(&len.to_le_bytes());
        head.extend_from_slice(path);
        assert_eq!(interpreter(&head), Some(PathBuf::from("/lib/ld-test.so.1")));
        head[0x40] = 1;
        assert_eq!(interpreter(&head), None, "no PT_INTERP");
    }
}
