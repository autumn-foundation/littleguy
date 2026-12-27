//! The `host` backend of `run_code`: a plain process of `lg` (ADR
//! `code-runs-unasked-on-a-throwaway-box`).
//!
//! The engine process backend always builds a user namespace for a
//! non-root `lg`, and it drops a root `lg` to `nobody`. A task container
//! forbids the first, and its root-owned work folder needs root. The
//! engine also has no work folder for a run. So littleguy runs the plan
//! itself here.
//!
//! The code runs as the user of `lg`, in the work folder, with the
//! network and the environment of `lg` without its secrets. The files of
//! the work folder stay between calls. The code file and the other files
//! of the call go to a private scratch folder, which each call removes.
//! The outputs come from the work folder.
//!
//! The code runs at the lowest CPU priority, so a build does not slow the
//! daemon beside it.
//!
//! The only limit is the wall clock. The workspace forbids unsafe code, so
//! no `setrlimit` runs in the child. A call ends when its main process
//! exits, its wall clock runs out, or it is cancelled. Then the whole
//! process group dies, so no child outlives the call.
//!
//! Each call that runs is on a list of this process. `lg run` stops them
//! all with [`close`] when its `--timeout` or a signal cuts the task: it
//! ends the process at once, so no drop would kill them.
//!
//! The backend does not isolate code from the files or socket of `lg`.
//! On Linux the code can read the environment of `lg` through `/proc`.

use std::ffi::{OsStr, OsString};
use std::io::Read as _;
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
use std::os::unix::process::ExitStatusExt as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use autumn_harvest::sandbox::capture::{CapturedText, StreamCapture};
use autumn_harvest::sandbox::outcome::{
    MAX_SKIP_REASON_BYTES, MISSING_OUTPUT_REASON, NOT_A_DIRECTORY_REASON, OutputFile, SkippedOutput,
};
use autumn_harvest::sandbox::runtime::BoxFuture;
use autumn_harvest::sandbox::{
    ExecPlan, IsolationLevel, NetworkPolicy, RunStatus, SandboxBackend as Backend, SandboxError,
    SandboxJob, SandboxLimits, SandboxOutcome,
};
use rustix::process::{Pid, Signal, WaitId, WaitIdOptions};
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWriteExt as _};
use tokio_util::sync::CancellationToken;

mod seatbelt;
#[cfg(test)]
mod tests;

/// The house keys and model keys that `lg` reads by name. The code never
/// gets them, even when the environment of `lg` holds them.
pub const SECRET_NAMES: [&str; 14] = [
    "ANTHROPIC_API_KEY",
    "OPENAI_API_KEY",
    "OPENROUTER_API_KEY",
    "LG_CHATGPT_PLAN_TOKEN",
    "LG_BRAVE_API_KEY",
    "LG_SAN_MATEO_KEY",
    "LG_SAN_MATEO_KEY_ID",
    "LG_SAN_MATEO_KEY_RETIRED",
    "LG_HOOK_TOKEN",
    "DISCORD_BOT_TOKEN",
    "SLACK_BOT_TOKEN",
    "SLACK_APP_TOKEN",
    "SLACK_SIGNING_SECRET",
    "ZERG_MCP_TOKEN",
];

/// The ends of a variable name that can hold a secret. They catch a secret
/// of the environment that no config names, such as a token that a tool
/// of the box reads. The names of the config go too: see [`child_env`].
/// `_HEADERS` holds the headers of a request, and those carry keys: the
/// exporters of `[telemetry]` add `OTEL_EXPORTER_OTLP_HEADERS` and each
/// `OTEL_EXPORTER_OTLP_<SIGNAL>_HEADERS` to each export, and a collector
/// such as Honeycomb takes its API key there.
pub const SECRET_SUFFIXES: [&str; 11] = [
    "_KEY",
    "_APIKEY",
    "_TOKEN",
    "_PAT",
    "_SECRET",
    "_PASSWORD",
    "_PASSWD",
    "_CREDENTIALS",
    "_AUTH",
    "_DSN",
    "_HEADERS",
];

/// How long the capture of a stream waits for its end after the process
/// group died. A process that left the group can hold the pipe open.
const DRAIN_GRACE: Duration = Duration::from_secs(2);

/// How often the backend looks for the exit of the main process.
const EXIT_POLL: Duration = Duration::from_millis(5);

/// The bytes of one read of a stream.
const CHUNK_BYTES: usize = 8192;

/// A count of the scratch folders of this process, so two folders never
/// share a name.
static SCRATCH_COUNT: AtomicU64 = AtomicU64::new(0);

/// The calls of this process that run now.
static LIVE: Live = Live::new();

/// Stops each call of the host backend that runs now in this process, and
/// refuses each call after it. Each process group of a call dies, and each
/// scratch folder goes. `lg run` calls it when it cuts a task and ends
/// the process at once, where no drop runs. `lg serve` calls it when its
/// daemon stops, so no job outlives the daemon.
pub fn close() {
    LIVE.close();
}

/// The process groups and the scratch folders of the calls that run now,
/// and whether new calls may start.
#[derive(Debug)]
struct Live {
    /// The state behind its lock.
    inner: Mutex<LiveCalls>,
}

/// What [`Live`] holds.
#[derive(Debug)]
struct LiveCalls {
    /// No new call starts.
    closed: bool,
    /// The process group of each call that runs.
    groups: Vec<Pid>,
    /// The scratch folder of each call that runs.
    scratch: Vec<PathBuf>,
}

impl Live {
    /// An open list with no call on it.
    const fn new() -> Self {
        Self {
            inner: Mutex::new(LiveCalls {
                closed: false,
                groups: Vec::new(),
                scratch: Vec::new(),
            }),
        }
    }

    /// The list. A call that panicked with the lock held leaves a list
    /// that is still right, so a poisoned lock is taken as it is.
    fn lock(&self) -> MutexGuard<'_, LiveCalls> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Kills each group and removes each scratch folder on the list, and
    /// closes the list.
    fn close(&self) {
        let mut calls = self.lock();
        calls.closed = true;
        for group in calls.groups.drain(..) {
            // A group that is gone is fine.
            let _ = rustix::process::kill_process_group(group, Signal::KILL);
        }
        for dir in calls.scratch.drain(..) {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    /// Puts the group `group` on the list. On a closed list, it kills the
    /// group at once.
    fn track(&self, group: Pid) {
        let mut calls = self.lock();
        if calls.closed {
            let _ = rustix::process::kill_process_group(group, Signal::KILL);
        } else {
            calls.groups.push(group);
        }
    }

    /// Takes the group `group` off the list.
    fn forget(&self, group: Pid) {
        self.lock().groups.retain(|known| *known != group);
    }

    /// Makes the scratch folder `path` and puts it on the list. A closed
    /// list refuses it, so no call starts after [`Live::close`].
    fn make_scratch(&self, path: &Path) -> Result<(), SandboxError> {
        let mut calls = self.lock();
        if calls.closed {
            return Err(SandboxError::Cancelled);
        }
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(path)
            .map_err(|e| {
                SandboxError::Unavailable(format!(
                    "could not make the scratch folder {}: {e}",
                    path.display()
                ))
            })?;
        calls.scratch.push(path.to_path_buf());
        drop(calls);
        Ok(())
    }

    /// Takes the scratch folder `path` off the list.
    fn forget_scratch(&self, path: &Path) {
        self.lock().scratch.retain(|known| known != path);
    }
}

/// Whether the code never gets the variable `name` from the environment of
/// `lg`: each `LG_*` and `HARVEST_*` name, each name of [`SECRET_NAMES`],
/// each name with an end of [`SECRET_SUFFIXES`], and each name that is not
/// UTF-8. `PWD` goes too: the backend sets it.
#[must_use]
pub fn is_withheld(name: &OsStr) -> bool {
    let Some(name) = name.to_str() else {
        return true;
    };
    let upper = name.to_ascii_uppercase();
    upper.starts_with("LG_")
        || upper.starts_with("HARVEST_")
        || upper == "PWD"
        || SECRET_NAMES.contains(&upper.as_str())
        || SECRET_SUFFIXES.iter().any(|end| upper.ends_with(end))
}

/// The environment of the code: `parent` without each withheld name, and
/// without each name of `secrets`. The config can name any variable for a
/// secret, such as the bearer of an MCP server, so `secrets` holds each
/// name that it reads as one ([`littleguy_core::Config::secret_vars`]).
/// The case of a name does not count.
#[must_use]
pub fn child_env(
    parent: impl IntoIterator<Item = (OsString, OsString)>,
    secrets: &[String],
) -> Vec<(OsString, OsString)> {
    let named = |name: &OsStr| {
        name.to_str().is_some_and(|name| {
            secrets
                .iter()
                .any(|secret| secret.eq_ignore_ascii_case(name))
        })
    };
    parent
        .into_iter()
        .filter(|(name, _)| !is_withheld(name) && !named(name))
        .collect()
}

/// A backend that runs each plan as a plain process of `lg` in a work
/// folder. It isolates nothing.
#[derive(Debug, Clone)]
pub struct HostBackend {
    /// The folder that the code runs in.
    work_dir: PathBuf,
    /// The folder of the scratch folder of each call.
    scratch_root: PathBuf,
    /// The environment of the code, before `PATH`, `PWD` and the plan.
    env: Vec<(OsString, OsString)>,
    /// The Seatbelt profile, when each command runs inside one.
    seatbelt: Option<seatbelt::Policy>,
    /// The list of the calls that run.
    live: &'static Live,
}

impl HostBackend {
    /// A backend that runs code in `work_dir`, with the environment of this
    /// process without its secrets and without the variables of `secrets`,
    /// and a scratch folder under the system temp folder.
    #[must_use]
    pub fn new(work_dir: PathBuf, secrets: &[String]) -> Self {
        Self::with_env(work_dir, std::env::temp_dir(), std::env::vars_os(), secrets)
    }

    /// A backend that runs code in `work_dir`, with the scratch folders
    /// under `scratch_root` and `parent` as the environment of `lg`. The
    /// code never gets a variable of `secrets`.
    #[must_use]
    pub fn with_env(
        work_dir: PathBuf,
        scratch_root: PathBuf,
        parent: impl IntoIterator<Item = (OsString, OsString)>,
        secrets: &[String],
    ) -> Self {
        Self {
            work_dir,
            scratch_root,
            env: child_env(parent, secrets),
            seatbelt: None,
            live: &LIVE,
        }
    }

    /// A macOS backend with access only to the named folders and the
    /// platform runtime. The child starts with no inherited variables.
    #[cfg(target_os = "macos")]
    pub(super) fn seatbelt(
        work_dir: &Path,
        read_only: &[PathBuf],
        network: bool,
    ) -> anyhow::Result<Self> {
        use anyhow::Context as _;

        let home =
            std::env::var_os("HOME").and_then(|home| PathBuf::from(home).canonicalize().ok());
        let resolve = |path: &Path| -> anyhow::Result<PathBuf> {
            let dir = path
                .canonicalize()
                .with_context(|| format!("opening {} for Seatbelt", path.display()))?;
            if !dir.is_dir()
                || dir.parent().is_none()
                || home.as_ref().is_some_and(|home| home.starts_with(&dir))
            {
                anyhow::bail!("Seatbelt needs a project folder, found {}", dir.display());
            }
            Ok(dir)
        };
        let work_dir = resolve(work_dir)?;
        let roots = read_only
            .iter()
            .map(|dir| resolve(dir))
            .collect::<anyhow::Result<_>>()?;
        let scratch = std::env::temp_dir()
            .canonicalize()
            .context("opening the Seatbelt scratch root")?;
        let mut backend = Self::with_env(work_dir, scratch, [], &[]);
        backend.seatbelt = Some(seatbelt::Policy::new(roots, network));
        Ok(backend)
    }

    /// This backend with its calls on `live` rather than the list of the
    /// process, so a test can close it alone.
    #[cfg(test)]
    const fn on(mut self, live: &'static Live) -> Self {
        self.live = live;
        self
    }

    /// The bytes that the inherited variables take in one exec: each
    /// `NAME=value`, its NUL and its pointer.
    fn env_bytes(&self) -> u64 {
        self.env
            .iter()
            .map(|(name, value)| {
                u64::try_from(name.len() + value.len() + 2 + 8).unwrap_or(u64::MAX)
            })
            .fold(0, u64::saturating_add)
    }

    /// Runs `plan` and cleans up.
    async fn run(
        &self,
        run_id: &str,
        plan: ExecPlan,
        cancel: CancellationToken,
    ) -> Result<SandboxOutcome, SandboxError> {
        plan.validate()?;
        if plan.network == NetworkPolicy::Deny && self.seatbelt.is_none() {
            return Err(SandboxError::Config(String::from(
                "the host backend cannot take the network from the code",
            )));
        }
        if plan.network == NetworkPolicy::Allow && !self.supports_network() {
            return Err(SandboxError::Config(String::from(
                "Seatbelt denies network access",
            )));
        }
        if cancel.is_cancelled() {
            return Err(SandboxError::Cancelled);
        }
        let scratch = Scratch::create(&self.scratch_root, run_id, self.live)?;
        write_files(scratch.path(), &plan)?;
        let argv = argv_in(&plan, scratch.path());
        let ran = self
            .spawn_and_wait(&argv, scratch.path(), &plan, &cancel)
            .await;
        let collected = match ran {
            Ok(ran) => {
                let work_dir = self.work_dir.clone();
                let collect_plan = plan.clone();
                let confined = self.seatbelt.is_some();
                let outputs = tokio::task::spawn_blocking(move || {
                    collect_outputs(&work_dir, &collect_plan, confined)
                })
                .await
                .map_err(|e| {
                    SandboxError::Unavailable(format!("the output collection failed: {e}"))
                });
                outputs.map(|outputs| (ran, outputs))
            }
            Err(error) => Err(error),
        };
        scratch.remove();
        let ((status, stdout, stderr, duration), (outputs, skipped_outputs)) = collected?;
        Ok(SandboxOutcome {
            status,
            stdout: stdout.text,
            stderr: stderr.text,
            stdout_bytes: stdout.bytes,
            stderr_bytes: stderr.bytes,
            stdout_truncated: stdout.truncated,
            stderr_truncated: stderr.truncated,
            outputs,
            skipped_outputs,
            duration_ms: u64::try_from(duration.as_millis()).unwrap_or(u64::MAX),
            isolation: IsolationLevel::Process,
            image: None,
        })
    }

    /// Builds the command and its environment for this call.
    fn command(
        &self,
        program: &str,
        args: &[String],
        scratch: &Path,
        plan: &ExecPlan,
    ) -> tokio::process::Command {
        let path = if plan.path_env.is_empty() {
            std::env::var_os("PATH").unwrap_or_default()
        } else {
            OsString::from(&plan.path_env)
        };
        let mut command = self.seatbelt.as_ref().map_or_else(
            || tokio::process::Command::new(program),
            |seatbelt| seatbelt.command(&self.work_dir, scratch, program, plan.network),
        );
        command
            .args(args)
            .env_clear()
            .envs(self.env.iter().map(|(name, value)| (name, value)))
            .env("PATH", path)
            .env("PWD", &self.work_dir)
            .envs(plan.env.iter().filter(|(name, _)| {
                self.seatbelt.is_none() || !(name.starts_with("DYLD_") || name.starts_with("LD_"))
            }))
            .current_dir(&self.work_dir)
            .stdin(if plan.stdin.is_empty() {
                Stdio::null()
            } else {
                Stdio::piped()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .kill_on_drop(true);
        if self.seatbelt.is_some() {
            command
                .env("HOME", scratch)
                .env("TMPDIR", scratch)
                .env("PWD", &self.work_dir);
        }
        command
    }

    /// Starts `command_line` in the work folder and waits for its end. Kills the
    /// process group in each case.
    async fn spawn_and_wait(
        &self,
        command_line: &[String],
        scratch: &Path,
        plan: &ExecPlan,
        cancel: &CancellationToken,
    ) -> Result<(RunStatus, CapturedText, CapturedText, Duration), SandboxError> {
        let (program, args) = command_line
            .split_first()
            .ok_or_else(|| SandboxError::Denied(String::from("the plan has no command")))?;
        let started = tokio::time::Instant::now();
        let mut child = self
            .command(program, args, scratch, plan)
            .spawn()
            .map_err(|e| spawn_error(program, &e))?;
        // The child leads a new group, so its pid is the group id. A
        // dropped future kills the group too.
        let mut group = Group::of(
            child
                .id()
                .and_then(|pid| i32::try_from(pid).ok())
                .and_then(Pid::from_raw),
            self.live,
        );
        yield_to_lg(group.leader);
        if let Some(mut pipe) = child.stdin.take() {
            let stdin = plan.stdin.clone();
            // A child that exits without reading breaks the pipe, which is
            // not an error of the run.
            tokio::spawn(async move {
                let _ = pipe.write_all(&stdin).await;
            });
        }
        let cap = usize::try_from(plan.limits.max_output_bytes).unwrap_or(usize::MAX);
        let stop = CancellationToken::new();
        let stdout = tokio::spawn(drain(child.stdout.take(), cap, stop.clone()));
        let stderr = tokio::spawn(drain(child.stderr.take(), cap, stop.clone()));
        let leader = group.leader;
        let end = tokio::select! {
            reaped = main_exit(&mut child, leader) => End::Exited(reaped),
            () = tokio::time::sleep(plan.limits.wall_clock()) => End::TimedOut,
            () = cancel.cancelled() => End::Cancelled,
        };
        // The group dies in each case, so no background process outlives
        // the call or holds its pipes.
        group.kill();
        // Reap the main process only now, after the kill of its group.
        let (end, waited) = match end {
            End::Exited(Some(status)) => (Ended::Exited, Some(status)),
            End::Exited(None) => (Ended::Exited, Some(child.wait().await)),
            End::TimedOut | End::Cancelled => {
                let _ = child.wait().await;
                let ended = if matches!(end, End::TimedOut) {
                    Ended::TimedOut
                } else {
                    Ended::Cancelled
                };
                (ended, None)
            }
        };
        let duration = started.elapsed();
        let stop_later = tokio::spawn(async move {
            tokio::time::sleep(DRAIN_GRACE).await;
            stop.cancel();
        });
        let (stdout, stderr) = tokio::join!(stdout, stderr);
        stop_later.abort();
        let lost = |e: tokio::task::JoinError| {
            SandboxError::Unavailable(format!("the capture of a stream failed: {e}"))
        };
        let (stdout, stderr) = (stdout.map_err(lost)?, stderr.map_err(lost)?);
        let status = match (end, waited) {
            (Ended::Cancelled, _) => return Err(SandboxError::Cancelled),
            (Ended::TimedOut, _) => RunStatus::TimedOut,
            (Ended::Exited, Some(Ok(status))) => match (status.code(), status.signal()) {
                (Some(code), _) => RunStatus::Exited { code },
                (None, Some(signal)) => RunStatus::Signaled { signal },
                (None, None) => RunStatus::Signaled { signal: 0 },
            },
            (Ended::Exited, Some(Err(e))) => {
                return Err(SandboxError::Unavailable(format!(
                    "could not wait for the child: {e}"
                )));
            }
            (Ended::Exited, None) => {
                return Err(SandboxError::Unavailable(String::from(
                    "the child was not reaped",
                )));
            }
        };
        Ok((status, stdout, stderr, duration))
    }
}

impl Backend for HostBackend {
    fn isolation(&self) -> IsolationLevel {
        // The engine has no level below a process. This one has no
        // namespace and no limit.
        IsolationLevel::Process
    }

    /// The plain host backend has network access. Seatbelt requires a grant.
    fn supports_network(&self) -> bool {
        self.seatbelt.as_ref().is_none_or(seatbelt::Policy::network)
    }

    /// The inherited variables take their share of the OS exec allowance.
    fn exec_capacity(&self) -> Option<u64> {
        #[cfg(target_os = "linux")]
        let capacity = autumn_harvest::sandbox::exec::spawn_exec_capacity();
        // Older macOS releases cap argv and env together at 256 KiB.
        #[cfg(target_os = "macos")]
        let capacity = 256_u64 * 1024;
        Some(capacity.saturating_sub(self.env_bytes()))
    }

    /// The backend enforces only the wall clock, so each other limit holds
    /// as the limit of `lg` itself.
    fn check_limits(&self, _max: &SandboxLimits) -> Result<(), SandboxError> {
        Ok(())
    }

    fn execute(
        &self,
        job: SandboxJob,
        cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<SandboxOutcome, SandboxError>> {
        Box::pin(async move { self.run(&job.run_id, job.plan, cancel).await })
    }
}

/// The lowest priority of a process on Unix.
const LOWEST: i32 = 19;

/// Gives the process group `leader` the lowest CPU priority. A process that
/// it starts later inherits it.
///
/// A build runs one compiler per core on the machine of `lg serve`. At the
/// same priority, each store call then waits for its turn on a core. The
/// code still gets each core that `lg` leaves idle. A failure is no error:
/// the code then runs at the priority of `lg`.
fn yield_to_lg(leader: Option<Pid>) {
    if leader.is_some()
        && let Err(error) = rustix::process::setpriority_pgrp(leader, LOWEST)
    {
        tracing::debug!(%error, "the code runs at the priority of lg");
    }
}

/// How the main process ended.
enum End {
    /// The main process exited. `None` until the backend reaps it.
    Exited(Option<std::io::Result<std::process::ExitStatus>>),
    /// The wall clock ran out.
    TimedOut,
    /// The runtime cancelled the run.
    Cancelled,
}

/// How a run ended, once the main process is reaped.
#[derive(Debug, Clone, Copy)]
enum Ended {
    /// The main process exited.
    Exited,
    /// The wall clock ran out.
    TimedOut,
    /// The runtime cancelled the run.
    Cancelled,
}

/// Waits until the main process `leader` exits, and does not reap it. So
/// its pid stays the id of its group until the group is killed, and no new
/// process can take it. Only a child with no pid is reaped here.
async fn main_exit(
    child: &mut tokio::process::Child,
    leader: Option<Pid>,
) -> Option<std::io::Result<std::process::ExitStatus>> {
    let Some(leader) = leader else {
        return Some(child.wait().await);
    };
    let options = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
    loop {
        match rustix::process::waitid(WaitId::Pid(leader), options) {
            Ok(None) => tokio::time::sleep(EXIT_POLL).await,
            Err(rustix::io::Errno::INTR) => {}
            // An exit, or an error that counts as one: the group dies,
            // and the caller reaps the child.
            Ok(Some(_)) | Err(_) => return None,
        }
    }
}

/// The process group of a run, on the list of the calls that run. A drop
/// kills it.
struct Group {
    /// The id of the group, which is the pid of its leader, until it dies.
    leader: Option<Pid>,
    /// The list that the group is on.
    live: &'static Live,
}

impl Group {
    /// The group that `leader` leads, put on `live`.
    fn of(leader: Option<Pid>, live: &'static Live) -> Self {
        if let Some(group) = leader {
            live.track(group);
        }
        Self { leader, live }
    }

    /// Sends `SIGKILL` to each process of the group, once, and takes the
    /// group off the list. The leader is not reaped yet, so its pid still
    /// names the group.
    fn kill(&mut self) {
        if let Some(group) = self.leader.take() {
            // A group that is gone is fine.
            let _ = rustix::process::kill_process_group(group, Signal::KILL);
            self.live.forget(group);
        }
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        self.kill();
    }
}

/// Reads `reader` into a capture of `cap` bytes until its end, or until
/// `stop` fires. The read goes past the cap, so the writer never blocks on
/// a full pipe.
async fn drain<R: AsyncRead + Unpin>(
    reader: Option<R>,
    cap: usize,
    stop: CancellationToken,
) -> CapturedText {
    let mut capture = StreamCapture::new(cap);
    if let Some(mut reader) = reader {
        let mut chunk = vec![0u8; CHUNK_BYTES];
        loop {
            let read = tokio::select! {
                biased;
                read = reader.read(&mut chunk) => read,
                () = stop.cancelled() => break,
            };
            match read {
                Ok(0) | Err(_) => break,
                Ok(n) => capture.push(chunk.get(..n).unwrap_or_default()),
            }
        }
    }
    capture.finish()
}

/// Maps an error of the spawn of `program`.
fn spawn_error(program: &str, error: &std::io::Error) -> SandboxError {
    match error.raw_os_error() {
        Some(code)
            if [
                rustix::io::Errno::NOENT,
                rustix::io::Errno::ACCESS,
                rustix::io::Errno::NOEXEC,
                rustix::io::Errno::TOOBIG,
                rustix::io::Errno::NAMETOOLONG,
            ]
            .iter()
            .any(|errno| errno.raw_os_error() == code) =>
        {
            SandboxError::Denied(format!("the command {program:?} could not start: {error}"))
        }
        _ => SandboxError::Unavailable(format!("could not start {program:?}: {error}")),
    }
}

/// The private scratch folder of one call, on the list of the calls that
/// run. A drop removes it.
struct Scratch(PathBuf, &'static Live);

impl Scratch {
    /// Makes a new folder with mode 0700 under `root`, named for `run_id`,
    /// and puts it on `live`. A closed list refuses it.
    fn create(root: &Path, run_id: &str, live: &'static Live) -> Result<Self, SandboxError> {
        let name: String = run_id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
            .take(64)
            .collect();
        let count = SCRATCH_COUNT.fetch_add(1, Ordering::Relaxed);
        let path = root.join(format!("lg-host-{name}-{count}"));
        live.make_scratch(&path)?;
        Ok(Self(path, live))
    }

    /// The folder.
    fn path(&self) -> &Path {
        &self.0
    }

    /// Removes the folder now.
    fn remove(self) {
        drop(self);
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_dir_all(&self.0)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(
                folder = %self.0.display(),
                %error,
                "the host backend could not remove a scratch folder"
            );
        }
        self.1.forget_scratch(&self.0);
    }
}

/// Writes the files of `plan` into the new folder `dir`.
fn write_files(dir: &Path, plan: &ExecPlan) -> Result<(), SandboxError> {
    let fail = |e: std::io::Error, path: &str| {
        SandboxError::Unavailable(format!("could not write the input file {path}: {e}"))
    };
    for file in &plan.files {
        let path = dir.join(&file.path);
        if let Some(parent) = path.parent() {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(parent)
                .map_err(|e| fail(e, &file.path))?;
        }
        let mut out = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(if file.executable { 0o700 } else { 0o600 })
            .open(&path)
            .map_err(|e| fail(e, &file.path))?;
        std::io::Write::write_all(&mut out, &file.content).map_err(|e| fail(e, &file.path))?;
    }
    Ok(())
}

/// The command line of `plan` with the code file at its path in `dir`.
/// The code runs in the work folder, so a relative name would miss it.
fn argv_in(plan: &ExecPlan, dir: &Path) -> Vec<String> {
    let mut argv = plan.argv.clone();
    if let Some(code) = plan.files.first()
        && let Some(arg) = argv.iter_mut().skip(1).find(|arg| **arg == code.path)
    {
        *arg = dir.join(&code.path).to_string_lossy().into_owned();
    }
    argv
}

/// Reads each output of `plan` beneath `work_dir`, within the limit of
/// one file and the budget of all. Each path comes once: as an output, or
/// skipped with its reason.
fn collect_outputs(
    work_dir: &Path,
    plan: &ExecPlan,
    confined: bool,
) -> (Vec<OutputFile>, Vec<SkippedOutput>) {
    let mut outputs = Vec::new();
    let mut skipped = Vec::new();
    let mut budget = plan.max_output_files_total_bytes;
    for path in &plan.outputs {
        let (max, cap) = if budget < plan.max_output_file_bytes {
            (budget, "the bytes left of the output budget")
        } else {
            (plan.max_output_file_bytes, "the limit")
        };
        let content = if confined {
            read_confined_output(work_dir, Path::new(path), max, cap)
        } else {
            read_output(&work_dir.join(path), max, cap)
        };
        match content {
            Ok(content) => {
                budget = budget.saturating_sub(u64::try_from(content.len()).unwrap_or(u64::MAX));
                outputs.push(OutputFile {
                    path: path.clone(),
                    content,
                });
            }
            Err(reason) => {
                skipped.push(SkippedOutput {
                    path: path.clone(),
                    reason: cut_reason(reason),
                });
            }
        }
    }
    (outputs, skipped)
}

/// `reason`, cut to the byte limit of the engine. The cut never splits a
/// character (issue #391).
fn cut_reason(mut reason: String) -> String {
    littleguy_core::byte_cut::cut(&mut reason, MAX_SKIP_REASON_BYTES);
    reason
}

/// Reads one output file of at most `max` bytes, or says why not. A
/// missing file gives the reason of the engine, so a caller reads it as a
/// deletion.
fn read_output(path: &Path, max: u64, cap: &str) -> Result<Vec<u8>, String> {
    let meta = std::fs::metadata(path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => MISSING_OUTPUT_REASON.to_owned(),
        std::io::ErrorKind::NotADirectory => NOT_A_DIRECTORY_REASON.to_owned(),
        _ => format!("the file cannot be read: {e}"),
    })?;
    if !meta.is_file() {
        return Err(String::from("the path is not a regular file"));
    }
    read_bounded(|| std::fs::File::open(path), meta.len(), max, cap)
}

/// Opens each component relative to a directory descriptor. No component
/// may be a symlink. Nonblocking open prevents a FIFO from holding the
/// daemon while it checks the file type.
fn read_confined_output(work: &Path, path: &Path, max: u64, cap: &str) -> Result<Vec<u8>, String> {
    use rustix::fs::{Mode, OFlags, open, openat};
    use std::os::unix::fs::MetadataExt as _;

    let error = |e: rustix::io::Errno| match e {
        rustix::io::Errno::NOENT => MISSING_OUTPUT_REASON.to_owned(),
        rustix::io::Errno::NOTDIR => NOT_A_DIRECTORY_REASON.to_owned(),
        _ => format!("the file cannot be read: {e}"),
    };
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW;
    let dir_flags = flags | OFlags::DIRECTORY;
    let mut dir = open(work, dir_flags, Mode::empty()).map_err(error)?;
    let mut parts = path.components().peekable();
    while let Some(std::path::Component::Normal(name)) = parts.next() {
        if parts.peek().is_some() {
            dir = openat(&dir, name, dir_flags, Mode::empty()).map_err(error)?;
            continue;
        }
        let fd = openat(&dir, name, flags | OFlags::NONBLOCK, Mode::empty()).map_err(error)?;
        let file = std::fs::File::from(fd);
        let meta = file
            .metadata()
            .map_err(|e| format!("the file cannot be read: {e}"))?;
        if !meta.is_file() || meta.nlink() != 1 {
            return Err(String::from(
                "the path must be a regular file with one hard link",
            ));
        }
        return read_bounded(|| Ok(file), meta.len(), max, cap);
    }
    Err(String::from(
        "the output needs a relative path under the work folder",
    ))
}

/// Reads the output from its open descriptor within the byte budget.
fn read_bounded(
    open: impl FnOnce() -> std::io::Result<std::fs::File>,
    len: u64,
    max: u64,
    cap: &str,
) -> Result<Vec<u8>, String> {
    if len > max {
        return Err(format!(
            "the file holds {len} bytes, over {cap} of {max} bytes"
        ));
    }
    let file = open().map_err(|e| format!("the file cannot be read: {e}"))?;
    let mut content = Vec::new();
    file.take(max.saturating_add(1))
        .read_to_end(&mut content)
        .map_err(|e| format!("the file cannot be read: {e}"))?;
    if u64::try_from(content.len()).unwrap_or(u64::MAX) > max {
        return Err(format!("the file grew over {cap} of {max} bytes"));
    }
    Ok(content)
}
