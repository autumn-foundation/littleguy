//! The side threads of a running assistant (ADR
//! `a-littleguy-has-side-threads`).
//!
//! Each thread has its own small runtime file and, while a turn runs, its
//! own [`Daemon`] in a task of this process. So the main chat and each
//! thread run at the same time, and an idle thread is only rows on disk. A
//! request opens the daemon of its thread, and the daemon closes when no
//! request holds it. After a message of the owner it stays open for
//! [`LINGER`], so the next message finds it (ADR
//! `a-thread-stays-open-for-the-next-message`). A read of a thread opens no
//! daemon.
//!
//! The daemons share what the assistant is: the config, the models, the
//! tools, the memory and the sandboxes. Each one keeps its own marks: the
//! wait for a decision, outside text, who watches the run, and the usage.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, RwLock, Weak};
use std::time::Duration;

use anyhow::{Context as _, Result};
use autumn_harvest_agent::{
    AGENT_WORKFLOW_NAME, AgentHarness, AgentId, AgentModel, ProfileRead, WorkspaceMount, sqlite,
};
use littleguy_core::subthread::{Event, Marks, Phase, keeps_profile, reads_again};
use littleguy_core::thread_model::ThreadModel;
use littleguy_core::{ASSISTANT_KIND, Config, SubthreadId};
use littleguy_stores::SqliteStores;
use littleguy_stores::runtime_reads::RuntimeReads;
use littleguy_stores::runtime_state::StateReader;
use littleguy_stores::subthreads::{Moved, Opener, Subthread, TurnEnd};
use tokio::sync::{Notify, mpsc, oneshot, watch};

use super::conversation::{Conversation, spine_of};
use super::reads::View;
use super::{Daemon, Extras, Handle, Job, Sent, live};
use crate::protocol::{
    ApprovalEntry, AskingSubthread, Request, Response, SubthreadEntry, SubthreadOpener,
    SubthreadPhase,
};
use crate::subthreads::lookup::MainChat;
use crate::subthreads::{Files, Models, Seat, name_from, system_tail};

#[cfg(feature = "thread-connects")]
mod connects;
#[cfg(feature = "thread-go-on")]
mod early;
mod files;
pub(super) mod handoff;
#[cfg(feature = "thread-notices")]
mod notices;
mod report;
#[cfg(feature = "self-debug")]
mod spend;
pub(super) mod tools;
#[cfg(feature = "thread-resend")]
mod unanswered;
#[cfg(any(feature = "jobs", feature = "projects"))]
mod wakes;

#[cfg(feature = "thread-notices")]
pub(super) use notices::beside as press_beside;
#[cfg(all(feature = "jobs", any(test, feature = "project-sprite")))]
pub(super) use wakes::JobBell;

/// The folder of the threads, beside the database of the main chat.
const FOLDER: &str = "threads";

/// The runtime file of a thread, in its folder.
const FILE: &str = "lg.db";

/// The longest that a turn holds its daemon for a wake of its run, such as
/// the backoff of a model retry. A later wake waits on disk.
const HOLD_FOR_WAKE: Duration = Duration::from_mins(15);

/// How long the daemon of a thread stays open after a message or a
/// decision of the owner. A test closes it sooner.
const LINGER: Duration = if cfg!(test) {
    Duration::from_secs(3)
} else {
    Duration::from_mins(2)
};

/// What the daemon of a thread opens from: the parts of the main daemon as
/// they are now. The main daemon gives a new one after each job, so a
/// reload reaches the next turn of each thread.
pub(super) struct Seed {
    /// The reads of the main chat.
    pub(super) view: Arc<View>,
    /// The durable tenant database, which holds the stores.
    pub(super) tenant: Option<PathBuf>,
    /// The model of the assistant.
    pub(super) model: Arc<dyn AgentModel>,
    /// The parts that `lg serve` started once, for one thread daemon.
    pub(super) extras: Box<dyn Fn() -> Extras + Send + Sync>,
    /// The parts of a seat that the main daemon owns.
    #[cfg(any(
        feature = "projects",
        feature = "jobs",
        feature = "followups",
        feature = "mutants",
        feature = "thread-notices"
    ))]
    pub(super) seat: SeatParts,
    /// The folders that a config with none gets.
    pub(super) folders: Folders,
    /// The durable copies of the runtime files of the threads.
    pub(super) files: Option<Arc<dyn Files>>,
    /// Builds the model that a thread asks for.
    pub(super) models: Option<Arc<dyn Models>>,
}

/// The model of a thread that picked one, with its window.
type OwnModel = (Arc<dyn AgentModel>, Option<crate::window::Window>);

/// The parts of a [`Seat`] that the main daemon owns.
#[cfg(any(
    feature = "projects",
    feature = "jobs",
    feature = "followups",
    feature = "mutants",
    feature = "thread-notices"
))]
pub(super) struct SeatParts {
    #[cfg(feature = "projects")]
    pub(super) holds: Arc<crate::subthreads::holds::Holds>,
    #[cfg(feature = "jobs")]
    pub(super) jobs: Option<Arc<crate::jobs::Jobs>>,
    #[cfg(feature = "followups")]
    pub(super) wake_links: crate::plans::WakeLinks,
    #[cfg(feature = "mutants")]
    pub(super) mutants: crate::mutants::Bell,
    #[cfg(feature = "thread-notices")]
    pub(super) chats: Arc<crate::chats::Chats>,
    #[cfg(feature = "thread-notices")]
    pub(super) approver: crate::chats::Approver,
}

/// The folders of the main daemon.
pub(super) struct Folders {
    pub(super) home: Option<PathBuf>,
    pub(super) config: Option<PathBuf>,
    #[cfg(feature = "projects")]
    pub(super) projects: Option<PathBuf>,
    /// The folder of the project checkouts.
    #[cfg(feature = "projects")]
    pub(super) checkouts: crate::projects::Dir,
    #[cfg(feature = "scripts")]
    pub(super) scripts: Option<PathBuf>,
    #[cfg(feature = "skills")]
    pub(super) skills: Option<PathBuf>,
}

/// The config of the side thread `id`, which has a project Sprite of its own
/// for `project` and asked for `model`: the config of the main chat without the
/// parts that act on their own or take messages. Those stay with the main
/// chat. The approver stays, so a chat service asks for a decision of a
/// thread. A build without `thread-notices` asks only on the pages and the
/// command line.
fn config_for(
    main: &Config,
    id: SubthreadId,
    (project, model): (Option<&str>, Option<&ThreadModel>),
) -> Config {
    let mut config = main.clone();
    config.brief = None;
    config.heartbeat = None;
    config.council = None;
    config.hooks = None;
    config.chat_relay = None;
    config.durability = None;
    if !cfg!(feature = "thread-notices") {
        config.approvals.approver = None;
    }
    // The daemon has its model already. These keys only say which one runs.
    if let Some(choice) = model {
        if choice.provider.is_some() || choice.name.is_some() {
            config.model.name.clone_from(&choice.name);
            config.model.reasoning = None;
        }
        config.model.provider = choice.provider.or(config.model.provider);
        config.model.reasoning = choice.reasoning.or(config.model.reasoning);
    }
    config.system.push_str(&system_tail(id, project));
    config
}

impl Seed {
    /// The memory store of the main chat. With `make`, a daemon that keeps
    /// no store opens one. Without it, a daemon with no store gives `None`.
    fn stores(&self, make: bool) -> Result<Option<Arc<SqliteStores>>> {
        if let Some(stores) = &self.view.stores {
            return Ok(Some(Arc::clone(stores)));
        }
        let kept = self.tenant.is_some() || crate::memory::path_for(&self.view.db).exists();
        (make || kept)
            .then(|| crate::memory::open(&self.view.db, self.tenant.as_deref()))
            .transpose()
    }

    /// The runtime file of `thread`.
    fn file_of(&self, thread: &Subthread) -> PathBuf {
        self.view
            .db
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(FOLDER)
            .join(thread.folder())
            .join(FILE)
    }

    /// The model of `choice`.
    ///
    /// # Errors
    ///
    /// Returns an error when the choice cannot run here.
    fn build(&self, choice: &ThreadModel) -> Result<Arc<dyn AgentModel>> {
        self.models
            .as_ref()
            .context("a side thread cannot pick a model here")?
            .build(choice)
    }

    /// `choice` as a new thread keeps it, with each part that it leaves out.
    ///
    /// # Errors
    ///
    /// Returns an error when the choice cannot run here.
    fn kept(&self, choice: &ThreadModel) -> Result<ThreadModel> {
        self.build(choice)?;
        self.models
            .as_ref()
            .context("a side thread cannot pick a model here")?
            .filled(choice)
    }

    /// The model that `thread` asked for, or `None` for the one of the main
    /// chat. A choice that cannot run is an error: the main model in its
    /// place would be a silent change.
    async fn own_model(&self, thread: &Subthread) -> Result<Option<OwnModel>> {
        let Some(choice) = &thread.model else {
            return Ok(None);
        };
        let model = self
            .build(choice)
            .with_context(|| format!("the model of side thread {}", thread.id))?;
        let window = match &self.models {
            Some(models) => models.window(choice).await,
            None => None,
        };
        Ok(Some((model, window)))
    }

    /// The daemon of `thread` on its file `db`, on the model `own` or on the
    /// one of the main chat.
    fn open(
        &self,
        (thread, own): (&Subthread, Option<OwnModel>),
        db: &Path,
        stores: &SqliteStores,
        host: &Arc<Threads>,
    ) -> Result<Daemon> {
        #[cfg(not(feature = "jobs"))]
        let _ = host;
        let config = config_for(
            &self.view.config,
            thread.id,
            (thread.project.as_deref(), thread.model.as_ref()),
        );
        let seat = Seat {
            id: thread.id,
            project: thread.project.clone(),
            model: thread.model.clone(),
            #[cfg(feature = "refine")]
            home_db: self.view.db.clone(),
            stores: Arc::new(stores.for_subthread(thread.id)),
            main: MainChat {
                runtime: Arc::clone(&self.view.runtime),
                state: Arc::clone(&self.view.state_reader),
                assistant: self.view.assistant.clone(),
            },
            #[cfg(feature = "projects")]
            holds: Arc::clone(&self.seat.holds),
            #[cfg(feature = "jobs")]
            jobs: self.seat.jobs.clone(),
            #[cfg(feature = "jobs")]
            job_waker: Arc::new(wakes::JobBell::new(HostLink::to(host), stores, thread.id)),
            #[cfg(feature = "followups")]
            wake_links: self.seat.wake_links.clone(),
            #[cfg(feature = "mutants")]
            mutants: self.seat.mutants.clone(),
            #[cfg(feature = "thread-notices")]
            chats: Arc::clone(&self.seat.chats),
            #[cfg(feature = "thread-notices")]
            approver: self.seat.approver.clone(),
        };
        let mut extras = Extras {
            // A file that ships opens with its checkpoint off.
            runtime: self.files.is_some().then(|| db.to_path_buf()),
            seat: Some(seat),
            ..(self.extras)()
        };
        let model = match own {
            Some((model, window)) => {
                extras.window = window;
                model
            }
            None => Arc::clone(&self.model),
        };
        let daemon = Daemon::open_with(db, &config, model, self.view.owner_uid, false, extras)?
            .finishing_ops()
            .with_home(self.folders.home.clone());
        Ok(self.with_folders(daemon))
    }

    /// `daemon` with the folders of the main daemon.
    fn with_folders(&self, mut daemon: Daemon) -> Daemon {
        if let Some(dir) = &self.folders.config {
            daemon = daemon.with_config_dir(dir.clone());
        }
        #[cfg(feature = "projects")]
        if let Some(dir) = &self.folders.projects {
            daemon = daemon.with_projects_base(dir.clone());
        }
        #[cfg(feature = "scripts")]
        if let Some(dir) = &self.folders.scripts {
            daemon = daemon.with_scripts_dir(dir.clone());
        }
        #[cfg(feature = "skills")]
        if let Some(dir) = &self.folders.skills {
            daemon = daemon.with_skills_dir(dir.clone());
        }
        daemon
    }

    /// The reads of `thread` on its file `db`, with no daemon.
    fn view_of(&self, thread: &Subthread, db: PathBuf, stores: &SqliteStores) -> View {
        let stores = Arc::new(stores.for_subthread(thread.id));
        View {
            next_wake_ms: None,
            next_answer_ms: None,
            approvals: Some(Arc::clone(&stores)),
            stores: Some(stores),
            runtime: Arc::new(RuntimeReads::new(&db)),
            state_reader: Arc::new(StateReader::default()),
            db,
            ..(*self.view).clone()
        }
    }
}

/// What the loop of a thread does next.
enum Next {
    /// Runs a job.
    Job(Box<Sent>),
    /// Drives the run: its deadline passed, or the main chat has work.
    Drive,
    /// Closes the daemon.
    End,
}

/// The times of a loop that waits for its next job.
struct Rest {
    /// When a drive is due, in epoch milliseconds.
    deadline: Option<i64>,
    /// When the queue that the loop keeps open goes.
    until: tokio::time::Instant,
    /// When the Sprite may pause. The last changes shipped by then.
    shipped: tokio::time::Instant,
}

/// Waits until `deadline`, or for ever with none. It waits a second at
/// least, so a deadline that a drive cannot clear never makes a loop spin.
async fn passed(deadline: Option<i64>) {
    let Some(at) = deadline else {
        return std::future::pending().await;
    };
    let left = u64::try_from(at.saturating_sub(now_ms())).unwrap_or(0);
    let nap = Duration::from_millis(left).max(Duration::from_secs(1));
    tokio::time::sleep(nap).await;
}

/// What the loop of a thread does next. While it waits, it lets go of the
/// Sprite in `hold` at `rest.shipped`, and of the queue at `rest.until`.
async fn wait(
    jobs: &mut mpsc::Receiver<Sent>,
    parts: &Parts,
    closing: &mut watch::Receiver<bool>,
    rest: &Rest,
    hold: &mut Option<littleguy_core::sprite_hold::Busy>,
) -> Next {
    let deadline = passed(rest.deadline);
    tokio::pin!(deadline);
    loop {
        let lingers = parts.lingers();
        tokio::select! {
            biased;
            _ = closing.wait_for(|closing| *closing) => return Next::End,
            // A message of the main chat can come while the last handle
            // goes, so the loop looks for one before it ends.
            () = parts.nudge.notified() => return Next::Drive,
            sent = jobs.recv() => return sent.map_or(Next::End, |sent| Next::Job(Box::new(sent))),
            () = &mut deadline => return Next::Drive,
            () = tokio::time::sleep_until(rest.shipped), if lingers && hold.is_some() => {
                *hold = None;
            }
            () = tokio::time::sleep_until(rest.until), if lingers => parts.keep(None),
        }
    }
}

/// A running daemon of a thread.
struct Running {
    /// The queue of its loop. The loop ends when the last sender goes, so
    /// this one is weak.
    jobs: mpsc::WeakSender<Sent>,
    parts: Parts,
    task: tokio::task::JoinHandle<()>,
}

/// Ends the linger of `running`, and waits for the close. A client that
/// still holds the thread keeps it open.
async fn let_go(running: &mut Option<Running>) {
    if let Some(now) = running.as_ref() {
        now.parts.keep(None);
    }
    if let Some(last) = running.take_if(|now| now.jobs.upgrade().is_none()) {
        let _ = last.task.await;
    }
}

/// The name of the main chat as a peer of its side threads.
const MAIN_PEER: &str = "main chat";

/// What a running daemon shares with the rest of the process.
#[derive(Clone)]
struct Parts {
    live: Arc<live::Live>,
    /// Wakes its loop to look for a message of the main chat.
    nudge: Arc<Notify>,
    /// The sender that keeps the queue of the loop open after a message of
    /// the owner. Without it, the loop ends with its last handle.
    kept: Arc<Mutex<Option<mpsc::Sender<Sent>>>>,
}

impl Parts {
    /// Keeps `sender`, or lets go of the kept one with `None`.
    fn keep(&self, sender: Option<mpsc::Sender<Sent>>) {
        *self.kept.lock().unwrap_or_else(PoisonError::into_inner) = sender;
    }

    /// Whether the loop stays open with no handle.
    fn lingers(&self) -> bool {
        self.kept
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some()
    }
}

/// The one place where a thread runs. The lock makes two requests share
/// one daemon, because a runtime file takes one writer.
type Slot = Arc<tokio::sync::Mutex<Option<Running>>>;

/// The way of the tools of the main chat to the threads. The tools exist
/// before the loop hosts the threads.
#[derive(Debug, Clone, Default)]
pub struct HostLink(Arc<OnceLock<Weak<Threads>>>);

impl HostLink {
    /// The link to `threads`.
    #[cfg(feature = "jobs")]
    pub(super) fn to(threads: &Arc<Threads>) -> Self {
        let link = Self::default();
        link.set(threads);
        link
    }

    /// Points the link at `threads`. A second call changes nothing.
    fn set(&self, threads: &Arc<Threads>) {
        let _ = self.0.set(Arc::downgrade(threads));
    }

    /// The threads, once the loop hosts them.
    fn get(&self) -> Option<Arc<Threads>> {
        self.0.get().and_then(Weak::upgrade)
    }
}

/// The profile that the engine reads for the assistant of a side thread.
pub(super) type Profile = Arc<ProfileRead>;

/// The profile that `harness` gives the assistant, when `kit` belongs to a
/// side thread.
pub(super) fn profile_of(kit: &super::reload::Kit, harness: &AgentHarness) -> Option<Profile> {
    kit.is_seated()
        .then(|| harness.profile_read(ASSISTANT_KIND))
        .flatten()
        .map(Arc::new)
}

/// The side threads of one assistant.
pub struct Threads {
    seed: RwLock<Option<Arc<Seed>>>,
    slots: Mutex<BTreeMap<SubthreadId, Slot>>,
    /// The state of the turn of each thread that has a daemon.
    turns: Mutex<BTreeMap<SubthreadId, Arc<crate::guard::Turn>>>,
    /// When a thread that waits needs a drive: the deadline of its
    /// approval. A restart reads it again from the file.
    wakes: Mutex<BTreeMap<SubthreadId, i64>>,
    /// The tries of each notice that did not go out.
    #[cfg(feature = "thread-notices")]
    notices: Mutex<BTreeMap<SubthreadId, notices::Tries>>,
    /// The account that each thread waits for. A restart reads it again
    /// from the file.
    #[cfg(feature = "thread-connects")]
    connects: Mutex<BTreeMap<SubthreadId, connects::Wanted>>,
    /// The profile that the run of each closed thread read last. A daemon
    /// takes it at its open, so a lost close leaves none.
    profiles: Mutex<BTreeMap<SubthreadId, Profile>>,
    /// The threads whose file is level with the durable store.
    settled: tokio::sync::Mutex<std::collections::BTreeSet<SubthreadId>>,
    /// Held while a thread opens and while it takes its first files, so its
    /// run never starts between the two.
    starts: tokio::sync::Mutex<()>,
    /// Whether the host stops.
    closing: watch::Sender<bool>,
    /// How many times a daemon of a thread opened.
    #[cfg(test)]
    pub(super) opens: std::sync::atomic::AtomicU64,
}

impl std::fmt::Debug for Threads {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Threads").finish_non_exhaustive()
    }
}

impl Default for Threads {
    fn default() -> Self {
        Self {
            turns: Mutex::default(),
            seed: RwLock::default(),
            slots: Mutex::default(),
            wakes: Mutex::default(),
            #[cfg(feature = "thread-notices")]
            notices: Mutex::default(),
            #[cfg(feature = "thread-connects")]
            connects: Mutex::default(),
            profiles: Mutex::default(),
            settled: tokio::sync::Mutex::default(),
            starts: tokio::sync::Mutex::default(),
            closing: watch::Sender::new(false),
            #[cfg(test)]
            opens: std::sync::atomic::AtomicU64::new(0),
        }
    }
}

/// The time now, in epoch milliseconds.
fn now_ms() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

/// Whether no turn of `thread` runs or waits.
const fn rests(thread: &Subthread) -> bool {
    matches!(thread.phase, Phase::Idle | Phase::Archived) && thread.queued == 0
}

/// `thread` as the protocol shows it.
fn entry_of(thread: &Subthread) -> SubthreadEntry {
    SubthreadEntry {
        id: thread.id,
        title: thread.title.clone(),
        last_turn_failed: thread.last_turn_failed,
        queued: thread.queued,
        // A build without `thread-resend` has no command for them.
        unanswered: if cfg!(feature = "thread-resend") {
            thread.unanswered
        } else {
            0
        },
        // A message that runs or waits goes on already.
        early_stop: thread
            .early_stop
            .clone()
            .filter(|_| cfg!(feature = "thread-go-on") && rests(thread)),
        phase: match thread.phase {
            Phase::Idle => SubthreadPhase::Idle,
            Phase::Working => SubthreadPhase::Working,
            Phase::Waiting => SubthreadPhase::Waiting,
            Phase::Archived => SubthreadPhase::Archived,
        },
        opener: match thread.opener {
            Opener::Owner => SubthreadOpener::Owner,
            Opener::Assistant => SubthreadOpener::Assistant,
        },
        project: thread.project.clone(),
        model: thread.model.clone(),
        created_ms: thread.created_ms,
        active_ms: thread.active_ms,
        step: None,
    }
}

/// Whether `config` has the project `name` with a project Sprite.
#[cfg(feature = "project-sprite")]
fn on_a_sprite(config: &Config, name: &str) -> bool {
    let projects = config.projects.as_ref();
    projects
        .and_then(|projects| projects.project(name))
        .is_some_and(|project| project.sprite)
}

/// A build without project Sprites gives none to a thread.
#[cfg(not(feature = "project-sprite"))]
const fn on_a_sprite(_: &Config, _: &str) -> bool {
    false
}

/// An error answer.
fn refused(message: impl Into<String>) -> Response {
    Response::Error {
        message: message.into(),
    }
}

/// The answer for a thread that the store does not know.
fn unknown(id: SubthreadId) -> Response {
    refused(format!("no side thread {id}. lg threads lists them"))
}

/// The answer for a move that the phase of `thread` does not allow.
fn why_not(thread: &Subthread) -> Response {
    let name = entry_of(thread).name();
    refused(match thread.phase {
        Phase::Archived => {
            format!(
                "{name} is archived. Restore it first: lg threads restore {}",
                thread.id.get()
            )
        }
        Phase::Working => format!("{name} works now. Try again when its turn ends"),
        Phase::Waiting => {
            format!("{name} waits for your decision. Approve or deny its request first")
        }
        Phase::Idle => format!("{name} is not archived"),
    })
}

/// The id and text of a message in `request`, for the name of an untitled thread.
/// `None` when the request sends none.
fn message_in(request: &Request) -> Option<(&str, &str)> {
    match request {
        Request::Chat { message_id, text }
        | Request::ChatStream {
            message_id, text, ..
        }
        | Request::EditorChat {
            message_id, text, ..
        } => Some((message_id, text)),
        _ => None,
    }
}

/// Whether a thread takes `request`: a chat, a decision of its own call, or
/// a read of its conversation and its files. The rest is the main chat's.
const fn takes(request: &Request) -> bool {
    matches!(
        request,
        Request::Chat { .. }
            | Request::ChatStream { .. }
            | Request::EditorChat { .. }
            | Request::EditorDecide { .. }
            | Request::EditorAnswer { .. }
            | Request::EditorStop { .. }
            | Request::Running
            | Request::StopRun { .. }
            | Request::Approve { .. }
            | Request::Deny { .. }
            | Request::Undo { .. }
            | Request::Reconcile { .. }
            | Request::History
            | Request::Thread
            | Request::Approvals
            | Request::Workspace
            | Request::WorkspaceFile { .. }
    ) || cfg!(feature = "thread-spend") && matches!(request, Request::Spend { .. })
}

/// Whether only a daemon that hosts the threads answers `request`.
const fn needs_threads(request: &Request) -> bool {
    matches!(
        request,
        Request::Subthreads
            | Request::SubthreadShow { .. }
            | Request::SubthreadOpen { .. }
            | Request::SubthreadRename { .. }
            | Request::SubthreadArchive { .. }
            | Request::SubthreadRestore { .. }
            | Request::SubthreadUnanswered { .. }
            | Request::SubthreadResend { .. }
            | Request::SubthreadDismiss { .. }
            | Request::SubthreadGoOn { .. }
            | Request::InSubthread { .. }
    )
}

/// Whether `request` runs a turn of the thread.
const fn runs(request: &Request) -> bool {
    if !cfg!(feature = "acp")
        && matches!(
            request,
            Request::EditorChat { .. } | Request::EditorDecide { .. }
        )
    {
        return false;
    }
    matches!(
        request,
        Request::Chat { .. }
            | Request::ChatStream { .. }
            | Request::EditorChat { .. }
            | Request::EditorDecide { .. }
            | Request::Approve { .. }
            | Request::Deny { .. }
    )
}

/// Whether `job` is a message or a decision of the owner, so the thread
/// stays open after it.
const fn of_the_owner(job: &Job) -> bool {
    match job {
        Job::Socket { request, .. } => runs(request),
        #[cfg(feature = "thread-notices")]
        Job::Press { .. } => true,
        _ => false,
    }
}

/// Whether `request` streams or answers beside the loop of its thread, so
/// the caller needs a handle on that loop.
pub const fn streams(request: &Request) -> bool {
    matches!(
        request,
        Request::ChatStream { .. }
            | Request::EditorChat { .. }
            | Request::EditorDecide { .. }
            | Request::EditorAnswer { .. }
            | Request::EditorStop { .. }
    )
}

/// Whether `request`, which a thread can answer, may have run a turn. Such
/// a turn can book a wake of the main chat.
pub(super) const fn may_run(request: &Request) -> bool {
    match request {
        Request::InSubthread { request, .. } => runs(request),
        Request::Approve { .. } | Request::Deny { .. } => true,
        _ => false,
    }
}

/// How long after a failure the host looks at a thread again.
const LATER_MS: i64 = 60_000;

/// How long the status after a turn of a thread waits for the main chat.
/// The main chat can run a long turn, and the thread must not wait for it.
const STATUS_WAIT: Duration = Duration::from_secs(2);

/// The approval that `request` of the main chat decides, if it does.
const fn decided(request: &Request) -> Option<i64> {
    match request {
        Request::Approve { id }
        | Request::Deny { id, .. }
        | Request::Undo { id: Some(id), .. }
        | Request::Reconcile { id, .. } => Some(*id),
        _ => None,
    }
}

impl Threads {
    /// Keeps `seed` for the next turn of each thread.
    pub(super) fn refresh(self: &Arc<Self>, seed: Seed) {
        let seed = Arc::new(seed);
        let previous = self
            .seed
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .replace(Arc::clone(&seed));
        if cfg!(feature = "thread-notices")
            && previous.is_some_and(|old| {
                old.view.config.approvals.approver != seed.view.config.approvals.approver
            })
        {
            // A delivered notice has no retry timer. Drive each wait once
            // so the new approver need not wait for the deadline.
            match self.waiting() {
                Ok(threads) => {
                    for thread in threads {
                        self.poke(thread.id);
                    }
                }
                Err(error) => tracing::warn!(%error, "the waiting threads were not read"),
            }
        }
    }

    /// The newest seed.
    pub(super) fn seed(&self) -> Result<Arc<Seed>> {
        self.seed
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
            .context("the side threads did not start")
    }

    /// The first deadline of a thread that waits.
    pub(super) fn next_wake_ms(&self) -> Option<i64> {
        self.wakes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .copied()
            .min()
    }

    /// Goes on with each turn that a stop of the host cut, and learns the
    /// deadline of each thread that waits.
    pub(super) fn resume(self: &Arc<Self>) {
        let cut = self.seed().and_then(|seed| {
            let Some(stores) = seed.stores(false)? else {
                return Ok(Vec::new());
            };
            let mut ids: std::collections::BTreeSet<SubthreadId> =
                stores.subthreads_with_work()?.into_iter().collect();
            ids.extend(
                stores
                    .subthreads()?
                    .iter()
                    .filter(|thread| matches!(thread.phase, Phase::Working | Phase::Waiting))
                    .map(|thread| thread.id),
            );
            Ok(ids.into_iter().collect())
        });
        match cut {
            Ok(threads) => {
                for id in threads {
                    self.poke(id);
                }
            }
            Err(error) => {
                tracing::warn!(error = %format!("{error:#}"), "the side threads were not read");
            }
        }
    }

    /// Drives each thread when it is due, until the host stops. It runs
    /// beside the loop of the main chat, so a long turn there holds up no
    /// deadline and no notice of a thread.
    ///
    /// The look for the accounts can wait for a remote, so it has a clock
    /// of its own.
    pub(super) async fn wake_forever(self: Arc<Self>) {
        #[cfg(feature = "thread-connects")]
        tokio::join!(Arc::clone(&self).watch_connects(), self.wake_on_time());
        #[cfg(not(feature = "thread-connects"))]
        self.wake_on_time().await;
    }

    /// The clock of [`Self::wake_forever`].
    async fn wake_on_time(self: Arc<Self>) {
        let mut ticker = tokio::time::interval(super::TICK);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            ticker.tick().await;
            if *self.closing.borrow() {
                return;
            }
            self.wake_due(now_ms());
        }
    }

    /// Drives each thread whose deadline passed at `now_ms`.
    fn wake_due(self: &Arc<Self>, now_ms: i64) {
        let due: Vec<SubthreadId> = {
            let mut wakes = self.wakes.lock().unwrap_or_else(PoisonError::into_inner);
            let due = wakes
                .iter()
                .filter(|(_, at)| **at <= now_ms)
                .map(|(id, _)| *id)
                .collect();
            wakes.retain(|_, at| *at > now_ms);
            due
        };
        for id in due {
            self.poke(id);
        }
    }

    /// Opens the daemon of `id` once, beside the caller. It drives its run
    /// to rest at the open, and runs each message of the main chat that
    /// waits.
    pub(super) fn poke(self: &Arc<Self>, id: SubthreadId) {
        let threads = Arc::clone(self);
        crate::sprite_task::spawn(async move {
            match threads.enter_parts(id).await {
                // The nudge comes while the handle lives, so the loop sees it.
                Ok((_handle, parts)) => parts.nudge.notify_one(),
                Err(error) => {
                    tracing::warn!(%id, error = %format!("{error:#}"), "a side thread did not go on");
                }
            }
        });
    }

    /// Stops the turn of `id`, whose row says so already. A turn that runs
    /// calls no more tools. A turn that waits for the owner ends.
    fn stop(self: &Arc<Self>, id: SubthreadId) {
        // The slot can wait for the whole turn, so the stop never takes it.
        let turn = {
            let turns = self.turns.lock().unwrap_or_else(PoisonError::into_inner);
            turns.get(&id).cloned()
        };
        if let Some(turn) = turn {
            turn.stop(true);
        }
        self.poke(id);
    }

    /// Ends each thread after its job, for the stop of the host. No thread
    /// starts after this.
    pub(super) async fn close(&self) {
        self.closing.send_replace(true);
        let slots: Vec<Slot> = {
            let slots = self.slots.lock().unwrap_or_else(PoisonError::into_inner);
            slots.values().cloned().collect()
        };
        for slot in slots {
            let running = slot.lock().await.take();
            if let Some(running) = running
                && let Err(error) = running.task.await
            {
                tracing::warn!(%error, "a side thread did not end well");
            }
        }
    }

    /// A handle on the running daemon of `id`, which opens when it does
    /// not run. The daemon runs while the handle lives.
    ///
    /// # Errors
    ///
    /// Returns an error when the host stops, the thread is not known or its
    /// file does not open.
    async fn enter(self: &Arc<Self>, id: SubthreadId) -> Result<Handle> {
        self.enter_parts(id).await.map(|(handle, _)| handle)
    }

    /// [`Self::enter`], with the parts of the running daemon.
    async fn enter_parts(self: &Arc<Self>, id: SubthreadId) -> Result<(Handle, Parts)> {
        let slot = {
            let mut slots = self.slots.lock().unwrap_or_else(PoisonError::into_inner);
            Arc::clone(slots.entry(id).or_default())
        };
        let mut running = slot.lock().await;
        // The stop takes each slot after it sets the flag, so a thread that
        // starts here before the flag is one that the stop waits for.
        if *self.closing.borrow() {
            anyhow::bail!("the daemon is stopping");
        }
        let uid = self.seed()?.view.owner_uid;
        if let Some(now) = running.as_ref()
            && let Some(tx) = now.jobs.upgrade()
        {
            return Ok((
                Handle::on(tx, uid, Arc::clone(&now.parts.live)),
                now.parts.clone(),
            ));
        }
        // The last daemon still closes its file. The next one opens after.
        if let Some(last) = running.take() {
            let _ = last.task.await;
        }
        let (tx, rx) = mpsc::channel(64);
        let (ready, opened) = oneshot::channel();
        // Boxed, so the future of each caller stays small. The loop holds
        // the Sprite itself, because it lets go while it waits.
        let task = tokio::spawn(Box::pin(crate::telemetry::in_session(
            self.session_of(id),
            Arc::clone(self).run(id, (tx.downgrade(), rx), ready),
        )));
        let parts = opened.await.context("the side thread did not open")??;
        *running = Some(Running {
            jobs: tx.downgrade(),
            parts: parts.clone(),
            task,
        });
        drop(running);
        Ok((Handle::on(tx, uid, Arc::clone(&parts.live)), parts))
    }

    /// The coding session that the thread `id` is: one that has a project
    /// Sprite of its own. An unknown thread is none, and its open says so.
    fn session_of(&self, id: SubthreadId) -> Option<crate::telemetry::CodingSession> {
        let (seed, thread, _) = self.known(id).ok()?;
        let project = thread.project?;
        #[cfg(feature = "projects")]
        let repository = seed
            .view
            .config
            .projects
            .as_ref()
            .and_then(|config| config.project(&project))
            .map(|project| project.repo.clone());
        #[cfg(not(feature = "projects"))]
        let repository = None;
        #[cfg(not(feature = "projects"))]
        let _ = (seed, project);
        Some(crate::telemetry::CodingSession {
            name: format!("session-{}", id.get()),
            repository,
        })
    }

    /// The loop of the thread `id`: it opens the daemon, says so on
    /// `ready`, and runs each job until no one holds the queue.
    async fn run(
        self: Arc<Self>,
        id: SubthreadId,
        (queue, mut jobs): (mpsc::WeakSender<Sent>, mpsc::Receiver<Sent>),
        ready: oneshot::Sender<Result<Parts>>,
    ) {
        let mut hold = Some(littleguy_core::sprite_hold::busy_soon());
        let (mut daemon, stores, ship) = match self.open(id).await {
            Ok(opened) => opened,
            Err(error) => {
                let _ = ready.send(Err(error));
                return;
            }
        };
        let parts = Parts {
            live: daemon.live(),
            nudge: Arc::default(),
            kept: Arc::default(),
        };
        let _ = ready.send(Ok(parts.clone()));
        // A turn that a stop of the host cut goes on, and a deadline that
        // passed ends its wait.
        self.settle(&mut daemon, &stores, id).await;
        let mut closing = self.closing.subscribe();
        let mut until = tokio::time::Instant::now();
        loop {
            self.follow_config(&mut daemon, id);
            Box::pin(self.run_asks(&mut daemon, &stores, id)).await;
            // A client can hold its handle for longer than a decision
            // waits. So the host knows the deadline now, and the loop
            // drives it.
            let rest = Rest {
                deadline: self.keep_wake(&daemon, id),
                until,
                shipped: tokio::time::Instant::now() + self.ship_time(),
            };
            let next = wait(&mut jobs, &parts, &mut closing, &rest, &mut hold).await;
            hold.get_or_insert_with(littleguy_core::sprite_hold::busy_soon);
            let Sent { job, from, at } = match next {
                Next::Job(sent) => *sent,
                Next::Drive => {
                    #[cfg(feature = "thread-connects")]
                    Box::pin(self.go_on(&mut daemon, &stores, id)).await;
                    self.settle(&mut daemon, &stores, id).await;
                    continue;
                }
                Next::End => break,
            };
            let kind = job.kind();
            let span = crate::telemetry::job_span(&from, kind);
            let started = std::time::Instant::now();
            self.follow_config(&mut daemon, id);
            // The sender of the job holds the queue until its turn is over,
            // so the queue is open now.
            if of_the_owner(&job) {
                parts.keep(queue.upgrade());
            }
            let turn = Box::pin(self.job(&mut daemon, &stores, id, job));
            tracing::Instrument::instrument(turn, span.clone()).await;
            crate::telemetry::end_job(&span, kind, at, started);
            until = tokio::time::Instant::now() + LINGER;
        }
        // The next request opens a new daemon.
        parts.keep(None);
        self.keep_wake(&daemon, id);
        if let Some(profile) = daemon.read_profile() {
            self.profiles
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(id, profile);
        }
        self.turns
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&id);
        // The file closes before the last ship, and both block.
        let closed = tokio::task::spawn_blocking(move || {
            drop(daemon);
            drop(ship);
        });
        if let Err(error) = closed.await {
            tracing::warn!(%id, %error, "a side thread did not close well");
        }
    }

    /// Gives `daemon` the config of the main chat, when a reload changed it
    /// since the thread opened. A turn that waits for the owner goes on with
    /// the config that it asked under.
    fn follow_config(&self, daemon: &mut Daemon, id: SubthreadId) {
        let Ok(seed) = self.seed() else {
            return;
        };
        let Some(thread) = daemon
            .kit
            .seat
            .as_ref()
            .filter(|_| daemon.waiting.is_none())
        else {
            return;
        };
        let next = config_for(
            &seed.view.config,
            id,
            (thread.project.as_deref(), thread.model.as_ref()),
        );
        if next == daemon.kit.config {
            return;
        }
        if let Err(error) = daemon.reload(next) {
            tracing::warn!(%id, error = %format!("{error:#}"), "a side thread keeps its old config");
        }
    }

    /// How long the last changes of a turn take to ship. The shipper starts
    /// a pass twice in the RPO, and each pass holds the Sprite itself.
    fn ship_time(&self) -> Duration {
        self.seed()
            .ok()
            .filter(|seed| seed.files.is_some())
            .and_then(|seed| seed.view.config.durability.as_ref().map(|own| own.rpo_secs))
            .map_or(Duration::ZERO, Duration::from_secs)
    }

    /// Closes the daemon of the thread `id` after an archive, when only its
    /// linger keeps it open. Then it removes each project checkout of the
    /// thread that holds nothing to lose. A thread that is back keeps its
    /// own.
    async fn tidy(&self, id: SubthreadId) {
        let slot = {
            let mut slots = self.slots.lock().unwrap_or_else(PoisonError::into_inner);
            Arc::clone(slots.entry(id).or_default())
        };
        // No daemon of the thread opens while its checkouts go.
        let mut running = slot.lock().await;
        let archived = self.known(id).map(|(seed, thread, _)| (seed, thread.phase));
        if let Ok((seed, Phase::Archived)) = archived {
            let_go(&mut running).await;
            #[cfg(feature = "projects")]
            {
                let dir = seed.folders.checkouts.get();
                let remote = seed.view.config.projects.as_ref().and_then(|config| {
                    let logins = (seed.extras)().logins(config).ok()?;
                    Some((config, logins))
                });
                crate::projects::threads::tidy(
                    &dir,
                    id,
                    &seed.seat.holds,
                    remote.as_ref().map(|(config, logins)| (*config, logins)),
                )
                .await;
            }
            #[cfg(not(feature = "projects"))]
            drop(seed);
        }
        drop(running);
    }

    /// Closes the daemon of the thread `id`, as the end of its linger does.
    #[cfg(test)]
    pub(super) async fn close_idle(&self, id: SubthreadId) {
        let slot = {
            let mut slots = self.slots.lock().unwrap();
            Arc::clone(slots.entry(id).or_default())
        };
        let_go(&mut *slot.lock().await).await;
    }

    /// Whether the daemon of the thread `id` stays open for the owner.
    #[cfg(test)]
    pub(super) async fn lingers(&self, id: SubthreadId) -> bool {
        let slot = {
            let mut slots = self.slots.lock().unwrap();
            Arc::clone(slots.entry(id).or_default())
        };
        let running = slot.lock().await;
        running.as_ref().is_some_and(|now| now.parts.lingers())
    }

    /// [`Self::tidy`] beside the caller.
    fn tidy_beside(self: &Arc<Self>, id: SubthreadId) {
        let threads = Arc::clone(self);
        crate::sprite_task::spawn(async move { threads.tidy(id).await });
    }

    /// Keeps the deadline of the thread `id` while it waits for a
    /// decision, so the tick of the host drives it then. A notice that did
    /// not go out can need an earlier drive. Returns the time.
    fn keep_wake(&self, daemon: &Daemon, id: SubthreadId) -> Option<i64> {
        let at = daemon.waiting.and_then(|_| daemon.next_wake_ms());
        #[cfg(feature = "thread-notices")]
        let at = super::earlier(at, self.notice_due(id));
        let at = at?;
        self.wakes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id, at);
        Some(at)
    }

    /// Opens the daemon of the thread `id`. The third part ships its file
    /// until it drops.
    async fn open(
        self: &Arc<Self>,
        id: SubthreadId,
    ) -> Result<(Daemon, Arc<SqliteStores>, Option<Box<dyn Send>>)> {
        let seed = self.seed()?;
        let stores = seed.stores(true)?.context("the memory store is off")?;
        let thread = stores
            .subthread(id)?
            .with_context(|| format!("no side thread {id}"))?;
        let own = seed.own_model(&thread).await?;
        let db = self.level(&seed, &thread).await?;
        let mut daemon = seed.open((&thread, own), &db, &stores, self)?;
        #[cfg(test)]
        self.opens.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let read = self
            .profiles
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&id);
        daemon.know_profile(read.as_ref());
        let ship = match seed.files.clone() {
            Some(files) => {
                let folder = thread.folder();
                let file = db.clone();
                Some(tokio::task::spawn_blocking(move || files.ship(&folder, &file)).await??)
            }
            None => None,
        };
        self.begin(&seed, &thread, &stores, &mut daemon).await?;
        // The drive at the open can go on with a turn that waited. So the
        // daemon knows its marks and its skills folder before it.
        daemon.ready_one_shot().await?;
        Ok((daemon, stores, ship))
    }

    /// Gives `daemon` the marks of `thread`. A new thread also gets a copy
    /// of the files of the main chat, and the merge keeps that copy.
    async fn begin(
        &self,
        seed: &Seed,
        thread: &Subthread,
        stores: &SqliteStores,
        daemon: &mut Daemon,
    ) -> Result<()> {
        // A stop writes the row first and looks here second. So it reaches
        // this daemon in one of the two.
        self.turns
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(thread.id, Arc::clone(&daemon.kit.presence.turn));
        let turn = stores
            .turn_of(thread.id)?
            .with_context(|| format!("no side thread {}", thread.id))?;
        daemon.kit.untrusted.keep(turn.marks);
        daemon.kit.presence.turn.watch(turn.attended);
        daemon.kit.presence.turn.stop(turn.stopping);
        if sqlite::current_run(&daemon.rt, daemon.assistant())?.is_some() {
            return Ok(());
        }
        let copy = if daemon.kit.config.tools.files {
            self.start_copy(seed, thread, stores, turn.marks).await?
        } else {
            None
        };
        daemon.start_with(copy, turn.marks).await
    }

    /// The runtime file of `thread`, level with the durable store. The
    /// first use in a process brings back a file that the host lost.
    async fn level(&self, seed: &Seed, thread: &Subthread) -> Result<PathBuf> {
        let db = seed.file_of(thread);
        let Some(files) = seed.files.clone() else {
            return Ok(db);
        };
        let mut settled = self.settled.lock().await;
        if !settled.contains(&thread.id) {
            if let Some(parent) = db.parent() {
                crate::paths::private_folder(parent)?;
            }
            let folder = thread.folder();
            let file = db.clone();
            tokio::task::spawn_blocking(move || files.settle(&folder, &file)).await??;
            settled.insert(thread.id);
        }
        drop(settled);
        Ok(db)
    }

    /// Runs one job of the thread `id`, with its phase before and after.
    async fn job(&self, daemon: &mut Daemon, stores: &SqliteStores, id: SubthreadId, job: Job) {
        let (uid, request, reply) = match job {
            Job::Socket {
                uid,
                request,
                reply,
            } => (uid, request, reply),
            #[cfg(feature = "thread-notices")]
            Job::Press { press, reply } => {
                return Box::pin(self.run_press(daemon, stores, id, press, reply)).await;
            }
            Job::Status { reply } => {
                let _ = reply.send(daemon.hook_status());
                return;
            }
            _ => {
                tracing::warn!(%id, "a side thread dropped a job that it does not take");
                return;
            }
        };
        // Reject bad ids before replacing the last turn's failure baseline.
        if let Some((key, _)) = message_in(&request)
            && super::MessageId::new(key.to_owned()).is_err()
        {
            let _ = reply.send(refused("bad message id"));
            return;
        }
        let answer = if runs(&request) {
            match stores.move_subthread(id, Event::Start, now_ms()) {
                Ok(Moved::Done(_)) => {
                    // The owner writes, so the owner watches the turn, and it owes
                    // the main chat nothing. A decision goes on with the old turn.
                    if let Some((key, _)) = message_in(&request)
                        && daemon.waiting.is_none()
                    {
                        if let Err(error) =
                            daemon.begin_thread_turn(stores, id, key, true, false).await
                        {
                            self.settle(daemon, stores, id).await;
                            let _ = reply.send(refused(error.to_string()));
                            return;
                        }
                        daemon.kit.presence.turn.watch(true);
                    }
                    if let Some(name) = message_in(&request).and_then(|(_, text)| name_from(text))
                        && let Err(error) = stores.name_subthread(id, &name, true)
                    {
                        tracing::warn!(%id, %error, "a side thread got no name");
                    }
                    if let Err(error) = daemon.know_marks().await {
                        tracing::error!(error = %format!("{error:#}"), "the marks were not read");
                    }
                    let answer = daemon.handle_request(uid, request).await;
                    self.settle(daemon, stores, id).await;
                    answer
                }
                Ok(Moved::Refused(thread)) => why_not(&thread),
                Ok(Moved::Unknown) => unknown(id),
                Err(error) => refused(error.to_string()),
            }
        } else {
            daemon.handle_request(uid, request).await
        };
        // A client that hung up gets no answer. The turn still ran.
        let _ = reply.send(answer);
    }

    /// Runs each message of the main chat that waits for the thread `id`,
    /// and does what a stop asked for. A thread that waits for the owner
    /// keeps its messages until the decision.
    async fn run_asks(&self, daemon: &mut Daemon, stores: &SqliteStores, id: SubthreadId) {
        while !*self.closing.borrow() {
            match self.run_ask(daemon, stores, id).await {
                Ok(true) => {}
                Ok(false) => return,
                Err(error) => {
                    tracing::warn!(%id, error = %format!("{error:#}"),
                        "a message of the main chat did not run");
                    self.look_later(id);
                    return;
                }
            }
        }
    }

    /// Runs the next message of the main chat for the thread `id`. Returns
    /// whether there was one.
    async fn run_ask(
        &self,
        daemon: &mut Daemon,
        stores: &SqliteStores,
        id: SubthreadId,
    ) -> Result<bool> {
        let turn = stores.turn_of(id)?.context("the thread is gone")?;
        if turn.stopping {
            let agent = daemon.assistant().clone();
            if daemon.waiting.is_some() && daemon.interrupt(&agent)? {
                self.settle(daemon, stores, id).await;
            }
            stores.stopped(id)?;
        }
        daemon.kit.presence.turn.stop(false);
        if daemon.waiting.is_some() {
            return Ok(false);
        }
        let Some(ask) = stores.next_ask(id)? else {
            return Ok(false);
        };
        if !matches!(
            stores.move_subthread(id, Event::Start, now_ms())?,
            Moved::Done(_)
        ) {
            return Ok(false);
        }
        // In a thread of the owner, the message is a wake of that thread or
        // one that the main chat passes on. The owner reads the answer there.
        let owes = stores
            .subthread(id)?
            .is_some_and(|thread| thread.opener == Opener::Assistant);
        daemon.kit.presence.turn.watch(ask.attended);
        if let Some(name) = name_from(&ask.text) {
            stores.name_subthread(id, &name, true)?;
        }
        daemon.know_marks().await?;
        // The message can bring a mark that the thread did not have.
        daemon.kit.untrusted.keep(turn.marks);
        if turn.marks.outside {
            daemon.label_outside(ask.id).await?;
        }
        // The peer op that sets the label can itself count as a failure.
        daemon
            .begin_thread_turn(stores, id, &ask.key, ask.attended, owes)
            .await?;
        let key = ask.key;
        let request = Request::Chat {
            message_id: key.clone(),
            text: ask.text,
        };
        // The report says what came of it, an error too.
        let answer = daemon.handle_request(daemon.owner_uid, request).await;
        match &answer {
            // No op took the message, so no turn says that it failed.
            Response::Error { message } if !daemon.ran(&key)? => {
                tracing::warn!(%id, %message, "a message of the main chat did not run");
                stores.fail_ask(ask.id, message)?;
            }
            // The end of the turn says whether it got an answer.
            _ => stores.end_ask(ask.id)?,
        }
        self.settle(daemon, stores, id).await;
        Ok(true)
    }

    /// Looks at the thread `id` again in a minute.
    fn look_later(&self, id: SubthreadId) {
        self.wakes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id, now_ms().saturating_add(LATER_MS));
    }

    /// Drives the thread `id` to rest, lets go of its projects, and sets
    /// the phase that it rests in. A turn that the main chat asked for gives
    /// it a report at its end.
    async fn settle(&self, daemon: &mut Daemon, stores: &SqliteStores, id: SubthreadId) {
        if let Err(error) = Box::pin(daemon.rest()).await {
            tracing::warn!(%id, error = %format!("{error:#}"), "a side thread did not come to rest");
        }
        #[cfg(feature = "thread-connects")]
        self.mind_connect(daemon, id);
        daemon.publish();
        let event = if daemon.waiting.is_some() {
            Event::Ask
        } else {
            Event::End
        };
        let outcome = if event == Event::End {
            let agent = daemon.assistant().clone();
            match daemon.op_state(&agent).await {
                Ok(state) => state,
                Err(error) => {
                    tracing::warn!(%id, %error, "the outcome of a side thread was not read");
                    None
                }
            }
        } else {
            None
        };
        // At an open, the phase can be the one of the last stop.
        let moved = stores.subthread(id).and_then(|thread| {
            let working = thread.is_some_and(|thread| thread.phase == Phase::Working);
            if event == Event::End && !working {
                stores.move_subthread(id, Event::Start, now_ms())?;
            }
            if let Some(state) = outcome
                && let Some(turn) = stores.turn_of(id)?
            {
                let failed = report::failure_at(&state, turn.failures_before);
                // A crash or rejection between preparation and submission
                // leaves both counters unchanged. It is not a success.
                if failed.is_some()
                    || turn
                        .segments_before
                        .is_none_or(|before| state.segments > before)
                {
                    let end = failed.map_or_else(|| report::end_at(&state), TurnEnd::Failed);
                    return stores.end_subthread(id, now_ms(), &end);
                }
            }
            stores.move_subthread(id, event, now_ms())
        });
        if let Err(error) = moved {
            tracing::warn!(%id, %error, "the phase of a side thread did not change");
        }
        // A reload pokes waiting threads. Recheck the recipient after the
        // phase is visible, in case the reload came during the send.
        #[cfg(feature = "thread-notices")]
        self.mind_notice(daemon, id);
        if event == Event::End
            && let Err(error) = self.report(daemon, stores, id).await
        {
            tracing::warn!(%id, error = %format!("{error:#}"), "a side thread gave no report");
            self.look_later(id);
        }
    }

    /// The answer to `request` when it is one of the threads, or one that
    /// the main chat and the threads answer together. `main` is the reads
    /// of the main chat. `None` leaves it to the main chat.
    pub(super) async fn answer(
        self: &Arc<Self>,
        main: &View,
        request: &Request,
    ) -> Option<Response> {
        let answer = match request {
            Request::Subthreads => self.listing(),
            Request::SubthreadShow { thread } => self.show(*thread),
            Request::SubthreadOpen {
                key,
                title,
                project,
                model,
            } => self.open_new(key, title.as_deref(), project.as_deref(), model.clone()),
            Request::SubthreadRename { thread, title } => self.rename(*thread, title),
            Request::SubthreadArchive { thread } => {
                let answer = self.shift(*thread, Event::Archive);
                self.tidy(*thread).await;
                answer
            }
            Request::SubthreadRestore { thread } => self.shift(*thread, Event::Restore),
            Request::InSubthread { thread, request } => self.ask(*thread, request).await,
            Request::SubthreadUnanswered { .. }
            | Request::SubthreadResend { .. }
            | Request::SubthreadDismiss { .. } => {
                #[cfg(feature = "thread-resend")]
                let answer = self.unanswered(request);
                #[cfg(not(feature = "thread-resend"))]
                let answer = Ok(refused(crate::features::missing(
                    "a message with no answer",
                    "thread-resend",
                )));
                answer
            }
            Request::SubthreadGoOn { thread } => {
                #[cfg(feature = "thread-go-on")]
                let answer = self.carry_on(*thread);
                #[cfg(not(feature = "thread-go-on"))]
                let answer = {
                    let _ = thread;
                    Ok(refused(crate::features::missing(
                        "a thread that goes on",
                        "thread-go-on",
                    )))
                };
                answer
            }
            Request::Approvals => return self.approvals(main).await,
            #[cfg(feature = "self-debug")]
            Request::Spend { since_ms } => return self.spend(main, *since_ms).await,
            _ => {
                let approval = decided(request)?;
                let asked = self.asked_by(approval);
                match asked {
                    Ok(None) => return None,
                    Ok(Some(id)) => self.ask(id, request).await,
                    Err(error) => Err(error),
                }
            }
        };
        Some(answer.unwrap_or_else(|error| {
            tracing::error!(error = %format!("{error:#}"), "a side thread request failed");
            refused(format!("{error:#}"))
        }))
    }

    /// The thread that asked for the approval `id`. `None` for the main
    /// chat.
    fn asked_by(&self, id: i64) -> Result<Option<SubthreadId>> {
        let Some(stores) = self.seed()?.stores(false)? else {
            return Ok(None);
        };
        Ok(stores.subthread_of_approval(id)?)
    }

    /// What the daemon of the thread `id` does now. `None` while no daemon
    /// of it runs.
    fn live_of(&self, id: SubthreadId) -> Option<Arc<live::Live>> {
        let slot = {
            let slots = self.slots.lock().unwrap_or_else(PoisonError::into_inner);
            slots.get(&id).cloned()?
        };
        // The slot is locked only while a daemon opens or closes, and no
        // tool runs then. So a list never waits for a thread.
        let running = slot.try_lock().ok()?;
        running
            .as_ref()
            .map(|running| Arc::clone(&running.parts.live))
    }

    /// The tool call that `thread` runs now. `None` while it does not work,
    /// while the model thinks, and while its daemon opens or closes.
    #[cfg(feature = "thread-steps")]
    fn step(&self, thread: &Subthread) -> Option<crate::protocol::SubthreadStep> {
        if thread.phase != Phase::Working {
            return None;
        }
        let step = self.live_of(thread.id)?.step_now()?;
        Some(crate::protocol::SubthreadStep {
            number: step.number,
            about: step.about,
            since_ms: step.since_ms,
        })
    }

    /// `thread` as the protocol shows it, with what it does now.
    #[cfg(feature = "thread-steps")]
    fn entry(&self, thread: &Subthread) -> SubthreadEntry {
        SubthreadEntry {
            step: self.step(thread),
            ..entry_of(thread)
        }
    }

    /// `thread` as the protocol shows it. This build does not know what it
    /// does now.
    #[cfg(not(feature = "thread-steps"))]
    #[expect(
        clippy::unused_self,
        reason = "a build with thread-steps asks the daemon of the thread"
    )]
    fn entry(&self, thread: &Subthread) -> SubthreadEntry {
        entry_of(thread)
    }

    /// The list of the threads.
    fn listing(&self) -> Result<Response> {
        let threads = match self.seed()?.stores(false)? {
            Some(stores) => stores.subthreads()?,
            None => Vec::new(),
        };
        Ok(Response::Subthreads {
            entries: threads.iter().map(|thread| self.entry(thread)).collect(),
        })
    }

    /// The thread `id` alone, by its number.
    fn show(&self, id: SubthreadId) -> Result<Response> {
        let found = match self.seed()?.stores(false)? {
            Some(stores) => stores.subthread(id)?,
            None => None,
        };
        Ok(found.map_or_else(
            || unknown(id),
            |thread| Response::Subthread {
                entry: self.entry(&thread),
            },
        ))
    }

    /// Opens a thread of the owner. With `project`, it has a project Sprite
    /// of its own there, which zerg makes. With `model`, it runs on that one
    /// for as long as it lives, and a model that cannot run opens no thread.
    fn open_new(
        &self,
        key: &str,
        title: Option<&str>,
        project: Option<&str>,
        model: Option<ThreadModel>,
    ) -> Result<Response> {
        let seed = self.seed()?;
        if let Some(name) = project
            && !on_a_sprite(&seed.view.config, name)
        {
            return Ok(refused(format!(
                "`{name}` is not a project with a project Sprite here"
            )));
        }
        let model = match model.map(ThreadModel::checked).transpose() {
            Ok(model) => model.flatten(),
            Err(why) => return Ok(refused(why.to_string())),
        };
        let model = match model.map(|choice| seed.kept(&choice)).transpose() {
            Ok(model) => model,
            Err(why) => return Ok(refused(format!("{why:#}"))),
        };
        let stores = seed.stores(true)?.context("the memory store is off")?;
        let title = title.and_then(name_from);
        let thread = stores.open_subthread(
            key,
            title.as_deref(),
            Opener::Owner,
            (project, model.as_ref()),
            now_ms(),
        )?;
        Ok(Response::Subthread {
            entry: entry_of(&thread),
        })
    }

    /// Gives the thread `id` another name.
    fn rename(&self, id: SubthreadId, title: &str) -> Result<Response> {
        let Some(title) = name_from(title) else {
            return Ok(refused("a side thread needs a name"));
        };
        let Some(stores) = self.seed()?.stores(false)? else {
            return Ok(unknown(id));
        };
        stores.name_subthread(id, &title, false)?;
        self.show(id)
    }

    /// Archives or restores the thread `id`.
    fn shift(&self, id: SubthreadId, event: Event) -> Result<Response> {
        let Some(stores) = self.seed()?.stores(false)? else {
            return Ok(unknown(id));
        };
        Ok(match stores.move_subthread(id, event, now_ms())? {
            Moved::Done(thread) => Response::Subthread {
                entry: entry_of(&thread),
            },
            Moved::Refused(thread) if event == Event::Archive && thread.phase == Phase::Idle => {
                refused(format!(
                    "{} has a queued message. Try again when its turn ends",
                    entry_of(&thread).name()
                ))
            }
            Moved::Refused(thread) => why_not(&thread),
            Moved::Unknown => unknown(id),
        })
    }

    /// The thread `id` with the newest seed and the store.
    ///
    /// # Errors
    ///
    /// Returns an error when no thread has the number.
    fn known(&self, id: SubthreadId) -> Result<(Arc<Seed>, Subthread, Arc<SqliteStores>)> {
        let seed = self.seed()?;
        let stores = seed.stores(true)?.context("the memory store is off")?;
        let thread = stores
            .subthread(id)?
            .with_context(|| format!("no side thread {id}"))?;
        Ok((seed, thread, stores))
    }

    /// The committed conversation of the thread `id`, for the main chat.
    ///
    /// # Errors
    ///
    /// Returns an error when the thread cannot be read.
    async fn conversation(&self, id: SubthreadId) -> Result<Option<Arc<Conversation>>> {
        let (seed, thread, stores) = self.known(id)?;
        let db = self.level(&seed, &thread).await?;
        seed.view_of(&thread, db, &stores)
            .state()
            .context("the thread cannot be read now. Try again later")?
    }

    /// The answer of the thread `id` to `request`: a read from its file,
    /// any other request through its loop.
    async fn ask(self: &Arc<Self>, id: SubthreadId, request: &Request) -> Result<Response> {
        if !takes(request) {
            return Ok(refused(
                "a side thread takes only messages and decisions. Ask the main chat for this",
            ));
        }
        if let Some(answer) = self.read(id, request).await? {
            return Ok(answer);
        }
        let handle = self.enter(id).await?;
        handle.ask_loop(request.clone()).await
    }

    /// The answer to a read of the thread `id`, from its file. `None` for
    /// another request, and when only the loop can read the state.
    async fn read(&self, id: SubthreadId, request: &Request) -> Result<Option<Response>> {
        let seed = self.seed()?;
        let found = match seed.stores(false)? {
            Some(stores) => stores.subthread(id)?.map(|thread| (thread, stores)),
            None => None,
        };
        let Some((thread, stores)) = found else {
            return Ok(Some(unknown(id)));
        };
        // A thread with no daemon runs nothing, so neither one opens it.
        match request {
            Request::Running => {
                return Ok(Some(Response::Running {
                    op: self.live_of(id).and_then(|live| live.running()),
                }));
            }
            Request::StopRun { run } => {
                return Ok(Some(Response::Stopped {
                    stopped: self.live_of(id).is_some_and(|live| live.stop_run(run)),
                }));
            }
            _ => {}
        }
        #[cfg(feature = "thread-spend")]
        if let Request::Spend { since_ms } = request {
            return self.spend_of(&seed, &thread, *since_ms).await.map(Some);
        }
        if !matches!(
            request,
            Request::History
                | Request::Thread
                | Request::Approvals
                | Request::Workspace
                | Request::WorkspaceFile { .. }
        ) {
            return Ok(None);
        }
        let db = self.level(&seed, &thread).await?;
        let view = seed.view_of(&thread, db, &stores);
        // The kept news in the store is that of the main chat.
        if matches!(request, Request::Thread) {
            return view
                .state()
                .map(|state| Ok(super::thread_of(&spine_of(state?.as_ref()), &[])))
                .transpose();
        }
        view.answer(request).await.transpose()
    }

    /// The approvals of the main chat and of each thread, oldest first.
    /// `None` when no thread waits.
    async fn approvals(&self, main: &View) -> Option<Response> {
        let waiting = self
            .waiting()
            .inspect_err(|error| {
                tracing::warn!(error = %format!("{error:#}"), "the side threads were not read");
            })
            .unwrap_or_default();
        if waiting.is_empty() {
            return None;
        }
        let mut all: Vec<ApprovalEntry> = match main.answer(&Request::Approvals).await? {
            Ok(Response::Approvals { entries }) => entries,
            // A main chat that never asks still shows what a thread asks.
            Ok(Response::Off { .. }) => Vec::new(),
            Ok(other) => return Some(other),
            Err(error) => return Some(refused(format!("{error:#}"))),
        };
        for thread in waiting {
            let asking = AskingSubthread {
                id: thread.id,
                name: entry_of(&thread).name(),
            };
            match self.read(thread.id, &Request::Approvals).await {
                Ok(Some(Response::Approvals { entries })) => {
                    all.extend(entries.into_iter().map(|entry| ApprovalEntry {
                        subthread: Some(asking.clone()),
                        ..entry
                    }));
                }
                Ok(_) => {}
                Err(error) => {
                    tracing::warn!(id = %thread.id, error = %format!("{error:#}"),
                        "the approvals of a side thread were not read");
                }
            }
        }
        all.sort_by_key(|entry| entry.id);
        Some(Response::Approvals { entries: all })
    }

    /// The threads that wait for the owner.
    fn waiting(&self) -> Result<Vec<Subthread>> {
        let Some(stores) = self.seed()?.stores(false)? else {
            return Ok(Vec::new());
        };
        let mut threads = stores.subthreads()?;
        threads.retain(|thread| thread.phase == Phase::Waiting);
        Ok(threads)
    }
}

impl Handle {
    /// A handle on the loop behind `jobs`, with no reads beside it.
    fn on(jobs: mpsc::Sender<Sent>, uid: u32, live: Arc<live::Live>) -> Self {
        Self {
            tx: jobs,
            uid,
            live: Some(live),
            reads: None,
            open_tick: Arc::default(),
        }
    }

    /// A handle on the side thread `id`, for a chat that streams. The
    /// daemon of the thread runs while the handle lives.
    ///
    /// # Errors
    ///
    /// Returns an error when this daemon hosts no threads, or the thread
    /// does not open.
    pub async fn thread(&self, id: SubthreadId) -> Result<Self> {
        self.threads_ready(&Request::Subthreads).await;
        let reads = self.reads.as_ref().context("this daemon has no reads")?;
        reads.enter_thread(id).await
    }

    /// Waits for the loop to host the side threads, when `request` is for
    /// one. The web server can take a request just before the loop starts.
    pub(super) async fn threads_ready(&self, request: &Request) {
        let hosted = |reads: &Arc<super::Reads>| reads.threads().is_some();
        if needs_threads(request) && !self.reads.as_ref().is_none_or(hosted) {
            // The loop answers its first job after it hosts them.
            let _ = self.status().await;
        }
    }

    /// The status of the main chat after a turn of a side thread. A tick
    /// arms a wake that the turn booked. When the main chat is busy, the
    /// last status that it gave answers.
    pub async fn status_beside(&self) -> super::HookStatus {
        if let Ok(Ok(ticked)) = tokio::time::timeout(STATUS_WAIT, self.tick()).await {
            return ticked.status;
        }
        self.reads
            .as_ref()
            .and_then(|reads| reads.status())
            .unwrap_or_default()
    }
}

impl super::Reads {
    /// A handle on the running daemon of the side thread `id`.
    ///
    /// # Errors
    ///
    /// Returns an error when this daemon hosts no threads, or the thread
    /// does not open.
    pub(super) async fn enter_thread(&self, id: SubthreadId) -> Result<Handle> {
        self.threads()
            .context("this assistant has no side threads here")?
            .enter(id)
            .await
    }
}

impl Daemon {
    /// Whether the engine took the message `key`.
    fn ran(&self, key: &str) -> Result<bool> {
        Ok(littleguy_stores::runtime_state::has_signal_key(
            self.owner_reads.as_ref(),
            AGENT_WORKFLOW_NAME,
            self.assistant().as_str(),
            key,
        )?)
    }

    /// Both the last answer and the last error survive later ops. Remember
    /// the failure count so a report can tell which belongs to this turn.
    async fn begin_thread_turn(
        &mut self,
        stores: &SqliteStores,
        id: SubthreadId,
        key: &str,
        attended: bool,
        owes: bool,
    ) -> Result<()> {
        let agent = self.assistant().clone();
        // A retry (including an ask recovered before end_ask) runs no new
        // op. Leave the original turn intact, including its report obligation.
        if self.ran(key)? {
            return Ok(());
        }
        let (failures, segments) = self
            .op_state(&agent)
            .await?
            .map_or((0, 0), |state| (state.failures, state.segments));
        Ok(stores.begin_turn(id, key, (attended, owes), failures, segments)?)
    }

    /// Hosts the side threads of this daemon, and goes on with each turn
    /// that a stop cut.
    pub(super) fn start_threads(&self) -> Arc<Threads> {
        // A request passes as soon as the reads show the host, so the host
        // knows what a thread opens from before that.
        let host: Arc<Threads> = Arc::default();
        host.refresh(self.seed());
        let threads = self.reads.host(host);
        if let Some(link) = &self.kit.thread_host {
            link.set(&threads);
        }
        // The host reads what a thread opens from the published state.
        self.publish();
        threads.resume();
        threads
    }

    /// Takes `read`, the profile that the run of this side thread read
    /// last. An equal profile needs no reload before the next op (ADR
    /// `a-thread-keeps-the-profile-it-read`).
    fn know_profile(&mut self, read: Option<&Profile>) {
        let same = read == self.thread_profile.as_ref();
        self.reload_due = reads_again(read.is_some(), same);
    }

    /// The profile that the run of this side thread read last. `None` when
    /// the run must still read the one of this daemon.
    fn read_profile(&self) -> Option<Profile> {
        self.thread_profile
            .clone()
            .filter(|_| keeps_profile(self.reload_due))
    }

    /// What the daemon of a side thread opens from now.
    pub(super) fn seed(&self) -> Seed {
        let kit = &self.kit;
        Seed {
            view: Arc::new(self.view()),
            tenant: kit.tenant.clone(),
            model: Arc::clone(&kit.model),
            extras: kit.extras_beside(),
            #[cfg(any(
                feature = "projects",
                feature = "jobs",
                feature = "followups",
                feature = "mutants",
                feature = "thread-notices"
            ))]
            seat: SeatParts {
                #[cfg(feature = "projects")]
                holds: Arc::clone(&kit.holds),
                #[cfg(feature = "jobs")]
                jobs: kit.jobs.clone(),
                #[cfg(feature = "followups")]
                wake_links: kit.wake_links.clone(),
                #[cfg(feature = "mutants")]
                mutants: kit.mutants.bell(),
                #[cfg(feature = "thread-notices")]
                chats: Arc::clone(&self.chats),
                #[cfg(feature = "thread-notices")]
                approver: self.approver.clone(),
            },
            folders: Folders {
                home: kit.home.clone(),
                config: self.config_dir().map(Path::to_path_buf),
                #[cfg(feature = "projects")]
                projects: kit.projects_base.clone(),
                #[cfg(feature = "projects")]
                checkouts: kit.projects_dir.clone(),
                #[cfg(feature = "scripts")]
                scripts: kit.scripts_default.clone(),
                #[cfg(feature = "skills")]
                skills: self.skills_default.clone(),
            },
            files: kit.thread_files.clone(),
            models: kit.thread_models.clone(),
        }
    }

    /// Drives the run of this side thread until it rests: it ended its op,
    /// or it waits for the owner. A run in the backoff of a model retry
    /// naps and goes on.
    ///
    /// # Errors
    ///
    /// Returns an error when the runtime or the store fails.
    async fn rest(&mut self) -> Result<()> {
        let id = self.assistant().clone();
        loop {
            self.know_marks().await?;
            let run = self.drive_unasked(&id).await?;
            if self.settle(run.as_ref(), None).await?.is_some() {
                return Ok(());
            }
            self.waiting = None;
            let now = (self.clock)().as_millisecond();
            let Some(wake) = self.next_wake_ms() else {
                return Ok(());
            };
            let hold = i64::try_from(HOLD_FOR_WAKE.as_millis()).unwrap_or(i64::MAX);
            if wake.saturating_sub(now) > hold {
                tracing::debug!(wake, "a side thread rests before a wake that is far off");
                return Ok(());
            }
            tokio::time::sleep(super::one_shot::nap(now, Some(wake))).await;
        }
    }

    /// Starts the run of a new side thread with `copy`, the files of the
    /// main chat, and with the flow label of `marks`.
    ///
    /// # Errors
    ///
    /// Returns an error when the files cannot be written, or the run does
    /// not start.
    async fn start_with(&mut self, copy: Option<Copy>, marks: Marks) -> Result<()> {
        if copy.is_none() && !marks.outside {
            return Ok(());
        }
        let id: AgentId = self.assistant().clone();
        let mut state = autumn_harvest_agent::AgentState::default();
        if marks.outside {
            let label = autumn_harvest_agent::flow::labels::UNTRUSTED_INPUT;
            state.flow_labels.insert(label.to_owned());
        }
        if let Some(copy) = copy {
            let store = crate::workspace_blobs::store(
                crate::tools::workspace_for(&self.kit.db),
                self.kit.keys.workspace_codecs(),
            );
            let scope = WorkspaceMount::agent_scope(id.as_str());
            state.workspace = Some(store.save(&scope, 1, &copy.files).await?);
            state.workspace_labels = copy.labels;
            state.workspace_generation = 1;
        }
        let input = serde_json::json!({"state": state});
        self.rt
            .start_workflow_with_id(AGENT_WORKFLOW_NAME, id.as_str(), input)?;
        Ok(())
    }
}

impl Daemon {
    /// Gives the run the flow label of outside text, before the message
    /// `ask` of a main chat that holds such text. The Rule of Two then
    /// counts the message as text from outside.
    ///
    /// The engine takes labels with a message from a peer. This one has a
    /// mandate that already passed the assistant, so the engine takes the
    /// labels, refuses the cycle and calls no model.
    ///
    /// # Errors
    ///
    /// Returns an error when the runtime fails, or the run does not have
    /// the label at the end. The message must not run then.
    async fn label_outside(&mut self, ask: i64) -> Result<()> {
        use autumn_harvest_agent::agent::{AgentOp, PeerEnvelope};
        use autumn_harvest_agent::flow::labels::UNTRUSTED_INPUT;
        let id: AgentId = self.assistant().clone();
        let labelled = |state: Option<Arc<Conversation>>| {
            state.is_some_and(|state| state.flow_labels.contains(UNTRUSTED_INPUT))
        };
        if labelled(self.op_state(&id).await?) {
            return Ok(());
        }
        let mut mandate = autumn_harvest_agent::Mandate::new(id.kind());
        mandate.chain.push(String::from(MAIN_PEER));
        let op = AgentOp::PeerMessage(PeerEnvelope {
            from: String::from(MAIN_PEER),
            sender: String::from(MAIN_PEER),
            seq: u64::try_from(ask).unwrap_or_default(),
            text: String::new(),
            mandate,
            flow_labels: std::iter::once(UNTRUSTED_INPUT.to_owned()).collect(),
            reply_to: None,
            waiting: Vec::new(),
            mesh: None,
            sample: None,
        });
        let key = format!("outside:{ask}");
        sqlite::send(&mut self.rt, &id, &op, Some(&key))?;
        self.drive_op(&id).await?;
        anyhow::ensure!(
            labelled(self.op_state(&id).await?),
            "the thread did not take the mark of outside text"
        );
        Ok(())
    }
}

/// The files of the main chat, for a new thread.
struct Copy {
    files: autumn_harvest_agent::Workspace,
    labels: std::collections::BTreeSet<String>,
}

impl Copy {
    /// `files` that a call of the main chat kept, whose reads are `main`.
    /// The turn of that call can hold text from outside that the committed
    /// state does not show, and `marks` say so.
    ///
    /// # Errors
    ///
    /// Returns an error when the state of the main chat cannot be read.
    fn with(files: autumn_harvest_agent::Workspace, main: &View, marks: Marks) -> Result<Self> {
        let state = main.state().transpose()?;
        // A state that does not read now can hold the label.
        let outside = marks.outside || state.is_none();
        let mut labels = state
            .flatten()
            .map(|state| state.workspace_labels.clone())
            .unwrap_or_default();
        if outside {
            let label = autumn_harvest_agent::flow::labels::UNTRUSTED_INPUT;
            labels.insert(label.to_owned());
        }
        Ok(Self { files, labels })
    }

    /// A copy of the workspace of the main chat, whose reads are `main`.
    /// `None` when it has none.
    ///
    /// # Errors
    ///
    /// Returns an error when the state of the main chat cannot be read.
    async fn of(main: &View) -> Result<Option<Self>> {
        let Some(state) = main.state() else {
            tracing::warn!(
                "the workspace of the main chat cannot be read, so a thread starts empty"
            );
            return Ok(None);
        };
        let Some(state) = state?.filter(|state| state.workspace.is_some()) else {
            return Ok(None);
        };
        let labels = state.workspace_labels.clone();
        match main.workspace(Some(state)).await {
            Ok(files) => Ok(Some(Self { files, labels })),
            // A host that lost the files says so on the Files page.
            Err(error) => {
                tracing::warn!(error = %format!("{error:#}"), "a side thread starts with no files");
                Ok(None)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The Sprite may pause once the last changes shipped, and the queue
    /// goes at the end of the linger.
    #[tokio::test(start_paused = true)]
    async fn a_loop_that_lingers_lets_go_of_the_sprite_and_then_of_its_queue() {
        let (tx, mut jobs) = mpsc::channel(1);
        let parts = Parts {
            live: Arc::default(),
            nudge: Arc::default(),
            kept: Arc::default(),
        };
        parts.keep(Some(tx));
        let (_stop, mut closing) = watch::channel(false);
        let start = tokio::time::Instant::now();
        let rest = Rest {
            deadline: None,
            until: start + Duration::from_secs(120),
            shipped: start + Duration::from_secs(5),
        };
        let mut hold = Some(littleguy_core::sprite_hold::busy_soon());
        {
            let waits = wait(&mut jobs, &parts, &mut closing, &rest, &mut hold);
            let early = tokio::time::timeout(Duration::from_secs(60), waits).await;
            assert!(early.is_err(), "it still lingers");
        }
        assert!(hold.is_none() && parts.lingers());
        let next = wait(&mut jobs, &parts, &mut closing, &rest, &mut hold).await;
        assert!(matches!(next, Next::End));
        assert_eq!(start.elapsed(), Duration::from_secs(120));
    }
}
