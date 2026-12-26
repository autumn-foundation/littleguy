//! A build: read the memory backup of each assistant into the warehouse.
//!
//! One build runs at a time, and it reads one backup at a time, so the
//! Sprite holds one restored memory at most. An assistant whose backup
//! fails keeps the facts of its last good build, with the error beside
//! them. An assistant whose backup did not change is not read again.
//!
//! The book of the builds is a file beside the warehouse. It names the
//! backup that a build reads now. When the process dies there, as when a
//! backup does not fit the memory, the next start finds that name. It
//! records the error, and later builds read that backup last.
//!
//! A read can also hang. Each step of a read has a time limit, so the build
//! goes on with the other backups. Nothing can stop the thread of a read
//! that hangs, so [`Brain::wedged`] then tells the binary to start again
//! after the build.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use littleguy_stores::backup_facts::{self, BackupFact};
use serde::{Deserialize, Serialize};
use tokio::sync::Notify;

use crate::fact::FORMAT;
use crate::fetch::{Source, fetch};
use crate::hold::Hold;
use crate::warehouse::{AgentKey, Page, Query, Warehouse, WarehouseError, Written, empty};

/// The error of a backup that a build did not survive.
const DIED: &str = "the reader stopped while it read this backup: it may not fit the memory of \
                    the Sprite";

/// The longest download of one backup.
const DOWNLOAD_LIMIT: Duration = Duration::from_mins(15);

/// The longest restore of one backup with the write of its facts. A normal
/// one takes seconds.
const READ_LIMIT: Duration = Duration::from_mins(10);

/// The step of a read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    /// The backup downloads.
    Download,
    /// The backup restores, and its facts go into the warehouse.
    Read,
}

/// The backup that a build reads now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reading {
    /// The assistant.
    pub agent: AgentKey,
    /// What the build does with its backup.
    pub step: Step,
    /// How long this step runs already, in seconds.
    pub secs: u64,
}

/// How a build reads the facts of the backup at a path.
type Reader = fn(&Path) -> Result<Vec<BackupFact>, String>;

/// The time limits of one read, and its reader. A test sets its own.
#[derive(Debug, Clone, Copy)]
struct Limits {
    download: Duration,
    read: Duration,
    reader: Reader,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            download: DOWNLOAD_LIMIT,
            read: READ_LIMIT,
            reader: |path| backup_facts::live_facts(path).map_err(|error| error.to_string()),
        }
    }
}

/// What a build does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuildRequest {
    /// The backups to read.
    pub sources: Vec<Source>,
    /// The assistants that stay in the warehouse. The build deletes the
    /// facts of each other one. An assistant with no backup in `sources`
    /// keeps the facts that it has.
    pub keep: Vec<AgentKey>,
}

/// How the last build of one assistant went.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentBuild {
    /// The SHA-256 of the backup that its facts come from. Empty before the
    /// first good build.
    pub sha256: String,
    /// The version of its rows.
    pub format: u32,
    /// Its facts in the warehouse.
    pub facts: u64,
    /// The entries from outside text that stayed out.
    pub left_out: u64,
    /// When the assistant shipped the backup, in epoch milliseconds.
    pub shipped_ms: i64,
    /// Why the last read failed. The facts are then of an older backup.
    pub error: Option<String>,
}

/// The book of the builds, as the file keeps it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Book {
    agents: BTreeMap<AgentKey, AgentBuild>,
    /// The assistant whose backup a build reads now.
    reading: Option<AgentKey>,
    /// When the last build ended, in epoch milliseconds.
    finished_ms: Option<i64>,
}

/// What the server says about its builds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    /// Whether a build runs.
    pub building: bool,
    /// The backups that the running build has read.
    pub done: usize,
    /// The backups of the running build.
    pub total: usize,
    /// The backup that the running build reads now.
    pub reading: Option<Reading>,
    /// When the last build ended, in epoch milliseconds.
    pub finished_ms: Option<i64>,
    /// How each assistant did.
    pub agents: BTreeMap<AgentKey, AgentBuild>,
}

/// The mutable part of a [`Brain`].
#[derive(Debug, Default)]
struct State {
    book: Book,
    done: usize,
    total: usize,
    /// The backup that the build reads now, and when its step started.
    reading: Option<(AgentKey, Step, Instant)>,
    /// Whether a read hung. Its thread still runs.
    wedged: bool,
}

#[derive(Debug)]
struct Inner {
    warehouse: Warehouse,
    /// Where a downloaded backup waits for its read.
    tmp: PathBuf,
    book_file: PathBuf,
    /// The socket of the Sprite API.
    socket: PathBuf,
    http: reqwest::Client,
    building: AtomicBool,
    state: Mutex<State>,
    limits: Limits,
    /// Tells the binary that a build ended with a read that hangs.
    wedged: Notify,
}

/// The warehouse of one owner, with its builds.
#[derive(Debug, Clone)]
pub struct Brain(Arc<Inner>);

/// Why the brain did not open.
#[derive(Debug, thiserror::Error)]
pub enum OpenError {
    /// The disk failed.
    #[error("the directory of the warehouse did not open: {0}")]
    Io(std::io::Error),
    /// The warehouse failed.
    #[error(transparent)]
    Warehouse(#[from] WarehouseError),
    /// The HTTP client did not start.
    #[error("the HTTP client did not start: {0}")]
    Http(reqwest::Error),
}

impl From<std::io::Error> for OpenError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<reqwest::Error> for OpenError {
    fn from(error: reqwest::Error) -> Self {
        Self::Http(error)
    }
}

/// The time now, in epoch milliseconds.
fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|since| i64::try_from(since.as_millis()).ok())
        .unwrap_or_default()
}

/// `limit` in words.
fn minutes(limit: Duration) -> String {
    format!("{} minutes", limit.as_secs() / 60)
}

/// Marks the build as ended, also after a panic.
struct Building<'a>(&'a AtomicBool);

impl Drop for Building<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

impl Brain {
    /// Opens the brain in `dir`, with the Sprite API at `socket`. It clears
    /// the backups that a stopped build left on the disk.
    ///
    /// # Errors
    ///
    /// Returns an error when the disk fails or the HTTP client does not
    /// start.
    pub fn open(dir: &Path, socket: &Path) -> Result<Self, OpenError> {
        Self::open_with(dir, socket, Limits::default())
    }

    fn open_with(dir: &Path, socket: &Path, limits: Limits) -> Result<Self, OpenError> {
        let tmp = dir.join("tmp");
        empty(&tmp)?;
        let book_file = dir.join("book.json");
        let mut book: Book = match std::fs::read(&book_file) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|error| {
                // The next build reads every backup again.
                tracing::warn!(%error, "the book of the builds does not read; it starts new");
                Book::default()
            }),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Book::default(),
            Err(error) => return Err(error.into()),
        };
        if let Some(agent) = book.reading.take() {
            book.agents.entry(agent).or_default().error = Some(DIED.to_owned());
        }
        let brain = Self(Arc::new(Inner {
            warehouse: Warehouse::open(dir.join("facts"))?,
            tmp,
            book_file,
            socket: socket.to_path_buf(),
            http: crate::fetch::client()?,
            building: AtomicBool::new(false),
            state: Mutex::new(State {
                book,
                ..State::default()
            }),
            limits,
            wedged: Notify::new(),
        }));
        brain.0.save(&brain.0.state().book)?;
        Ok(brain)
    }

    /// Where the builds stand.
    #[must_use]
    pub fn status(&self) -> Status {
        let state = self.0.state();
        Status {
            building: self.0.building.load(Ordering::SeqCst),
            done: state.done,
            total: state.total,
            reading: state.reading.as_ref().map(|(agent, step, since)| Reading {
                agent: agent.clone(),
                step: *step,
                secs: since.elapsed().as_secs(),
            }),
            finished_ms: state.book.finished_ms,
            agents: state.book.agents.clone(),
        }
    }

    /// Waits until a build ends with a read that hangs. The process must
    /// then end, because only that stops the thread of the read. The brain
    /// starts no other build before.
    pub async fn wedged(&self) {
        self.0.wedged.notified().await;
    }

    /// Answers `query` on a blocking thread.
    ///
    /// # Errors
    ///
    /// Returns an error when the warehouse fails.
    pub async fn query(&self, query: Query) -> Result<Page, WarehouseError> {
        let brain = self.clone();
        tokio::task::spawn_blocking(move || brain.0.warehouse.query(&query))
            .await
            .map_err(|error| WarehouseError::Row(error.to_string()))?
    }

    /// Starts the build `request` in the background. Answers false, and
    /// does nothing, while another build runs. Call it inside a tokio
    /// runtime.
    #[must_use]
    pub fn start(&self, request: BuildRequest) -> bool {
        if self.0.building.swap(true, Ordering::SeqCst) {
            return false;
        }
        {
            let mut state = self.0.state();
            state.done = 0;
            state.total = request.sources.len();
        }
        let brain = self.clone();
        tokio::spawn(async move {
            let building = Building(&brain.0.building);
            let hold = Hold::start(&brain.0.socket);
            if let Err(error) = brain.0.build(request).await {
                tracing::error!(%error, "the build did not end");
            }
            hold.release().await;
            if brain.0.state().wedged {
                // The next build waits for the new process.
                std::mem::forget(building);
                brain.0.wedged.notify_one();
            }
        });
        true
    }
}

impl Inner {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Writes `book` through a rename.
    fn save(&self, book: &Book) -> std::io::Result<()> {
        let next = self.book_file.with_extension("next");
        std::fs::write(&next, serde_json::to_vec(book)?)?;
        std::fs::File::open(&next)?.sync_all()?;
        std::fs::rename(&next, &self.book_file)
    }

    /// Changes the book, and saves it.
    fn note(&self, change: impl FnOnce(&mut Book)) -> std::io::Result<()> {
        let mut state = self.state();
        change(&mut state.book);
        self.save(&state.book)
    }

    /// Runs the build `request` to its end.
    async fn build(&self, request: BuildRequest) -> Result<(), WarehouseError> {
        let BuildRequest { mut sources, keep } = request;
        // The facts of an assistant that left go first, so they leave the
        // disk also when a backup stops the build.
        self.warehouse.keep_only(&keep)?;
        self.note(|book| book.agents.retain(|agent, _| keep.contains(agent)))?;
        sources.retain(|source| keep.contains(&source.agent));
        // A backup that failed goes last, so it never keeps the others out.
        let failed = |source: &Source| {
            self.state()
                .book
                .agents
                .get(&source.agent)
                .is_some_and(|build| build.error.is_some())
        };
        sources.sort_by_key(failed);
        self.state().total = sources.len();
        for source in sources {
            self.read(&source).await?;
            self.state().done += 1;
        }
        self.note(|book| book.finished_ms = Some(now_ms()))?;
        Ok(())
    }

    /// Reads one backup, unless its facts are in the warehouse already.
    async fn read(&self, source: &Source) -> Result<(), WarehouseError> {
        let current = self
            .state()
            .book
            .agents
            .get(&source.agent)
            .is_some_and(|build| build.sha256 == source.sha256 && build.format == FORMAT)
            && self.warehouse.holds(&source.agent);
        if current {
            self.note(|book| {
                if let Some(build) = book.agents.get_mut(&source.agent) {
                    build.shipped_ms = source.shipped_ms;
                    build.error = None;
                }
            })?;
            return Ok(());
        }
        self.note(|book| book.reading = Some(source.agent.clone()))?;
        tracing::info!(
            agent = source.agent.as_str(),
            bytes = source.len,
            "a build reads a backup"
        );
        // A read that hangs can still open its file, so each has its own.
        let path = self.tmp.join(format!("{}.backup", source.agent.as_str()));
        let read = self.load(source, &path).await;
        self.state().reading = None;
        // The backup is private, so it leaves the disk at once.
        match std::fs::remove_file(&path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error.into()),
            _ => {}
        }
        if let Err(error) = &read {
            tracing::warn!(
                agent = source.agent.as_str(),
                error,
                "a backup did not read"
            );
        }
        self.note(|book| {
            book.reading = None;
            let build = book.agents.entry(source.agent.clone()).or_default();
            match read {
                Ok(written) => {
                    *build = AgentBuild {
                        sha256: source.sha256.clone(),
                        format: FORMAT,
                        facts: written.facts,
                        left_out: written.left_out,
                        shipped_ms: source.shipped_ms,
                        error: None,
                    };
                }
                Err(error) => build.error = Some(error),
            }
        })?;
        Ok(())
    }

    /// Downloads, restores and writes the facts of `source`.
    async fn load(&self, source: &Source, path: &Path) -> Result<Written, String> {
        let Limits {
            download,
            read,
            reader,
        } = self.limits;
        self.step(source, Step::Download);
        tokio::time::timeout(download, fetch(&self.http, source, path))
            .await
            .map_err(|_| format!("the download took more than {}", minutes(download)))?
            .map_err(|error| error.to_string())?;
        let (warehouse, agent, path) = (
            self.warehouse.clone(),
            source.agent.clone(),
            path.to_owned(),
        );
        self.step(source, Step::Read);
        let task = tokio::task::spawn_blocking(move || {
            let facts = reader(&path)?;
            warehouse
                .stage(&agent, &facts)
                .map_err(|error| error.to_string())
        });
        let Ok(ended) = tokio::time::timeout(read, task).await else {
            self.state().wedged = true;
            return Err(format!(
                "the read of the backup took more than {}, so the build went on without it",
                minutes(read)
            ));
        };
        let written = ended.map_err(|_| String::from("the read of the backup crashed"))??;
        // Only a read in time gets here, so a late one never changes the
        // facts that the book describes.
        self.warehouse
            .publish(&source.agent)
            .map_err(|error| error.to_string())?;
        Ok(written)
    }

    /// Notes that the read of `source` is at `step` now.
    fn step(&self, source: &Source, step: Step) {
        self.state().reading = Some((source.agent.clone(), step, Instant::now()));
    }
}

#[cfg(test)]
pub(crate) mod tests;
