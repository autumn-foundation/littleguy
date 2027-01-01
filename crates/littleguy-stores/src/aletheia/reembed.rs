//! The move of the memory to an embedder of other dimensions (ADR
//! memory-moves-to-new-embeddings).
//!
//! The vector index of AletheiaDB has one length. So a new length cannot
//! go into the directory in place. The move copies the whole directory to
//! `<dir>.next`, without its vector index. It takes the old vector off
//! every node of the copy, and records the count in a journal. Then it
//! checks the copy: each label keeps its node count and the digest of its
//! texts, links and other properties, and the index builds at the new
//! length. Only then does it switch. The old directory becomes
//! `<dir>.backup-<dims>-<ms>`, and the copy takes its name.
//!
//! The move never calls the embedder. Each step is local to the disk, so
//! the store opens soon after it. The nodes then wait for their vectors,
//! and the background fill embeds them while the agent serves (ADR
//! `embeddings-fill-in-the-background`). A recall finds a node by its
//! meaning once the fill reaches it.
//!
//! Each version, each link and each time stays, because the copy is a copy
//! of the files. Only the current `embedding` of each node changes. An old
//! version keeps its old vector, so a recall as of a time before the move
//! does not read the temporal vector index.
//!
//! `littleguy_core::reembed::step` reads the journal and the disk, and
//! names the next action. A crash at any point resumes at the next start.
//! A config that asks for the old model again rolls an unchecked move
//! back. The proof `formal/verus/src/reembed.rs` shows that no step loses
//! the last whole copy.

use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use autumn_plugin_aletheiadb::{AletheiaDb, AletheiaDbConfig, AletheiaDbError, NodeView};
use littleguy_core::embed::Embedder;
use littleguy_core::reembed::{Phase, Seen, Step, may_switch, step};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::edges::EDGES_PER_WRITE;
use super::fill::take_off;
use super::graph::{
    CLEAR, DERIVED, EDIT_KEY, EMBEDDING, ENTITY, EPISODE, FACT, FINDING, Fnv, GOAL, IDEA, LOG,
    LOG_ENTRY, LOG_KEY, META, NOTE, PAGE, Reads, SCOPE, SCRIPT, SKILL, TOOL, each_node, find_one,
    int, patch, text,
};
use super::{CALL_TIMEOUT_MS, HISTORY_FILE, db_config, disk_settings, mirror, now_ms};

/// Every label of the store. The check counts each one.
const LABELS: [&str; 19] = [
    SCOPE, FACT, EDIT_KEY, LOG, EPISODE, LOG_ENTRY, LOG_KEY, DERIVED, CLEAR, NOTE, IDEA, GOAL,
    SKILL, SCRIPT, TOOL, FINDING, PAGE, META, ENTITY,
];

/// The labels whose nodes carry an embedding.
pub(super) const EMBEDDED: [&str; 10] = [
    FACT, EPISODE, NOTE, IDEA, GOAL, SKILL, SCRIPT, TOOL, FINDING, PAGE,
];

/// The properties of the meta node that the move changes. The check skips
/// them.
const META_KEYS: [&str; 3] = ["embedder", "dimensions", "embedded_ms"];

/// The path of the vector index inside a directory, as AletheiaDB 0.3
/// keeps it. The copy leaves it out, so the copy builds an index of the
/// new length.
pub(super) const VECTOR_INDEX: [&str; 3] = ["indexes", "indexes", "vector"];

/// How the background fill calls the embedder.
#[derive(Debug, Clone)]
pub struct Settings {
    /// The most texts in one call.
    pub batch: usize,
    /// The most calls for one batch before the pass stops.
    pub tries: u32,
    /// The first wait after a call that may pass on a retry.
    pub first_wait: Duration,
    /// The longest wait between two calls.
    pub max_wait: Duration,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            batch: 64,
            tries: 10,
            first_wait: Duration::from_secs(1),
            max_wait: Duration::from_secs(60),
        }
    }
}

/// One embedder, as the journal names it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Model {
    /// The name that the store records.
    pub name: String,
    /// The length of each vector.
    pub dimensions: u32,
}

impl Model {
    fn of(embedder: &dyn Embedder) -> Self {
        Self {
            name: embedder.name().to_owned(),
            dimensions: embedder.dimensions(),
        }
    }
}

impl std::fmt::Display for Model {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.name.is_empty() {
            write!(f, "{} dimensions", self.dimensions)
        } else {
            write!(f, "{} ({} dimensions)", self.name, self.dimensions)
        }
    }
}

/// The node count and the digest of one label.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LabelSum {
    /// The label.
    pub label: String,
    /// How many current nodes have it.
    pub count: u64,
    /// The FNV-1a digest of their ids, properties and links, without the
    /// embeddings.
    pub digest: u64,
}

/// The journal of one move. It sits beside the directory as
/// `<dir>.migration.json`, and stays after the move for the status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Journal {
    /// The phase.
    pub phase: Phase,
    /// The embedder that the directory used.
    pub from: Model,
    /// The embedder that the move switches to.
    pub to: Model,
    /// When the move started, in epoch milliseconds.
    pub started_ms: i64,
    /// When the journal last changed, in epoch milliseconds.
    pub updated_ms: i64,
    /// The nodes that hold a vector of the old length when the copy is
    /// whole.
    pub total: u64,
    /// The nodes whose old vector the move took off.
    pub done: u64,
    /// The nodes that wait for the fill after the move: each node with a
    /// text and no vector of the new length (issue #241). `None` in a
    /// journal from before this field.
    #[serde(default)]
    pub waiting: Option<u64>,
    /// The file name of the backup, beside the directory.
    pub backup: String,
    /// The node counts and digests of the copy before any vector came off.
    #[serde(default)]
    pub source: Vec<LabelSum>,
    /// The owner asked for the old model again before the check, so the
    /// move dropped its copy.
    #[serde(default)]
    pub rolled_back: bool,
    /// Why the last run of the move stopped, when it failed.
    #[serde(default)]
    pub error: Option<String>,
}

/// A failure of the move. The memory directory stays as it was.
#[derive(Debug, thiserror::Error)]
pub enum MoveError {
    /// A file operation failed.
    #[error("the memory move failed on disk: {0}")]
    Io(std::io::Error),
    /// The copy does not open or write.
    #[error("the copy of the memory failed: {0}")]
    Db(AletheiaDbError),
    /// The journal does not decode.
    #[error("the journal of the memory move does not decode: {0}")]
    Journal(serde_json::Error),
    /// The copy failed its check.
    #[error(
        "the copy of the memory failed its check ({0}). The memory is untouched. Set \
         memory.embeddings back to the old model to roll back"
    )]
    Check(String),
    /// The disk is in a state that no move leaves.
    #[error(
        "the memory move cannot go on: {0}. Read the journal {1} and fix the directories by hand"
    )]
    Stuck(String, PathBuf),
}

// Each message prints the cause. So the cause is not the `source` of the
// error, and a `{:#}` chain prints it once (issue 130).
impl From<std::io::Error> for MoveError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<AletheiaDbError> for MoveError {
    fn from(error: AletheiaDbError) -> Self {
        Self::Db(error)
    }
}

impl From<serde_json::Error> for MoveError {
    fn from(error: serde_json::Error) -> Self {
        Self::Journal(error)
    }
}

/// The journal of the directory `dir`.
#[must_use]
pub fn journal_path(dir: &Path) -> PathBuf {
    sibling(dir, ".migration.json")
}

/// The copy that a move builds beside `dir`.
#[must_use]
pub fn next_path(dir: &Path) -> PathBuf {
    sibling(dir, ".next")
}

/// The path beside `dir` with `suffix` after its name.
fn sibling(dir: &Path, suffix: &str) -> PathBuf {
    let mut name = dir.file_name().unwrap_or_default().to_os_string();
    name.push(suffix);
    dir.with_file_name(name)
}

/// The journal of the last move of `dir`, or `None` when no move ran.
///
/// # Errors
///
/// Returns an error when the journal does not read or decode.
pub fn status(dir: &Path) -> Result<Option<Journal>, MoveError> {
    match std::fs::read(journal_path(dir)) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// Writes `journal` in place of the old one. It writes a temporary file,
/// syncs it, renames it and syncs the folder. So a crash leaves the old
/// journal or the new one, never a part.
fn save(dir: &Path, journal: &mut Journal) -> Result<(), MoveError> {
    journal.updated_ms = now_ms();
    let path = journal_path(dir);
    let temporary = sibling(dir, ".migration.json.tmp");
    {
        let mut file = std::fs::File::create(&temporary)?;
        file.write_all(&serde_json::to_vec_pretty(journal)?)?;
        file.sync_all()?;
    }
    std::fs::rename(&temporary, &path)?;
    sync_parent(dir)
}

/// Syncs the folder that holds `dir`, so a rename in it is durable.
fn sync_parent(dir: &Path) -> Result<(), MoveError> {
    let parent = dir
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    sync_folder(parent)
}

/// Syncs the names in `folder`, so a rename in it lasts.
#[cfg(unix)]
fn sync_folder(folder: &Path) -> Result<(), MoveError> {
    std::fs::File::open(folder)?.sync_all()?;
    Ok(())
}

/// Windows opens no folder as a file. NTFS keeps its names in its own
/// journal.
#[cfg(windows)]
#[expect(
    clippy::unnecessary_wraps,
    reason = "the Unix side can fail, and both share one signature"
)]
const fn sync_folder(_folder: &Path) -> Result<(), MoveError> {
    Ok(())
}

/// Starts a move of `dir`, which holds vectors of `stored` dimensions, to
/// `embedder`, and runs it to the end. It does not call the embedder.
///
/// # Errors
///
/// Returns [`MoveError`] when the move stops. The memory directory then
/// stays as it was, and the next start resumes the move.
pub(super) async fn begin(
    dir: &Path,
    embedder: &Arc<dyn Embedder>,
    stored: u32,
) -> Result<(), MoveError> {
    let started_ms = now_ms();
    let mut backup = dir.file_name().unwrap_or_default().to_os_string();
    backup.push(format!(".backup-{stored}-{started_ms}"));
    let mut journal = Journal {
        phase: Phase::Copying,
        from: Model {
            name: String::new(),
            dimensions: stored,
        },
        to: Model::of(embedder.as_ref()),
        started_ms,
        updated_ms: started_ms,
        total: 0,
        done: 0,
        waiting: None,
        backup: backup.to_string_lossy().into_owned(),
        source: Vec::new(),
        rolled_back: false,
        error: None,
    };
    tracing::info!(from = %journal.from, to = %journal.to, "the memory moves to new embeddings");
    save(dir, &mut journal)?;
    settle(dir, embedder).await
}

/// Runs a move that the journal of `dir` records to its end. It does
/// nothing when no move is in flight.
///
/// # Errors
///
/// Returns [`MoveError`] when the move stops.
pub(super) async fn settle(dir: &Path, embedder: &Arc<dyn Embedder>) -> Result<(), MoveError> {
    let Some(mut journal) = status(dir)? else {
        return Ok(());
    };
    let next = next_path(dir);
    loop {
        let backup = dir.with_file_name(&journal.backup);
        let seen = Seen {
            phase: journal.phase,
            main: dir.exists(),
            next: next.exists(),
            backup: backup.exists(),
            wanted: journal.to == Model::of(embedder.as_ref()),
        };
        let action = step(seen);
        tracing::debug!(?seen, ?action, "the memory move takes a step");
        let result = match action {
            Step::Open => return Ok(()),
            Step::Stuck => {
                return Err(MoveError::Stuck(format!("{seen:?}"), journal_path(dir)));
            }
            Step::Discard => {
                std::fs::remove_dir_all(&next)?;
                sync_parent(dir)?;
                Ok(())
            }
            Step::Forget => {
                journal.phase = Phase::Done;
                journal.rolled_back = true;
                journal.error = None;
                tracing::info!(to = %journal.to, "the memory move rolled back");
                save(dir, &mut journal)?;
                Ok(())
            }
            Step::Copy => copy(dir, &next, &mut journal).await,
            Step::Embed => strip(dir, &next, &mut journal).await,
            Step::Retire => rename(&dir.to_path_buf(), &backup, dir),
            Step::Promote => rename(&next, &dir.to_path_buf(), dir),
            Step::Finish => {
                journal.phase = Phase::Done;
                journal.error = None;
                tracing::info!(
                    to = %journal.to,
                    backup = %backup.display(),
                    "the memory moved to new embeddings"
                );
                save(dir, &mut journal)
            }
        };
        if let Err(error) = result {
            journal.error = Some(error.to_string());
            // The journal keeps its phase, so the next start resumes. A
            // failed write of the error only loses the message.
            if let Err(saved) = save(dir, &mut journal) {
                tracing::warn!(%saved, "the journal of the memory move did not record the error");
            }
            return Err(error);
        }
    }
}

/// Renames `from` to `to`, and syncs the folder of `dir`.
fn rename(from: &PathBuf, to: &PathBuf, dir: &Path) -> Result<(), MoveError> {
    std::fs::rename(from, to)?;
    sync_parent(dir)
}

/// Copies `dir` to `next` without its vector index, then records the
/// counts and the digests of the copy, and the nodes that wait.
async fn copy(dir: &Path, next: &Path, journal: &mut Journal) -> Result<(), MoveError> {
    if next.exists() {
        std::fs::remove_dir_all(next)?;
    }
    copy_tree(dir, next, &[])?;
    sync_parent(next)?;
    let db = open_raw(next).await?;
    let source = sums(&db).await?;
    let name = db
        .read(|tx| find_one(tx, META, "kind", META))
        .await?
        .and_then(|meta| text(&meta, "embedder"))
        .unwrap_or_default();
    let dims = journal.to.dimensions as usize;
    let total = stale(&db, dims).await?.len() as u64;
    drop(db);
    journal.from.name = name;
    journal.source = source;
    journal.total = total;
    journal.done = 0;
    journal.waiting = None;
    journal.phase = Phase::Embedding;
    journal.error = None;
    tracing::info!(total, "the memory move copied the directory");
    save(dir, journal)
}

/// Copies the tree at `from` to `to`, file by file, and syncs each file
/// and folder. `at` is the path inside the root, so the vector index stays
/// out.
fn copy_tree(from: &Path, to: &Path, at: &[String]) -> Result<(), MoveError> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let mut inner = at.to_vec();
        inner.push(name);
        if inner == VECTOR_INDEX || inner.join("/") == HISTORY_FILE {
            continue;
        }
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_tree(&entry.path(), &target, &inner)?;
        } else {
            std::fs::copy(entry.path(), &target)?;
            // Windows syncs only a file that is open for a write.
            let file = std::fs::File::options().write(true).open(&target)?;
            file.sync_all()?;
        }
    }
    sync_folder(to)
}

/// Opens the directory at `path` with no vector index. The move takes the
/// old vectors off in large commits, so it needs the log of the store.
/// It reads the old versions on disk too.
async fn open_raw(path: &Path) -> Result<AletheiaDb, AletheiaDbError> {
    let mut config = AletheiaDbConfig::default();
    config.path = path.to_string_lossy().into_owned();
    config.timeout_ms = CALL_TIMEOUT_MS;
    config.database = disk_settings();
    AletheiaDb::open(config).await
}

/// The length of the vectors that the closed directory `dir` records, or
/// `None` when it records none.
pub(super) async fn stored_dimensions(dir: &Path) -> Result<Option<u32>, AletheiaDbError> {
    let meta = open_raw(dir)
        .await?
        .read(|tx| find_one(tx, META, "kind", META))
        .await?;
    Ok(meta.and_then(|meta| u32::try_from(int(&meta, "dimensions")).ok()))
}

/// The node counts and digests of each label.
async fn sums(db: &AletheiaDb) -> Result<Vec<LabelSum>, AletheiaDbError> {
    db.read(|tx| {
        let mut out = Vec::new();
        for label in LABELS {
            let mut hash = Fnv::new();
            let ids = tx.find(label, "kind", &Value::from(label))?;
            for id in &ids {
                let node = &tx.get_node(*id)?;
                hash.add(&node.id.to_string());
                for (key, value) in sorted(node) {
                    hash.add(key);
                    hash.add(&value.to_string());
                }
                let mut links: Vec<(u64, String, u64)> = tx
                    .outgoing(node.id, None)?
                    .into_iter()
                    .map(|edge| (edge.id, edge.label, edge.target))
                    .collect();
                links.sort();
                for (id, label, target) in links {
                    hash.add(&format!("{id}/{label}/{target}"));
                }
            }
            out.push(LabelSum {
                label: label.to_owned(),
                count: ids.len() as u64,
                digest: hash.finish(),
            });
        }
        Ok(out)
    })
    .await
}

/// The properties of `node` that the move keeps, by key.
fn sorted(node: &NodeView) -> BTreeMap<&str, &Value> {
    node.properties
        .iter()
        .filter(|(key, _)| key.as_str() != EMBEDDING)
        .filter(|(key, _)| node.label != META || !META_KEYS.contains(&key.as_str()))
        .map(|(key, value)| (key.as_str(), value))
        .collect()
}

/// The current nodes that hold a vector of another length than `dims`.
async fn stale(db: &AletheiaDb, dims: usize) -> Result<Vec<u64>, AletheiaDbError> {
    db.read(move |tx| {
        let mut out = Vec::new();
        for label in EMBEDDED {
            each_node(tx, label, |node| {
                let length = node
                    .properties
                    .get(EMBEDDING)
                    .and_then(Value::as_array)
                    .map(Vec::len);
                if length.is_some_and(|n| n != dims) {
                    out.push(node.id);
                }
            })?;
        }
        Ok(out)
    })
    .await
}

/// The text that the store embeds for `node` of `label`.
pub(super) fn input(label: &str, node: &NodeView) -> Option<String> {
    let body = text(node, "text")?;
    Some(match text(node, "name") {
        Some(name) if label == NOTE || label == SKILL || label == TOOL => {
            mirror::embed_input(&name, &body)
        }
        _ => body,
    })
}

/// Takes the old vector off every node of the copy, records the new
/// embedder, checks the copy, and marks the journal ready. It writes the
/// copy only, and calls no embedder.
async fn strip(dir: &Path, next: &Path, journal: &mut Journal) -> Result<(), MoveError> {
    let db = open_raw(next).await?;
    let dims = journal.to.dimensions as usize;
    let old = stale(&db, dims).await?;
    let count = old.len() as u64;
    let to = journal.to.clone();
    let embedded_ms = now_ms();
    // The last write records the new embedder. The journal keeps its phase
    // until then, so a stop between two writes runs the rest again.
    for chunk in old.chunks(EDGES_PER_WRITE) {
        let chunk = chunk.to_vec();
        db.write(move |tx| take_off(tx, &chunk)).await?;
    }
    db.write(move |tx| {
        if let Some(meta) = find_one(tx, META, "kind", META)? {
            // A snapshot before this time holds vectors of the old model,
            // so a recall does not read it.
            tx.update_node(
                meta.id,
                &patch(vec![
                    ("embedder", Value::from(to.name)),
                    ("dimensions", Value::from(to.dimensions)),
                    ("embedded_ms", Value::from(embedded_ms)),
                ]),
            )?;
        }
        Ok(())
    })
    .await?;
    journal.done = journal.total.min(count + journal.done);
    let left = stale(&db, dims).await?.len() as u64;
    let waiting = db
        .read(move |tx| super::fill::waiting_in(tx, dims))
        .await?
        .len() as u64;
    journal.waiting = Some(waiting);
    drop(db);
    check(next, journal, left).await?;
    journal.phase = Phase::Ready;
    journal.error = None;
    tracing::info!(
        cleared = count,
        "the memory move took the old vectors off the copy"
    );
    save(dir, journal)
}

/// Opens the copy with an index of the new length, and compares its sums
/// with the sums of the source.
async fn check(next: &Path, journal: &Journal, stale: u64) -> Result<(), MoveError> {
    let config = db_config(
        next.to_string_lossy().into_owned(),
        journal.to.dimensions,
        0,
    );
    let db = AletheiaDb::open(config).await.map_err(|e| {
        MoveError::Check(format!("the index of the new length does not build: {e}"))
    })?;
    let copy = sums(&db).await?;
    drop(db);
    let pairs = |sums: &[LabelSum]| -> Vec<(u64, u64)> {
        sums.iter().map(|s| (s.count, s.digest)).collect()
    };
    let labels =
        |sums: &[LabelSum]| -> Vec<String> { sums.iter().map(|s| s.label.clone()).collect() };
    if labels(&journal.source) == labels(&copy)
        && may_switch(&pairs(&journal.source), &pairs(&copy), stale)
    {
        return Ok(());
    }
    let changed: Vec<String> = journal
        .source
        .iter()
        .zip(&copy)
        .filter(|(a, b)| a != b)
        .map(|(a, b)| format!("{} {} -> {}", a.label, a.count, b.count))
        .collect();
    Err(MoveError::Check(format!(
        "{} stale vectors; changed labels: {}",
        stale,
        changed.join(", ")
    )))
}
