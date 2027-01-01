//! Background jobs: code that runs outside a turn (ADR `background-jobs`).
//!
//! `start_job` takes what `run_code` takes and returns a job id at once.
//! The job runs on a task of the daemon, on the backend and the network of
//! `[sandbox]`, with the limits of `[jobs]`. `job_status`, `job_wait` and
//! `job_cancel` read, wait for and stop a job. A job that names a project
//! with a project Sprite runs there through zerg
//! (`crate::projects::sprite_jobs`), and needs no `[jobs]` section.
//!
//! A turn can end before its job ends. The end of a job then books a wake
//! through a [`Waker`], so the assistant looks at the outcome on its own. A
//! status or a wait that sees the end first cancels that wake.
//!
//! The registry lives in memory. The engine kills each job process in the
//! sandbox when the daemon stops, so no such job outlives the daemon. A job
//! on a project Sprite goes on, and the next daemon follows it again
//! (`littleguy_stores::kept_jobs`). An id carries the start time of the
//! daemon, so an old id never names a new job.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::future::Future;
#[cfg(feature = "project-sprite")]
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use autumn_harvest::sandbox::{
    IDEMPOTENCY_KEY_ENV, IsolationLevel, NetworkPolicy, RunOptions, RunStatus, SandboxFile,
    SandboxOutcome, SandboxRequest, SandboxRuntime,
};
use autumn_harvest_agent::flow::labels;
use autumn_harvest_agent::{AgentError, FnTool, Tool, ToolContext, ToolEffect};
use jiff::Timestamp;
use littleguy_core::call_key;
pub use littleguy_stores::kept_jobs::{JobId, KEPT_ENDED};
#[cfg(feature = "project-sprite")]
use littleguy_stores::{SqliteStores, kept_jobs::KeptJob};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::sandbox::work_files::{self, Picked};

/// The name of the tool that starts a job. The approval gate holds it as
/// it holds `run_code`.
pub const START_TOOL: &str = crate::sandbox::JOB_TOOL;

/// The longest wait of one `job_wait` call, in seconds. The engine stops
/// a tool call after its tool timeout. A wait ends one minute before it,
/// so the call returns the view in time.
pub const MAX_WAIT_SECS: u64 = autumn_harvest_agent::harness::DEFAULT_TOOL_TIMEOUT
    .as_secs()
    .saturating_sub(60);

/// The longest wait of one `job_wait` call when a wake tells of the end, in
/// seconds. A longer one holds up the assistant for nothing.
pub const ALERTED_WAIT_SECS: u64 = 60;

/// What the assistant does while a job runs, when a wake tells of its end.
pub const ALERT: &str = "You wake when it ends. Go on with other work, or end your turn now. Do \
     not wait for it.";

/// What the assistant does while a job runs, when no wake comes.
pub const NO_ALERT: &str = "Call job_wait to wait for it, or do other work and look later.";

/// The characters of the end of each stream that a status shows.
pub const TAIL_CHARS: usize = 16 * 1024;

/// Books and cancels the wake that tells a conversation that a job ended.
pub trait Waker: Send + Sync + fmt::Debug {
    /// The side thread that hears the wake, or `None` for the main chat.
    fn thread(&self) -> Option<littleguy_core::SubthreadId> {
        None
    }

    /// Books a wake for the call `key`, whose job `job` ended as `about`
    /// says. Returns its id, or `None` when no wake was booked. `about` can
    /// hold text from outside.
    fn book(&self, key: &str, job: &JobId, about: &str) -> Option<i64>;

    /// Whether a failed booking can succeed on reload.
    #[cfg(feature = "project-sprite")]
    fn retry_booking(&self) -> bool {
        true
    }

    /// Refresh any cached plan after a stored wake changes.
    #[cfg(feature = "project-sprite")]
    fn refresh(&self) {}

    /// Cancels the wake `wake`.
    fn cancel(&self, wake: i64);
}

/// How a job ended.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ended {
    /// `exited 0`, `signal 9`, `timed out`, `cancelled` or `failed: ...`.
    pub outcome: String,
    /// The exit code, for a job that exited.
    pub exit_code: Option<i32>,
    /// The end of stdout. A job on a project Sprite writes stderr here too,
    /// in the order that it came.
    pub stdout: String,
    /// The end of stderr.
    pub stderr: String,
    /// Whether stdout lost bytes, to the limit or to the tail.
    pub stdout_cut: bool,
    /// Whether stderr lost bytes, to the limit or to the tail.
    pub stderr_cut: bool,
    /// The path of the whole output on a project Sprite.
    pub log: Option<String>,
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
            log: None,
            at_ms,
        }
    }

    /// The end of a run that did not finish: `outcome` says why.
    pub const fn without_output(outcome: String, at_ms: i64) -> Self {
        Self {
            outcome,
            exit_code: None,
            stdout: String::new(),
            stderr: String::new(),
            stdout_cut: false,
            stderr_cut: false,
            log: None,
            at_ms,
        }
    }
}

/// The last [`TAIL_CHARS`] characters of `text`, and whether that cut any.
pub fn tail(text: &str) -> (String, bool) {
    let count = text.chars().count();
    if count <= TAIL_CHARS {
        return (text.to_owned(), false);
    }
    (text.chars().skip(count - TAIL_CHARS).collect(), true)
}

/// One job in the registry.
#[derive(Debug)]
struct Job {
    /// A list in another conversation must not silence this job.
    thread: Option<littleguy_core::SubthreadId>,
    /// The count of its start. Ids sort as text, so this gives the order.
    seq: u64,
    runtime: String,
    /// The project of a job on a project Sprite.
    project: Option<String>,
    started_ms: i64,
    cancel: CancellationToken,
    /// The end of the output so far, for a job that shows it.
    live: watch::Receiver<String>,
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

/// What a new job is called in the registry.
#[derive(Debug)]
pub struct Entry {
    /// Its runtime.
    pub runtime: String,
    /// The project of a job on a project Sprite.
    pub project: Option<String>,
    /// Who hears of its end. `None` is the waker of the registry, which
    /// wakes the main chat.
    pub waker: Option<Arc<dyn Waker>>,
    /// The side thread that started it. A wake of the main chat names it.
    pub thread: Option<u64>,
}

/// The id and the start of a job that an older daemon started.
#[derive(Debug)]
struct Resumed {
    id: JobId,
    started_ms: i64,
}

/// What the work of a job shares with the registry.
#[derive(Debug)]
pub struct Work {
    /// The id of the job.
    #[cfg(feature = "project-sprite")]
    pub id: JobId,
    /// Cancelled when `job_cancel` stops the job.
    pub cancel: CancellationToken,
    /// Takes the end of the output so far.
    #[cfg(feature = "project-sprite")]
    pub live: watch::Sender<String>,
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
    /// The sandbox of `[jobs]`. `None` when the jobs run on project Sprites
    /// only.
    runtime: Option<Arc<SandboxRuntime>>,
    running: usize,
    prefix: String,
    next: AtomicU64,
    registry: Mutex<Registry>,
    /// The waker of each job end from now on. A reload sets it, because
    /// `[tools] plans` can change without a restart.
    waker: Mutex<Option<Arc<dyn Waker>>>,
    /// The store of the running jobs on project Sprites.
    #[cfg(feature = "project-sprite")]
    stores: OnceLock<Arc<SqliteStores>>,
    hold: bool,
}

/// What a `start_job` call asks for.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StartJob {
    /// The project whose project Sprite runs the job.
    #[serde(default)]
    pub project: Option<String>,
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
    /// The workspace files and folders to copy in. `None` is the whole
    /// workspace, when it fits.
    #[serde(default)]
    pub workspace: Option<Vec<String>>,
    /// A wall clock shorter than the job limit, in seconds.
    #[serde(default, deserialize_with = "whole_secs")]
    pub timeout_secs: Option<u64>,
}

impl StartJob {
    /// The request of the sandbox, with no workspace file yet.
    fn into_request(self) -> SandboxRequest {
        let mut request = SandboxRequest::new(&self.runtime, self.code);
        request.args = self.args;
        request.stdin = self.stdin;
        request.env = self.env;
        request.limits.timeout_ms = self.timeout_secs.map(|secs| secs.saturating_mul(1000));
        request.files = self.files;
        request
    }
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

/// A refusal of a call that changed nothing.
pub fn refuse(message: impl Into<String>) -> AgentError {
    littleguy_core::refusal::refused(message)
}

pub fn now_ms() -> i64 {
    Timestamp::now().as_millisecond()
}

fn lock(registry: &Mutex<Registry>) -> std::sync::MutexGuard<'_, Registry> {
    registry.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Jobs {
    /// The jobs on `runtime` and on project Sprites, at most `running` at
    /// once. `waker` books the wake at the end of a job. With `hold`, a running job holds the
    /// Sprite (ADR 0051).
    #[must_use]
    pub fn new(
        runtime: Option<Arc<SandboxRuntime>>,
        running: u32,
        waker: Option<Arc<dyn Waker>>,
        hold: bool,
    ) -> Self {
        // Avoid reusing cached ids on a restart in the same second.
        let start =
            getrandom::u64().unwrap_or_else(|_| u64::try_from(now_ms()).unwrap_or_default());
        Self {
            runtime,
            running: usize::try_from(running).unwrap_or(1).max(1),
            prefix: base36(start),
            next: AtomicU64::new(1),
            registry: Mutex::default(),
            waker: Mutex::new(waker),
            #[cfg(feature = "project-sprite")]
            stores: OnceLock::new(),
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

    /// Whether a job may run in the sandbox of `[jobs]`.
    #[must_use]
    pub const fn has_sandbox(&self) -> bool {
        self.runtime.is_some()
    }

    /// The runtimes that a job in the sandbox may name.
    #[must_use]
    pub fn runtimes(&self) -> Vec<String> {
        self.runtime.as_ref().map_or_else(Vec::new, |runtime| {
            runtime.policy().runtimes.keys().cloned().collect()
        })
    }

    /// The longest wall clock of a job in the sandbox, in seconds.
    #[must_use]
    pub fn timeout_secs(&self) -> u64 {
        self.runtime.as_ref().map_or(0, |runtime| {
            runtime.policy().max_limits.wall_clock_ms / 1000
        })
    }

    /// What a job in the sandbox can change: as `run_code` on the same
    /// backend. Code in a microVM with no network changes only its sandbox.
    /// Code in a host process can change host files. Code with a network
    /// acts outside.
    #[must_use]
    pub fn effect(&self) -> ToolEffect {
        self.runtime
            .as_ref()
            .map_or(ToolEffect::Internal, |runtime| {
                match runtime.policy().network {
                    NetworkPolicy::Allow => ToolEffect::External,
                    NetworkPolicy::Deny if runtime.isolation() >= IsolationLevel::MicroVm => {
                        ToolEffect::Internal
                    }
                    NetworkPolicy::Deny => ToolEffect::Write,
                }
            })
    }

    /// Whether a job in the sandbox may use the network.
    #[must_use]
    pub fn network(&self) -> bool {
        self.runtime
            .as_ref()
            .is_some_and(|runtime| runtime.policy().network == NetworkPolicy::Allow)
    }

    /// The files of the workspace of `ctx` that go with `job`.
    ///
    /// # Errors
    ///
    /// Returns a refusal when the files that `job` names are missing or do
    /// not fit.
    fn pick(&self, job: &StartJob, ctx: &ToolContext) -> Result<Picked, AgentError> {
        let (Some(runtime), Some(workspace)) = (&self.runtime, &ctx.workspace) else {
            return Ok(Picked::default());
        };
        let request = job.clone().into_request();
        workspace.with(|workspace| {
            work_files::pick(
                runtime.policy(),
                &request,
                workspace.files(),
                job.workspace.as_deref(),
                false,
            )
        })
    }

    /// Starts `job` for the call `key`, with the files of `workspace`
    /// first. Returns its id at once. A second call with the same key
    /// returns the first job.
    ///
    /// # Errors
    ///
    /// Returns a refusal when `running` jobs run already, or the
    /// timeout passes the job limit.
    pub fn start(
        self: &Arc<Self>,
        key: &str,
        job: StartJob,
        workspace: &[SandboxFile],
        waker: Option<Arc<dyn Waker>>,
    ) -> Result<JobId, AgentError> {
        let Some(runtime) = self.runtime.clone() else {
            return Err(refuse(
                "name `project`: without [jobs], a job runs only on a project Sprite",
            ));
        };
        let max = self.timeout_secs();
        if let Some(timeout) = job.timeout_secs
            && (timeout == 0 || timeout > max)
        {
            return Err(refuse(format!(
                "`timeout_secs` is {timeout}; a job runs from 1 to {max} seconds"
            )));
        }
        if !runtime.policy().runtimes.contains_key(&job.runtime) {
            return Err(refuse(format!(
                "`{}` is not a runtime. Runtimes: {}",
                job.runtime,
                self.runtimes().join(", ")
            )));
        }
        let mut request = job.into_request();
        for file in workspace {
            if request.files.iter().all(|given| given.path != file.path) {
                request.files.push(file.clone());
            }
        }
        let entry = Entry {
            runtime: request.runtime.clone(),
            project: None,
            waker,
            thread: None,
        };
        let mut options = RunOptions::default();
        options
            .engine_env
            .insert(IDEMPOTENCY_KEY_ENV.to_owned(), key.to_owned());
        self.enter(key, entry, |work| async move {
            let ran = runtime.run_with(&request, options, &work.cancel).await;
            Some(match ran {
                Ok(outcome) => Ended::of(&outcome, now_ms()),
                Err(_) if work.cancel.is_cancelled() => {
                    Ended::without_output(String::from("cancelled"), now_ms())
                }
                Err(error) => {
                    Ended::without_output(format!("failed: {}", error.message()), now_ms())
                }
            })
        })
    }

    /// Adds the job `entry` for the call `key`, and runs `work` on a task of
    /// the daemon. Returns its id at once. `work` returns the end of the
    /// job, or `None` for a job that never started, which leaves the
    /// registry. A second call with the same key returns the first job and
    /// drops `work`.
    ///
    /// # Errors
    ///
    /// Returns a refusal when `running` jobs run already.
    pub fn enter<F, Fut>(
        self: &Arc<Self>,
        key: &str,
        entry: Entry,
        work: F,
    ) -> Result<JobId, AgentError>
    where
        F: FnOnce(Work) -> Fut,
        Fut: Future<Output = Option<Ended>> + Send + 'static,
    {
        self.enter_as(key, entry, None, work)
    }

    /// Replay a completed job before looking up its project.
    ///
    /// # Errors
    ///
    /// Returns an error if the saved result cannot be read.
    #[cfg(feature = "project-sprite")]
    pub fn replay_end(&self, kept: &KeptJob, entry: &Entry) -> Result<bool, AgentError> {
        // A stop between saving the result and forgetting the running row
        // leaves both. Replay only the keyed wake, never the remote poll.
        if let Some(stores) = self.stores.get()
            && let Some(result) = stores.job_result(&kept.id)?
        {
            let note = end_note(entry);
            if let Some(bell) = entry.waker.clone().or_else(|| self.waker()) {
                let about = end_message(
                    &kept.id,
                    &note,
                    result["outcome"].as_str().unwrap_or("ended"),
                    result["log"].as_str(),
                );
                if bell
                    .book(
                        &format!("{}{}", littleguy_stores::kept_jobs::END_KEY, kept.call),
                        &kept.id,
                        &about,
                    )
                    .is_none()
                    && bell.retry_booking()
                {
                    // Retry on reload. An archived side thread, by contrast,
                    // will never accept a wake.
                    return Ok(true);
                }
            }
            self.forget(&kept.id);
            return Ok(true);
        }
        Ok(false)
    }

    /// Goes on with the job `kept` of an older daemon, with its id. The
    /// bound on running jobs does not hold it: it runs already.
    ///
    /// # Errors
    ///
    /// None today: the bound is the one refusal of a new job.
    #[cfg(feature = "project-sprite")]
    pub fn resume<F, Fut>(
        self: &Arc<Self>,
        kept: &KeptJob,
        entry: Entry,
        work: F,
    ) -> Result<JobId, AgentError>
    where
        F: FnOnce(Work) -> Fut,
        Fut: Future<Output = Option<Ended>> + Send + 'static,
    {
        let resumed = Resumed {
            id: kept.id.clone(),
            started_ms: kept.started_ms,
        };
        self.enter_as(kept.call.as_str(), entry, Some(resumed), work)
    }

    /// Keeps the running jobs on project Sprites in `stores`. A later call
    /// changes nothing. The store is apart from the waker: a job outlives a
    /// restart also where no wake comes.
    #[cfg(feature = "project-sprite")]
    pub fn keep_in(&self, stores: Arc<SqliteStores>) {
        self.stores.set(stores).ok();
    }

    /// Whether a store keeps the running jobs.
    #[cfg(feature = "project-sprite")]
    #[must_use]
    pub fn is_kept(&self) -> bool {
        self.stores.get().is_some()
    }

    /// The jobs of an older daemon that this one does not follow yet.
    #[cfg(feature = "project-sprite")]
    #[must_use]
    pub fn lost(&self) -> Vec<KeptJob> {
        let Some(stores) = self.stores.get() else {
            return Vec::new();
        };
        let mut kept = stores.kept_jobs().unwrap_or_else(|error| {
            tracing::warn!(%error, "the kept jobs were not read");
            Vec::new()
        });
        let registry = lock(&self.registry);
        kept.retain(|job| !registry.jobs.contains_key(&job.id));
        drop(registry);
        kept
    }

    /// Keeps the running job `job` for the next daemon.
    #[cfg(feature = "project-sprite")]
    pub fn keep(&self, job: &KeptJob) {
        if let Some(stores) = self.stores.get()
            && let Err(error) = stores.keep_job(job)
        {
            tracing::warn!(%error, job = %job.id, "a restart will lose this job");
        }
    }

    /// Forgets the kept job `id`.
    #[cfg(feature = "project-sprite")]
    pub fn forget(&self, id: &JobId) {
        if let Some(stores) = self.stores.get()
            && let Err(error) = stores.forget_job(id)
        {
            tracing::warn!(%error, job = %id, "an ended job stays in the store");
        }
    }

    /// [`Self::enter`], with the id and the start of `resumed`.
    fn enter_as<F, Fut>(
        self: &Arc<Self>,
        key: &str,
        entry: Entry,
        resumed: Option<Resumed>,
        work: F,
    ) -> Result<JobId, AgentError>
    where
        F: FnOnce(Work) -> Fut,
        Fut: Future<Output = Option<Ended>> + Send + 'static,
    {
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
        if resumed.is_none() && running.len() >= self.running {
            return Err(refuse(format!(
                "{} jobs run already, the most at once: {}. Start this one after one of them \
                 ends, or stop one with job_cancel",
                running.len(),
                running.join(", ")
            )));
        }
        let seq = self.next.fetch_add(1, Ordering::SeqCst);
        let Resumed { id, started_ms } = resumed.unwrap_or_else(|| Resumed {
            id: JobId::new(format!("{}-{seq}", self.prefix)),
            started_ms: now_ms(),
        });
        let end_note = end_note(&entry);
        let cancel = CancellationToken::new();
        let (sender, end) = watch::channel(None);
        #[cfg(feature = "project-sprite")]
        let (live_sender, live) = watch::channel(String::new());
        // Without project Sprites, no job shows output while it runs.
        #[cfg(not(feature = "project-sprite"))]
        let live = watch::channel(String::new()).1;
        registry.jobs.insert(
            id.clone(),
            Job {
                thread: entry.waker.as_deref().and_then(Waker::thread),
                seq,
                runtime: entry.runtime,
                project: entry.project,
                started_ms,
                cancel: cancel.clone(),
                live,
                end,
                wake: None,
                seen: false,
            },
        );
        registry.by_call.insert(key.to_owned(), id.clone());
        prune(&mut registry);
        drop(registry);
        let jobs = Arc::clone(self);
        let waker = entry.waker;
        let (task_id, task_key) = (id.clone(), key.to_owned());
        let work = work(Work {
            #[cfg(feature = "project-sprite")]
            id: id.clone(),
            cancel,
            #[cfg(feature = "project-sprite")]
            live: live_sender,
        });
        let names = (task_id, task_key, end_note);
        tokio::spawn(async move { jobs.run(names, waker, work, sender).await });
        tracing::info!(job = %id, "a job started");
        Ok(id)
    }

    /// Runs one job to its end, then records the end and books the wake.
    async fn run(
        &self,
        (id, key, note): (JobId, String, String),
        waker: Option<Arc<dyn Waker>>,
        work: impl Future<Output = Option<Ended>> + Send,
        sender: watch::Sender<Option<Ended>>,
    ) {
        let hold = if self.hold {
            crate::sprite_task::Hold::start(&format!("lg-job-{id}")).await
        } else {
            None
        };
        let ended = work.await;
        drop(hold);
        let Some(ended) = ended else {
            let mut registry = lock(&self.registry);
            registry.jobs.remove(&id);
            registry.by_call.retain(|_, kept| *kept != id);
            drop(registry);
            return;
        };
        tracing::info!(job = %id, outcome = %ended.outcome, "a job ended");
        let about = end_message(&id, &note, &ended.outcome, ended.log.as_deref());
        #[cfg(feature = "project-sprite")]
        if let Some(stores) = self.stores.get() {
            let result = lock(&self.registry)
                .jobs
                .get(&id)
                .filter(|job| job.project.is_some())
                .map(|job| view(id.as_str(), job, Some(&ended), now_ms()));
            if let Some(result) = result
                && let Err(error) = stores.save_job_result(&id, &key, &result)
            {
                tracing::warn!(%error, job = %id, "a restart will lose this result");
            }
        }
        sender.send_replace(Some(ended));
        self.tell(&id, &key, waker, &about);
        // The wake is booked first. So a stop between the two tells twice at
        // the most, and the key of the wake stops that.
        #[cfg(feature = "project-sprite")]
        self.forget(&id);
    }

    /// Books the wake at the end of the job `id`, unless a status or a wait
    /// showed the end.
    fn tell(&self, id: &JobId, key: &str, bell: Option<Arc<dyn Waker>>, about: &str) {
        let Some(bell) = bell.or_else(|| self.waker()) else {
            return;
        };
        if lock(&self.registry).jobs.get(id).is_none_or(|job| job.seen) {
            return;
        }
        let wake = bell
            .book(
                &format!("{}{key}", littleguy_stores::kept_jobs::END_KEY),
                id,
                about,
            )
            .map(|id| Booked { id, by: bell });
        let mut registry = lock(&self.registry);
        match (registry.jobs.get_mut(id), wake) {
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
    /// pending wake, including after a restart.
    ///
    /// # Errors
    ///
    /// Returns a refusal for an unknown id, or an error if the lookup fails.
    pub fn status(&self, id: &str) -> Result<Value, AgentError> {
        let key = JobId::new(id);
        let mut registry = lock(&self.registry);
        let Some(job) = registry.jobs.get_mut(&key) else {
            drop(registry);
            #[cfg(feature = "project-sprite")]
            if let Some(stores) = self.stores.get()
                && let Some(result) = stores.job_result(&key)?
            {
                if let Err(error) = stores.acknowledge_job(&key, now_ms()) {
                    tracing::warn!(%error, job = %id, "the wake of a job did not cancel");
                }
                if let Some(bell) = self.waker() {
                    bell.refresh();
                }
                return Ok(result);
            }
            return Err(refuse(format!(
                "no job `{id}`. A restart of lg drops sandbox jobs. Old results expire. \
                 job_status with no id lists the jobs"
            )));
        };
        // One snapshot gives the view and the acknowledgement. The job task
        // sends its end before it takes the registry lock. So a second read
        // can see an end that the view does not show.
        let end = job.end.borrow().clone();
        let view = view(id, job, end.as_ref(), now_ms());
        #[cfg(feature = "project-sprite")]
        let retire = end.is_some() && job.project.is_some() && !job.seen;
        let wake = acknowledge(job, end.as_ref());
        drop(registry);
        if let Some(wake) = wake {
            wake.cancel();
        }
        #[cfg(feature = "project-sprite")]
        if retire {
            self.forget(&key);
        }
        Ok(view)
    }

    /// A short view of every job, newest first. Acknowledge only the
    /// ends shown for `thread`.
    #[must_use]
    pub fn list(&self, thread: Option<littleguy_core::SubthreadId>) -> Value {
        let now = now_ms();
        let mut wakes = Vec::new();
        let mut registry = lock(&self.registry);
        let mut newest: Vec<_> = registry.jobs.iter_mut().collect();
        newest.sort_by_key(|(_, job)| std::cmp::Reverse(job.seq));
        let jobs: Vec<Value> = newest
            .into_iter()
            .map(|(id, job)| {
                let end = job.end.borrow();
                if job.thread == thread && end.is_some() {
                    job.seen = true;
                    wakes.extend(job.wake.take());
                }
                json!({
                    "job": id.as_str(),
                    "runtime": job.runtime,
                    "project": job.project,
                    "state": end.as_ref().map_or("running", |_| "ended"),
                    "outcome": end.as_ref().map(|end| end.outcome.clone()),
                    "seconds": seconds(job.started_ms, end.as_ref().map_or(now, |end| end.at_ms)),
                })
            })
            .collect();
        drop(registry);
        for wake in wakes {
            wake.cancel();
        }
        json!({"jobs": jobs, "running_max": self.running})
    }

    /// Waits for the job `id` to end, for at most `wait`, then returns its
    /// view.
    ///
    /// # Errors
    ///
    /// Returns a refusal for an unknown id, or an error if the lookup fails.
    pub async fn wait(&self, id: &str, wait: Duration) -> Result<Value, AgentError> {
        let end = lock(&self.registry)
            .jobs
            .get(&JobId::new(id))
            .map(|job| job.end.clone());
        let Some(mut end) = end else {
            return self.status(id);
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
    /// Returns a refusal for an id that the registry does not hold.
    pub fn cancel(&self, id: &str) -> Result<bool, AgentError> {
        let found = lock(&self.registry)
            .jobs
            .get(&JobId::new(id))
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

/// What the wake at the end of a job says about it: its project, and the
/// side thread that started it.
fn end_note(entry: &Entry) -> String {
    let project = entry
        .project
        .as_ref()
        .map_or_else(String::new, |project| format!(" in {project}"));
    let thread = entry.thread.map_or_else(String::new, |seat| {
        format!(", which your side thread #{seat} started,")
    });
    format!("{project}{thread}")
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
    let mut view = end.map_or_else(
        || {
            let live = job.live.borrow().clone();
            let mut view = json!({
                "job": id,
                "runtime": job.runtime,
                "state": "running",
                "seconds": seconds(job.started_ms, now),
            });
            if job.project.is_some() {
                view["output_so_far"] = json!(live);
                view["note"] = json!("Call job_wait to wait for its end.");
            } else {
                view["note"] =
                    json!("A job shows its output when it ends. Call job_wait to wait for it.");
            }
            view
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
    );
    if let Some(project) = &job.project {
        view["project"] = json!(project);
        if let Some(log) = end.and_then(|end| end.log.as_deref()) {
            view["log"] = json!(log);
        }
    }
    view
}

/// The same wake message for a new or a recovered result.
fn end_message(id: &JobId, note: &str, outcome: &str, log: Option<&str>) -> String {
    let log = log.map_or_else(String::new, |log| {
        format!(" The project Sprite keeps the whole output in {log}.")
    });
    format!(
        "Background job {id}{note} ended: {outcome}. Call job_status with this id to see its \
             output.{log}",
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
    #[cfg(feature = "project-sprite")]
    fn refresh(&self) {
        self.links.changed.store(true, Ordering::SeqCst);
    }

    fn book(&self, key: &str, _: &JobId, about: &str) -> Option<i64> {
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

/// Where `start_job` may start a job under the config now. The registry
/// stays through a reload, so it does not say this.
#[derive(Debug, Default)]
pub struct Places {
    /// Whether the config has a `[jobs]` section.
    pub sandbox: bool,
    /// Whether a wake tells this conversation that a job ended.
    pub alerts: bool,
    /// The projects, when one has a project Sprite.
    #[cfg(feature = "project-sprite")]
    pub projects: Option<Arc<crate::projects::Projects>>,
    /// Who hears of the end of each job started here. `None` is the main
    /// chat.
    pub waker: Option<Arc<dyn Waker>>,
}

/// The tools of `jobs`, which start in `places`.
pub fn tools(jobs: &Arc<Jobs>, places: &Places) -> Vec<Arc<dyn Tool>> {
    let start = start_job(jobs, places);
    #[cfg(all(feature = "house-rules", feature = "project-sprite"))]
    let start = match &places.projects {
        Some(projects) => crate::projects::house_rules::ruled(start, projects),
        None => start,
    };
    vec![
        start,
        job_status(jobs, places),
        job_wait(jobs, places.alerts),
        job_cancel(jobs),
    ]
}

/// The view `view` of a job for a conversation. While the job runs and a
/// wake tells of its end, the view says so.
pub fn told(mut view: Value, alerts: bool) -> Value {
    if alerts && view["state"] == "running" {
        view["note"] = json!(ALERT);
    }
    view
}

/// What `start_job` says of a job in the sandbox.
fn sandbox_text(jobs: &Jobs) -> String {
    let network = if jobs.network() {
        "A job has network access."
    } else {
        "A job has no network."
    };
    let room = jobs
        .runtime
        .as_ref()
        .map(|runtime| format!(" {}", work_files::told(runtime.policy(), false)))
        .unwrap_or_default();
    format!(
        "It takes what run_code takes, and the files of your workspace are copied in, but a job \
         writes no workspace file back.{room} It runs for up to {} seconds. {network}",
        jobs.timeout_secs()
    )
}

/// The input schema of `start_job` in the sandbox, or with no sandbox, the
/// keys that a project Sprite takes.
fn start_schema(jobs: &Jobs, sandbox: bool) -> Value {
    let mut schema = json!({
        "type": "object",
        "properties": {
            "runtime": {"type": "string"},
            "code": {"type": "string", "description": "The whole program."},
        },
        "required": ["runtime", "code"],
    });
    if sandbox {
        let properties = &mut schema["properties"];
        properties["runtime"]["enum"] = json!(jobs.runtimes());
        properties["args"] = json!({"type": "array", "items": {"type": "string"}, "description": "The argv after the program, one entry each."});
        properties["stdin"] = json!({"type": "string", "description": "Text for stdin."});
        properties["files"] = json!({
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
        });
        properties[work_files::KEY] = work_files::schema();
        properties["env"] = json!({"type": "object", "additionalProperties": {"type": "string"}});
        properties["timeout_secs"] = json!({"type": "integer", "minimum": 1, "maximum": jobs.timeout_secs(), "description": "A shorter wall clock than the job limit."});
    }
    schema
}

/// `start_job`: starts code in the background and returns its id.
fn start_job(jobs: &Arc<Jobs>, places: &Places) -> Arc<dyn Tool> {
    let start = Arc::clone(jobs);
    let alerts = places.alerts;
    #[cfg(feature = "project-sprite")]
    let projects = places.projects.clone();
    let waker = places.waker.clone();
    let sandbox = places.sandbox && jobs.has_sandbox();
    let place = if sandbox {
        sandbox_text(jobs)
    } else {
        String::new()
    };
    let schema = start_schema(jobs, sandbox);
    let effect = jobs.effect();
    #[cfg(feature = "project-sprite")]
    let (place, schema, effect) = match &projects {
        Some(projects) => {
            let (place, schema) =
                crate::projects::sprite_jobs::describe(projects, sandbox, place, schema);
            (place, schema, ToolEffect::External)
        }
        None => (place, schema, effect),
    };
    let tool = FnTool::with_context(
        START_TOOL,
        format!(
            "Start a program in the background, such as a build or a test suite, and get a job \
             id at once. Use job_status to see it and job_cancel to stop it. {} {place}",
            if alerts { ALERT } else { NO_ALERT }
        ),
        schema,
        move |input, ctx| {
            let jobs = Arc::clone(&start);
            #[cfg(feature = "project-sprite")]
            let projects = projects.clone();
            let waker = waker.clone();
            async move {
                let job: StartJob = serde_json::from_value(input)
                    .map_err(|error| refuse(format!("the job is not valid: {error}")))?;
                let mut note = None;
                let id = if job.project.is_some() {
                    #[cfg(feature = "project-sprite")]
                    let started = match &projects {
                        Some(projects) => {
                            crate::projects::sprite_jobs::start(&jobs, projects, job, &ctx, waker)
                                .await
                        }
                        None => Err(refuse(NO_PROJECT_SPRITE)),
                    };
                    #[cfg(not(feature = "project-sprite"))]
                    let started = Err(refuse(NO_PROJECT_SPRITE));
                    started?
                } else if sandbox {
                    let picked = jobs.pick(&job, &ctx)?;
                    note = picked.note;
                    let files = work_files::to_sandbox(&picked.files);
                    jobs.start(&call_key(&ctx), job, &files, waker)?
                } else {
                    return Err(refuse(
                        "name `project`: without [jobs], a job runs only on a project Sprite",
                    ));
                };
                let mut started = json!({
                    "job": id.as_str(),
                    "state": "running",
                    "next": if alerts { ALERT } else { NO_ALERT },
                });
                if let Some(note) = note {
                    started["note"] = json!(note);
                }
                Ok(started)
            }
        },
    )
    .effect(effect);
    if sandbox {
        tool.uses_workspace().shared()
    } else {
        tool.shared()
    }
}

/// The refusal of a job that names a project when no project has a project
/// Sprite.
const NO_PROJECT_SPRITE: &str = "no project here has a project Sprite, so leave `project` out";

/// `job_status`: one job, or every job.
fn job_status(jobs: &Arc<Jobs>, places: &Places) -> Arc<dyn Tool> {
    let alerts = places.alerts;
    let thread = places.waker.as_deref().and_then(Waker::thread);
    let status = Arc::clone(jobs);
    FnTool::new(
        "job_status",
        "See a background job: its state, how long it ran, and once it ended, its outcome and \
         the end of its stdout and stderr. A job on a project Sprite shows the end of its \
         output while it runs too. With no id, list every job and cancel pending wakes for \
         ended jobs of this conversation.",
        json!({
            "type": "object",
            "properties": {"job": {"type": "string", "description": "A job id from start_job."}},
            "additionalProperties": false,
        }),
        move |input| {
            let jobs = Arc::clone(&status);
            async move {
                if input == json!({}) {
                    return Ok(jobs.list(thread));
                }
                Ok(told(jobs.status(&job_id(&input)?)?, alerts))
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
fn job_wait(jobs: &Arc<Jobs>, alerts: bool) -> Arc<dyn Tool> {
    let wait = Arc::clone(jobs);
    let most = if alerts {
        ALERTED_WAIT_SECS
    } else {
        MAX_WAIT_SECS
    };
    let then = if alerts {
        "If the job still runs, do not call it again: you wake when the job ends, so go on with \
         other work or end your turn."
    } else {
        "If the job still runs, call it again."
    };
    FnTool::new(
        "job_wait",
        format!(
            "Wait for a background job to end, for at most `wait_secs` (up to {most}). It \
             returns what job_status returns. {then}"
        ),
        json!({
            "type": "object",
            "properties": {
                "job": {"type": "string", "description": "A job id from start_job."},
                "wait_secs": {"type": "integer", "minimum": 1, "maximum": most, "description": "The longest wait. The default is the most."},
            },
            "required": ["job"],
        }),
        move |input| {
            let jobs = Arc::clone(&wait);
            async move {
                let id = job_id(&input)?;
                let asked = littleguy_core::tool_args::whole_u64(&input["wait_secs"]);
                Ok(told(jobs.wait(&id, wait_for(asked, most)).await?, alerts))
            }
        },
    )
    .effect(ToolEffect::ReadOnly)
    .idempotent()
    .label(labels::UNTRUSTED_INPUT)
    .shared()
}

/// The wait of a `job_wait` call that asks for `asked` seconds: from one
/// second to `most`, the most when it asks for nothing.
#[must_use]
pub fn wait_for(asked: Option<u64>, most: u64) -> Duration {
    Duration::from_secs(asked.unwrap_or(most).clamp(1, most))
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
