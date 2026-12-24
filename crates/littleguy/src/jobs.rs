//! Background jobs: code that runs outside a turn (ADR `background-jobs`).
//!
//! `start_job` takes what `run_code` takes and returns a job id at once.
//! The job runs on a task of the daemon, on the backend and the network of
//! `[sandbox]`, with the limits of `[jobs]`. `job_status`, `job_wait` and
//! `job_cancel` read, wait for and stop a job.
//!
//! A turn can end before its job ends. The end of a job then books a wake
//! through a [`Waker`], so the assistant looks at the outcome on its own. A
//! status or a wait that sees the end first cancels that wake.
//!
//! The registry lives in memory. The engine kills each job process when
//! the daemon stops, so no job outlives the daemon. An id carries the start
//! time of the daemon, so an old id never names a new job.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use autumn_harvest::sandbox::{
    IDEMPOTENCY_KEY_ENV, IsolationLevel, NetworkPolicy, RunOptions, RunStatus, SandboxFile,
    SandboxOutcome, SandboxRequest, SandboxRuntime,
};
use autumn_harvest_agent::flow::labels;
use autumn_harvest_agent::{AgentError, ErrorKind, FnTool, Tool, ToolContext, ToolEffect};
use base64::Engine as _;
use jiff::Timestamp;
use littleguy_core::call_key;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

/// The name of the tool that starts a job. The approval gate holds it as
/// it holds `run_code`.
pub const START_TOOL: &str = crate::sandbox::JOB_TOOL;

/// The longest wait of one `job_wait` call, in seconds. The engine stops
/// a tool call after its tool timeout. A wait ends one minute before it,
/// so the call returns the view in time.
pub const MAX_WAIT_SECS: u64 = autumn_harvest_agent::harness::DEFAULT_TOOL_TIMEOUT
    .as_secs()
    .saturating_sub(60);

/// The characters of the end of each stream that a status shows.
pub const TAIL_CHARS: usize = 16 * 1024;

/// The ended jobs that the registry keeps. The oldest one goes first.
pub const KEPT_ENDED: usize = 32;

/// The id of one job: the start of the daemon in base 36, and a count.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct JobId(String);

impl JobId {
    /// The id as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for JobId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Books and cancels the wake that tells the assistant that a job ended.
pub trait Waker: Send + Sync + fmt::Debug {
    /// Books a wake for the call `key`, about `about`. Returns its id, or
    /// `None` when no wake was booked.
    fn book(&self, key: &str, about: &str) -> Option<i64>;

    /// Cancels the wake `wake`.
    fn cancel(&self, wake: i64);
}

/// How a job ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ended {
    /// `exited 0`, `signal 9`, `timed out`, `cancelled` or `failed: ...`.
    pub outcome: String,
    /// The exit code, for a job that exited.
    pub exit_code: Option<i32>,
    /// The end of stdout.
    pub stdout: String,
    /// The end of stderr.
    pub stderr: String,
    /// Whether stdout lost bytes, to the limit or to the tail.
    pub stdout_cut: bool,
    /// Whether stderr lost bytes, to the limit or to the tail.
    pub stderr_cut: bool,
    /// When it ended, in epoch milliseconds.
    pub at_ms: i64,
}

impl Ended {
    /// The end of a run that returned `outcome`.
    fn of(outcome: &SandboxOutcome, at_ms: i64) -> Self {
        let (stdout, stdout_tail) = tail(&outcome.stdout);
        let (stderr, stderr_tail) = tail(&outcome.stderr);
        let (text, exit_code) = match outcome.status {
            RunStatus::Exited { code } => (format!("exited {code}"), Some(code)),
            RunStatus::Signaled { signal } => (format!("signal {signal}"), None),
            RunStatus::TimedOut => (String::from("timed out"), None),
        };
        Self {
            outcome: text,
            exit_code,
            stdout,
            stderr,
            stdout_cut: outcome.stdout_truncated || stdout_tail,
            stderr_cut: outcome.stderr_truncated || stderr_tail,
            at_ms,
        }
    }

    /// The end of a run that did not finish: `outcome` says why.
    const fn without_output(outcome: String, at_ms: i64) -> Self {
        Self {
            outcome,
            exit_code: None,
            stdout: String::new(),
            stderr: String::new(),
            stdout_cut: false,
            stderr_cut: false,
            at_ms,
        }
    }
}

/// The last [`TAIL_CHARS`] characters of `text`, and whether that cut any.
fn tail(text: &str) -> (String, bool) {
    let count = text.chars().count();
    if count <= TAIL_CHARS {
        return (text.to_owned(), false);
    }
    (text.chars().skip(count - TAIL_CHARS).collect(), true)
}

/// One job in the registry.
#[derive(Debug)]
struct Job {
    /// The count of its start. Ids sort as text, so this gives the order.
    seq: u64,
    runtime: String,
    started_ms: i64,
    cancel: CancellationToken,
    end: watch::Receiver<Option<Ended>>,
    /// The wake that its end booked, while it waits, and the waker that
    /// booked it. A reload can change the waker, so the wake keeps its own.
    wake: Option<Booked>,
    /// Whether a status or a wait showed its end.
    seen: bool,
}

/// A booked wake and the waker that cancels it.
#[derive(Debug, Clone)]
struct Booked {
    id: i64,
    by: Arc<dyn Waker>,
}

impl Booked {
    fn cancel(&self) {
        self.by.cancel(self.id);
    }
}

/// What the registry holds behind its lock.
#[derive(Debug, Default)]
struct Registry {
    jobs: BTreeMap<JobId, Job>,
    /// The job of each call, so a retried call starts no second job.
    by_call: HashMap<String, JobId>,
}

/// The jobs of the daemon.
#[derive(Debug)]
pub struct Jobs {
    runtime: Arc<SandboxRuntime>,
    running: usize,
    prefix: String,
    next: AtomicU64,
    registry: Mutex<Registry>,
    /// The waker of each job end from now on. A reload sets it, because
    /// `[tools] plans` can change without a restart.
    waker: Mutex<Option<Arc<dyn Waker>>>,
    hold: bool,
}

/// What a `start_job` call asks for.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StartJob {
    /// The sandbox runtime, such as `bash`.
    pub runtime: String,
    /// The program.
    pub code: String,
    /// The argv after the program.
    #[serde(default)]
    pub args: Vec<String>,
    /// Text for stdin.
    pub stdin: Option<String>,
    /// More files for the work folder.
    #[serde(default)]
    pub files: Vec<SandboxFile>,
    /// Environment variables.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// A wall clock shorter than the job limit, in seconds.
    #[serde(default, deserialize_with = "whole_secs")]
    pub timeout_secs: Option<u64>,
}

/// A whole number or null. It takes `60.0` too, as JSON Schema does.
fn whole_secs<'de, D: serde::Deserializer<'de>>(from: D) -> Result<Option<u64>, D::Error> {
    match Value::deserialize(from)? {
        Value::Null => Ok(None),
        value => littleguy_core::tool_args::whole_u64(&value)
            .map(Some)
            .ok_or_else(|| serde::de::Error::custom("`timeout_secs` must be a whole number")),
    }
}

fn refuse(message: impl Into<String>) -> AgentError {
    AgentError::new(ErrorKind::Tool, message)
}

fn now_ms() -> i64 {
    Timestamp::now().as_millisecond()
}

fn lock(registry: &Mutex<Registry>) -> std::sync::MutexGuard<'_, Registry> {
    registry.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Jobs {
    /// The jobs on `runtime`, at most `running` at once. `waker` books the
    /// wake at the end of a job. With `hold`, a running job holds the
    /// Sprite (ADR 0051).
    #[must_use]
    pub fn new(
        runtime: Arc<SandboxRuntime>,
        running: u32,
        waker: Option<Arc<dyn Waker>>,
        hold: bool,
    ) -> Self {
        let start = u64::try_from(now_ms() / 1000).unwrap_or_default();
        Self {
            runtime,
            running: usize::try_from(running).unwrap_or(1).max(1),
            prefix: base36(start),
            next: AtomicU64::new(1),
            registry: Mutex::default(),
            waker: Mutex::new(waker),
            hold,
        }
    }

    /// Sets the waker of each job end from now on. A wake that is booked
    /// already keeps the waker that booked it.
    pub fn set_waker(&self, waker: Option<Arc<dyn Waker>>) {
        *self.waker.lock().unwrap_or_else(PoisonError::into_inner) = waker;
    }

    /// The waker of a job end now.
    fn waker(&self) -> Option<Arc<dyn Waker>> {
        self.waker
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The runtimes that a job may name.
    #[must_use]
    pub fn runtimes(&self) -> Vec<String> {
        self.runtime.policy().runtimes.keys().cloned().collect()
    }

    /// The longest wall clock of a job, in seconds.
    #[must_use]
    pub fn timeout_secs(&self) -> u64 {
        self.runtime.policy().max_limits.wall_clock_ms / 1000
    }

    /// What a job can change: as `run_code` on the same backend. Code in a
    /// microVM with no network changes only its sandbox. Code in a host
    /// process can change host files. Code with a network acts outside.
    #[must_use]
    pub fn effect(&self) -> ToolEffect {
        match self.runtime.policy().network {
            NetworkPolicy::Allow => ToolEffect::External,
            NetworkPolicy::Deny if self.runtime.isolation() >= IsolationLevel::MicroVm => {
                ToolEffect::Internal
            }
            NetworkPolicy::Deny => ToolEffect::Write,
        }
    }

    /// Whether a job may use the network.
    #[must_use]
    pub fn network(&self) -> bool {
        self.runtime.policy().network == NetworkPolicy::Allow
    }

    /// Starts `job` for the call `key`, with the files of `workspace`
    /// first. Returns its id at once. A second call with the same key
    /// returns the first job.
    ///
    /// # Errors
    ///
    /// Returns a `Tool` error when `running` jobs run already, or the
    /// timeout passes the job limit.
    pub fn start(
        self: &Arc<Self>,
        key: &str,
        job: StartJob,
        workspace: &[SandboxFile],
    ) -> Result<JobId, AgentError> {
        let max = self.timeout_secs();
        if let Some(timeout) = job.timeout_secs
            && (timeout == 0 || timeout > max)
        {
            return Err(refuse(format!(
                "`timeout_secs` is {timeout}; a job runs from 1 to {max} seconds"
            )));
        }
        if !self.runtime.policy().runtimes.contains_key(&job.runtime) {
            return Err(refuse(format!(
                "`{}` is not a runtime. Runtimes: {}",
                job.runtime,
                self.runtimes().join(", ")
            )));
        }
        let mut request = SandboxRequest::new(&job.runtime, job.code);
        request.args = job.args;
        request.stdin = job.stdin;
        request.env = job.env;
        request.limits.timeout_ms = job.timeout_secs.map(|secs| secs.saturating_mul(1000));
        request.files = job.files;
        for file in workspace {
            if request.files.iter().all(|given| given.path != file.path) {
                request.files.push(file.clone());
            }
        }
        let mut registry = lock(&self.registry);
        if let Some(id) = registry.by_call.get(key) {
            return Ok(id.clone());
        }
        let running: Vec<String> = registry
            .jobs
            .iter()
            .filter(|(_, job)| job.end.borrow().is_none())
            .map(|(id, _)| id.to_string())
            .collect();
        if running.len() >= self.running {
            return Err(refuse(format!(
                "{} jobs run already, the most at once: {}. Wait for one with job_wait, or stop \
                 one with job_cancel",
                running.len(),
                running.join(", ")
            )));
        }
        let seq = self.next.fetch_add(1, Ordering::SeqCst);
        let id = JobId(format!("{}-{seq}", self.prefix));
        let cancel = CancellationToken::new();
        let (sender, end) = watch::channel(None);
        registry.jobs.insert(
            id.clone(),
            Job {
                seq,
                runtime: request.runtime.clone(),
                started_ms: now_ms(),
                cancel: cancel.clone(),
                end,
                wake: None,
                seen: false,
            },
        );
        registry.by_call.insert(key.to_owned(), id.clone());
        prune(&mut registry);
        drop(registry);
        let jobs = Arc::clone(self);
        let (task_id, task_key) = (id.clone(), key.to_owned());
        tokio::spawn(async move {
            jobs.run(task_id, task_key, request, cancel, sender).await;
        });
        tracing::info!(job = %id, "a job started");
        Ok(id)
    }

    /// Runs one job to its end, then records the end and books the wake.
    async fn run(
        &self,
        id: JobId,
        key: String,
        request: SandboxRequest,
        cancel: CancellationToken,
        sender: watch::Sender<Option<Ended>>,
    ) {
        let hold = if self.hold {
            crate::sprite_task::Hold::start(&format!("lg-job-{id}")).await
        } else {
            None
        };
        let mut engine_env = BTreeMap::new();
        engine_env.insert(IDEMPOTENCY_KEY_ENV.to_owned(), key.clone());
        let options = RunOptions {
            engine_env,
            time_left: None,
        };
        let ran = self.runtime.run_with(&request, options, &cancel).await;
        drop(hold);
        let ended = match ran {
            Ok(outcome) => Ended::of(&outcome, now_ms()),
            Err(_) if cancel.is_cancelled() => {
                Ended::without_output(String::from("cancelled"), now_ms())
            }
            Err(error) => Ended::without_output(format!("failed: {}", error.message()), now_ms()),
        };
        tracing::info!(job = %id, outcome = %ended.outcome, "a job ended");
        let about = format!(
            "Background job {id} ended: {}. Call job_status with this id to see its output.",
            ended.outcome
        );
        sender.send_replace(Some(ended));
        let seen = lock(&self.registry)
            .jobs
            .get(&id)
            .is_none_or(|job| job.seen);
        if seen {
            return;
        }
        let Some(waker) = self.waker() else {
            return;
        };
        let wake = waker
            .book(&format!("job-end:{key}"), &about)
            .map(|id| Booked { id, by: waker });
        let mut registry = lock(&self.registry);
        match (registry.jobs.get_mut(&id), wake) {
            // A status that showed the end while the wake was booked
            // leaves it to cancel here.
            (Some(job), Some(wake)) if job.seen => {
                drop(registry);
                wake.cancel();
            }
            (Some(job), wake) => job.wake = wake,
            (None, Some(wake)) => {
                drop(registry);
                wake.cancel();
            }
            (None, None) => {}
        }
    }

    /// The view of the job `id`. A view that shows the end cancels its
    /// wake.
    ///
    /// # Errors
    ///
    /// Returns a `Tool` error for an id that the registry does not hold.
    pub fn status(&self, id: &str) -> Result<Value, AgentError> {
        let mut registry = lock(&self.registry);
        let Some(job) = registry.jobs.get_mut(&JobId(id.to_owned())) else {
            return Err(refuse(format!(
                "no job `{id}`. A job ends when lg restarts. job_status with no id lists the jobs"
            )));
        };
        // One snapshot gives the view and the acknowledgement. The job task
        // sends its end before it takes the registry lock. So a second read
        // can see an end that the view does not show.
        let end = job.end.borrow().clone();
        let view = view(id, job, end.as_ref(), now_ms());
        let wake = acknowledge(job, end.as_ref());
        drop(registry);
        if let Some(wake) = wake {
            wake.cancel();
        }
        Ok(view)
    }

    /// A short view of every job, newest first.
    #[must_use]
    pub fn list(&self) -> Value {
        let now = now_ms();
        let registry = lock(&self.registry);
        let mut newest: Vec<(&JobId, &Job)> = registry.jobs.iter().collect();
        newest.sort_by_key(|(_, job)| std::cmp::Reverse(job.seq));
        let jobs: Vec<Value> = newest
            .into_iter()
            .map(|(id, job)| {
                let end = job.end.borrow();
                json!({
                    "job": id.as_str(),
                    "runtime": job.runtime,
                    "state": end.as_ref().map_or("running", |_| "ended"),
                    "outcome": end.as_ref().map(|end| end.outcome.clone()),
                    "seconds": seconds(job.started_ms, end.as_ref().map_or(now, |end| end.at_ms)),
                })
            })
            .collect();
        drop(registry);
        json!({"jobs": jobs, "running_max": self.running})
    }

    /// Waits for the job `id` to end, for at most `wait`, then returns its
    /// view.
    ///
    /// # Errors
    ///
    /// Returns a `Tool` error for an id that the registry does not hold.
    pub async fn wait(&self, id: &str, wait: Duration) -> Result<Value, AgentError> {
        let end = lock(&self.registry)
            .jobs
            .get(&JobId(id.to_owned()))
            .map(|job| job.end.clone());
        let Some(mut end) = end else {
            return Err(refuse(format!(
                "no job `{id}`. A job ends when lg restarts. job_status with no id lists the jobs"
            )));
        };
        // A closed channel means that the job task is gone, so the status
        // that follows says what is known.
        let _ = tokio::time::timeout(wait, end.wait_for(Option::is_some)).await;
        self.status(id)
    }

    /// Stops the job `id`. Returns `false` when it ended already.
    ///
    /// # Errors
    ///
    /// Returns a `Tool` error for an id that the registry does not hold.
    pub fn cancel(&self, id: &str) -> Result<bool, AgentError> {
        let found = lock(&self.registry)
            .jobs
            .get(&JobId(id.to_owned()))
            .map(|job| (job.end.borrow().is_some(), job.cancel.clone()));
        let Some((ended, cancel)) = found else {
            return Err(refuse(format!("no job `{id}`")));
        };
        if ended {
            return Ok(false);
        }
        cancel.cancel();
        Ok(true)
    }
}

/// Drops the oldest ended jobs past [`KEPT_ENDED`].
fn prune(registry: &mut Registry) {
    let mut ended: Vec<(u64, JobId)> = registry
        .jobs
        .iter()
        .filter(|(_, job)| job.end.borrow().is_some())
        .map(|(id, job)| (job.seq, id.clone()))
        .collect();
    ended.sort_unstable();
    let extra = ended.len().saturating_sub(KEPT_ENDED);
    for (_, id) in ended.into_iter().take(extra) {
        registry.jobs.remove(&id);
        registry.by_call.retain(|_, kept| *kept != id);
    }
}

/// The whole seconds from `from_ms` to `to_ms`.
const fn seconds(from_ms: i64, to_ms: i64) -> i64 {
    to_ms.saturating_sub(from_ms) / 1000
}

/// Marks `job` seen when the snapshot `end` shows its end. Returns the wake
/// to cancel. A snapshot of a running job changes nothing, so its wake
/// still comes.
fn acknowledge(job: &mut Job, end: Option<&Ended>) -> Option<Booked> {
    end?;
    job.seen = true;
    job.wake.take()
}

/// The view of one job that a status returns, at the snapshot `end`.
fn view(id: &str, job: &Job, end: Option<&Ended>, now: i64) -> Value {
    end.map_or_else(
        || {
            json!({
                "job": id,
                "runtime": job.runtime,
                "state": "running",
                "seconds": seconds(job.started_ms, now),
                "note": "A job shows its output when it ends. Call job_wait to wait for it.",
            })
        },
        |end| {
            json!({
                "job": id,
                "runtime": job.runtime,
                "state": "ended",
                "outcome": end.outcome,
                "exit_code": end.exit_code,
                "seconds": seconds(job.started_ms, end.at_ms),
                "stdout": end.stdout,
                "stderr": end.stderr,
                "stdout_cut": end.stdout_cut,
                "stderr_cut": end.stderr_cut,
            })
        },
    )
}

/// `value` in base 36, lower case.
fn base36(mut value: u64) -> String {
    const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut out = Vec::new();
    loop {
        out.push(DIGITS[usize::try_from(value % 36).unwrap_or_default()]);
        value /= 36;
        if value == 0 {
            break;
        }
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

/// The files of the workspace of `ctx`, as sandbox input files.
fn workspace_files(ctx: &ToolContext) -> Vec<SandboxFile> {
    ctx.workspace.as_ref().map_or_else(Vec::new, |workspace| {
        workspace.with(|workspace| {
            workspace
                .files()
                .iter()
                .map(|(path, file)| SandboxFile {
                    path: path.clone(),
                    text: None,
                    base64: Some(base64::engine::general_purpose::STANDARD.encode(&file.data)),
                    executable: file.executable,
                })
                .collect()
        })
    })
}

/// The runtime of the jobs: the backend of `[sandbox]` with the limits of
/// `[jobs]` and the toolchains of `toolchains`. `None` without a `[jobs]`
/// section.
///
/// # Errors
///
/// Returns an error when the backend does not start.
pub fn runtime(
    config: &littleguy_core::Config,
    toolchains: &crate::sandbox::ToolchainWatch,
) -> anyhow::Result<Option<Arc<SandboxRuntime>>> {
    match (&config.jobs, &config.sandbox) {
        (Some(jobs), Some(sandbox)) => Ok(Some(crate::sandbox::job_runtime(
            sandbox,
            &config.secret_vars(),
            &jobs.limits,
            jobs.running,
            toolchains,
        )?)),
        _ => Ok(None),
    }
}

/// The wake at the end of a job: a booked wake of ADR 0023, one minute
/// ahead, the least that a wake may be.
#[cfg(feature = "followups")]
#[derive(Debug)]
pub struct StoredWaker {
    /// The store of the wakes.
    pub stores: Arc<littleguy_stores::SqliteStores>,
    /// What the wake tools share with the daemon.
    pub links: crate::plans::WakeLinks,
}

#[cfg(feature = "followups")]
impl Waker for StoredWaker {
    fn book(&self, key: &str, about: &str) -> Option<i64> {
        let now = now_ms();
        let at = now.saturating_add(littleguy_stores::wakes::MIN_AHEAD_MS + 1000);
        match self.stores.add_wake(key, at, about, now) {
            Ok(id) => {
                self.links.changed.store(true, Ordering::SeqCst);
                Some(id)
            }
            Err(error) => {
                tracing::warn!(%error, "the end of a job booked no wake");
                None
            }
        }
    }

    fn cancel(&self, wake: i64) {
        match self.stores.cancel_wake(wake, now_ms()) {
            Ok(_) => self.links.changed.store(true, Ordering::SeqCst),
            Err(error) => tracing::warn!(%error, wake, "the wake of a job did not cancel"),
        }
    }
}

/// The id of a call input.
fn job_id(input: &Value) -> Result<String, AgentError> {
    input["job"]
        .as_str()
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| refuse("`job` must be a job id"))
}

/// The tools of `jobs`.
pub fn tools(jobs: &Arc<Jobs>) -> Vec<Arc<dyn Tool>> {
    vec![
        start_job(jobs),
        job_status(jobs),
        job_wait(jobs),
        job_cancel(jobs),
    ]
}

/// `start_job`: starts code in the background and returns its id.
fn start_job(jobs: &Arc<Jobs>) -> Arc<dyn Tool> {
    let start = Arc::clone(jobs);
    let network = if jobs.network() {
        "A job has network access."
    } else {
        "A job has no network."
    };
    let max = jobs.timeout_secs();
    FnTool::with_context(
        START_TOOL,
        format!(
            "Start a program in the background, such as a build or a test suite, and get a job \
             id at once. It takes what run_code takes, and the files of your workspace are \
             copied in, but a job writes no workspace file back. It runs for up to {max} \
             seconds. Use job_wait to wait for it, job_status to see it and job_cancel to stop \
             it. If your turn ends first, you wake when it ends. {network}"
        ),
        json!({
            "type": "object",
            "properties": {
                "runtime": {"type": "string", "enum": jobs.runtimes()},
                "code": {"type": "string", "description": "The whole program."},
                "args": {"type": "array", "items": {"type": "string"}, "description": "The argv after the program, one entry each."},
                "stdin": {"type": "string", "description": "Text for stdin."},
                "files": {
                    "type": "array",
                    "description": "More files for the work folder.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "path": {"type": "string"},
                            "text": {"type": "string"},
                            "base64": {"type": "string"},
                            "executable": {"type": "boolean"},
                        },
                        "required": ["path"],
                    },
                },
                "env": {"type": "object", "additionalProperties": {"type": "string"}},
                "timeout_secs": {"type": "integer", "minimum": 1, "maximum": max, "description": "A shorter wall clock than the job limit."},
            },
            "required": ["runtime", "code"],
        }),
        move |input, ctx| {
            let jobs = Arc::clone(&start);
            async move {
                let job: StartJob = serde_json::from_value(input)
                    .map_err(|error| refuse(format!("the job is not valid: {error}")))?;
                let id = jobs.start(&call_key(&ctx), job, &workspace_files(&ctx))?;
                Ok(json!({
                    "job": id.as_str(),
                    "state": "running",
                    "next": "Call job_wait to wait for it, or do other work and look later.",
                }))
            }
        },
    )
    .effect(jobs.effect())
    .uses_workspace()
    .shared()
}

/// `job_status`: one job, or every job.
fn job_status(jobs: &Arc<Jobs>) -> Arc<dyn Tool> {
    let status = Arc::clone(jobs);
    FnTool::new(
        "job_status",
        "See a background job: its state, how long it ran, and once it ended, its outcome and \
         the end of its stdout and stderr. With no id, list every job.",
        json!({
            "type": "object",
            "properties": {"job": {"type": "string", "description": "A job id from start_job."}},
        }),
        move |input| {
            let jobs = Arc::clone(&status);
            async move {
                if input["job"].is_null() {
                    return Ok(jobs.list());
                }
                jobs.status(&job_id(&input)?)
            }
        },
    )
    .effect(ToolEffect::ReadOnly)
    .idempotent()
    // The output of a job may hold outside text.
    .label(labels::UNTRUSTED_INPUT)
    .shared()
}

/// `job_wait`: waits for one job to end.
fn job_wait(jobs: &Arc<Jobs>) -> Arc<dyn Tool> {
    let wait = Arc::clone(jobs);
    FnTool::new(
        "job_wait",
        format!(
            "Wait for a background job to end, for at most `wait_secs` (up to {MAX_WAIT_SECS}). \
             It returns what job_status returns. If the job still runs, call it again."
        ),
        json!({
            "type": "object",
            "properties": {
                "job": {"type": "string", "description": "A job id from start_job."},
                "wait_secs": {"type": "integer", "minimum": 1, "maximum": MAX_WAIT_SECS, "description": "The longest wait. The default is the most."},
            },
            "required": ["job"],
        }),
        move |input| {
            let jobs = Arc::clone(&wait);
            async move {
                let id = job_id(&input)?;
                jobs.wait(&id, wait_for(littleguy_core::tool_args::whole_u64(&input["wait_secs"]))).await
            }
        },
    )
    .effect(ToolEffect::ReadOnly)
    .idempotent()
    .label(labels::UNTRUSTED_INPUT)
    .shared()
}

/// The wait of a `job_wait` call that asks for `asked` seconds: from one
/// second to [`MAX_WAIT_SECS`], the most when it asks for nothing.
#[must_use]
pub fn wait_for(asked: Option<u64>) -> Duration {
    Duration::from_secs(asked.unwrap_or(MAX_WAIT_SECS).clamp(1, MAX_WAIT_SECS))
}

/// `job_cancel`: stops a running job.
fn job_cancel(jobs: &Arc<Jobs>) -> Arc<dyn Tool> {
    let cancel = Arc::clone(jobs);
    FnTool::new(
        "job_cancel",
        "Stop a background job that still runs.",
        json!({
            "type": "object",
            "properties": {"job": {"type": "string", "description": "A job id from start_job."}},
            "required": ["job"],
        }),
        move |input| {
            let jobs = Arc::clone(&cancel);
            async move {
                let id = job_id(&input)?;
                let stopped = jobs.cancel(&id)?;
                Ok(json!({"job": id, "stopped": stopped}))
            }
        },
    )
    .effect(ToolEffect::Internal)
    // A second cancel of a job finds it ended and changes nothing more
    // (issue #474).
    .idempotent()
    .shared()
}

#[cfg(test)]
mod tests;
