//! The `path`, `[sandbox.env]` and `toolchains` keys of `[sandbox]` (ADR
//! `sandbox-path-and-env`, ADR `sandbox-toolchains`).
//!
//! `path` puts folders before the engine `PATH` of each call. `env` gives
//! each call variables of the owner. The check refuses each name that the
//! engine refuses in the plan of a run, so a config that `lg serve` takes
//! never fails each run later. `toolchains` names the toolchains of the
//! host that `lg serve` finds at start, and adds their folders and
//! variables to these.

use std::collections::BTreeMap;
use std::path::PathBuf;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::ConfigError;

/// The names that the engine sets on each run itself.
pub const EXECUTOR_ENV: [&str; 5] = ["HOME", "PATH", "PWD", "TMPDIR", "LANG"];

/// The prefix of the variables of the engine.
pub const ENGINE_ENV_PREFIX: &str = "HARVEST_";

/// The prefixes of the loader variables, which the engine refuses.
pub const LOADER_ENV_PREFIXES: [&str; 2] = ["LD_", "DYLD_"];

/// The longest variable name that the engine takes.
pub const MAX_ENV_NAME_BYTES: usize = 128;

/// The most folders in `path`.
pub const MAX_PATH_DIRS: usize = 32;

/// The most variables in `[sandbox.env]`.
pub const MAX_ENV_VARS: usize = 64;

/// The most bytes of `path`, joined with colons.
pub const MAX_PATH_BYTES: usize = 4096;

/// The most bytes of `[sandbox.env]`: each name, each value and one byte
/// between them.
pub const MAX_ENV_BYTES: usize = 16 * 1024;

/// What each sandbox call gets from the owner.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunEnv {
    /// The folders before the engine `PATH`, in order.
    pub path: Vec<PathBuf>,
    /// The variables of each call. A variable of the call wins.
    pub vars: BTreeMap<String, String>,
    /// The toolchains of the host that `lg serve` finds at start. Their
    /// folders come after `path`, and a variable in `vars` wins over theirs.
    pub toolchains: Vec<Toolchain>,
}

/// A toolchain of the host that `lg serve` finds at start, and gives to
/// each call of the process backend (ADR `sandbox-toolchains`).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize, Serialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Toolchain {
    /// The default Rust toolchain of the host: the `bin` folder of its
    /// sysroot, and the crates of its cargo home for offline builds.
    Rust,
}

impl Toolchain {
    /// The name of the toolchain in the config.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Rust => "rust",
        }
    }
}

/// The channel that the text of a Rust toolchain file names.
///
/// The file is a `rust-toolchain.toml` or a `rust-toolchain`. The second one
/// can also hold the name alone, on one line. It is `None` when the file names none, such as a file with only a `path`.
#[must_use]
pub fn rust_channel(text: &str) -> Option<String> {
    let channel = toml::from_str::<toml::Table>(text).map_or_else(
        |_| {
            let mut lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
            lines
                .next()
                .filter(|_| lines.next().is_none())
                .map(str::to_owned)
        },
        |file| {
            file.get("toolchain")?
                .get("channel")?
                .as_str()
                .map(str::to_owned)
        },
    )?;
    let is_name = !channel.is_empty()
        && channel
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b));
    is_name.then_some(channel)
}

/// Whether the rustup toolchain folder `toolchain` holds `channel`.
///
/// The folder name is the channel, or the channel and the host.
/// A date after the channel is another toolchain: `nightly-2026-01-01` is
/// not `nightly`.
#[must_use]
pub fn is_rust_channel(toolchain: &str, channel: &str) -> bool {
    toolchain.strip_prefix(channel).is_some_and(|rest| {
        rest.is_empty()
            || rest
                .strip_prefix('-')
                .is_some_and(|host| host.starts_with(|c: char| c.is_ascii_alphabetic()))
    })
}

impl RunEnv {
    /// Whether the owner set nothing.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.path.is_empty() && self.vars.is_empty() && self.toolchains.is_empty()
    }

    /// `base` with the `path` folders before it.
    #[must_use]
    pub fn path_env(&self, base: &str) -> String {
        self.path
            .iter()
            .map(|dir| dir.to_string_lossy().into_owned())
            .chain((!base.is_empty()).then(|| base.to_owned()))
            .collect::<Vec<_>>()
            .join(":")
    }
}

/// Why the engine refuses `name` as a variable of a run, or `None` when it
/// takes it.
#[must_use]
pub fn env_name_refusal(name: &str) -> Option<&'static str> {
    let mut bytes = name.bytes();
    let Some(first) = bytes.next() else {
        return Some("is empty");
    };
    if name.len() > MAX_ENV_NAME_BYTES {
        return Some("is longer than 128 bytes");
    }
    if !(first.is_ascii_alphabetic() || first == b'_')
        || !bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return Some("must match [A-Za-z_][A-Za-z0-9_]*");
    }
    if LOADER_ENV_PREFIXES
        .iter()
        .any(|prefix| name.starts_with(prefix))
    {
        return Some("is a loader variable, which the engine refuses");
    }
    if name.starts_with(ENGINE_ENV_PREFIX) || EXECUTOR_ENV.contains(&name) {
        return Some("is set by the engine");
    }
    None
}

/// Checks `path` and `env` of `[sandbox]`.
pub(super) fn run_env(
    path: Option<Vec<PathBuf>>,
    env: BTreeMap<String, String>,
) -> Result<RunEnv, ConfigError> {
    let refuse = |text: String| Err(ConfigError::Sandbox(text));
    let path = path.unwrap_or_default();
    if path.len() > MAX_PATH_DIRS {
        return refuse(format!("path names more than {MAX_PATH_DIRS} folders"));
    }
    for dir in &path {
        let text = dir.to_string_lossy();
        if !super::rooted(dir) {
            return refuse(format!("path folder `{text}` is not absolute"));
        }
        if text.contains(':') || text.contains('\0') {
            return refuse(format!(
                "path folder `{}` holds a colon or a NUL",
                text.escape_debug()
            ));
        }
    }
    let joined: usize = path
        .iter()
        .map(|dir| dir.as_os_str().len() + 1)
        .sum::<usize>();
    if joined > MAX_PATH_BYTES {
        return refuse(format!("path is longer than {MAX_PATH_BYTES} bytes"));
    }
    if env.len() > MAX_ENV_VARS {
        return refuse(format!(
            "[sandbox.env] holds more than {MAX_ENV_VARS} variables"
        ));
    }
    for (name, value) in &env {
        if let Some(why) = env_name_refusal(name) {
            return refuse(format!("[sandbox.env] variable `{name}` {why}"));
        }
        if value.contains('\0') {
            return refuse(format!("[sandbox.env] variable `{name}` holds a NUL"));
        }
    }
    let bytes: usize = env
        .iter()
        .map(|(name, value)| name.len() + 1 + value.len())
        .sum();
    if bytes > MAX_ENV_BYTES {
        return refuse(format!(
            "[sandbox.env] is longer than {MAX_ENV_BYTES} bytes"
        ));
    }
    Ok(RunEnv {
        path,
        vars: env,
        toolchains: Vec::new(),
    })
}

/// Checks `toolchains` of `[sandbox]`. A toolchain of the host needs the
/// process backend, and a name comes once.
pub(super) fn toolchains(
    toolchains: Vec<Toolchain>,
    process: bool,
) -> Result<Vec<Toolchain>, ConfigError> {
    if !toolchains.is_empty() && !process {
        return Err(ConfigError::Sandbox(String::from(
            "toolchains are the toolchains of the host, so they need the process backend",
        )));
    }
    let mut seen = Vec::with_capacity(toolchains.len());
    for toolchain in toolchains {
        if seen.contains(&toolchain) {
            return Err(ConfigError::Sandbox(format!(
                "toolchains names `{}` twice",
                toolchain.name()
            )));
        }
        seen.push(toolchain);
    }
    Ok(seen)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect()
    }

    fn refusal(path: Option<Vec<PathBuf>>, env: BTreeMap<String, String>) -> String {
        match run_env(path, env) {
            Err(ConfigError::Sandbox(text)) => text,
            other => panic!("not refused: {other:?}"),
        }
    }

    #[test]
    fn a_toolchain_file_names_its_channel() {
        for text in [
            "[toolchain]\nchannel = \"1.99.1\"\ncomponents = [\"clippy\"]\n",
            "\n1.99.1\n",
            "1.99.1",
        ] {
            assert_eq!(rust_channel(text).as_deref(), Some("1.99.1"), "{text:?}");
        }
        assert_eq!(rust_channel("stable\n").as_deref(), Some("stable"));
        for text in [
            "",
            "[toolchain]\npath = \"/opt/rust\"\n",
            "[toolchain]\nchannel = \"\"\n",
            "[toolchain]\nchannel = 1\n",
            "stable\nbeta\n",
            "not a name",
        ] {
            assert_eq!(rust_channel(text), None, "{text:?}");
        }
    }

    #[test]
    fn a_toolchain_folder_is_its_channel() {
        for (folder, channel) in [
            ("stable", "stable"),
            ("stable-x86_64-unknown-linux-gnu", "stable"),
            ("1.99.1-aarch64-unknown-linux-gnu", "1.99.1"),
            (
                "nightly-2026-01-01-x86_64-unknown-linux-gnu",
                "nightly-2026-01-01",
            ),
        ] {
            assert!(is_rust_channel(folder, channel), "{folder} {channel}");
        }
        for (folder, channel) in [
            ("stable-x86_64-unknown-linux-gnu", "1.99.1"),
            ("1.99.1-x86_64-unknown-linux-gnu", "1.99"),
            ("nightly-2026-01-01-x86_64-unknown-linux-gnu", "nightly"),
            ("stable-", "stable"),
        ] {
            assert!(!is_rust_channel(folder, channel), "{folder} {channel}");
        }
    }

    #[test]
    fn toolchains_need_the_process_backend_and_come_once() {
        assert_eq!(
            toolchains(vec![Toolchain::Rust], true).unwrap(),
            vec![Toolchain::Rust]
        );
        assert_eq!(toolchains(Vec::new(), false).unwrap(), []);
        let Err(ConfigError::Sandbox(text)) = toolchains(vec![Toolchain::Rust], false) else {
            panic!("not refused");
        };
        assert!(text.contains("process backend"), "{text}");
        let Err(ConfigError::Sandbox(text)) =
            toolchains(vec![Toolchain::Rust, Toolchain::Rust], true)
        else {
            panic!("not refused");
        };
        assert!(text.contains("`rust` twice"), "{text}");
    }

    #[test]
    fn nothing_set_is_empty() {
        let env = run_env(None, BTreeMap::new()).unwrap();
        assert!(env.is_empty());
        assert_eq!(env.path_env("/usr/bin:/bin"), "/usr/bin:/bin");
    }

    #[test]
    fn path_folders_come_before_the_engine_path_in_order() {
        let env = run_env(
            Some(vec!["/opt/a/bin".into(), "/opt/b/bin".into()]),
            BTreeMap::new(),
        )
        .unwrap();
        assert_eq!(
            env.path_env("/usr/local/bin:/usr/bin:/bin"),
            "/opt/a/bin:/opt/b/bin:/usr/local/bin:/usr/bin:/bin"
        );
        assert_eq!(env.path_env(""), "/opt/a/bin:/opt/b/bin");
    }

    #[test]
    fn a_rust_toolchain_env_is_taken() {
        let env = run_env(
            None,
            vars(&[
                ("CARGO_HOME", "/home/sprite/.cargo"),
                ("RUSTC_WRAPPER", "/lib64/ld-linux-x86-64.so.2"),
                ("RUSTFLAGS", "-Clinker-features=-lld"),
                ("_x1", ""),
            ]),
        )
        .unwrap();
        assert_eq!(env.vars.len(), 4);
    }

    #[test]
    fn a_relative_or_colon_folder_is_refused() {
        assert!(refusal(Some(vec!["bin".into()]), BTreeMap::new()).contains("not absolute"));
        assert!(refusal(Some(vec!["/a:/b".into()]), BTreeMap::new()).contains("colon"));
        assert!(refusal(Some(vec!["/a\0b".into()]), BTreeMap::new()).contains("NUL"));
    }

    #[test]
    fn too_many_or_too_long_folders_are_refused() {
        let many = (0..=MAX_PATH_DIRS)
            .map(|n| PathBuf::from(format!("/d{n}")))
            .collect();
        assert!(refusal(Some(many), BTreeMap::new()).contains("more than"));
        let long = vec![PathBuf::from(format!("/{}", "a".repeat(MAX_PATH_BYTES)))];
        assert!(refusal(Some(long), BTreeMap::new()).contains("longer"));
    }

    #[test]
    fn each_name_that_the_engine_sets_or_refuses_is_refused() {
        for name in [
            "HOME",
            "PATH",
            "PWD",
            "TMPDIR",
            "LANG",
            "HARVEST_IDEMPOTENCY_KEY",
            "LD_LIBRARY_PATH",
            "LD_PRELOAD",
            "DYLD_INSERT_LIBRARIES",
            "1ABC",
            "A-B",
            "A B",
        ] {
            let text = refusal(None, vars(&[(name, "x")]));
            assert!(text.contains(name), "{name}: {text}");
        }
        assert!(refusal(None, vars(&[("", "x")])).contains("empty"));
        let long = "A".repeat(MAX_ENV_NAME_BYTES + 1);
        assert!(refusal(None, vars(&[(&long, "x")])).contains("128"));
    }

    #[test]
    fn a_nul_value_and_a_large_env_are_refused() {
        assert!(refusal(None, vars(&[("A", "x\0y")])).contains("NUL"));
        let big = "x".repeat(MAX_ENV_BYTES);
        assert!(refusal(None, vars(&[("A", &big)])).contains("longer"));
        let many: BTreeMap<String, String> = (0..=MAX_ENV_VARS)
            .map(|n| (format!("V{n}"), String::new()))
            .collect();
        assert!(refusal(None, many).contains("more than"));
    }
}
