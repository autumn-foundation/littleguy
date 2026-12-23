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

use std::io;
use std::path::Path;
use std::time::SystemTime;

use autumn_plugin_aletheiadb::aletheiadb::AletheiaDB;
use autumn_plugin_aletheiadb::{AletheiaDb, AletheiaDbError};

use super::graph::EMBEDDING;
use super::reembed::{EMBEDDED, VECTOR_INDEX};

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

/// Removes the vector index files of the directory `dir` when the last
/// save did not write them after the nodes and before the manifest.
///
/// A save of the whole store writes the nodes, then the vectors, then the
/// manifest. A daemon that dies between them can leave nodes that are newer
/// than the vectors. The replay then finds the new vector of a node in the
/// node already, and does not put it into the index. The count of vectors
/// agrees, but one is old. Without the files the open builds the index from
/// the nodes.
///
/// Nodes with the time of the vectors can be of a later save, so equal times
/// drop the files too. That costs a small store one short fill. The
/// manifest follows the vectors at once, so there equal times are normal.
///
/// Call it before the open, with the lock of the directory held.
pub(super) fn drop_unordered(dir: &Path) -> io::Result<()> {
    let vectors = VECTOR_INDEX
        .iter()
        .fold(dir.to_path_buf(), |at, part| at.join(part));
    if written(&vectors)?.is_none() {
        return Ok(());
    }
    let nodes = written(&vectors.with_file_name("graph").join("adjacency.idx"))?;
    let manifest = written(&vectors.with_file_name("manifest.idx"))?;
    let ordered = match (nodes, span(&vectors)?, manifest) {
        (Some(nodes), Some((first, last)), Some(manifest)) => nodes < first && last <= manifest,
        _ => false,
    };
    if !ordered {
        tracing::info!("the last save of the memory did not end, so its vector index fills again");
        std::fs::remove_dir_all(&vectors)?;
    }
    Ok(())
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
