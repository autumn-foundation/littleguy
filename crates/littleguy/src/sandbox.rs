//! The `run_code` tool, and the gate that holds each call for a person.
//!
//! `[sandbox]` turns the tool on. The engine runs the code on a
//! `SandboxRuntime`: a new Firecracker microVM for each call, a host
//! process for development, or a plain process of `lg` on a throwaway box
//! (`backend = "host"`, [`host`]). The engine records the outcome, so a
//! replay never runs the code again.
//!
//! When a call waits for a person is `approve`:
//!
//! - `always`, the default: each call waits.
//! - `untrusted`: a call waits once the conversation holds untrusted input
//!   (ADR 0033).
//! - `auto`: as `untrusted`, and a reviewer model decides first (ADR 0037).
//! - `local`: with no network and a backend that hides the daemon, no call
//!   waits (ADR 0064).
//! - `dangerous`: no call waits and no reviewer looks, even after outside
//!   text. Only for a throwaway box (ADR
//!   `code-runs-unasked-on-a-throwaway-box`).
//!
//! The approval gate of [`crate::guard`] asks the engine for each wait.
//!
//! Feature `sandbox` builds the tool. Without it, [`Runtime`] has no value,
//! so the compiler drops each path that runs code, and a `[sandbox]`
//! section fails at start.
//!
//! The engine builds the process and Firecracker backends only on Linux.
//! The host backend runs on Linux and macOS. On an unsupported system,
//! a `[sandbox]` section fails at start and names the backend.

use std::path::{Path, PathBuf};
#[cfg(feature = "sandbox")]
use std::sync::Arc;

#[cfg(any(
    all(feature = "sandbox", target_os = "linux"),
    all(feature = "host-code", target_os = "macos")
))]
use anyhow::Context;
use anyhow::Result;
#[cfg(feature = "sandbox")]
use autumn_harvest::sandbox::{
    NetworkPolicy, SandboxBackend as Backend, SandboxLimits as EngineLimits, SandboxPolicy,
    SandboxRuntime,
};
#[cfg(feature = "sandbox")]
use autumn_harvest_agent::sandbox::SandboxTool;
#[cfg(feature = "sandbox")]
use littleguy_core::{FirecrackerConfig, SandboxFiles};
use littleguy_core::{SandboxApprove, SandboxBackend, SandboxConfig};

#[cfg(all(feature = "host-code", any(target_os = "linux", target_os = "macos")))]
pub mod host;
#[cfg(all(feature = "host-code", any(target_os = "linux", target_os = "macos")))]
pub mod host_code;
#[cfg(feature = "sandbox")]
mod owner_env;
#[cfg(feature = "sandbox")]
mod toolchain;

/// The toolchains of `[sandbox]` as the host gave them at start.
#[cfg(feature = "sandbox")]
pub use toolchain::Watch as ToolchainWatch;
/// A fake rustup for tests.
#[cfg(all(test, feature = "sandbox", target_os = "linux"))]
pub use toolchain::fake::Rustup as FakeRustup;

/// The toolchains of `[sandbox]`. This build has no sandbox, so it finds
/// none.
#[cfg(not(feature = "sandbox"))]
#[derive(Debug, Default)]
pub struct ToolchainWatch;

#[cfg(not(feature = "sandbox"))]
impl ToolchainWatch {
    /// No toolchain, because this build has no sandbox.
    #[must_use]
    pub const fn start(_config: Option<&SandboxConfig>) -> Self {
        Self
    }

    /// Never, because this build has no sandbox.
    #[must_use]
    #[expect(
        clippy::unused_self,
        reason = "the method matches the watch of a build with the sandbox"
    )]
    pub const fn changed(&self) -> bool {
        false
    }
}

/// The part of a reload that waits for a restart because the host gives
/// a different toolchain from the one at start (issue #268).
pub const NEW_TOOLCHAIN: &str = "sandbox.toolchains";

/// The name of the tool. The engine names it the same way, and a test
/// checks that.
pub const TOOL: &str = "run_code";

/// The name of the tool that starts a background job (ADR
/// `background-jobs`). The approval gate holds it as it holds [`TOOL`].
pub const JOB_TOOL: &str = "start_job";

/// Whether the tool `name` runs code: `run_code`, or `start_job`.
#[must_use]
pub fn is_code(name: &str) -> bool {
    name == TOOL || name == JOB_TOOL
}

/// Why the call of the code tool `name` with `input` cannot run, when it
/// has no `runtime` or no `code`. `None` for a whole call.
///
/// A turn cut at the output cap or at the context window can leave a call
/// with no input. A model then tends to send the same empty call again,
/// and a plain parse error does not stop it. So the text names what the
/// call needs, the likely cause and what to send instead. `tool` gives the
/// runtimes, from its input schema.
///
/// The engine tool runs a call with no `code` as an empty program and
/// reports a success. The policy asks this before the approval gate, so no
/// person gets a card for a call that has nothing to run (issue #463).
#[must_use]
pub fn empty_call(
    name: &str,
    input: &serde_json::Value,
    tool: Option<&dyn autumn_harvest_agent::Tool>,
) -> Option<String> {
    let given = |key: &str| {
        input
            .get(key)
            .and_then(serde_json::Value::as_str)
            .is_some_and(|text| !text.trim().is_empty())
    };
    let missing = match (given("runtime"), given("code")) {
        (true, true) => return None,
        (false, false) => "`runtime` and `code`",
        (false, true) => "`runtime`",
        (true, false) => "`code`",
    };
    let runtimes = tool
        .map(|tool| tool.input_schema()["properties"]["runtime"]["enum"].take())
        .and_then(|names| {
            let names: Vec<&str> = names
                .as_array()?
                .iter()
                .filter_map(serde_json::Value::as_str)
                .collect();
            (!names.is_empty()).then(|| format!(", one of {}", names.join(", ")))
        })
        .unwrap_or_default();
    // A tool that mounts the workspace starts each call clean, so a file of
    // an earlier call is not there. The other tools keep a work folder.
    let parts = if tool.is_some_and(|tool| !tool.uses_workspace()) {
        " Or write a long program in parts: each short call appends one part to a file in \
         the work folder, and a last call runs the file."
    } else {
        ""
    };
    Some(format!(
        "{name} got no {missing}, so nothing ran. Each call needs `runtime`{runtimes}, and \
         `code`, the program to run. A call with no input usually means that a limit cut \
         the turn while it wrote the code. Do not send this call again as it is. Send a \
         shorter program.{parts}"
    ))
}

/// The reason that a `run_code` call waits, for the approver.
pub const ASK_REASON: &str = "the assistant wants to run code";

/// The runtime of the `run_code` tool.
#[cfg(feature = "sandbox")]
pub type Runtime = Arc<SandboxRuntime>;

/// The runtime of the `run_code` tool. This build has no sandbox, so the
/// type has no value.
#[cfg(not(feature = "sandbox"))]
pub type Runtime = std::convert::Infallible;

/// A second handle on `runtime`, if any.
#[cfg(feature = "sandbox")]
#[must_use]
pub fn share(runtime: Option<&Runtime>) -> Option<Runtime> {
    runtime.cloned()
}

/// A second handle on `runtime`. This build has no sandbox, so there is
/// none.
#[cfg(not(feature = "sandbox"))]
#[must_use]
pub const fn share(_runtime: Option<&Runtime>) -> Option<Runtime> {
    None
}

/// Whether each `run_code` call of `config` waits for a person. With
/// `approve = "untrusted"`, a call waits only once the conversation holds
/// untrusted input ([`crate::guard::Untrusted`]).
#[must_use]
pub fn always_asks(config: Option<&SandboxConfig>) -> bool {
    // `auto` asks as `untrusted` does. The reviewer decides after the ask.
    config.is_some_and(|config| config.approve == SandboxApprove::Always)
}

/// Whether each `run_code` call of `config` runs with no wait: `approve =
/// "dangerous"`, or `"local"` with no network (ADR 0064).
#[must_use]
pub fn never_asks(config: Option<&SandboxConfig>) -> bool {
    config.is_some_and(SandboxConfig::runs_unasked)
}

/// The work folder of `config` on the `host` backend: its `work_dir`, or
/// the current folder of `lg`. `None` for another backend, or when the
/// current folder cannot be read.
#[must_use]
pub fn host_dir(config: Option<&SandboxConfig>) -> Option<PathBuf> {
    match &config?.backend {
        SandboxBackend::Host { work_dir } => {
            work_dir.clone().or_else(|| std::env::current_dir().ok())
        }
        SandboxBackend::Seatbelt { work_dir } => Some(work_dir.clone()),
        SandboxBackend::Process | SandboxBackend::Firecracker(_) => None,
    }
}

/// The `run_code` tool on `runtime`, if any. With `host`, the work folder
/// of the `host` backend, it is [`host_code::HostCode`].
#[cfg(feature = "sandbox")]
#[must_use]
pub fn tool(
    runtime: Option<Runtime>,
    host: Option<&Path>,
    seatbelt: bool,
) -> Option<Arc<dyn autumn_harvest_agent::Tool>> {
    let runtime = runtime?;
    #[cfg(all(feature = "host-code", any(target_os = "linux", target_os = "macos")))]
    if let Some(dir) = host {
        let code = if seatbelt {
            host_code::HostCode::seatbelt(runtime, dir)
        } else {
            host_code::HostCode::new(runtime, dir)
        };
        return Some(code.shared());
    }
    #[cfg(not(all(feature = "host-code", any(target_os = "linux", target_os = "macos"))))]
    let _ = (host, seatbelt);
    Some(SandboxTool::new(runtime).shared())
}

/// The `run_code` tool on `runtime`. This build has no sandbox, so there
/// is none.
#[cfg(not(feature = "sandbox"))]
#[must_use]
pub const fn tool(
    runtime: Option<Runtime>,
    _host: Option<&Path>,
    _seatbelt: bool,
) -> Option<std::sync::Arc<dyn autumn_harvest_agent::Tool>> {
    match runtime {
        Some(runtime) => match runtime {},
        None => None,
    }
}

/// Refuses `[sandbox]`, because this build has no sandbox.
///
/// # Errors
///
/// Always.
#[cfg(not(feature = "sandbox"))]
pub fn runtime(
    _config: &SandboxConfig,
    _secrets: &[String],
    _toolchains: &ToolchainWatch,
) -> Result<Runtime> {
    anyhow::bail!(crate::features::missing("[sandbox]", "sandbox"))
}

#[cfg(feature = "sandbox")]
/// Builds the runtime of `config`, with each toolchain of `toolchains`
/// (ADR `sandbox-toolchains`).
///
/// # Errors
///
/// Returns an error when the backend does not start, for example a missing
/// Firecracker binary or image, or when the backend cannot meet the policy.
pub fn runtime(
    config: &SandboxConfig,
    secrets: &[String],
    toolchains: &ToolchainWatch,
) -> Result<Arc<SandboxRuntime>> {
    toolchains.warn_of_other_pins(config);
    let config = &toolchains.apply(config);
    if config.approve == SandboxApprove::Dangerous
        && !matches!(config.backend, SandboxBackend::Seatbelt { .. })
    {
        tracing::warn!(
            "approve = \"dangerous\": each run_code call runs at once, with no wait and no review, even after outside text such as a web page; use it only on a machine or container that is thrown away after the task"
        );
    }
    runtime_on(backend(config, secrets)?, config)
}

#[cfg(feature = "sandbox")]
fn backend(config: &SandboxConfig, secrets: &[String]) -> Result<Arc<dyn Backend>> {
    match &config.backend {
        SandboxBackend::Process => process(&config.files),
        SandboxBackend::Firecracker(fc) => firecracker(fc),
        SandboxBackend::Host { .. } => host_backend(host_dir(Some(config)), secrets),
        SandboxBackend::Seatbelt { work_dir } => {
            seatbelt_backend(work_dir, &config.files, config.network)
        }
    }
}

#[cfg(all(feature = "host-code", target_os = "macos"))]
fn seatbelt_backend(dir: &Path, files: &SandboxFiles, network: bool) -> Result<Arc<dyn Backend>> {
    let SandboxFiles::Private { read_only } = files else {
        anyhow::bail!("the seatbelt backend needs a private file policy");
    };
    Ok(Arc::new(host::HostBackend::seatbelt(
        dir, read_only, network,
    )?))
}

#[cfg(all(feature = "host-code", not(target_os = "macos")))]
fn seatbelt_backend(
    _dir: &Path,
    _files: &SandboxFiles,
    _network: bool,
) -> Result<Arc<dyn Backend>> {
    let instead = if cfg!(target_os = "linux") {
        "To isolate code here, use `backend = \"process\"` with `files = \"private\"`, and remove work_dir. Or remove"
    } else {
        "Remove"
    };
    anyhow::bail!(
        "the seatbelt sandbox backend runs only on macOS, and this lg runs on {}. {instead} [sandbox] from the config to start without run_code. See Running code in README.md",
        std::env::consts::OS
    )
}

#[cfg(all(feature = "sandbox", not(feature = "host-code")))]
fn seatbelt_backend(
    _dir: &Path,
    _files: &SandboxFiles,
    _network: bool,
) -> Result<Arc<dyn Backend>> {
    anyhow::bail!(crate::features::missing(
        "backend = \"seatbelt\"",
        "host-code"
    ))
}

#[cfg(all(feature = "host-code", any(target_os = "linux", target_os = "macos")))]
/// The `host` backend in `dir`, the work folder. The code never gets the
/// variables of `secrets`, which the config names for its secrets.
fn host_backend(dir: Option<PathBuf>, secrets: &[String]) -> Result<Arc<dyn Backend>> {
    let dir =
        dir.context("the host backend needs a work_dir, and lg cannot read its current folder")?;
    if !dir.is_dir() {
        anyhow::bail!(
            "the work_dir {} of the host backend is not a folder",
            dir.display()
        );
    }
    tracing::warn!(
        work_dir = %dir.display(),
        "the host backend runs code as lg itself, with the network and no isolation; the code can read the environment of lg and reach its socket"
    );
    Ok(Arc::new(host::HostBackend::new(dir, secrets)))
}

#[cfg(all(feature = "sandbox", not(feature = "host-code")))]
/// Refuses the `host` backend, because this build has no `host-code`.
fn host_backend(_dir: Option<PathBuf>, _secrets: &[String]) -> Result<Arc<dyn Backend>> {
    anyhow::bail!(crate::features::missing("backend = \"host\"", "host-code"))
}

#[cfg(all(
    feature = "host-code",
    not(any(target_os = "linux", target_os = "macos"))
))]
/// Refuses the `host` backend on an unsupported system.
fn host_backend(_dir: Option<PathBuf>, _secrets: &[String]) -> Result<Arc<dyn Backend>> {
    anyhow::bail!(host_not_supported())
}

#[cfg(all(
    feature = "host-code",
    not(any(target_os = "linux", target_os = "macos"))
))]
/// The error for the host backend on this system.
fn host_not_supported() -> String {
    format!(
        "the host sandbox backend runs only on Linux and macOS, and this lg runs on {}",
        std::env::consts::OS
    )
}

#[cfg(feature = "sandbox")]
/// The runtime of `config` on `backend`. The policy accepts process
/// isolation only for the process backend.
///
/// # Errors
///
/// Returns an error when the backend cannot meet the policy.
pub fn runtime_on(
    backend: Arc<dyn Backend>,
    config: &SandboxConfig,
) -> Result<Arc<SandboxRuntime>> {
    let backend = owner_env::OwnerEnv::wrap(backend, &config.env.vars);
    let policy = policy_of(config);
    let (default_limits, max_limits) = limits_of(&policy, &config.limits);
    runtime_with(backend, policy.with_limits(default_limits, max_limits))
}

#[cfg(feature = "sandbox")]
/// The default and the max limits of `policy` with the owner `limits`. A
/// key that the owner names in one table moves the other table, unless
/// the owner names the key there too.
fn limits_of(
    policy: &SandboxPolicy,
    limits: &littleguy_core::SandboxLimits,
) -> (EngineLimits, EngineLimits) {
    let default = overlay(policy.default_limits, &limits.default);
    let max = at_least(
        overlay(policy.max_limits, &limits.max),
        default,
        &limits.max,
    );
    (at_most(default, max, &limits.default), max)
}

#[cfg(feature = "sandbox")]
/// The policy of `config` with the engine limits: the backend minimum and
/// the network of `config`.
fn policy_of(config: &SandboxConfig) -> SandboxPolicy {
    let policy = match config.backend {
        SandboxBackend::Process | SandboxBackend::Host { .. } | SandboxBackend::Seatbelt { .. } => {
            SandboxPolicy::for_development()
        }
        SandboxBackend::Firecracker(_) => SandboxPolicy::default(),
    };
    let network = if config.network {
        NetworkPolicy::Allow
    } else {
        NetworkPolicy::Deny
    };
    // The code of the host backend runs as `lg`, so it gets the `PATH` of
    // `lg`. A `PATH` too long for exec falls back to the engine one.
    let base = match config.backend {
        SandboxBackend::Host { .. } | SandboxBackend::Seatbelt { .. } => std::env::var("PATH")
            .ok()
            .filter(|path| {
                !path.is_empty()
                    && "PATH=".len() + path.len()
                        < autumn_harvest::sandbox::request::MAX_EXEC_STRING_BYTES / 2
            })
            .unwrap_or_else(|| policy.path_env.clone()),
        SandboxBackend::Process | SandboxBackend::Firecracker(_) => policy.path_env.clone(),
    };
    // The `path` folders of the owner come first (ADR
    // `sandbox-path-and-env`).
    let path_env = config.env.path_env(&base);
    SandboxPolicy {
        network,
        path_env,
        ..policy
    }
}

#[cfg(all(feature = "mutants", any(target_os = "linux", target_os = "macos")))]
/// The runtime of one arm of a mutant run (ADR `a-test-proves-its-kills`):
/// the `host` backend in `dir`, with the toolchains and the environment of
/// `config`, and `timeout` as its wall clock. The code never gets the
/// variables of `secrets`.
///
/// # Errors
///
/// Returns an error when the runtime does not start.
pub fn arm_runtime(
    config: &SandboxConfig,
    secrets: &[String],
    dir: PathBuf,
    timeout: std::time::Duration,
) -> Result<Arc<SandboxRuntime>> {
    // Each arm probes the host toolchains of `config` once, as a runtime
    // of the daemon does at start (issue #268).
    let config = &ToolchainWatch::start(Some(config)).apply(config);
    let backend: Arc<dyn Backend> = Arc::new(host::HostBackend::new(dir, secrets));
    let limits = littleguy_core::RunLimits {
        timeout_secs: Some(timeout.as_secs().max(1)),
        ..littleguy_core::RunLimits::default()
    };
    job_runtime_on(backend, config, &limits, 1)
}

#[cfg(all(
    feature = "mutants",
    not(any(target_os = "linux", target_os = "macos"))
))]
/// Refuses an arm of a mutant run on a system without the `host` backend.
///
/// # Errors
///
/// Always.
pub fn arm_runtime(
    _config: &SandboxConfig,
    _secrets: &[String],
    _dir: PathBuf,
    _timeout: std::time::Duration,
) -> Result<Arc<SandboxRuntime>> {
    anyhow::bail!(host_not_supported())
}

#[cfg(feature = "jobs")]
/// The limits of a job when `[jobs] limits` leaves a key out (ADR
/// `background-jobs`). A cargo build of a real workspace fits them.
pub const JOB_LIMITS: EngineLimits = EngineLimits {
    wall_clock_ms: 60 * 60 * 1000,
    cpu_seconds: 4 * 60 * 60,
    memory_bytes: 4 << 30,
    max_processes: 1024,
    max_file_bytes: 4 << 30,
    max_open_files: 65_536,
    max_output_bytes: 1 << 20,
};

#[cfg(feature = "jobs")]
/// The runtime of the jobs: the backend and the network of `config`, and
/// `limits` over [`JOB_LIMITS`] as both the default and the maximum. So a
/// job gets the full limits when it asks for nothing, and may ask for less.
/// It gets each toolchain of `toolchains`, as `run_code` does. On the host
/// backend, a job runs in the work folder, so a build in a checkout keeps
/// its target folder (ADR `jobs-run-on-the-host`). It never gets the
/// variables of `secrets`.
///
/// # Errors
///
/// Returns an error when the backend does not start, or cannot meet the
/// policy.
pub fn job_runtime(
    config: &SandboxConfig,
    secrets: &[String],
    limits: &littleguy_core::RunLimits,
    running: u32,
    toolchains: &ToolchainWatch,
) -> Result<Arc<SandboxRuntime>> {
    let config = &toolchains.apply(config);
    job_runtime_on(backend(config, secrets)?, config, limits, running)
}

#[cfg(feature = "jobs")]
/// [`job_runtime`] on `backend`.
///
/// # Errors
///
/// Returns an error when the backend cannot meet the policy.
pub fn job_runtime_on(
    backend: Arc<dyn Backend>,
    config: &SandboxConfig,
    limits: &littleguy_core::RunLimits,
    running: u32,
) -> Result<Arc<SandboxRuntime>> {
    let mut limits_of_job = overlay(JOB_LIMITS, limits);
    // A child process cannot raise a hard rlimit of the daemon, and the
    // engine refuses a policy above one. A Firecracker run sets its own.
    if matches!(config.backend, SandboxBackend::Process) {
        limits_of_job = under_host(limits_of_job, limits);
    }
    let limits = limits_of_job;
    let backend = owner_env::OwnerEnv::wrap(backend, &config.env.vars);
    let policy = policy_of(config).with_limits(limits, limits);
    let runtime = SandboxRuntime::new(backend, policy)
        .map_err(|error| anyhow::anyhow!("the job sandbox does not start: {}", error.message()))?
        .with_max_concurrent(usize::try_from(running).unwrap_or(1).max(1));
    Ok(Arc::new(runtime))
}

#[cfg(all(feature = "jobs", target_os = "linux"))]
/// `limits`, held under the hard rlimits of the daemon in each key that
/// `set` leaves out. A key that the owner names stays as it is, so a value
/// above the host fails at start and the engine names the key.
fn under_host(limits: EngineLimits, set: &littleguy_core::RunLimits) -> EngineLimits {
    use autumn_harvest::sandbox::exec::DATA_HEADROOM_BYTES;
    use rustix::process::{Resource, getrlimit};
    // `None` is no hard limit. The engine sets the CPU hard limit one
    // second past the soft one, and the data limit with a headroom.
    let cap = |value: u64, resource: Resource, extra: u64, named: bool| match getrlimit(resource)
        .maximum
    {
        Some(hard) if !named => value.min(hard.saturating_sub(extra).max(1)),
        _ => value,
    };
    let cap32 = |value: u32, resource: Resource, named: bool| {
        u32::try_from(cap(u64::from(value), resource, 0, named)).unwrap_or(value)
    };
    EngineLimits {
        cpu_seconds: cap(limits.cpu_seconds, Resource::Cpu, 1, set.cpu_secs.is_some()),
        memory_bytes: cap(
            limits.memory_bytes,
            Resource::Data,
            DATA_HEADROOM_BYTES,
            set.memory_mib.is_some(),
        ),
        max_file_bytes: cap(
            limits.max_file_bytes,
            Resource::Fsize,
            0,
            set.file_mib.is_some(),
        ),
        max_open_files: cap32(
            limits.max_open_files,
            Resource::Nofile,
            set.open_files.is_some(),
        ),
        max_processes: cap32(
            limits.max_processes,
            Resource::Nproc,
            set.processes.is_some(),
        ),
        ..limits
    }
}

#[cfg(all(feature = "jobs", not(target_os = "linux")))]
/// `limits` as they are: the process backend runs only on Linux.
const fn under_host(limits: EngineLimits, _set: &littleguy_core::RunLimits) -> EngineLimits {
    limits
}

#[cfg(feature = "sandbox")]
/// The engine limits of `base`, with each key of `limits` that is set.
#[must_use]
pub fn overlay(base: EngineLimits, limits: &littleguy_core::RunLimits) -> EngineLimits {
    let kib = |kib: u64| kib.saturating_mul(1 << 10);
    let mib = |mib: u64| mib.saturating_mul(1 << 20);
    EngineLimits {
        wall_clock_ms: limits
            .timeout_secs
            .map_or(base.wall_clock_ms, |secs| secs.saturating_mul(1000)),
        cpu_seconds: limits.cpu_secs.unwrap_or(base.cpu_seconds),
        memory_bytes: limits.memory_mib.map_or(base.memory_bytes, mib),
        max_processes: limits.processes.unwrap_or(base.max_processes),
        max_file_bytes: limits.file_mib.map_or(base.max_file_bytes, mib),
        max_open_files: limits.open_files.unwrap_or(base.max_open_files),
        max_output_bytes: limits.output_kib.map_or(base.max_output_bytes, kib),
    }
}

#[cfg(feature = "sandbox")]
/// `default`, lowered to `max` in each key that `set` leaves out. An owner
/// who lowers a max and names no default means the max to hold. A key
/// that `set` names stays as it is, and the config check already refuses
/// a default above its max.
#[must_use]
pub fn at_most(
    default: EngineLimits,
    max: EngineLimits,
    set: &littleguy_core::RunLimits,
) -> EngineLimits {
    let pick = |default: u64, max: u64, named: bool| if named { default } else { default.min(max) };
    let pick32 =
        |default: u32, max: u32, named: bool| if named { default } else { default.min(max) };
    EngineLimits {
        wall_clock_ms: pick(
            default.wall_clock_ms,
            max.wall_clock_ms,
            set.timeout_secs.is_some(),
        ),
        cpu_seconds: pick(default.cpu_seconds, max.cpu_seconds, set.cpu_secs.is_some()),
        memory_bytes: pick(
            default.memory_bytes,
            max.memory_bytes,
            set.memory_mib.is_some(),
        ),
        max_processes: pick32(
            default.max_processes,
            max.max_processes,
            set.processes.is_some(),
        ),
        max_file_bytes: pick(
            default.max_file_bytes,
            max.max_file_bytes,
            set.file_mib.is_some(),
        ),
        max_open_files: pick32(
            default.max_open_files,
            max.max_open_files,
            set.open_files.is_some(),
        ),
        max_output_bytes: pick(
            default.max_output_bytes,
            max.max_output_bytes,
            set.output_kib.is_some(),
        ),
    }
}

#[cfg(feature = "sandbox")]
/// `max`, raised to `default` in each key that `set` leaves out. An owner
/// who raises a default and names no maximum means the default to hold.
/// A key that `set` names stays as it is, and the config check already
/// refuses a default above it.
#[must_use]
pub fn at_least(
    max: EngineLimits,
    default: EngineLimits,
    set: &littleguy_core::RunLimits,
) -> EngineLimits {
    let pick = |max: u64, default: u64, named: bool| if named { max } else { max.max(default) };
    let pick32 = |max: u32, default: u32, named: bool| if named { max } else { max.max(default) };
    EngineLimits {
        wall_clock_ms: pick(
            max.wall_clock_ms,
            default.wall_clock_ms,
            set.timeout_secs.is_some(),
        ),
        cpu_seconds: pick(max.cpu_seconds, default.cpu_seconds, set.cpu_secs.is_some()),
        memory_bytes: pick(
            max.memory_bytes,
            default.memory_bytes,
            set.memory_mib.is_some(),
        ),
        max_processes: pick32(
            max.max_processes,
            default.max_processes,
            set.processes.is_some(),
        ),
        max_file_bytes: pick(
            max.max_file_bytes,
            default.max_file_bytes,
            set.file_mib.is_some(),
        ),
        max_open_files: pick32(
            max.max_open_files,
            default.max_open_files,
            set.open_files.is_some(),
        ),
        max_output_bytes: pick(
            max.max_output_bytes,
            default.max_output_bytes,
            set.output_kib.is_some(),
        ),
    }
}

#[cfg(feature = "sandbox")]
/// The runtime of `policy` on `backend`.
fn runtime_with(backend: Arc<dyn Backend>, policy: SandboxPolicy) -> Result<Arc<SandboxRuntime>> {
    let runtime = SandboxRuntime::new(backend, policy)
        .map_err(|error| anyhow::anyhow!("the sandbox does not start: {}", error.message()))?;
    Ok(Arc::new(runtime))
}

#[cfg(all(feature = "sandbox", target_os = "linux"))]
/// A backend that runs code as a host process. With `files = "private"`,
/// each call gets a new root that holds only the system folders and the
/// `read_only` folders (ADR 0064).
#[expect(
    clippy::unnecessary_wraps,
    reason = "off Linux the same function refuses, so both share one signature"
)]
fn process(files: &SandboxFiles) -> Result<Arc<dyn Backend>> {
    use autumn_harvest::sandbox::exec::ExecOptions;
    use autumn_harvest::sandbox::fs_isolation::{FsIsolation, PIVOT_READ_ONLY};
    let fs = match files {
        SandboxFiles::Shared => {
            tracing::warn!(
                "the sandbox runs code as a host process that sees the files of the daemon; this is for development only"
            );
            FsIsolation::Shared
        }
        SandboxFiles::Private { read_only } => FsIsolation::Pivot {
            read_only: PIVOT_READ_ONLY
                .iter()
                .map(std::path::PathBuf::from)
                .chain(read_only.iter().cloned())
                .collect(),
            read_write: Vec::new(),
        },
    };
    Ok(Arc::new(
        autumn_harvest::sandbox::process::ProcessBackend::new(ExecOptions {
            fs,
            ..ExecOptions::default()
        }),
    ))
}

#[cfg(all(feature = "sandbox", not(target_os = "linux")))]
/// Refuses the process backend, because the engine builds it only on Linux.
fn process(_files: &SandboxFiles) -> Result<Arc<dyn Backend>> {
    anyhow::bail!(only_on_linux("process"))
}

#[cfg(all(feature = "sandbox", not(target_os = "linux")))]
/// Refuses the Firecracker backend, because the engine builds it only on
/// Linux.
fn firecracker(_config: &FirecrackerConfig) -> Result<Arc<dyn Backend>> {
    anyhow::bail!(only_on_linux("firecracker"))
}

#[cfg(all(feature = "sandbox", not(target_os = "linux")))]
/// The error for a `backend` that this system does not have.
fn only_on_linux(backend: &str) -> String {
    format!(
        "lg cannot run code on {} yet: the {backend} sandbox backend runs only on Linux. Remove [sandbox] from the config to start without run_code",
        std::env::consts::OS
    )
}

#[cfg(all(feature = "sandbox", target_os = "linux"))]
/// A Firecracker backend behind the jailer.
fn firecracker(config: &FirecrackerConfig) -> Result<Arc<dyn Backend>> {
    use autumn_harvest::sandbox::firecracker::{
        BackendSettings, BootMethod, Confinement, FirecrackerBackend, FirecrackerLauncher,
        GuestImage, JailerConfig, LauncherConfig, MachineSpec,
    };
    let mut jailer = JailerConfig::new(&config.jailer, config.uid, config.gid);
    jailer.netns.clone_from(&config.netns);
    let launcher = FirecrackerLauncher::new(LauncherConfig {
        firecracker_bin: config.firecracker.clone(),
        image: GuestImage::new(&config.kernel, &config.rootfs),
        machine: MachineSpec::default(),
        boot: BootMethod::ConfigFile,
        confinement: Confinement::Jailer(jailer),
        guest_port: autumn_harvest::sandbox::firecracker::config::GUEST_AGENT_PORT,
        api_timeout: autumn_harvest::sandbox::firecracker::api::DEFAULT_API_TIMEOUT,
    })
    .map_err(|error| anyhow::anyhow!("firecracker does not start: {}", error.message()))?;
    let backend = FirecrackerBackend::new(Arc::new(launcher), BackendSettings::default())
        .map_err(|error| anyhow::anyhow!("firecracker does not start: {}", error.message()))
        .context("building the sandbox backend")?;
    Ok(Arc::new(backend))
}

#[cfg(all(test, feature = "sandbox"))]
mod tests {
    use autumn_harvest::sandbox::policy::{DEFAULT_LIMITS, MAX_LIMITS};
    use littleguy_core::RunLimits;
    use littleguy_core::config::{
        MAX_LIMIT_CPU_SECS, MAX_LIMIT_MIB, MAX_LIMIT_OPEN_FILES, MAX_LIMIT_OUTPUT_KIB,
        MAX_LIMIT_TIMEOUT_SECS, MIN_LIMIT_OPEN_FILES,
    };

    use super::*;

    #[test]
    fn no_owner_limit_keeps_the_engine_limits() {
        assert_eq!(
            overlay(DEFAULT_LIMITS, &RunLimits::default()),
            DEFAULT_LIMITS
        );
    }

    #[test]
    fn an_owner_limit_replaces_its_key_in_engine_units() {
        let limits = RunLimits {
            timeout_secs: Some(90),
            cpu_secs: Some(600),
            memory_mib: Some(1024),
            file_mib: Some(2048),
            processes: Some(512),
            open_files: Some(4096),
            output_kib: Some(64),
        };
        let out = overlay(DEFAULT_LIMITS, &limits);
        assert_eq!(out.wall_clock_ms, 90_000);
        assert_eq!(out.cpu_seconds, 600);
        assert_eq!(out.memory_bytes, 1 << 30);
        assert_eq!(out.max_file_bytes, 2 << 30);
        assert_eq!(out.max_processes, 512);
        assert_eq!(out.max_open_files, 4096);
        assert_eq!(out.max_output_bytes, 64 << 10);
    }

    #[test]
    fn a_raised_default_raises_a_max_that_the_owner_left_out() {
        let set = RunLimits {
            timeout_secs: Some(900),
            ..RunLimits::default()
        };
        let default = overlay(DEFAULT_LIMITS, &set);
        let max = at_least(
            overlay(MAX_LIMITS, &RunLimits::default()),
            default,
            &RunLimits::default(),
        );
        assert_eq!(max.wall_clock_ms, 900_000);
        assert_eq!(max.cpu_seconds, MAX_LIMITS.cpu_seconds);
        let named = RunLimits {
            timeout_secs: Some(120),
            ..RunLimits::default()
        };
        let kept = at_least(overlay(MAX_LIMITS, &named), default, &named);
        assert_eq!(kept.wall_clock_ms, 120_000, "a named max stays");
    }

    fn config(limits: littleguy_core::SandboxLimits) -> SandboxConfig {
        SandboxConfig {
            backend: SandboxBackend::Process,
            network: false,
            approve: littleguy_core::SandboxApprove::Always,
            files: SandboxFiles::Shared,
            limits,
            env: littleguy_core::RunEnv::default(),
        }
    }

    /// The README block for a Mac, pasted on another system.
    #[cfg(all(feature = "host-code", not(target_os = "macos")))]
    #[test]
    fn seatbelt_off_the_mac_names_what_to_write_instead() {
        let mut settings = config(littleguy_core::SandboxLimits::default());
        settings.backend = SandboxBackend::Seatbelt {
            work_dir: PathBuf::from("/tmp"),
        };
        settings.files = SandboxFiles::Private {
            read_only: Vec::new(),
        };
        let error = runtime(&settings, &[], &ToolchainWatch::default())
            .err()
            .unwrap()
            .to_string();
        for part in [
            "runs only on macOS",
            std::env::consts::OS,
            "[sandbox]",
            "README.md",
        ] {
            assert!(error.contains(part), "{part}: {error}");
        }
        #[cfg(target_os = "linux")]
        for part in [
            "use `backend = \"process\"`",
            "`files = \"private\"`",
            "work_dir",
        ] {
            assert!(error.contains(part), "{part}: {error}");
        }
    }

    #[test]
    fn the_config_bounds_are_the_engine_bounds() {
        use autumn_harvest::sandbox::MAX_TIMEOUT;
        use autumn_harvest::sandbox::policy::{
            MAX_CPU_SECONDS, MAX_LIMIT_BYTES, MAX_OPEN_FILES, MIN_OPEN_FILES,
        };
        assert_eq!(MAX_LIMIT_CPU_SECS, MAX_CPU_SECONDS);
        assert_eq!(MAX_LIMIT_MIB << 20, MAX_LIMIT_BYTES);
        assert_eq!(MAX_LIMIT_OPEN_FILES, MAX_OPEN_FILES);
        assert_eq!(MIN_LIMIT_OPEN_FILES, MIN_OPEN_FILES);
        assert_eq!(
            std::time::Duration::from_secs(MAX_LIMIT_TIMEOUT_SECS),
            MAX_TIMEOUT
        );
    }

    /// Each key with a config bound: the least and the most value that the
    /// config check accepts.
    fn bounds() -> [(&'static str, u64, u64); 6] {
        [
            ("timeout_secs", 1, MAX_LIMIT_TIMEOUT_SECS),
            ("cpu_secs", 1, MAX_LIMIT_CPU_SECS),
            ("memory_mib", 1, MAX_LIMIT_MIB),
            ("file_mib", 1, MAX_LIMIT_MIB),
            (
                "open_files",
                u64::from(MIN_LIMIT_OPEN_FILES),
                u64::from(MAX_LIMIT_OPEN_FILES),
            ),
            ("output_kib", 1, MAX_LIMIT_OUTPUT_KIB),
        ]
    }

    /// Limits with only `key` set to `value`.
    fn one(key: &str, value: u64) -> RunLimits {
        let mut limits = RunLimits::default();
        match key {
            "timeout_secs" => limits.timeout_secs = Some(value),
            "cpu_secs" => limits.cpu_secs = Some(value),
            "memory_mib" => limits.memory_mib = Some(value),
            "file_mib" => limits.file_mib = Some(value),
            // A value past `u32` stays past the bound.
            "open_files" => limits.open_files = Some(u32::try_from(value).unwrap_or(u32::MAX)),
            "output_kib" => limits.output_kib = Some(value),
            _ => panic!("no key {key}"),
        }
        limits
    }

    /// The policy that `runtime_on` builds for `limits` on the process
    /// backend.
    fn policy_with(limits: littleguy_core::SandboxLimits) -> SandboxPolicy {
        let policy = policy_of(&config(limits));
        let (default, max) = limits_of(&policy, &limits);
        policy.with_limits(default, max)
    }

    /// The owner limits with `key` set to `value` in `default`, then in
    /// `max`.
    fn in_each_table(key: &str, value: u64) -> [littleguy_core::SandboxLimits; 2] {
        [
            littleguy_core::SandboxLimits {
                default: one(key, value),
                ..littleguy_core::SandboxLimits::default()
            },
            littleguy_core::SandboxLimits {
                max: one(key, value),
                ..littleguy_core::SandboxLimits::default()
            },
        ]
    }

    #[test]
    fn the_engine_takes_each_limit_at_its_config_bounds() {
        for (key, min, max) in bounds() {
            for value in [min, max] {
                for limits in in_each_table(key, value) {
                    let policy = policy_with(limits);
                    assert!(
                        policy.validate().is_ok(),
                        "{key} = {value}: {:?}",
                        policy.validate()
                    );
                }
            }
        }
    }

    #[test]
    fn the_engine_refuses_each_limit_past_its_config_bounds() {
        for (key, min, max) in bounds() {
            for value in [min - 1, max + 1] {
                for limits in in_each_table(key, value) {
                    assert!(policy_with(limits).validate().is_err(), "{key} = {value}");
                }
            }
        }
    }

    #[test]
    fn a_lowered_max_lowers_a_default_that_the_owner_left_out() {
        let limits = littleguy_core::SandboxLimits {
            max: one("timeout_secs", 10),
            ..littleguy_core::SandboxLimits::default()
        };
        let policy = policy_with(limits);
        assert_eq!(policy.default_limits.wall_clock_ms, 10_000);
        assert_eq!(
            policy.default_limits.cpu_seconds,
            DEFAULT_LIMITS.cpu_seconds
        );
        let named = littleguy_core::SandboxLimits {
            default: one("timeout_secs", 5),
            ..limits
        };
        assert_eq!(
            policy_with(named).default_limits.wall_clock_ms,
            5_000,
            "a named default stays"
        );
    }

    #[test]
    fn the_config_check_refuses_each_env_name_that_the_engine_refuses() {
        use autumn_harvest::sandbox::request::{EXECUTOR_ENV, validate_env_name};
        assert_eq!(littleguy_core::config::EXECUTOR_ENV, EXECUTOR_ENV);
        for name in [
            "",
            "A",
            "_a1",
            "CARGO_HOME",
            "RUSTC_WRAPPER",
            "HOME",
            "PATH",
            "PWD",
            "TMPDIR",
            "LANG",
            "HARVEST_X",
            "LD_LIBRARY_PATH",
            "LD_",
            "DYLD_X",
            "1A",
            "A-B",
            "A.B",
            "é",
            &"A".repeat(128),
            &"A".repeat(129),
        ] {
            assert_eq!(
                littleguy_core::env_name_refusal(name).is_some(),
                validate_env_name(name).is_err(),
                "{name:?}"
            );
        }
    }

    // The process backend runs only on Linux.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_owner_path_comes_before_the_engine_path() {
        let mut settings = config(littleguy_core::SandboxLimits::default());
        settings.env.path = vec!["/opt/rust/bin".into()];
        let engine = SandboxPolicy::for_development().path_env;
        let path = runtime(&settings, &[], &crate::sandbox::ToolchainWatch::default())
            .unwrap()
            .policy()
            .path_env
            .clone();
        assert_eq!(path, format!("/opt/rust/bin:{engine}"));
        #[cfg(feature = "jobs")]
        {
            let job = job_runtime(
                &settings,
                &[],
                &RunLimits::default(),
                1,
                &crate::sandbox::ToolchainWatch::default(),
            )
            .unwrap();
            assert_eq!(job.policy().path_env, path);
        }
    }

    // The process backend runs only on Linux.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_runtime_takes_the_owner_limits() {
        let limits = littleguy_core::SandboxLimits {
            default: RunLimits {
                cpu_secs: Some(120),
                file_mib: Some(512),
                ..RunLimits::default()
            },
            max: RunLimits {
                timeout_secs: Some(1800),
                ..RunLimits::default()
            },
        };
        let runtime = runtime(
            &config(limits),
            &[],
            &crate::sandbox::ToolchainWatch::default(),
        )
        .unwrap();
        let policy = runtime.policy();
        assert_eq!(policy.default_limits.cpu_seconds, 120);
        assert_eq!(policy.default_limits.max_file_bytes, 512 << 20);
        assert_eq!(policy.max_limits.wall_clock_ms, 1_800_000);
        assert_eq!(policy.max_limits.max_file_bytes, 512 << 20);
    }

    // The process backend runs only on Linux.
    #[cfg(target_os = "linux")]
    #[cfg(feature = "jobs")]
    #[test]
    fn the_job_runtime_gives_the_job_limits_to_a_call_that_asks_none() {
        let runtime = job_runtime(
            &config(littleguy_core::SandboxLimits::default()),
            &[],
            &RunLimits::default(),
            2,
            &crate::sandbox::ToolchainWatch::default(),
        )
        .unwrap();
        let policy = runtime.policy();
        let bounded = under_host(JOB_LIMITS, &RunLimits::default());
        assert_eq!(policy.default_limits, bounded);
        assert_eq!(policy.max_limits, bounded);
        assert_eq!(bounded.wall_clock_ms, JOB_LIMITS.wall_clock_ms);
        let raised = RunLimits {
            timeout_secs: Some(7200),
            ..RunLimits::default()
        };
        let runtime = job_runtime(
            &config(littleguy_core::SandboxLimits::default()),
            &[],
            &raised,
            2,
            &crate::sandbox::ToolchainWatch::default(),
        )
        .unwrap();
        assert_eq!(runtime.policy().default_limits.wall_clock_ms, 7_200_000);
    }

    #[cfg(all(feature = "jobs", target_os = "linux"))]
    #[tokio::test]
    async fn a_job_gets_room_for_a_build() {
        use autumn_harvest::sandbox::SandboxRequest;
        use tokio_util::sync::CancellationToken;
        // The agent measured 64 MiB a file and 30 s of CPU. A job gets the
        // job limits, under the hard limits of this host. In `sh`,
        // `ulimit -f` counts blocks of 512 bytes.
        let runtime = job_runtime(
            &config(littleguy_core::SandboxLimits::default()),
            &[],
            &RunLimits::default(),
            1,
            &crate::sandbox::ToolchainWatch::default(),
        )
        .unwrap();
        let out = runtime
            .run(
                &SandboxRequest::new("sh", "ulimit -f; ulimit -t"),
                &CancellationToken::new(),
            )
            .await
            .unwrap();
        let lines: Vec<&str> = out.stdout.lines().collect();
        let limits = under_host(JOB_LIMITS, &RunLimits::default());
        assert_eq!(
            lines,
            [
                (limits.max_file_bytes >> 9).to_string(),
                limits.cpu_seconds.to_string()
            ],
            "{out:?}"
        );
        assert!(limits.max_file_bytes > 64 << 20, "{limits:?}");
        assert!(limits.cpu_seconds > 30, "{limits:?}");
    }

    #[cfg(all(feature = "jobs", target_os = "linux"))]
    #[tokio::test]
    async fn a_job_gets_the_owner_env() {
        use autumn_harvest::sandbox::SandboxRequest;
        use tokio_util::sync::CancellationToken;
        let mut settings = config(littleguy_core::SandboxLimits::default());
        settings
            .env
            .vars
            .insert(String::from("CARGO_HOME"), String::from("/opt/cargo"));
        let runtime = job_runtime(
            &settings,
            &[],
            &RunLimits::default(),
            1,
            &crate::sandbox::ToolchainWatch::default(),
        )
        .unwrap();
        let out = runtime
            .run(
                &SandboxRequest::new("sh", "echo \"$CARGO_HOME\""),
                &CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(out.stdout.trim(), "/opt/cargo", "{out:?}");
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn run_code_gets_the_owner_limits() {
        use autumn_harvest::sandbox::SandboxRequest;
        use tokio_util::sync::CancellationToken;
        let limits = littleguy_core::SandboxLimits {
            default: RunLimits {
                cpu_secs: Some(600),
                file_mib: Some(1024),
                ..RunLimits::default()
            },
            max: RunLimits::default(),
        };
        let runtime = runtime(
            &config(limits),
            &[],
            &crate::sandbox::ToolchainWatch::default(),
        )
        .unwrap();
        let out = runtime
            .run(
                &SandboxRequest::new("sh", "ulimit -f; ulimit -t"),
                &CancellationToken::new(),
            )
            .await
            .unwrap();
        let lines: Vec<&str> = out.stdout.lines().collect();
        // In `sh`, `ulimit -f` counts blocks of 512 bytes: 1 GiB.
        assert_eq!(lines, ["2097152", "600"], "{out:?}");
    }

    #[cfg(test)]
    #[cfg(target_os = "linux")]
    mod files {
        use std::os::unix::fs::PermissionsExt as _;

        use autumn_harvest::sandbox::{RunStatus, SandboxError, SandboxRequest};
        use littleguy_core::{SandboxApprove, SandboxBackend, SandboxConfig, SandboxFiles};
        use tokio_util::sync::CancellationToken;

        /// A folder of the daemon that holds a file anyone may read, as a
        /// database of the daemon would, and the path of that file.
        fn daemon_file() -> (tempfile::TempDir, String) {
            let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
            let file = dir.path().join("memory.db");
            std::fs::write(&file, "the memory of the owner").unwrap();
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
            let path = file.display().to_string();
            (dir, path)
        }

        /// Whether a run may not skip when the host refuses a private file
        /// system. CI sets it, so the isolation is checked there.
        fn must_isolate() -> bool {
            std::env::var_os("LG_REQUIRE_PRIVATE_FILES").is_some()
        }

        /// The output of `cat path; ls /`, or `None` when the host refuses
        /// the private file system. A refused run fails closed: no code runs.
        async fn cat(files: SandboxFiles, path: &str) -> Option<(RunStatus, String)> {
            let runtime = super::super::runtime(
                &SandboxConfig {
                    backend: SandboxBackend::Process,
                    network: false,
                    approve: SandboxApprove::Always,
                    files,
                    limits: littleguy_core::SandboxLimits::default(),
                    env: littleguy_core::RunEnv::default(),
                },
                &[],
                &crate::sandbox::ToolchainWatch::default(),
            )
            .unwrap();
            let out = runtime
                .run(
                    &SandboxRequest::new("sh", format!("cat '{path}'; ls /")),
                    &CancellationToken::new(),
                )
                .await;
            match out {
                Ok(out) => Some((out.status, out.stdout)),
                Err(SandboxError::Unavailable(reason)) if !must_isolate() => {
                    eprintln!("skipped: {reason}");
                    None
                }
                Err(error) => panic!("{error:?}"),
            }
        }

        #[tokio::test]
        async fn shared_files_show_the_daemon_to_the_code() {
            let (_dir, path) = daemon_file();
            let (_, stdout) = cat(SandboxFiles::Shared, &path).await.unwrap();
            assert!(stdout.contains("the memory of the owner"), "{stdout}");
        }

        #[tokio::test]
        async fn private_files_hide_the_daemon_from_the_code() {
            let (_dir, path) = daemon_file();
            let Some((status, stdout)) = cat(
                SandboxFiles::Private {
                    read_only: Vec::new(),
                },
                &path,
            )
            .await
            else {
                return;
            };
            assert!(!stdout.contains("the memory of the owner"), "{stdout}");
            assert!(stdout.contains("usr"), "{stdout}");
            assert!(!stdout.contains("home"), "{stdout}");
            assert_eq!(status, RunStatus::Exited { code: 0 }, "{stdout}");
        }

        #[tokio::test]
        async fn a_tool_in_a_read_only_folder_runs_by_the_owner_path_and_env() {
            let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
            let bin = dir.path().join("bin");
            std::fs::create_dir(&bin).unwrap();
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
            let tool = bin.join("greet");
            crate::sandbox::toolchain::fake::script(
                &tool,
                "#!/bin/sh\necho \"$GREETING from greet\"\n",
            );
            let settings = SandboxConfig {
                backend: SandboxBackend::Process,
                network: false,
                approve: SandboxApprove::Always,
                files: SandboxFiles::Private {
                    read_only: vec![dir.path().to_path_buf()],
                },
                limits: littleguy_core::SandboxLimits::default(),
                env: littleguy_core::RunEnv {
                    path: vec![bin.clone()],
                    vars: [(String::from("GREETING"), String::from("hello"))].into(),
                    toolchains: Vec::new(),
                },
            };
            let runtime =
                super::super::runtime(&settings, &[], &crate::sandbox::ToolchainWatch::default())
                    .unwrap();
            let out = runtime
                .run(
                    &SandboxRequest::new("sh", "greet; echo \"$PATH\""),
                    &CancellationToken::new(),
                )
                .await;
            let out = match out {
                Ok(out) => out,
                Err(SandboxError::Unavailable(reason)) if !must_isolate() => {
                    eprintln!("skipped: {reason}");
                    return;
                }
                Err(error) => panic!("{error:?}"),
            };
            let lines: Vec<&str> = out.stdout.lines().collect();
            assert_eq!(lines.first(), Some(&"hello from greet"), "{out:?}");
            let first = lines.get(1).and_then(|path| path.split(':').next());
            assert_eq!(first, bin.to_str(), "{out:?}");
        }

        /// A crate with no dependencies, written by the code itself.
        const HELLO_CRATE: &str = r#"mkdir -p hi/src && cd hi
printf '[package]\nname = "hi"\nversion = "0.1.0"\nedition = "2021"\n' > Cargo.toml
printf 'fn main() { println!("built in the sandbox"); }\n' > src/main.rs
cargo build --offline -q 2>&1 && ./target/debug/hi"#;

        #[tokio::test]
        async fn the_rust_toolchain_of_the_host_builds_a_crate_in_a_private_root() {
            if super::super::toolchain::rust(&super::super::toolchain::Host::of_daemon()).is_err() {
                eprintln!("skipped: no Rust toolchain on this host");
                return;
            }
            let settings = SandboxConfig {
                backend: SandboxBackend::Process,
                network: false,
                approve: SandboxApprove::Local,
                files: SandboxFiles::Private {
                    read_only: Vec::new(),
                },
                limits: littleguy_core::SandboxLimits {
                    default: littleguy_core::RunLimits {
                        timeout_secs: Some(120),
                        cpu_secs: Some(120),
                        memory_mib: Some(2048),
                        file_mib: Some(1024),
                        processes: Some(256),
                        ..littleguy_core::RunLimits::default()
                    },
                    ..littleguy_core::SandboxLimits::default()
                },
                env: littleguy_core::RunEnv {
                    toolchains: vec![littleguy_core::Toolchain::Rust],
                    ..littleguy_core::RunEnv::default()
                },
            };
            let runtime = super::super::runtime(
                &settings,
                &[],
                &super::super::ToolchainWatch::start(Some(&settings)),
            )
            .unwrap();
            let out = runtime
                .run(
                    &SandboxRequest::new("sh", HELLO_CRATE),
                    &CancellationToken::new(),
                )
                .await;
            let out = match out {
                Ok(out) => out,
                Err(SandboxError::Unavailable(reason)) if !must_isolate() => {
                    eprintln!("skipped: {reason}");
                    return;
                }
                Err(error) => panic!("{error:?}"),
            };
            assert_eq!(out.stdout.trim(), "built in the sandbox", "{out:?}");
            assert_eq!(out.status, RunStatus::Exited { code: 0 }, "{out:?}");
        }

        #[tokio::test]
        async fn a_read_only_folder_reaches_the_code() {
            let (dir, path) = daemon_file();
            let Some((_, stdout)) = cat(
                SandboxFiles::Private {
                    read_only: vec![dir.path().to_path_buf()],
                },
                &path,
            )
            .await
            else {
                return;
            };
            assert!(stdout.contains("the memory of the owner"), "{stdout}");
        }
    }

    #[test]
    fn the_tool_name_is_the_engine_name() {
        assert_eq!(
            super::TOOL,
            autumn_harvest_agent::sandbox::DEFAULT_TOOL_NAME
        );
    }
}
