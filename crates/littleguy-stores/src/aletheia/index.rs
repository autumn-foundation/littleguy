//! The vector index of the memory at open (ADR
//! `the-open-keeps-a-full-vector-index`).
//!
//! AletheiaDB restores the vector index from the directory, and the replay
//! of its log puts each later vector into it. The temporal vector index
//! makes one too when none is there. The open of the plugin then adds the
//! vector of each node again, one HNSW insert for each. That was half of the
//! cost of a start after 300 messages. So the plugin builds no index at
//! open, and this module fills the index only when it does not hold each
//! vector.

use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use autumn_plugin_aletheiadb::aletheiadb::AletheiaDB;
use autumn_plugin_aletheiadb::aletheiadb::storage::index_persistence::manifest::load_manifest;
use autumn_plugin_aletheiadb::aletheiadb::storage::wal::LSN;
use autumn_plugin_aletheiadb::aletheiadb::storage::wal::segment_reader::read_entries_from_dir;
use autumn_plugin_aletheiadb::{AletheiaDb, AletheiaDbError};

use super::graph::EMBEDDING;
use super::reembed::{EMBEDDED, VECTOR_INDEX};
use super::{HISTORY_FILE, now_ms};

/// What [`ready`] did with the vector index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Index {
    /// The index held each vector, and stayed as it was.
    Kept,
    /// The fill added this many vectors.
    Filled(usize),
}

/// When the file at `path` was last written, or `None` when it is missing.
fn written(path: &Path) -> io::Result<Option<SystemTime>> {
    match std::fs::metadata(path) {
        Ok(file) => file.modified().map(Some),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// The oldest and the newest write of a file below `dir`, or `None` when
/// no file is there.
fn span(dir: &Path) -> io::Result<Option<(SystemTime, SystemTime)>> {
    let mut found: Option<(SystemTime, SystemTime)> = None;
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let part = if entry.file_type()?.is_dir() {
            span(&entry.path())?
        } else {
            let at = entry.metadata()?.modified()?;
            Some((at, at))
        };
        found = match (found, part) {
            (Some((first, last)), Some((from, to))) => Some((first.min(from), last.max(to))),
            (one, other) => one.or(other),
        };
    }
    Ok(found)
}

/// The folder of the vector index files of the directory `dir`.
fn files(dir: &Path) -> PathBuf {
    VECTOR_INDEX
        .iter()
        .fold(dir.to_path_buf(), |at, part| at.join(part))
}

/// What the name of a copy of old index files has after the directory.
const OLD_INDEX: &str = ".old-index-";

/// How many old copies of the index files stay beside a directory.
const KEPT: usize = 2;

/// Moves the vector index files of the directory `dir`, and the record of
/// its temporal vector index, to `<dir>.old-index-<ms>` beside it. The next
/// open fills both from the nodes and their history. The move keeps the
/// files for a look at the cause, and touches no other file of the memory.
/// The newest [`KEPT`] copies stay.
///
/// It takes the lock of the engine on the directory first. When another
/// handle has the database open, the move fails and changes no file.
pub(super) fn set_aside(dir: &Path) -> io::Result<()> {
    if !holds_index(dir) {
        return Ok(());
    }
    let _lock = lock(dir)?;
    move_aside(dir)
}

/// The folder of the persisted indexes, and the file there that the engine
/// locks for as long as a handle is open.
const ENGINE_LOCK: [&str; 2] = ["indexes", "writer.lock"];

/// Takes the lock that the engine holds while a handle has `dir` open. The
/// drop of the file ends it, so drop it before the open.
fn lock(dir: &Path) -> io::Result<std::fs::File> {
    let locked = || {
        io::Error::new(
            io::ErrorKind::WouldBlock,
            format!("{} at {}", super::LOCKED, dir.display()),
        )
    };
    let folder = dir.join(ENGINE_LOCK[0]);
    std::fs::create_dir_all(&folder)?;
    let file = match std::fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(folder.join(ENGINE_LOCK[1]))
    {
        // On Windows the engine refuses a second open of the file for
        // writing (a sharing violation), and takes no other lock.
        Err(error) if cfg!(windows) && error.raw_os_error() == Some(32) => return Err(locked()),
        opened => opened?,
    };
    match file.try_lock() {
        Err(std::fs::TryLockError::WouldBlock) => Err(locked()),
        // The engine opens a directory with no lock support too.
        Err(std::fs::TryLockError::Error(error)) if error.kind() != io::ErrorKind::Unsupported => {
            Err(error)
        }
        _ => Ok(file),
    }
}

/// True when `dir` has a file that [`set_aside`] moves.
fn holds_index(dir: &Path) -> bool {
    files(dir).exists() || dir.join(HISTORY_FILE).exists()
}

/// The move of [`set_aside`], with the lock held.
fn move_aside(dir: &Path) -> io::Result<()> {
    let from = [files(dir), dir.join(HISTORY_FILE)];
    let mut prefix = dir.file_name().unwrap_or_default().to_os_string();
    prefix.push(OLD_INDEX);
    // The new copy sorts after each other one, so the prune keeps it. Two
    // copies can share a millisecond, and a clock can go back.
    let newest = copies(dir, &prefix)?
        .iter()
        .filter_map(|copy| stamp(copy, &prefix))
        .max();
    let at = newest.map_or_else(now_ms, |newest| now_ms().max(newest.saturating_add(1)));
    let mut name = prefix.clone();
    name.push(format!("{at:013}"));
    let kept = dir.with_file_name(name);
    std::fs::create_dir_all(&kept)?;
    for path in from {
        match std::fs::rename(&path, kept.join(path.file_name().unwrap_or_default())) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
    }
    tracing::info!(kept = %kept.display(), "the old vector index files of the memory stay here");
    // An old copy that does not go costs disk, never the open.
    if let Err(error) = prune(dir, &prefix) {
        tracing::warn!(%error, "an old copy of the vector index files stays");
    }
    Ok(())
}

/// The folder that holds `dir`. The parent of a path of one word is the empty
/// path, and it means the current folder.
pub(super) fn beside(dir: &Path) -> &Path {
    match dir.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    }
}

/// The copies beside `dir`, whose names start with `prefix`.
fn copies(dir: &Path, prefix: &OsStr) -> io::Result<Vec<PathBuf>> {
    let mut copies = Vec::new();
    for entry in std::fs::read_dir(beside(dir))? {
        let entry = entry?;
        let name = entry.file_name();
        if name
            .as_encoded_bytes()
            .starts_with(prefix.as_encoded_bytes())
        {
            copies.push(entry.path());
        }
    }
    Ok(copies)
}

/// The milliseconds in the name of `copy`, after `prefix`.
fn stamp(copy: &Path, prefix: &OsStr) -> Option<i64> {
    let name = copy.file_name()?.to_str()?;
    name.strip_prefix(prefix.to_str()?)?.parse().ok()
}

/// Removes the copies beside `dir` whose names start with `prefix`, except
/// the newest [`KEPT`].
fn prune(dir: &Path, prefix: &OsStr) -> io::Result<()> {
    let mut copies = copies(dir, prefix)?;
    copies.sort();
    let old = copies.len().saturating_sub(KEPT);
    for copy in &copies[..old] {
        std::fs::remove_dir_all(copy)?;
    }
    Ok(())
}

/// Sets the vector index files of the directory `dir` aside when the last
/// save did not write them after the nodes and before the manifest.
///
/// A save of the whole store writes the nodes, then the vectors, then the
/// manifest. A daemon that dies between them can leave nodes that are newer
/// than the vectors. The replay then finds the new vector of a node in the
/// node already, and does not put it into the index. The count of vectors
/// agrees, but one is old. Without the files the open builds the index from
/// the nodes.
///
/// A save also writes the vectors before the ids of their nodes. A daemon
/// that dies between them leaves a key that no id names. The next new vector
/// takes that key, and the engine refuses it at each open.
///
/// Nodes with the time of the vectors can be of a later save, so equal times
/// drop the files too. That costs a small store one short fill. The
/// manifest follows the vectors at once, so there equal times are normal.
///
/// A save in the background writes the vectors before the nodes. A write
/// between them gives the damage above. But then the log has an entry that
/// the manifest does not cover. With no such entry the files agree, and
/// they stay. Since AletheiaDB 0.7 an idle store closes on such files: the
/// close writes nothing when nothing changed.
///
/// Call it before the open. It reads and moves the files with the lock of the
/// engine held. When another handle has the database open, perhaps in the
/// middle of a save, it changes nothing, and the open names the lock.
pub(super) fn drop_unordered(dir: &Path) -> io::Result<()> {
    let vectors = files(dir);
    if written(&vectors)?.is_none() {
        return Ok(());
    }
    let _lock = match lock(dir) {
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(()),
        lock => lock?,
    };
    let nodes = written(&vectors.with_file_name("graph").join("adjacency.idx"))?;
    let manifest = written(&vectors.with_file_name("manifest.idx"))?;
    let ordered = match (nodes, span(&vectors)?, manifest) {
        (Some(nodes), Some((first, last)), Some(manifest)) => {
            (nodes < first && last <= manifest)
                || (last <= nodes && nodes <= manifest && holds_the_log(dir))
        }
        _ => false,
    };
    if !ordered {
        tracing::info!("the last save of the memory did not end, so its vector index fills again");
        move_aside(dir)?;
    }
    Ok(())
}

/// True when the saved indexes of the closed directory `dir` hold each entry
/// of its log, so the open replays nothing.
///
/// The LSN of the manifest is the lowest of the saved parts. Each part then
/// holds the same last write. A file that does not read gives false, and the
/// open names the error.
fn holds_the_log(dir: &Path) -> bool {
    let manifest = files(dir).with_file_name("manifest.idx");
    load_manifest(&manifest).is_ok_and(|saved| {
        read_entries_from_dir(&dir.join("wal"), LSN(saved.lsn)).is_ok_and(|later| later.is_empty())
    })
}

/// True when the vector index of `engine` is on and holds as many vectors
/// as the nodes do.
///
/// The engine indexes the vector of a node before the node itself, in a
/// write and in a replay alike. So a count that agrees means that no vector
/// is missing. A directory whose index files are lost or cut gives another
/// count. [`drop_unordered`] takes care of an old vector.
fn holds_each_vector(engine: &AletheiaDB) -> bool {
    if !engine.has_vector_index(EMBEDDING) {
        return false;
    }
    // The planner reads the length of the index. The next query counts
    // again, as it does with no read here.
    engine.refresh_statistics();
    let indexed = engine.statistics().vector_count();
    engine.invalidate_statistics();
    let vectors: usize = EMBEDDED
        .iter()
        .map(|label| {
            engine
                .get_nodes_by_label(label)
                .iter()
                .filter(|node| {
                    node.properties
                        .get(EMBEDDING)
                        .is_some_and(|value| value.as_vector().is_some())
                })
                .count()
        })
        .sum();
    indexed == vectors
}

/// Makes the vector index of `db` ready for a search: fills it when it does
/// not hold each vector, then turns on the temporal vector index when the
/// settings of `db` have one.
///
/// # Errors
///
/// Returns [`AletheiaDbError::FailedPrecondition`] when the directory
/// records other settings of the temporal vector index, or another error
/// when the engine does not build an index.
pub(super) async fn ready(db: &AletheiaDb) -> Result<Index, AletheiaDbError> {
    let holds = db
        .with_engine("memory_index", |engine| {
            Ok::<_, AletheiaDbError>(holds_each_vector(engine))
        })
        .await?;
    let index = if holds {
        Index::Kept
    } else {
        Index::Filled(db.rebuild_vector_index().await?)
    };
    if db.config().temporal_vector.is_some() {
        db.enable_temporal_vector_index().await?;
    }
    tracing::debug!(?index, "the vector index of the memory is ready");
    Ok(index)
}
