//! The memory blocks and the episode log in AletheiaDB (ADR 0047).
//!
//! [`AletheiaStores`] implements the engine's [`MemoryStore`] and
//! [`EpisodeStore`] on a directory of AletheiaDB, through
//! `autumn-plugin-aletheiadb`. The rules stay in the engine, as in the
//! SQLite store: `memory::apply_to` for a memory edit and [`EpisodeLog`]
//! for the log. Each change is one write transaction.
//!
//! The store also keeps what the prompt cannot hold. Each version of each
//! memory entry is a `Fact` node, and an entry that goes away has its valid
//! time ended. Each episode is an `Episode` node that stays when the log
//! evicts it. Both carry an embedding, so [`AletheiaStores::recall`] finds
//! them by meaning, at every time, now or as of a past time. With the
//! `semantic-reasoning` feature, [`AletheiaStores::connect`] finds what
//! lies between topics. With the `explore` feature, the views of
//! [`explore`] read the memory through more engines of AletheiaDB.
//!
//! The temporal vector index of AletheiaDB keeps the vectors as they were
//! at each write (ADR 0047, amended). A recall as of a past time reads it,
//! so it also finds a node that a clear retracted since. Its snapshots
//! cost memory and time, so the owner sets how many the store keeps:
//! `[memory] history`. Zero turns the index off.
//!
//! One lock runs the writes one at a time. A write transaction of
//! AletheiaDB does not refuse two writers that each create a key that the
//! other one looks for. The embedding calls run before each write, while
//! the lock waits.
//!
//! Upkeep never blocks a read or a write. A node that waits for its vector
//! is filled by [`AletheiaStores::fill`], in the background, one short
//! write at a time (ADR `embeddings-fill-in-the-background`). The engine
//! saves its indexes on its own thread.
//!
//! The store links what it knows as it writes: `REPLACES` between two
//! versions, `FROM` from a fact to the episode of its run, and `NEXT`
//! between the episodes of a scope (ADR `memory-writes-its-edges`).
//!
//! Each call to AletheiaDB goes through `health::Db`, which counts it,
//! so [`AletheiaStores::health`] reports latency and errors (ADR
//! `memory-health`).

#[cfg(feature = "semantic-reasoning")]
mod connect;
mod edges;
mod ends;
#[cfg(feature = "entity-graph")]
mod entities;
#[cfg(feature = "explore")]
pub mod explore;
mod fill;
pub(crate) mod graph;
pub mod health;
mod index;
mod log;
mod lookup;
mod mirror;
#[cfg(all(feature = "entity-graph", feature = "semantic-reasoning"))]
mod paths;
#[cfg(feature = "explore-copy")]
pub mod projection;
mod rebuild;
mod recall;
pub mod reembed;
mod research;
mod step;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use autumn_harvest_agent::episode::{
    Appended, Cleared, Episode, EpisodeLog, EpisodeStore, PassMark,
};
use autumn_harvest_agent::memory::{
    EditKey, MemoryBlock, MemoryChange, MemoryOp, MemoryScope, MemoryStore, MemoryUndo,
    MemoryUndone, Tracked,
};
use autumn_harvest_agent::model::BoxFuture;
use autumn_harvest_agent::{AgentError, ErrorKind};
use autumn_plugin_aletheiadb::tuning::{
    SnapshotRetention, SnapshotSchedule, TemporalVectorSettings,
};
use autumn_plugin_aletheiadb::{
    AletheiaDb, AletheiaDbConfig, AletheiaDbError, AletheiaTime, ErrorKind as DbErrorKind,
    IN_MEMORY, NodeView, VectorMetric, WriteTx,
};
use littleguy_core::embed::Embedder;
use serde_json::Value;

#[cfg(feature = "semantic-reasoning")]
pub use self::connect::{
    Connect, Connection, Found, Link, MAX_BRIDGES, MAX_TOPICS, MIN_TOPICS, Step,
};
use self::graph::{
    CLEAR, DERIVED, EDGES, EDIT_KEY, EMBEDDING, ENTITY, EPISODE, FACT, LOG, LOG_ENTRY, LOG_KEY,
    META, Reads, SCOPE, find_all, find_one, flag, int, join, patch, props, retract_all, text, uint,
    vector,
};
pub use self::graph::{CONTRADICTS, ENDS, FROM, NEXT, REPLACES};
use self::log::{Entry, Parts, align};
pub use self::mirror::{EMBED_CHARS, Mirrored, NoteChange, embed_input, plan as plan_notes};
use self::rebuild::Read;
pub use self::recall::{Grounding, NOTE_EXCERPT, Recall, RecallKind, Recalled, Via};
pub use self::research::{Grade, Learned, Unchecked};
use self::step::{At, MoveStep, named, stopped};
use crate::held_lock::HeldLock;
use crate::memory_undo::{self, Rule};
pub use littleguy_core::recall_window::Window;

/// The most edit keys that one memory scope keeps, as in the SQLite store.
pub const MAX_EDIT_KEYS: u64 = 4_096;

/// The name of the directory beside the database.
pub const DIRECTORY: &str = "memory.aletheia";

/// The snapshots between two full copies of the vector index. A delta
/// snapshot holds the vectors that changed since the last full copy.
const FULL_SNAPSHOT_EVERY: usize = 32;

/// The file in which AletheiaDB records the settings of the temporal
/// vector index. A reopen turns the index on again from it.
const HISTORY_FILE: &str = "indexes/temporal_vector_indexes.dat";

/// The property of the `Meta` node that keeps the digest of the memory
/// rows that the move read (issue 130).
const MOVED_DIGEST: &str = "moved_digest";

/// How long one call to the database may take while the machine is awake.
/// An import of a large `memory.db` writes in one transaction.
/// [`health::Db`] keeps this limit.
const CALL_TIMEOUT_MS: u64 = 120_000;

/// The limit that the client itself keeps: one day, the most that it takes.
///
/// Its clock counts a pause of the Sprite, so a short limit failed calls
/// that a pause froze (ADR `a-pause-is-not-a-slow-call`). The engine gets
/// the same ceiling for a scan that names its own time.
const CLOCK_LIMIT_MS: u32 = 86_400_000;

/// A failure to open the store.
#[derive(Debug, thiserror::Error)]
pub enum OpenError {
    /// Another process holds the lock file of the directory.
    #[error("another process holds the lock {0}: stop the other daemon first")]
    Locked(PathBuf),
    /// The lock file does not open.
    #[error("the lock file of the memory directory does not open: {0}")]
    Io(std::io::Error),
    /// The database does not open.
    #[error("the memory directory does not open: {0}")]
    Db(AletheiaDbError),
    /// The directory holds vectors of other dimensions. [`open`](AletheiaStores::open)
    /// moves the directory to the new length on this error, so it reaches a
    /// caller only when the moved directory still holds the old length.
    #[error(
        "memory.embeddings.dimensions is {configured}, but the memory directory holds vectors \
         of {stored}, even after a move to new embeddings: read `lg embeddings`"
    )]
    Dimensions {
        /// The dimensions in the directory.
        stored: u32,
        /// The dimensions of the embedder.
        configured: u32,
    },
    /// A step of the open failed after the database opened (issue #493).
    #[error("the open stopped at {step}: {error}")]
    Step {
        /// The step.
        step: &'static str,
        /// Why it failed.
        error: Box<Self>,
    },
    /// A store call failed while the store opened.
    #[error(transparent)]
    Agent(#[from] AgentError),
    /// The move to an embedder of other dimensions stopped (ADR
    /// memory-moves-to-new-embeddings).
    #[error(transparent)]
    Move(#[from] reembed::MoveError),
}

// The messages of `Io` and `Db` print the cause. So the cause is not the
// `source` of the error, and a `{:#}` chain prints it once (issue 130).
impl From<std::io::Error> for OpenError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<AletheiaDbError> for OpenError {
    fn from(error: AletheiaDbError) -> Self {
        Self::Db(error)
    }
}

/// The memory and the episode log of littleguy in AletheiaDB.
pub struct AletheiaStores {
    db: health::Db,
    /// The directory, or `None` for a store in memory.
    dir: Option<PathBuf>,
    /// The most snapshots of the temporal vector index, or 0 when it is off.
    history: usize,
    /// When the store opened, in epoch milliseconds.
    opened_ms: i64,
    /// How long the open of the engine took, in milliseconds.
    open_millis: u64,
    embedder: Arc<dyn Embedder>,
    /// The lock of each write. It also holds the episode log that the
    /// store wrote last, for the next change of that log.
    writer: tokio::sync::Mutex<Option<Written>>,
    /// Shared by recall, connect and skill discovery, including after reload.
    refresh: tokio::sync::Mutex<()>,
    /// The background fill of the vectors that wait.
    filler: fill::Filler,
    template: Mutex<Vec<MemoryBlock>>,
    /// The earliest time in epoch milliseconds that a recall reads the
    /// temporal vector index for, or [`NO_HISTORY`] when the index is off.
    /// An earlier snapshot holds the vectors of an embedder that the
    /// directory no longer uses.
    history_from_ms: AtomicI64,
    /// The lock file of the directory. It is held while the store is open.
    /// The open keeps a second handle, so a failed start does not let go
    /// of the lock while a move of the directory runs.
    _lock: Option<Arc<HeldLock>>,
}

impl std::fmt::Debug for AletheiaStores {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AletheiaStores")
            .field("db", &self.db)
            .field("embedder", &self.embedder.name())
            .finish_non_exhaustive()
    }
}

/// The value of `history_from_ms` when the temporal vector index is off.
const NO_HISTORY: i64 = i64::MAX;

/// The directory of the store beside the database `db`.
#[must_use]
pub fn path_for(db: &Path) -> PathBuf {
    db.parent()
        .unwrap_or_else(|| Path::new("."))
        .join(DIRECTORY)
}

/// A store error as the engine sees it. A database failure can pass, so a
/// retry may help.
fn unavailable(error: &AletheiaDbError) -> AgentError {
    AgentError::new(
        ErrorKind::Unavailable,
        format!("the memory store failed: {error}"),
    )
}

/// A stored value that does not decode stays broken.
fn undecodable(what: impl std::fmt::Display) -> AgentError {
    AgentError::new(
        ErrorKind::Decode,
        format!("the memory store holds a value that does not decode: {what}"),
    )
}

/// A failure inside one transaction: a database error, or a value that
/// does not decode. The plugin carries the second one as invalid input.
fn decode_in_tx(what: impl std::fmt::Display) -> AletheiaDbError {
    AletheiaDbError::InvalidInput(format!("undecodable: {what}"))
}

/// The error that a transaction failure gives the engine.
fn agent(error: &AletheiaDbError) -> AgentError {
    let message = error.to_string();
    if let Some(rest) = message.split("undecodable: ").nth(1) {
        return undecodable(rest);
    }
    unavailable(error)
}

/// The settings of the database at `path`. The open builds the vector
/// index: it keeps the index that the directory holds, and fills a new one
/// from the stored nodes. With `history` above zero it then turns on the
/// temporal vector index, which the engine fills from the history.
fn db_config(path: String, dimensions: u32, history: usize) -> AletheiaDbConfig {
    let mut config = AletheiaDbConfig::default();
    config.path = path;
    config.vector_property = Some(EMBEDDING.to_owned());
    config.vector_dimensions = Some(dimensions);
    config.vector_metric = VectorMetric::Cosine;
    config.timeout_ms = u64::from(CLOCK_LIMIT_MS);
    config.auto_vector_index = true;
    config.database = if config.is_in_memory() {
        log_settings()
    } else {
        disk_settings()
    };
    if history > 0 {
        let mut temporal = TemporalVectorSettings::default();
        // A snapshot at each write that changes a vector, as the fill
        // from the history takes them. So an as-of search is exact.
        temporal.snapshot = SnapshotSchedule::Transactions { every: 1 };
        temporal.retention = SnapshotRetention::KeepAll;
        temporal.max_snapshots = history;
        temporal.full_snapshot_interval = FULL_SNAPSHOT_EVERY;
        config.temporal_vector = Some(temporal);
    }
    config
}

/// The entries that the write-ahead log keeps ready in memory.
///
/// The engine keeps its log entries in stripes, and one commit uses one
/// stripe. Before AletheiaDB 0.6 a commit larger than its stripe failed
/// (issue #493). Now it goes around the stripe, and only the limit of a
/// transaction, 50 000 operations, stays. The engine default is 16 stripes
/// of 1 024 entries, for many writers. This store has one writer at a time,
/// so it takes one stripe of the same total size, and no more memory.
pub(super) const LOG_ENTRIES: usize = 16 * 1_024;

// A chunk fits the stripe. A commit adds a begin and a commit entry to its
// writes.
const _: () = assert!(edges::EDGES_PER_WRITE + 2 < LOG_ENTRIES);

/// The engine settings of the write-ahead log. One stripe holds
/// [`LOG_ENTRIES`], and each write syncs the log on its own thread (ADR
/// `the-memory-log-syncs-on-the-write`).
///
/// The engine default is group commit. A write then waits for a flusher
/// thread, which wakes every 10 ms whether or not a write waits. One
/// daemon is the only writer of the memory, and it writes a few times a
/// message. So a batch holds one write, and the flusher spends most of an
/// idle second. In both modes a write returns once its frames are synced.
fn log_settings() -> toml::Table {
    let mut wal = toml::Table::new();
    wal.insert("durability_mode".into(), "Synchronous".into());
    wal.insert("num_stripes".into(), 1.into());
    let entries = i64::try_from(LOG_ENTRIES).unwrap_or(i64::MAX);
    wal.insert("stripe_capacity".into(), entries.into());
    let mut limits = toml::Table::new();
    limits.insert("max_timeout_ms".into(), i64::from(CLOCK_LIMIT_MS).into());
    let mut database = toml::Table::new();
    database.insert("wal".into(), wal.into());
    database.insert("query_limits".into(), limits.into());
    database
}

/// The engine settings of a memory directory: those of the log, and cold
/// storage (ADR `old-history-goes-to-disk`).
///
/// The engine then moves old versions to `cold.redb.sorted` in the directory
/// on a thread of its own, once a minute. Only a version that is one hour old
/// moves, and the current one of each node and edge never does. Those limits
/// are the defaults of the engine. Each open of a directory needs these
/// settings: an engine without them still opens, but does not see the
/// versions on disk.
pub(super) fn disk_settings() -> toml::Table {
    let mut historical = toml::Table::new();
    historical.insert("enable_cold_storage".into(), true.into());
    let mut database = log_settings();
    database.insert("historical".into(), historical.into());
    database
}

/// Opens the database of `config` with its vector index ready (ADR
/// `the-open-keeps-a-full-vector-index`).
async fn open_ready(mut config: AletheiaDbConfig) -> Result<AletheiaDb, AletheiaDbError> {
    config.auto_vector_index = false;
    let db = AletheiaDb::open(config).await?;
    index::ready(&db).await?;
    Ok(db)
}

/// True when `error` says that another handle has the directory open.
///
/// The plugin gives this error the same kind as a change of the settings
/// of the temporal vector index. So only the text tells them apart.
fn is_locked(error: &AletheiaDbError) -> bool {
    error.kind() == DbErrorKind::FailedPrecondition && says_locked(&error.to_string())
}

/// What the text of an open error says when another handle has the
/// directory open.
const LOCKED: &str = "another handle has the database";

/// True when the text of an open error says that another handle has the
/// directory open. A durable fleet gives the error as text only.
#[must_use]
pub fn says_locked(error: &str) -> bool {
    error.contains(LOCKED)
}

/// The settings of the memory directory on a durable fleet.
///
/// They are those of [`AletheiaStores::open`] for an embedder of
/// `dimensions` and `history` snapshots (ADR
/// `aletheiadb-memory-is-durable`). The fleet sets the path.
#[must_use]
pub fn fleet_template(dimensions: u32, history: usize) -> AletheiaDbConfig {
    db_config(String::new(), dimensions, history)
}

/// Finishes the fleet open after the engine restores the directory. As
/// on a plain open, avoid reinserting every vector into a full index.
///
/// # Errors
///
/// Returns an error if the live or temporal index cannot be opened.
pub async fn ready_on_fleet(db: &AletheiaDb) -> Result<(), AletheiaDbError> {
    index::ready(db).await.map(drop)
}

/// Removes the record of the temporal vector index from the directory at
/// `path`, so the next open does not turn it on with old settings.
fn forget_history(path: &str) -> std::io::Result<()> {
    match std::fs::remove_file(Path::new(path).join(HISTORY_FILE)) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        removed => removed,
    }
}

/// The time now.
fn now() -> Result<AletheiaTime, AletheiaDbError> {
    AletheiaTime::now()
}

/// The time now, in epoch milliseconds.
pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| {
            i64::try_from(since.as_millis()).unwrap_or(i64::MAX)
        })
}

impl AletheiaStores {
    /// Opens the store in the directory `dir`, and creates it when it is
    /// missing. The file `<dir>.lock` keeps a second process out. The
    /// temporal vector index keeps `history` snapshots, and zero turns it
    /// off.
    ///
    /// A journal of a move in flight resumes it first. Other dimensions in
    /// the directory start a move: a copy at the new length with the old
    /// vectors off, checked, then switched in, with the old directory kept
    /// as a backup. The open never calls the embedder for a node that
    /// waits: [`fill`](Self::fill) embeds it in the background.
    ///
    /// # Errors
    ///
    /// Returns [`OpenError`] when another process holds the directory, the
    /// database does not open, or a move stops.
    pub async fn open(
        dir: impl AsRef<Path>,
        embedder: Arc<dyn Embedder>,
        history: usize,
    ) -> Result<Self, OpenError> {
        let dir = dir.as_ref();
        if let Some(parent) = dir.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let mut lock_name = dir.file_name().unwrap_or_default().to_os_string();
        lock_name.push(".lock");
        let lock_path = dir.with_file_name(lock_name);
        let lock = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&lock_path)?;
        let lock = HeldLock::try_alone(lock).map_err(|_| OpenError::Locked(lock_path.clone()))?;
        let lock = Arc::new(lock);
        // A killed daemon can leave the folders of its copies.
        #[cfg(feature = "explore-copy")]
        projection::sweep(dir)?;
        reembed::settle(dir, &embedder).await?;
        let path = dir.to_string_lossy().into_owned();
        match Self::start(
            path.clone(),
            Arc::clone(&embedder),
            Some(Arc::clone(&lock)),
            history,
        )
        .await
        {
            Err(OpenError::Dimensions { stored, .. }) => {
                reembed::begin(dir, &embedder, stored).await?;
                Self::start(path, embedder, Some(lock), history).await
            }
            opened => opened,
        }
    }

    /// Opens a store in process memory, for tests. It keeps `history`
    /// snapshots of the temporal vector index, as [`open`](Self::open) does.
    ///
    /// # Errors
    ///
    /// Returns [`OpenError`] when the database does not start.
    pub async fn open_in_memory(
        embedder: Arc<dyn Embedder>,
        history: usize,
    ) -> Result<Self, OpenError> {
        Self::start(IN_MEMORY.to_owned(), embedder, None, history).await
    }

    async fn start(
        path: String,
        embedder: Arc<dyn Embedder>,
        lock: Option<Arc<HeldLock>>,
        history: usize,
    ) -> Result<Self, OpenError> {
        let on_disk = path != IN_MEMORY;
        if on_disk && history == 0 {
            forget_history(&path)?;
        }
        let config = db_config(path.clone(), embedder.dimensions(), history);
        let started = std::time::Instant::now();
        if on_disk {
            index::drop_unordered(Path::new(&path))?;
        }
        let opened = match open_ready(config.clone()).await {
            // Another tool, such as the `aletheia` command, has the
            // directory open. Its files are not ours to change.
            Err(error) if on_disk && is_locked(&error) => {
                return Err(OpenError::Locked(PathBuf::from(path)));
            }
            // The directory records other settings. The index is derived
            // data: the engine fills it again from the history.
            Err(error) if on_disk && error.kind() == DbErrorKind::FailedPrecondition => {
                tracing::info!(%error, "the temporal vector index starts again with new settings");
                forget_history(&path)?;
                open_ready(config.clone()).await
            }
            opened => opened,
        };
        let db = match opened {
            Ok(db) => db,
            Err(error) if on_disk => {
                let dir = Path::new(&path);
                if let Some(other) = Self::other_dimensions(dir, &embedder).await {
                    return Err(other);
                }
                // The engine refuses its own index files. They are derived
                // data too: the open fills the index from the nodes.
                if error.kind() != DbErrorKind::InvalidInput {
                    return Err(OpenError::Db(error));
                }
                tracing::warn!(%error, "the memory opens again without its vector index files");
                Self::set_index_aside(dir)?;
                open_ready(config).await.map_err(OpenError::Db)?
            }
            Err(error) => return Err(error.into()),
        };
        let open_millis = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        tracing::info!(open_millis, "the memory store opened");
        Self::assemble(
            db,
            health::dir_of(&path, on_disk),
            embedder,
            lock,
            history,
            open_millis,
        )
        .await
    }

    /// Runs the store on `db`, which a durable fleet opened at the data
    /// directory `dir` (ADR `aletheiadb-memory-is-durable`). The fleet
    /// holds the lock of the directory, so the store takes none. Open `db`
    /// with [`fleet_template`] of the same `history`.
    ///
    /// The fleet opens the directory, so this call cannot move it. Call
    /// [`settle`](Self::settle) before the fleet opens it. On
    /// [`OpenError::Dimensions`], close the database, call
    /// [`move_dimensions`](Self::move_dimensions), and open it again.
    /// `open_millis` is how long the fleet took to open it, for the health
    /// of the memory.
    ///
    /// # Errors
    ///
    /// Returns [`OpenError::Dimensions`] when the directory holds vectors of
    /// other dimensions, or an error when a store call fails.
    pub async fn on_fleet(
        db: AletheiaDb,
        dir: &Path,
        embedder: Arc<dyn Embedder>,
        history: usize,
        open_millis: u64,
    ) -> Result<Self, OpenError> {
        // The fleet holds the lock of `dir`, so no other daemon uses its
        // copies. A killed daemon can leave the folders of its copies.
        #[cfg(feature = "explore-copy")]
        projection::sweep(dir)?;
        Self::assemble(
            db,
            Some(dir.to_path_buf()),
            embedder,
            None,
            history,
            open_millis,
        )
        .await
    }

    /// Finishes a move to new embeddings that a crash left in `dir`. It
    /// does nothing when no move is in flight.
    ///
    /// # Errors
    ///
    /// Returns [`OpenError::Move`] when the move stops.
    pub async fn settle(dir: &Path, embedder: &Arc<dyn Embedder>) -> Result<(), OpenError> {
        Ok(reembed::settle(dir, embedder).await?)
    }

    /// Moves the closed directory `dir`, which holds vectors of `stored`
    /// dimensions, to the length of `embedder`.
    ///
    /// # Errors
    ///
    /// Returns [`OpenError::Move`] when the move stops. The directory then
    /// stays as it was, and [`settle`](Self::settle) resumes the move.
    pub async fn move_dimensions(
        dir: &Path,
        embedder: &Arc<dyn Embedder>,
        stored: u32,
    ) -> Result<(), OpenError> {
        Ok(reembed::begin(dir, embedder, stored).await?)
    }

    /// [`OpenError::Dimensions`] when the closed directory `dir` holds
    /// vectors of another length than `embedder` makes, or `None`.
    ///
    /// Call it after an open that failed. An open with no index files, such
    /// as after a save that did not end, fills the index from the nodes. It
    /// fails on a vector of another length, before the check of the
    /// embedder can name the cause.
    pub async fn other_dimensions(dir: &Path, embedder: &Arc<dyn Embedder>) -> Option<OpenError> {
        let stored = match reembed::stored_dimensions(dir).await {
            Ok(stored) => stored?,
            Err(error) => {
                tracing::debug!(%error, "the dimensions of the memory do not read");
                return None;
            }
        };
        let configured = embedder.dimensions();
        (stored != configured).then_some(OpenError::Dimensions { stored, configured })
    }

    /// Removes the record of the temporal vector index from `dir`. The
    /// index is derived data, so the next open fills it again with the
    /// settings of the config.
    ///
    /// # Errors
    ///
    /// Returns an error when the file is there and does not go.
    pub fn forget_history(dir: &Path) -> std::io::Result<()> {
        forget_history(&dir.to_string_lossy())
    }

    /// Moves the vector index files and the record of the temporal vector
    /// index out of the closed directory `dir`, to a folder beside it. Both
    /// are derived data, so the next open fills them again from the nodes
    /// and their history. No other file of the memory changes.
    ///
    /// # Errors
    ///
    /// Returns an error when another handle has the database open, or when a
    /// file is there and does not move.
    pub fn set_index_aside(dir: &Path) -> std::io::Result<()> {
        index::set_aside(dir)
    }

    /// Moves the vector index files of the closed directory `dir` out of it
    /// when the last save did not end. [`open`](Self::open) does this
    /// itself. Call it before a durable fleet opens the directory. A directory
    /// that another handle has open stays as it is.
    ///
    /// # Errors
    ///
    /// Returns an error when a file does not read or does not move.
    pub fn drop_unordered(dir: &Path) -> std::io::Result<()> {
        index::drop_unordered(dir)
    }

    /// The store on the open database `db`, after its checks.
    async fn assemble(
        db: AletheiaDb,
        dir: Option<PathBuf>,
        embedder: Arc<dyn Embedder>,
        lock: Option<Arc<HeldLock>>,
        history: usize,
        open_millis: u64,
    ) -> Result<Self, OpenError> {
        let store = Self {
            db: health::Db::new(db),
            dir,
            history,
            opened_ms: now_ms(),
            open_millis,
            embedder,
            writer: tokio::sync::Mutex::new(None),
            refresh: tokio::sync::Mutex::new(()),
            filler: fill::Filler::default(),
            template: Mutex::new(MemoryBlock::defaults()),
            history_from_ms: AtomicI64::new(NO_HISTORY),
            _lock: lock,
        };
        let embedded_ms = named("the check of the embedder", store.check_meta().await)?;
        named("the index of the lookups", lookup::index(&store.db).await)?;
        named(
            "the mark of the mentions",
            store.mark_mentions(cfg!(feature = "entity-graph")).await,
        )?;
        if history > 0 {
            store.history_from_ms.store(embedded_ms, Ordering::Relaxed);
        }
        if named("the read of the edge layout", store.needs_links().await)? {
            let wrote = named("the write of the edges", store.link_existing().await)?;
            tracing::info!(
                wrote,
                "the memory store wrote the edges that its nodes record"
            );
        }
        Ok(store)
    }

    /// Records whether this build links the mentions of new episodes. A
    /// build without the entity graph writes episodes with no mention. So it
    /// sets the mention marker to 0, and the next build with the graph links
    /// those episodes.
    async fn mark_mentions(&self, links: bool) -> Result<(), AletheiaDbError> {
        if !links {
            self.db.write(|tx| set_marker(tx, 0)).await?;
        }
        Ok(())
    }

    /// The earliest time that a recall reads the temporal vector index for,
    /// or `None` when the index is off.
    fn history_from_ms(&self) -> Option<i64> {
        let from = self.history_from_ms.load(Ordering::Relaxed);
        (from != NO_HISTORY).then_some(from)
    }

    /// Counts the snapshots of the temporal vector index, or `None` when
    /// the index is off.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot read.
    pub async fn history_snapshots(&self) -> Result<Option<usize>, AgentError> {
        self.db
            .temporal_vector_snapshot_count()
            .await
            .map_err(|e| agent(&e))
    }

    /// Reads the embedder that the directory records. A new directory
    /// records this one. Other dimensions fail the open. Another model of
    /// the same dimensions takes every vector off, and the background fill
    /// embeds each node again.
    ///
    /// Returns the time of the last change of embedder, in epoch
    /// milliseconds: 0 when the directory never changed it.
    async fn check_meta(&self) -> Result<i64, OpenError> {
        let meta = self.db.read(|tx| find_one(tx, META, "kind", META)).await?;
        let name = self.embedder.name().to_owned();
        let dims = self.embedder.dimensions();
        let Some(meta) = meta else {
            self.db
                .write(move |tx| {
                    #[cfg_attr(
                        not(feature = "entity-graph"),
                        expect(unused_mut, reason = "only the entity graph adds a property")
                    )]
                    let mut fields = vec![
                        ("embedder", Value::from(name)),
                        ("dimensions", Value::from(dims)),
                        ("imported", Value::Bool(false)),
                        ("embedded_ms", Value::from(0)),
                        // A new directory holds no node to link.
                        (EDGES, Value::from(edges::EDGES_VERSION)),
                    ];
                    // Nor an episode to link to an entity.
                    #[cfg(feature = "entity-graph")]
                    fields.push((graph::ENTITIES, Value::from(entities::ENTITIES_VERSION)));
                    tx.create_node(META, &props(META, "", fields)).map(drop)
                })
                .await?;
            return Ok(0);
        };
        let stored = u32::try_from(int(&meta, "dimensions")).unwrap_or(0);
        if stored != dims {
            return Err(OpenError::Dimensions {
                stored,
                configured: dims,
            });
        }
        if text(&meta, "embedder").as_deref() == Some(name.as_str()) {
            return Ok(int(&meta, "embedded_ms"));
        }
        let cleared = self.clear_vectors().await?;
        tracing::info!(cleared, to = %name, "a new model: the vectors wait for the fill");
        // A snapshot before this time holds vectors of the old model, so a
        // recall does not read it.
        let embedded_ms = now_ms();
        let id = meta.id;
        self.db
            .write(move |tx| {
                tx.update_node(
                    id,
                    &patch(vec![
                        ("embedder", Value::from(name)),
                        ("embedded_ms", Value::from(embedded_ms)),
                    ]),
                )
            })
            .await?;
        Ok(embedded_ms)
    }

    /// Retracts the nodes `ids`, in writes of at most
    /// [`edges::EDGES_PER_WRITE`] nodes. A clear ends their edges first.
    async fn forget(&self, ids: Vec<u64>) -> Result<(), AgentError> {
        for chunk in ids.chunks(edges::EDGES_PER_WRITE) {
            let chunk = chunk.to_vec();
            self.db
                .write(move |tx| edges::retract(tx, &chunk, now()?))
                .await
                .map_err(|e| agent(&e))?;
        }
        Ok(())
    }

    /// The blocks of a new scope.
    fn template(&self) -> Vec<MemoryBlock> {
        self.template
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Sets the size of each block that `limits` names, as
    /// `SqliteStores::set_limits` does: for a new scope, and for every
    /// stored scope. A stored block never shrinks below what its entries
    /// use.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot write or a scope does not
    /// decode.
    pub async fn set_limits(&self, limits: &[(&str, usize)]) -> Result<(), AgentError> {
        let limits: Vec<(String, usize)> = limits
            .iter()
            .map(|(label, size)| ((*label).to_owned(), *size))
            .collect();
        let resize = move |blocks: &mut Vec<MemoryBlock>, keep_used: bool| {
            for block in blocks {
                if let Some((_, limit)) = limits.iter().find(|(label, _)| *label == block.label) {
                    block.limit_chars = if keep_used {
                        (*limit).max(block.used_chars())
                    } else {
                        *limit
                    };
                }
            }
        };
        resize(
            &mut self.template.lock().unwrap_or_else(PoisonError::into_inner),
            false,
        );
        let template = self.template();
        let _writer = self.writer.lock().await;
        let unread = self
            .db
            .write(move |tx| {
                let at = now()?;
                let mut unread = Vec::new();
                for node in find_all(tx, SCOPE, "kind", SCOPE)? {
                    // The resize writes a rebuilt scope, so the repair
                    // lasts. A scope that the rebuild cannot make does not
                    // stop the resize of the others.
                    let (mut blocks, rebuilt) = match rebuild::decode(tx, &node, &template)? {
                        None => continue,
                        Some(Read::Stored(blocks)) => (blocks, false),
                        Some(Read::Rebuilt(blocks)) => (blocks, true),
                        Some(Read::Broken(error)) => {
                            let scope = text(&node, "scope").unwrap_or_default();
                            unread.push((scope, node.id, error));
                            continue;
                        }
                    };
                    let before = blocks.clone();
                    resize(&mut blocks, true);
                    if blocks == before && !rebuilt {
                        continue;
                    }
                    let encoded = serde_json::to_string(&blocks).map_err(decode_in_tx)?;
                    let scope = text(&node, "scope").unwrap_or_default();
                    put_version(
                        tx,
                        SCOPE,
                        &scope,
                        Some(&node),
                        vec![("blocks", Value::from(encoded))],
                        at,
                    )?;
                }
                Ok(unread)
            })
            .await
            .map_err(|e| agent(&e))?;
        let Some((scope, node, error)) = unread.first() else {
            return Ok(());
        };
        let error = undecodable(format!(
            "the blocks of scope {scope:?} (node {node}): {error}; {} scope(s) in all, the rest resized",
            unread.len()
        ));
        // The write committed the readable scopes, so it counted as a
        // success. Health still shows the scope that did not decode.
        self.db.write_failed(error.to_string());
        Err(error)
    }

    /// [`set_limits`](Self::set_limits) from code that cannot wait: a new
    /// scope takes the sizes now, and a task resizes the stored scopes. A
    /// call outside a Tokio runtime resizes only the new scopes, and logs
    /// it.
    pub fn set_limits_soon(self: &Arc<Self>, limits: &[(&str, usize)]) {
        let owned: Vec<(String, usize)> = limits
            .iter()
            .map(|(label, size)| ((*label).to_owned(), *size))
            .collect();
        {
            let mut template = self.template.lock().unwrap_or_else(PoisonError::into_inner);
            for block in template.iter_mut() {
                if let Some((_, limit)) = owned.iter().find(|(label, _)| *label == block.label) {
                    block.limit_chars = *limit;
                }
            }
        }
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            tracing::warn!("no runtime: the stored memory blocks keep their sizes until a reload");
            return;
        };
        let store = Arc::clone(self);
        runtime.spawn(async move {
            let limits: Vec<(&str, usize)> = owned.iter().map(|(l, n)| (l.as_str(), *n)).collect();
            if let Err(error) = store.set_limits(&limits).await {
                tracing::warn!(%error, "the stored memory blocks did not resize");
            }
        });
    }

    /// Embeds `texts`. A failure embeds nothing: the node then waits for
    /// the background fill, and the edit still lands.
    async fn embed_quietly(&self, texts: &[String]) -> Vec<Option<Vec<f32>>> {
        if texts.is_empty() {
            return Vec::new();
        }
        let dims = self.embedder.dimensions() as usize;
        match self.embedder.embed(texts).await {
            Ok(vectors) if vectors.len() == texts.len() => vectors
                .into_iter()
                .map(|v| (v.len() == dims).then_some(v))
                .collect(),
            Ok(_) => {
                tracing::warn!("the embedder answered another number of vectors");
                vec![None; texts.len()]
            }
            Err(error) => {
                tracing::warn!(%error, "the embedder failed; the background fill embeds later");
                vec![None; texts.len()]
            }
        }
    }

    /// Removes the entry of `block` that is equal to `text`, once for
    /// `key`. A longer entry that contains `text` stays.
    ///
    /// # Errors
    ///
    /// Returns a refusal when no entry is equal to `text`, or an error when
    /// the store cannot write.
    pub async fn remove_whole(
        &self,
        scope: &MemoryScope,
        block: &str,
        text: &str,
        key: &EditKey,
    ) -> Result<MemoryBlock, AgentError> {
        let op = MemoryOp::Remove {
            block: block.to_owned(),
            old: text.to_owned(),
        };
        self.apply_now(scope, &op, key, &BTreeSet::new(), Rule::WholeEntry)
            .await
            .map(|tracked| tracked.block)
    }

    /// Applies one memory edit by `rule`, once for its key.
    async fn apply_now(
        &self,
        scope: &MemoryScope,
        op: &MemoryOp,
        key: &EditKey,
        labels: &BTreeSet<String>,
        rule: Rule,
    ) -> Result<Tracked, AgentError> {
        let _writer = self.writer.lock().await;
        let (stored, before) = self.read_edit(scope, key).await?;
        if let Some(stored) = stored {
            // An edit fails only by the rules of `apply_op`, so each stored
            // error is a refusal. Engine 0.12 gives a refusal the kind
            // `Refused` (autumn-harvest #3012). A row of an older build holds
            // a refusal too, so it replays as `Refused` as well.
            return match stored.error {
                Some(message) => Err(AgentError::refused(message)),
                None => current(&before, op).map(|block| {
                    Tracked::new(block, memory_undo::rerun(op, stored.outcome.as_deref()))
                }),
            };
        }
        let mut after = before.clone();
        let result = rule.apply(&mut after, op, labels, key);
        let edit = Edit {
            error: result.as_ref().err().map(|e| e.message().to_owned()),
            outcome: result
                .as_ref()
                .ok()
                .and_then(|(_, change)| memory_undo::outcome_of(change.as_ref()?)),
            replace: matches!(op, MemoryOp::Replace { .. }),
            fact_key: Some(key.as_str().to_owned()),
        };
        let after = result.is_ok().then_some(after);
        self.write_edit(scope, key, edit, &before, after).await?;
        result.map(|(block, change)| {
            Tracked::new(block, change.map(|change| memory_undo::undo_of(op, change)))
        })
    }

    /// Takes the tracked edit `undo` of the call `writer` back, once for
    /// the undo key `key`.
    ///
    /// The undo writes a version of its own, as each edit does. So the fact
    /// that it takes back ends, and an old entry that it puts back is a new
    /// fact with the key of its first write. A recall as of a past time
    /// still reads the memory as it was.
    async fn undo_now(
        &self,
        scope: &MemoryScope,
        undo: &MemoryUndo,
        writer: &EditKey,
        key: &EditKey,
    ) -> Result<MemoryUndone, AgentError> {
        let _writer = self.writer.lock().await;
        let (stored, before) = self.read_edit(scope, key).await?;
        if let Some(stored) = stored {
            // A move from SQLite brings a key without its outcome. A second
            // node for one key would break the store, so the undo stops.
            return Ok(
                memory_undo::undone_of(stored.outcome.as_deref()).unwrap_or(MemoryUndone::Conflict)
            );
        }
        let held = self.read_edit(scope, writer).await?.0.is_some();
        let mut after = before.clone();
        let undone = memory_undo::run(&mut after, undo, writer, held);
        let edit = Edit {
            error: None,
            outcome: Some(memory_undo::word(undone)),
            replace: matches!(undo.change, MemoryChange::Replaced { .. }),
            fact_key: memory_undo::old_writer(undo).map(str::to_owned),
        };
        let after = (undone == MemoryUndone::Restored).then_some(after);
        self.write_edit(scope, key, edit, &before, after).await?;
        Ok(undone)
    }

    /// What `scope` keeps with `key`, and its blocks.
    async fn read_edit(
        &self,
        scope: &MemoryScope,
        key: &EditKey,
    ) -> Result<(Option<StoredEdit>, Vec<MemoryBlock>), AgentError> {
        let scope = scope.as_str().to_owned();
        let key_id = join(&[&scope, key.as_str()]);
        let template = self.template();
        self.db
            .read(move |tx| {
                let stored = find_one(tx, EDIT_KEY, "id", &key_id)?.map(|node| StoredEdit {
                    error: text(&node, "error"),
                    outcome: text(&node, "outcome"),
                });
                let blocks = scope_blocks(tx, &scope, &template)?;
                Ok((stored, blocks.unwrap_or(template)))
            })
            .await
            .map_err(|e| agent(&e))
    }

    /// Keeps `key` with the result `edit`, and forgets the oldest key. With
    /// `after`, it also keeps those blocks and writes the facts that changed
    /// since `before`. The caller holds the lock of the writer.
    async fn write_edit(
        &self,
        scope: &MemoryScope,
        key: &EditKey,
        edit: Edit,
        before: &[MemoryBlock],
        after: Option<Vec<MemoryBlock>>,
    ) -> Result<(), AgentError> {
        let changes = after
            .as_deref()
            .map(|after| changes(before, after))
            .unwrap_or_default();
        let texts: Vec<String> = changes.added.iter().map(|e| e.text.clone()).collect();
        let vectors = self.embed_quietly(&texts).await;
        let blocks = after
            .map(|after| serde_json::to_string(&after).map_err(undecodable))
            .transpose()?;
        let scope = scope.as_str().to_owned();
        let key_id = join(&[&scope, key.as_str()]);
        let key = key.as_str().to_owned();
        self.db
            .write(move |tx| {
                let at = now()?;
                let node = find_one(tx, SCOPE, "scope", &scope)?;
                let seq = node.as_ref().map_or(0, |node| uint(node, "next_key"));
                tx.create_node(
                    EDIT_KEY,
                    &props(
                        EDIT_KEY,
                        &scope,
                        vec![
                            ("id", Value::from(key_id)),
                            ("key", Value::from(key)),
                            ("error", edit.error.map_or(Value::Null, Value::from)),
                            ("outcome", edit.outcome.map_or(Value::Null, Value::from)),
                            ("seq", Value::from(seq)),
                            ("slot", Value::from(join(&[&scope, &seq.to_string()]))),
                        ],
                    ),
                )?;
                if let Some(old) = seq.checked_sub(MAX_EDIT_KEYS) {
                    let slot = join(&[&scope, &old.to_string()]);
                    if let Some(old) = find_one(tx, EDIT_KEY, "slot", &slot)? {
                        tx.retract_node(old.id, at)?;
                    }
                }
                let mut update = vec![("next_key", Value::from(seq + 1))];
                if let Some(blocks) = blocks {
                    update.push(("blocks", Value::from(blocks)));
                }
                put_version(tx, SCOPE, &scope, node.as_ref(), update, at)?;
                write_facts(
                    tx,
                    &scope,
                    &changes,
                    &vectors,
                    edit.replace,
                    edit.fact_key.as_deref(),
                    false,
                )
            })
            .await
            .map_err(|e| agent(&e))
    }

    /// Runs `change` on the log of `scope` and writes what changed, in one
    /// transaction. Each new episode is embedded first.
    ///
    /// The store is the only writer of its directory, and each write of a
    /// log holds the lock. So the log that the last change wrote is the
    /// stored log, and the next change of the same scope starts from it.
    /// It does not read each entry and decode each episode again. A write
    /// that fails forgets it, and the next change reads the store.
    async fn change_log<T: Send + 'static>(
        &self,
        scope: &MemoryScope,
        change: impl FnOnce(&mut EpisodeLog) -> T,
    ) -> Result<T, AgentError> {
        let mut writer = self.writer.lock().await;
        let scope = scope.as_str().to_owned();
        let (old, mut log) = match writer.take() {
            Some(written) if written.scope == scope => (written.stored, written.log),
            _ => {
                let old = self.read_log(&scope).await?;
                let log = old.parts.log().map_err(undecodable)?;
                (old, log)
            }
        };
        let value = change(&mut log);
        let new = Parts::of(&log).map_err(undecodable)?;
        if let Some(stored) = self.write_log(scope.clone(), old, new).await? {
            *writer = Some(Written { scope, stored, log });
        }
        drop(writer);
        Ok(value)
    }

    /// The stored parts of the log of `scope`, with their node ids.
    async fn read_log(&self, scope: &str) -> Result<StoredLog, AgentError> {
        let scope = scope.to_owned();
        self.db
            .read(move |tx| read_log(tx, &scope))
            .await
            .map_err(|e| agent(&e))
    }

    /// Writes the change from `old` to `new`. Returns the stored log after
    /// the write, or `None` when the write cannot tell it (see
    /// [`write_log`](fn@write_log)).
    async fn write_log(
        &self,
        scope: String,
        old: StoredLog,
        new: Parts,
    ) -> Result<Option<StoredLog>, AgentError> {
        let gone = align(&old.entries, &new.entries, |a, b| {
            a.episode_id == b.episode.id
        });
        let kept = old.entries.len() - gone;
        let cleared = new.generation != old.parts.generation;
        let added: Vec<Entry> = new.entries[kept..].to_vec();
        let texts: Vec<String> = added.iter().map(|e| e.episode.text.clone()).collect();
        let vectors = self.embed_quietly(&texts).await;
        self.db
            .write(move |tx| write_log(tx, &scope, &old, &new, &vectors, cleared))
            .await
            .map_err(|e| agent(&e))
    }
}

/// The blocks of `scope`, or `None` for a new scope. When they do not
/// decode, the rebuild makes them from the live facts (ADR
/// `a-scope-that-does-not-decode`).
fn scope_blocks(
    tx: &impl Reads,
    scope: &str,
    template: &[MemoryBlock],
) -> Result<Option<Vec<MemoryBlock>>, AletheiaDbError> {
    match rebuild::read_blocks(tx, scope, template)? {
        None => Ok(None),
        Some(Read::Stored(blocks) | Read::Rebuilt(blocks)) => Ok(Some(blocks)),
        Some(Read::Broken(error)) => Err(decode_in_tx(format!(
            "the blocks of scope {scope:?}: {error}"
        ))),
    }
}

/// Records the mention layout `version` in the `Meta` node (ADR
/// `memory-is-an-entity-graph`). It writes nothing when the node records
/// `version` already, or when there is no node.
fn set_marker(tx: &mut WriteTx<'_>, version: i64) -> Result<(), AletheiaDbError> {
    if let Some(meta) = find_one(tx, META, "kind", META)?
        && int(&meta, graph::ENTITIES) != version
    {
        put_version(
            tx,
            META,
            "",
            Some(&meta),
            vec![(graph::ENTITIES, Value::from(version))],
            now()?,
        )?;
    }
    Ok(())
}

/// Writes a new version of a node that changes often: the fields of `old`
/// with `changes` on top, in a new node. The old node ends at `at`.
///
/// AletheiaDB keeps at most 1 000 versions of one node. A scope node or a
/// log node changes at each edit, so an update in place would fill that.
/// A new node per version keeps each node at two versions.
fn put_version(
    tx: &mut WriteTx<'_>,
    label: &str,
    scope: &str,
    old: Option<&NodeView>,
    changes: Vec<(&str, Value)>,
    at: AletheiaTime,
) -> Result<u64, AletheiaDbError> {
    let mut fields = old.map(|node| node.properties.clone()).unwrap_or_default();
    for (key, value) in changes {
        fields.insert(key.to_owned(), value);
    }
    fields.insert("kind".to_owned(), Value::from(label));
    fields.insert("scope".to_owned(), Value::from(scope));
    if let Some(old) = old {
        tx.retract_node(old.id, at)?;
    }
    tx.create_node(label, &fields)
}

/// The block that `op` names, unchanged.
fn current(blocks: &[MemoryBlock], op: &MemoryOp) -> Result<MemoryBlock, AgentError> {
    blocks
        .iter()
        .find(|block| block.label == op.block())
        .cloned()
        .ok_or_else(|| AgentError::refused(format!("no memory block {:?}", op.block())))
}

/// What a scope keeps with one edit key.
struct StoredEdit {
    /// The refusal of a failed edit.
    error: Option<String>,
    /// What a tracked add changed, or what an undo did.
    outcome: Option<String>,
}

/// The result of one edit or of one undo, for its write.
struct Edit {
    /// The refusal of a failed edit.
    error: Option<String>,
    /// What a tracked add changed, or what an undo did.
    outcome: Option<&'static str>,
    /// Whether the new fact links to the one that it takes the place of.
    replace: bool,
    /// The key that each new fact keeps.
    fact_key: Option<String>,
}

/// One memory entry, with its block and its flow labels.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FactEntry {
    block: String,
    text: String,
    labels: Vec<String>,
}

/// The entries that an edit removed and added.
#[derive(Debug, Clone, Default)]
struct Changes {
    removed: Vec<FactEntry>,
    added: Vec<FactEntry>,
}

/// Every entry of `blocks`.
fn entries(blocks: &[MemoryBlock]) -> Vec<FactEntry> {
    blocks
        .iter()
        .flat_map(|block| {
            block.entries.iter().map(|text| FactEntry {
                block: block.label.clone(),
                text: text.clone(),
                labels: block
                    .labels
                    .get(text)
                    .map(|set| set.iter().cloned().collect())
                    .unwrap_or_default(),
            })
        })
        .collect()
}

/// The entries in `before` and not in `after`, and the other way round.
/// Each is a multiset difference, so a repeated entry counts each time.
fn changes(before: &[MemoryBlock], after: &[MemoryBlock]) -> Changes {
    let mut removed = entries(before);
    let mut added = Vec::new();
    for entry in entries(after) {
        if let Some(at) = removed.iter().position(|old| *old == entry) {
            removed.remove(at);
        } else {
            added.push(entry);
        }
    }
    Changes { removed, added }
}

/// Ends the fact of each removed entry and creates one for each added
/// entry. A replace links its new fact to the old one. Each new fact keeps
/// the edit `key`, and links to the episode of the run that the key names.
///
/// An ended fact keeps its node, with the time it ended in `ended_ms`. So
/// the vector index keeps it, and a recall as of a past time finds it. Its
/// `live` key goes, so no later edit finds it as an entry of the block.
///
/// When `undated` is true, each new fact gets `undated: true`. Its
/// `added_ms` is then the latest possible add time (issue 129). Such a fact
/// comes from an import, which links no entity: the background pass links
/// it later, so the import stays below the operation cap.
fn write_facts(
    tx: &mut WriteTx<'_>,
    scope: &str,
    changes: &Changes,
    vectors: &[Option<Vec<f32>>],
    replace: bool,
    key: Option<&str>,
    undated: bool,
) -> Result<(), AletheiaDbError> {
    let mut gone = Vec::new();
    let ended_ms = now_ms();
    for entry in &changes.removed {
        let id = join(&[scope, &entry.block, &entry.text]);
        if let Some(node) = find_one(tx, FACT, "live", &id)? {
            tx.update_node(
                node.id,
                &patch(vec![
                    ("live", Value::Null),
                    ("ended_ms", Value::from(ended_ms)),
                ]),
            )?;
            gone.push(node.id);
        }
    }
    let replaces = (replace && gone.len() == 1 && changes.added.len() == 1).then(|| gone[0]);
    // The mentions of this write: it reads no edge that it made itself.
    #[cfg(feature = "entity-graph")]
    let mut made = entities::Made::default();
    let run = key.and_then(littleguy_core::run_key::run_of);
    // The engine appends the episode at the end of the op, so it is most
    // often not there yet. Then the episode write links the fact.
    let episodes = match run {
        Some(run) => edges::episodes_of(tx, run)?,
        None => Vec::new(),
    };
    let added_ms = now_ms();
    for (n, entry) in changes.added.iter().enumerate() {
        let mut more = vec![
            ("block", Value::from(entry.block.clone())),
            ("text", Value::from(entry.text.clone())),
            (
                "labels",
                Value::from(serde_json::to_string(&entry.labels).map_err(decode_in_tx)?),
            ),
            (
                "live",
                Value::from(join(&[scope, &entry.block, &entry.text])),
            ),
            ("added_ms", Value::from(added_ms)),
            ("ended_ms", Value::Null),
            ("replaces", replaces.map_or(Value::Null, Value::from)),
            ("key", key.map_or(Value::Null, Value::from)),
            ("run", run.map_or(Value::Null, Value::from)),
        ];
        if undated {
            more.push(("undated", Value::Bool(true)));
        }
        if let Some(Some(v)) = vectors.get(n) {
            more.push((EMBEDDING, vector(v)));
        }
        let fact = tx.create_node(FACT, &props(FACT, scope, more))?;
        if let Some(old) = replaces {
            edges::link(tx, fact, old, REPLACES)?;
        }
        for episode in &episodes {
            edges::link(tx, fact, *episode, FROM)?;
        }
        #[cfg(feature = "entity-graph")]
        if !undated {
            entities::link_fact(tx, scope, fact, &entry.text, &mut made)?;
        }
    }
    Ok(())
}

/// One stored place in the log.
#[derive(Debug, Clone, PartialEq, Eq)]
struct StoredEntry {
    node: u64,
    episode_id: String,
    consolidated: bool,
}

/// One stored string of the log: a key or a hash.
#[derive(Debug, Clone, PartialEq, Eq)]
struct StoredItem {
    node: u64,
    value: String,
}

/// The stored log of one scope.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct StoredLog {
    log_node: Option<u64>,
    next: u64,
    /// The newest episode of the scope, as the log node records it.
    last: Option<u64>,
    parts: Parts,
    entries: Vec<StoredEntry>,
    keys: Vec<StoredItem>,
    derived: Vec<StoredItem>,
}

/// The episode log that the store wrote last. `stored` is what a read of
/// the store gives, and `log` is the log that its parts make.
#[derive(Debug)]
struct Written {
    scope: String,
    stored: StoredLog,
    log: EpisodeLog,
}

/// The nodes of `label` in `scope`, oldest place first.
fn by_seq(tx: &impl Reads, label: &str, scope: &str) -> Result<Vec<NodeView>, AletheiaDbError> {
    let mut nodes = find_all(tx, label, "scope", scope)?;
    nodes.sort_by_key(|node| int(node, "seq"));
    Ok(nodes)
}

/// Reads the stored log of `scope`.
fn read_log(tx: &impl Reads, scope: &str) -> Result<StoredLog, AletheiaDbError> {
    let mut stored = StoredLog::default();
    if let Some(node) = find_one(tx, LOG, "scope", scope)? {
        stored.log_node = Some(node.id);
        stored.next = uint(&node, "next");
        stored.last = node.properties.get("last").and_then(Value::as_u64);
        stored.parts.generation = uint(&node, "generation");
        stored.parts.dropped = uint(&node, "dropped");
    }
    for node in by_seq(tx, LOG_ENTRY, scope)? {
        let episode_node = tx.node(uint(&node, "episode"))?;
        let body = text(&episode_node, "body").unwrap_or_default();
        let episode: Episode = serde_json::from_str(&body).map_err(decode_in_tx)?;
        let consolidated = flag(&node, "consolidated");
        stored.entries.push(StoredEntry {
            node: node.id,
            episode_id: episode.id.clone(),
            consolidated,
        });
        stored.parts.entries.push(Entry {
            episode,
            consolidated,
        });
    }
    for (label, property, items, values) in [
        (LOG_KEY, "key", &mut stored.keys, &mut stored.parts.keys),
        (
            DERIVED,
            "hash",
            &mut stored.derived,
            &mut stored.parts.derived,
        ),
    ] {
        for node in by_seq(tx, label, scope)? {
            let value = text(&node, property).unwrap_or_default();
            values.push(value.clone());
            items.push(StoredItem {
                node: node.id,
                value,
            });
        }
    }
    Ok(stored)
}

/// The episode that the next new episode follows in the log of `scope`.
fn chain_end(
    tx: &WriteTx<'_>,
    scope: &str,
    old: &StoredLog,
    cleared: bool,
) -> Result<Option<u64>, AletheiaDbError> {
    // A clear retracts the episodes, so the next one starts a new chain.
    if cleared {
        return Ok(None);
    }
    if let Some(last) = old.last.filter(|id| tx.get_node(*id).is_ok()) {
        return Ok(Some(last));
    }
    // A log from before keeps no `last`, and an older build can keep a
    // retracted one. A new edge to a retracted node fails the write.
    edges::last_episode(tx, scope)
}

/// Writes the change from `old` to `new` in one transaction. Returns the
/// stored log after the write, as [`read_log`] reads it. It is `None` when
/// an entry points at an episode node that was there before: its body may
/// not be the episode of `new`.
fn write_log(
    tx: &mut WriteTx<'_>,
    scope: &str,
    old: &StoredLog,
    new: &Parts,
    vectors: &[Option<Vec<f32>>],
    cleared: bool,
) -> Result<Option<StoredLog>, AletheiaDbError> {
    let at = now()?;
    let mut next = old.next;
    if cleared {
        // A clear forgets the episodes too, not only their places.
        retract_all(tx, &find_all(tx, EPISODE, "scope", scope)?, at)?;
    }
    // The places in the log.
    let gone = align(&old.entries, &new.entries, |a, b| {
        a.episode_id == b.episode.id
    });
    for entry in &old.entries[..gone] {
        tx.retract_node(entry.node, at)?;
    }
    let kept = old.entries.len() - gone;
    let mut entries = Vec::with_capacity(new.entries.len());
    for (stored, entry) in old.entries[gone..].iter().zip(&new.entries) {
        if stored.consolidated != entry.consolidated {
            tx.update_node(
                stored.node,
                &patch(vec![("consolidated", Value::Bool(entry.consolidated))]),
            )?;
        }
        entries.push(StoredEntry {
            consolidated: entry.consolidated,
            ..stored.clone()
        });
    }
    let mut exact = true;
    let mut last = chain_end(tx, scope, old, cleared)?;
    // The entities that a new episode can mention, read once per write.
    #[cfg(feature = "entity-graph")]
    let mut needles = entities::LogMentions::default();
    for (n, entry) in new.entries[kept..].iter().enumerate() {
        let (episode, created) = episode_node(tx, scope, &entry.episode, vectors.get(n))?;
        if created {
            if let Some(last) = last {
                edges::link(tx, last, episode, NEXT)?;
            }
            edges::link_run(tx, episode, &entry.episode.id)?;
            #[cfg(feature = "entity-graph")]
            entities::mention_new(tx, scope, &mut needles, episode, &entry.episode.text)?;
            last = Some(episode);
        } else {
            exact = false;
        }
        let node = tx.create_node(
            LOG_ENTRY,
            &props(
                LOG_ENTRY,
                scope,
                vec![
                    ("episode_id", Value::from(entry.episode.id.clone())),
                    ("episode", Value::from(episode)),
                    ("consolidated", Value::Bool(entry.consolidated)),
                    ("seq", Value::from(next)),
                ],
            ),
        )?;
        entries.push(StoredEntry {
            node,
            episode_id: entry.episode.id.clone(),
            consolidated: entry.consolidated,
        });
        next += 1;
    }
    // The keys and the hashes.
    let keys = write_items(
        tx,
        (LOG_KEY, "key"),
        scope,
        &old.keys,
        &new.keys,
        &mut next,
        at,
    )?;
    let derived = write_items(
        tx,
        (DERIVED, "hash"),
        scope,
        &old.derived,
        &new.derived,
        &mut next,
        at,
    )?;
    // The scalars.
    let scalars = vec![
        ("generation", Value::from(new.generation)),
        ("dropped", Value::from(new.dropped)),
        ("next", Value::from(next)),
        ("last", last.map_or(Value::Null, Value::from)),
    ];
    let node = old.log_node.map(|id| tx.get_node(id)).transpose()?;
    let log_node = put_version(tx, LOG, scope, node.as_ref(), scalars, at)?;
    Ok(exact.then(|| StoredLog {
        log_node: Some(log_node),
        next,
        last,
        parts: new.clone(),
        entries,
        keys,
        derived,
    }))
}

/// Writes the change of one list of strings of the log, the keys or the
/// hashes, from `stored` to `values`. Each `(label, property)` node holds
/// one string. Returns the stored list after the write.
fn write_items(
    tx: &mut WriteTx<'_>,
    (label, property): (&str, &str),
    scope: &str,
    stored: &[StoredItem],
    values: &[String],
    next: &mut u64,
    at: AletheiaTime,
) -> Result<Vec<StoredItem>, AletheiaDbError> {
    let gone = align(stored, values, |a, b| a.value == *b);
    for item in &stored[..gone] {
        tx.retract_node(item.node, at)?;
    }
    let mut items = stored[gone..].to_vec();
    for value in &values[stored.len() - gone..] {
        let node = tx.create_node(
            label,
            &props(
                label,
                scope,
                vec![
                    (property, Value::from(value.clone())),
                    ("seq", Value::from(*next)),
                ],
            ),
        )?;
        items.push(StoredItem {
            node,
            value: value.clone(),
        });
        *next += 1;
    }
    Ok(items)
}

/// The node of `episode` in `scope`: the one that exists, or a new one.
/// The flag is `true` for a new node.
fn episode_node(
    tx: &mut WriteTx<'_>,
    scope: &str,
    episode: &Episode,
    embedding: Option<&Option<Vec<f32>>>,
) -> Result<(u64, bool), AletheiaDbError> {
    let id = join(&[scope, &episode.id]);
    if let Some(node) = find_one(tx, EPISODE, "eid", &id)? {
        return Ok((node.id, false));
    }
    let body = serde_json::to_string(episode).map_err(decode_in_tx)?;
    let mut more = vec![
        ("eid", Value::from(id)),
        ("episode_id", Value::from(episode.id.clone())),
        ("text", Value::from(episode.text.clone())),
        ("at_ms", Value::from(episode.at_ms)),
        ("body", Value::from(body)),
    ];
    if let Some(Some(v)) = embedding {
        more.push((EMBEDDING, vector(v)));
    }
    Ok((tx.create_node(EPISODE, &props(EPISODE, scope, more))?, true))
}

impl MemoryStore for AletheiaStores {
    fn load<'a>(
        &'a self,
        scope: &'a MemoryScope,
    ) -> BoxFuture<'a, Result<Vec<MemoryBlock>, AgentError>> {
        Box::pin(async move {
            let scope = scope.as_str().to_owned();
            let template = self.template();
            self.db
                .read(move |tx| Ok(scope_blocks(tx, &scope, &template)?.unwrap_or(template)))
                .await
                .map_err(|e| agent(&e))
        })
    }

    fn apply<'a>(
        &'a self,
        scope: &'a MemoryScope,
        op: MemoryOp,
        key: &'a EditKey,
    ) -> BoxFuture<'a, Result<MemoryBlock, AgentError>> {
        Box::pin(async move {
            self.apply_now(scope, &op, key, &BTreeSet::new(), Rule::Engine)
                .await
                .map(|tracked| tracked.block)
        })
    }

    fn apply_labelled<'a>(
        &'a self,
        scope: &'a MemoryScope,
        op: MemoryOp,
        key: &'a EditKey,
        labels: &'a BTreeSet<String>,
    ) -> BoxFuture<'a, Result<MemoryBlock, AgentError>> {
        Box::pin(async move {
            self.apply_now(scope, &op, key, labels, Rule::Engine)
                .await
                .map(|tracked| tracked.block)
        })
    }

    fn compensates(&self) -> bool {
        true
    }

    fn apply_tracked<'a>(
        &'a self,
        scope: &'a MemoryScope,
        op: MemoryOp,
        key: &'a EditKey,
        labels: &'a BTreeSet<String>,
    ) -> BoxFuture<'a, Result<Tracked, AgentError>> {
        Box::pin(async move { self.apply_now(scope, &op, key, labels, Rule::Tracked).await })
    }

    fn undo_edit<'a>(
        &'a self,
        scope: &'a MemoryScope,
        undo: &'a MemoryUndo,
        writer: &'a EditKey,
        key: &'a EditKey,
    ) -> BoxFuture<'a, Result<MemoryUndone, AgentError>> {
        Box::pin(self.undo_now(scope, undo, writer, key))
    }

    fn clear<'a>(&'a self, scope: &'a MemoryScope) -> BoxFuture<'a, Result<(), AgentError>> {
        Box::pin(async move {
            let _writer = self.writer.lock().await;
            let scope = scope.as_str().to_owned();
            let layout = self.end_edges(FACT, &scope).await?;
            // The names of a cleared memory go with it: the entities, their
            // mentions and their merges.
            self.end_edges(ENTITY, &scope).await?;
            // The entities go in writes of their own, so the entity graph
            // does not make the last write of a clear larger.
            let names = scope.clone();
            let entities = self
                .db
                .read(move |tx| tx.find(ENTITY, "scope", &Value::from(names)))
                .await
                .map_err(|e| agent(&e))?;
            self.forget(entities).await?;
            // So do the ended facts, which no block holds. Their number
            // grows with each edit, and one commit has a limit.
            let facts = scope.clone();
            let ended = self
                .db
                .read(move |tx| {
                    Ok(find_all(tx, FACT, "scope", &facts)?
                        .iter()
                        .filter(|node| text(node, "live").is_none())
                        .map(|node| node.id)
                        .collect())
                })
                .await
                .map_err(|e| agent(&e))?;
            self.forget(ended).await?;
            self.db
                .write(move |tx| {
                    let at = now()?;
                    for label in [FACT, EDIT_KEY, SCOPE] {
                        retract_all(tx, &find_all(tx, label, "scope", &scope)?, at)?;
                    }
                    edges::set_layout(tx, layout)
                })
                .await
                .map_err(|e| agent(&e))
        })
    }
}

impl EpisodeStore for AletheiaStores {
    fn load<'a>(&'a self, scope: &'a MemoryScope) -> BoxFuture<'a, Result<EpisodeLog, AgentError>> {
        Box::pin(async move {
            let stored = self.read_log(scope.as_str()).await?;
            stored.parts.log().map_err(undecodable)
        })
    }

    fn append<'a>(
        &'a self,
        scope: &'a MemoryScope,
        key: &'a EditKey,
        episode: Episode,
        max_episodes: u32,
    ) -> BoxFuture<'a, Result<Appended, AgentError>> {
        Box::pin(async move {
            self.change_log(scope, |log| log.append(key, episode, max_episodes))
                .await
        })
    }

    fn mark<'a>(
        &'a self,
        scope: &'a MemoryScope,
        mark: PassMark,
    ) -> BoxFuture<'a, Result<bool, AgentError>> {
        Box::pin(async move { self.change_log(scope, |log| log.mark(&mark)).await })
    }

    fn clear<'a>(
        &'a self,
        scope: &'a MemoryScope,
        key: &'a EditKey,
    ) -> BoxFuture<'a, Result<Cleared, AgentError>> {
        Box::pin(async move {
            // The clear writes the log itself, so the next change reads it.
            let mut writer = self.writer.lock().await;
            *writer = None;
            let name = scope.as_str().to_owned();
            let last = {
                let name = name.clone();
                self.db
                    .read(move |tx| find_one(tx, CLEAR, "scope", &name))
                    .await
                    .map_err(|e| agent(&e))?
            };
            if let Some(last) = &last
                && text(last, "key").as_deref() == Some(key.as_str())
            {
                let cleared = text(last, "cleared").unwrap_or_default();
                return serde_json::from_str(&cleared).map_err(undecodable);
            }
            let layout = self.end_edges(EPISODE, &name).await?;
            let old = self.read_log(&name).await?;
            // The episodes that left the log go in writes of their own.
            // Their number grows with each op, and one commit has a limit.
            let held: BTreeSet<String> = old.entries.iter().map(|e| e.episode_id.clone()).collect();
            let scope = name.clone();
            let left = self
                .db
                .read(move |tx| {
                    Ok(find_all(tx, EPISODE, "scope", &scope)?
                        .iter()
                        .filter(|node| {
                            text(node, "episode_id").is_none_or(|id| !held.contains(&id))
                        })
                        .map(|node| node.id)
                        .collect())
                })
                .await
                .map_err(|e| agent(&e))?;
            self.forget(left).await?;
            let mut log = old.parts.log().map_err(undecodable)?;
            let cleared = log.clear();
            let new = Parts::of(&log).map_err(undecodable)?;
            let encoded = serde_json::to_string(&cleared).map_err(undecodable)?;
            let key = key.as_str().to_owned();
            let last = last.map(|node| node.id);
            self.db
                .write(move |tx| {
                    write_log(tx, &name, &old, &new, &[], true)?;
                    let fields = vec![("key", Value::from(key)), ("cleared", Value::from(encoded))];
                    let at = now()?;
                    let node = last.map(|id| tx.get_node(id)).transpose()?;
                    put_version(tx, CLEAR, &name, node.as_ref(), fields, at)?;
                    edges::set_layout(tx, layout)
                })
                .await
                .map_err(|e| agent(&e))?;
            drop(writer);
            Ok(cleared)
        })
    }
}

/// The memory rows of a `memory.db`, for the move into a new directory.
#[derive(Debug, Clone, Default)]
pub struct MemoryRows {
    /// Each scope and its blocks.
    pub scopes: Vec<(String, Vec<MemoryBlock>)>,
    /// Each edit key, oldest first: the scope, the key and the error.
    pub edits: Vec<(String, String, Option<String>)>,
    /// Each scope and its episode log.
    pub logs: Vec<(String, EpisodeLog)>,
    /// Each scope, the key of its last clear and what it cleared.
    pub clears: Vec<(String, String, Cleared)>,
}

impl MemoryRows {
    /// Whether no row is there.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.scopes.is_empty()
            && self.edits.is_empty()
            && self.logs.is_empty()
            && self.clears.is_empty()
    }
}

/// The next edit key of each scope that [`import_edits`] wrote.
type NextKeys = std::collections::BTreeMap<String, u64>;

/// Writes each edit key of a move: the scope, the key and the error, oldest
/// first. It records its place in `step`. Returns the next place of each
/// scope.
fn import_edits(
    tx: &mut WriteTx<'_>,
    edits: &[(String, String, Option<String>)],
    step: &At,
) -> Result<NextKeys, AletheiaDbError> {
    let mut next: NextKeys = NextKeys::new();
    for (n, (scope, key, error)) in (1..).zip(edits) {
        step.set(MoveStep::EditKey(n));
        let seq = next.entry(scope.clone()).or_insert(0);
        tx.create_node(
            EDIT_KEY,
            &props(
                EDIT_KEY,
                scope,
                vec![
                    ("id", Value::from(join(&[scope, key]))),
                    ("key", Value::from(key.clone())),
                    ("error", error.clone().map_or(Value::Null, Value::from)),
                    ("seq", Value::from(*seq)),
                    ("slot", Value::from(join(&[scope, &seq.to_string()]))),
                ],
            ),
        )?;
        *seq += 1;
    }
    Ok(next)
}

impl AletheiaStores {
    /// Whether the directory took the rows of a `memory.db` already, or
    /// holds a memory of its own.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot read.
    pub async fn imported(&self) -> Result<bool, AgentError> {
        self.db
            .read(|tx| {
                let meta = find_one(tx, META, "kind", META)?;
                let done = meta.is_some_and(|meta| flag(&meta, "imported"));
                let scopes = !tx.find(SCOPE, "kind", &Value::from(SCOPE))?.is_empty();
                let logs = !tx.find(LOG, "kind", &Value::from(LOG))?.is_empty();
                Ok(done || scopes || logs)
            })
            .await
            .map_err(|e| agent(&e))
    }

    /// Moves `rows` into the store once. Returns `false` and writes
    /// nothing when [`imported`](Self::imported) holds. The facts and the
    /// episodes wait for the background fill for their vectors.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot read or write.
    pub async fn import(&self, rows: MemoryRows) -> Result<bool, AgentError> {
        if self.imported().await? {
            return Ok(false);
        }
        let mut writer = self.writer.lock().await;
        // The import writes the logs itself, so the next change reads them.
        *writer = None;
        let mut logs = Vec::new();
        for (scope, log) in &rows.logs {
            logs.push((scope.clone(), Parts::of(log).map_err(undecodable)?));
        }
        let mut clears = Vec::new();
        for (scope, key, cleared) in &rows.clears {
            let encoded = serde_json::to_string(cleared).map_err(undecodable)?;
            clears.push((scope.clone(), key.clone(), encoded));
        }
        let mut scopes = Vec::new();
        for (scope, blocks) in &rows.scopes {
            let encoded = serde_json::to_string(blocks).map_err(undecodable)?;
            scopes.push((scope.clone(), encoded, blocks.clone()));
        }
        let edits = rows.edits;
        // The error names the counts, because a transaction has a limit of
        // 50 000 operations.
        let counts = format!(
            "{} edit keys, {} scopes, {} episode logs, {} clear records",
            edits.len(),
            scopes.len(),
            logs.len(),
            clears.len()
        );
        let place = At::default();
        let step = place.clone();
        self.db
            .write(move |tx| {
                let at = now()?;
                let next = import_edits(tx, &edits, &step)?;
                let mut stored: std::collections::BTreeMap<String, Value> = next
                    .keys()
                    .map(|scope| (scope.clone(), Value::Null))
                    .collect();
                for (n, (scope, encoded, blocks)) in (1..).zip(&scopes) {
                    step.set(MoveStep::Facts(n));
                    stored.insert(scope.clone(), Value::from(encoded.clone()));
                    let added = Changes {
                        removed: Vec::new(),
                        added: entries(blocks),
                    };
                    // `memory.db` keeps no add time, so each moved fact is
                    // undated.
                    write_facts(tx, scope, &added, &[], false, None, true)?;
                }
                for (n, (scope, blocks)) in (1..).zip(stored) {
                    step.set(MoveStep::Blocks(n));
                    let seq = next.get(&scope).copied().unwrap_or(0);
                    put_version(
                        tx,
                        SCOPE,
                        &scope,
                        None,
                        vec![("blocks", blocks), ("next_key", Value::from(seq))],
                        at,
                    )?;
                }
                for (n, (scope, parts)) in (1..).zip(&logs) {
                    step.set(MoveStep::Log(n));
                    write_log(tx, scope, &StoredLog::default(), parts, &[], false)?;
                }
                // The import writes no entity, so its episodes mention none.
                // The next background pass links them.
                #[cfg(feature = "entity-graph")]
                {
                    step.set(MoveStep::Mentions);
                    set_marker(tx, 0)?;
                }
                for (n, (scope, key, encoded)) in (1..).zip(&clears) {
                    step.set(MoveStep::Clear(n));
                    tx.create_node(
                        CLEAR,
                        &props(
                            CLEAR,
                            scope,
                            vec![
                                ("key", Value::from(key.clone())),
                                ("cleared", Value::from(encoded.clone())),
                            ],
                        ),
                    )?;
                }
                step.set(MoveStep::Mark);
                if let Some(meta) = find_one(tx, META, "kind", META)? {
                    tx.update_node(meta.id, &patch(vec![("imported", Value::Bool(true))]))?;
                }
                step.set(MoveStep::Commit);
                Ok(())
            })
            .await
            .map_err(|e| {
                let place = format!("the move stopped at {} ({counts})", place.get());
                stopped(place, &agent(&e))
            })?;
        drop(writer);
        Ok(true)
    }

    /// The digest of the memory rows that the move read, or `None` when
    /// the store keeps none (issue 130).
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot read.
    pub async fn moved_digest(&self) -> Result<Option<String>, AgentError> {
        self.db
            .read(|tx| {
                let meta = find_one(tx, META, "kind", META)?;
                Ok(meta.and_then(|meta| text(&meta, MOVED_DIGEST)))
            })
            .await
            .map_err(|e| agent(&e))
    }

    /// Keeps `digest` as the digest of the memory rows that the move read.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot write.
    pub async fn set_moved_digest(&self, digest: &str) -> Result<(), AgentError> {
        let _writer = self.writer.lock().await;
        let digest = Value::from(digest);
        self.db
            .write(move |tx| {
                if let Some(meta) = find_one(tx, META, "kind", META)? {
                    tx.update_node(meta.id, &patch(vec![(MOVED_DIGEST, digest)]))?;
                }
                Ok(())
            })
            .await
            .map_err(|e| agent(&e))
    }

    /// Records that the directory needs no move, for a start that finds no
    /// `memory.db`.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot write.
    pub async fn mark_imported(&self) -> Result<(), AgentError> {
        let _writer = self.writer.lock().await;
        self.db
            .write(|tx| {
                if let Some(meta) = find_one(tx, META, "kind", META)? {
                    tx.update_node(meta.id, &patch(vec![("imported", Value::Bool(true))]))?;
                }
                Ok(())
            })
            .await
            .map_err(|e| agent(&e))
    }
}

#[cfg(test)]
mod cold_tests;
#[cfg(test)]
mod edges_tests;
#[cfg(test)]
mod ends_tests;
#[cfg(test)]
#[cfg(feature = "entity-graph")]
mod entities_tests;
#[cfg(test)]
mod health_tests;
#[cfg(test)]
mod history_tests;
#[cfg(test)]
mod import_tests;
#[cfg(test)]
mod index_tests;
#[cfg(test)]
mod loops_tests;
/// The snapshots that the tests keep.
#[cfg(test)]
const TEST_HISTORY: usize = 64;
#[cfg(test)]
mod rebuild_tests;
#[cfg(test)]
mod reembed_tests;
#[cfg(test)]
mod tests;
