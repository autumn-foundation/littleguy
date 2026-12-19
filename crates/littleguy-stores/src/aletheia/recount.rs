//! The recount of the version counters at open (issue #228, ADR
//! `the-memory-recounts-after-a-replay`).
//!
//! A full replay of the WAL in AletheiaDB 0.4.0 sometimes counts one
//! version two times. Then `stats()` panics in a debug build, and gives an
//! incorrect count in a release build. A restore from the persisted
//! indexes counts each version one time. So the open persists the indexes
//! and opens again, one time. The kernel [`littleguy_core::recount`]
//! decides each step.
//!
//! Remove this module when the engine counts a replayed version one time.

use std::future::Future;
use std::panic::{AssertUnwindSafe, catch_unwind};

use autumn_plugin_aletheiadb::aletheiadb::storage::historical::HistoricalStats;
use autumn_plugin_aletheiadb::aletheiadb::{AletheiaDB, DatabaseStats, HistoricalDepthStats};
use autumn_plugin_aletheiadb::{AletheiaDb, AletheiaDbError};
use littleguy_core::recount::{Step, after_open, counts_agree};

/// The warning when the counters still disagree after the recount. The
/// health still answers, and marks its version counts.
pub(super) const DISAGREE: &str = "the version counters of the memory store disagree after a \
                                   replay of its log (issue #228): the recount at open did not \
                                   repair them, so the health marks its version counts";

/// True when the anchors and the deltas of the nodes, and of the edges, add
/// up to their versions. Each triple is anchors, deltas and versions.
fn agree(nodes: [usize; 3], edges: [usize; 3]) -> bool {
    let count = |value: usize| u64::try_from(value).unwrap_or(u64::MAX);
    let triple = |[anchors, deltas, total]: [usize; 3]| {
        counts_agree(count(anchors), count(deltas), count(total))
    };
    triple(nodes) && triple(edges)
}

/// True when the counters of `stats` agree.
fn history_agrees(stats: &HistoricalStats) -> bool {
    agree(
        [
            stats.node_anchor_count,
            stats.node_delta_count,
            stats.total_node_versions,
        ],
        [
            stats.edge_anchor_count,
            stats.edge_delta_count,
            stats.total_edge_versions,
        ],
    )
}

/// A read of the statistics of the engine.
pub(super) enum StatsRead {
    /// The counters agree.
    Counted(Box<DatabaseStats>),
    /// The engine answered, but its anchors and deltas do not add up to
    /// its versions. A release build of the engine gives this.
    Miscounted(Box<DatabaseStats>),
    /// The engine panicked on its own check of the counters. A debug
    /// build of the engine gives this, and reads no statistics at all.
    Unread,
}

/// Reads the statistics of `engine`. Counters that disagree never fail the
/// read: the health still answers, and marks the version counts.
pub(super) fn read_stats(engine: &AletheiaDB) -> StatsRead {
    let Ok(stats) = catch_unwind(AssertUnwindSafe(|| engine.stats())) else {
        return StatsRead::Unread;
    };
    if depth_agrees(&stats.historical) {
        StatsRead::Counted(Box::new(stats))
    } else {
        StatsRead::Miscounted(Box::new(stats))
    }
}

/// True when the counters of `history`, as `stats()` gives them, agree.
fn depth_agrees(history: &HistoricalDepthStats) -> bool {
    agree(
        [
            history.node_anchor_count,
            history.node_delta_count,
            history.total_node_versions,
        ],
        [
            history.edge_anchor_count,
            history.edge_delta_count,
            history.total_edge_versions,
        ],
    )
}

/// Reads the counters of `engine`. A debug build of the engine panics when
/// they disagree. A panic also means that they disagree.
fn engine_agrees(engine: &AletheiaDB) -> bool {
    match catch_unwind(AssertUnwindSafe(|| engine.historical_stats())) {
        Ok(Ok(stats)) => history_agrees(&stats),
        Ok(Err(_)) | Err(_) => false,
    }
}

/// True when the version counters of `db` agree.
///
/// # Errors
///
/// Returns an error when the engine does not answer.
pub async fn counters_agree(db: &AletheiaDb) -> Result<bool, AletheiaDbError> {
    db.with_engine("memory_counters", |engine| {
        Ok::<_, AletheiaDbError>(engine_agrees(engine))
    })
    .await
}

/// Persists the indexes of `db`. The next open restores them, and counts
/// each version one time.
async fn persist(db: &AletheiaDb) -> Result<(), AletheiaDbError> {
    db.with_engine("memory_recount", |engine| {
        engine.persist_indexes().map_err(|error| {
            AletheiaDbError::Internal(format!("the indexes did not persist: {error}"))
        })
    })
    .await
}

/// Recounts the versions of `db`, a file store, when its counters disagree.
///
/// It persists the indexes and calls `reopen` one time. `reopen` closes
/// `db` and opens it again. When the persist fails, or the counters still
/// disagree, it logs [`DISAGREE`] and keeps the store. A health read then
/// marks its version counts as miscounted.
///
/// # Errors
///
/// Returns an error when the engine does not answer or `reopen` fails.
pub async fn open_counted<F, Fut, E>(mut db: AletheiaDb, mut reopen: F) -> Result<AletheiaDb, E>
where
    F: FnMut(AletheiaDb) -> Fut,
    Fut: Future<Output = Result<AletheiaDb, E>>,
    E: From<AletheiaDbError>,
{
    let mut recounted = false;
    loop {
        match after_open(counters_agree(&db).await?, recounted) {
            Step::Keep => return Ok(db),
            Step::Warn => {
                tracing::warn!("{DISAGREE}");
                return Ok(db);
            }
            Step::Recount => {
                tracing::warn!(
                    "the version counters of the memory store disagree after a replay of its \
                     log: the store persists its indexes and opens again (issue #228)"
                );
                // A store with counters that disagree still works. So a
                // persist that fails keeps it open, and only the health
                // read fails.
                if let Err(error) = persist(&db).await {
                    tracing::warn!(%error, "{DISAGREE}");
                    return Ok(db);
                }
                db = reopen(db).await?;
                recounted = true;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stats(node: (usize, usize, usize), edge: (usize, usize, usize)) -> HistoricalStats {
        HistoricalStats {
            total_node_versions: node.2,
            total_edge_versions: edge.2,
            node_anchor_count: node.0,
            node_delta_count: node.1,
            edge_anchor_count: edge.0,
            edge_delta_count: edge.1,
            unique_nodes: 0,
            unique_edges: 0,
            node_cache_entries: 0,
            edge_cache_entries: 0,
            node_anchor_cache_entries: 0,
            edge_anchor_cache_entries: 0,
        }
    }

    #[test]
    fn the_counts_of_nodes_and_of_edges_must_both_agree() {
        assert!(history_agrees(&stats((15, 8, 23), (2, 0, 2))));
        // The node counts of issue #228.
        assert!(!history_agrees(&stats((15, 8, 22), (2, 0, 2))));
        assert!(!history_agrees(&stats((15, 8, 23), (2, 1, 2))));
    }

    #[test]
    fn a_count_past_a_u64_never_agrees() {
        assert!(!history_agrees(&stats((usize::MAX, 1, 0), (0, 0, 0))));
    }
}
