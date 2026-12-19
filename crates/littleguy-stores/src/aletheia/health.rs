//! The health of the store, and a read-only browse of its graph (ADR
//! `memory-health`).
//!
//! [`Db`] wraps the client of AletheiaDB. Each call through it counts in a
//! latency histogram of its kind, and a failed call keeps its error. So
//! the health shows how the store behaves under the real load of the
//! assistant, with no change at each call site.
//!
//! [`AletheiaStores::health`] reads the counters that AletheiaDB keeps
//! itself. Each one is an O(1) read, so the health is cheap. The sizes on
//! disk come from a walk of the directory, on a blocking thread.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::Instant;

use autumn_harvest_agent::AgentError;
use autumn_plugin_aletheiadb::aletheiadb::core::interning::GLOBAL_INTERNER;
use autumn_plugin_aletheiadb::{
    AletheiaDb, AletheiaDbError, HistoryEntry, NodeView, ReadTx, Result as DbResult, SemanticQuery,
    SimilarityHit, WriteTx,
};
use littleguy_core::latency::{self, Histogram};
use serde_json::{Map, Value};

use super::graph::{
    CLEAR, DERIVED, EDIT_KEY, EMBEDDING, ENTITY, EPISODE, FACT, FINDING, GOAL, IDEA, LOG,
    LOG_ENTRY, LOG_KEY, META, NOTE, PAGE, SCOPE, SCRIPT, SKILL, SUBJECT, TOOL,
};
use super::{AletheiaStores, agent, now_ms};
use crate::memory_health::{
    CallStats, Disk, Health, History, LabelCount, LastError, MemoryEdge, MemoryNode, NodeDetail,
    NodeVersion, Part, Versions, Wal,
};

/// Each label that littleguy writes, in the order that a page lists them.
pub const LABELS: [&str; 19] = [
    FACT, EPISODE, ENTITY, NOTE, IDEA, GOAL, SKILL, SCRIPT, TOOL, FINDING, PAGE, SCOPE, EDIT_KEY,
    LOG, LOG_ENTRY, LOG_KEY, DERIVED, CLEAR, META,
];

/// The most nodes that one browse returns.
pub const MAX_BROWSE: usize = 200;

/// The kinds of call that the health counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// A read transaction.
    Read,
    /// A write transaction.
    Write,
    /// A search of the vector index.
    Search,
    /// A read of one node or its history.
    Node,
    /// A call into the engine itself, such as the Muse engine.
    Engine,
}

impl Kind {
    const ALL: [Self; 5] = [
        Self::Read,
        Self::Write,
        Self::Search,
        Self::Node,
        Self::Engine,
    ];

    const fn name(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Write => "write",
            Self::Search => "search",
            Self::Node => "node",
            Self::Engine => "engine",
        }
    }

    const fn index(self) -> usize {
        self as usize
    }
}

/// The calls of one kind.
#[derive(Debug, Default)]
struct Counter {
    latency: Histogram,
    errors: std::sync::atomic::AtomicU64,
}

/// The calls to the store since it opened.
#[derive(Debug, Default)]
pub struct Calls {
    kinds: [Counter; 5],
    last_error: Mutex<Option<LastError>>,
}

impl Calls {
    /// Counts one call of `kind` that took from `started` to now.
    fn record<T>(&self, kind: Kind, started: Instant, result: &DbResult<T>) {
        let counter = &self.kinds[kind.index()];
        counter.latency.record(started.elapsed());
        if let Err(error) = result {
            counter
                .errors
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            *self
                .last_error
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = Some(LastError {
                at_ms: now_ms(),
                kind: kind.name().to_owned(),
                message: error.to_string(),
            });
        }
    }

    /// Counts an error of `kind` that a call that committed found, such as
    /// a value that did not decode. It records no latency: the call itself
    /// was counted already.
    fn fail(&self, kind: Kind, message: String) {
        self.kinds[kind.index()]
            .errors
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        *self
            .last_error
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(LastError {
            at_ms: now_ms(),
            kind: kind.name().to_owned(),
            message,
        });
    }

    /// The stats of each kind with at least one call.
    fn stats(&self) -> Vec<CallStats> {
        Kind::ALL
            .iter()
            .filter_map(|kind| {
                let counter = &self.kinds[kind.index()];
                let summary = latency::summary(&counter.latency.counts());
                (summary.calls > 0).then(|| CallStats {
                    kind: kind.name().to_owned(),
                    calls: summary.calls,
                    errors: counter.errors.load(std::sync::atomic::Ordering::Relaxed),
                    p50_micros: summary.p50_micros,
                    p95_micros: summary.p95_micros,
                    p99_micros: summary.p99_micros,
                    max_micros: summary.max_micros,
                })
            })
            .collect()
    }

    fn last_error(&self) -> Option<LastError> {
        self.last_error
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

/// The client of AletheiaDB, with each call counted.
#[derive(Debug)]
pub(crate) struct Db {
    inner: AletheiaDb,
    calls: Calls,
}

impl Db {
    /// Wraps `inner`, with no call counted yet.
    pub(crate) fn new(inner: AletheiaDb) -> Self {
        Self {
            inner,
            calls: Calls::default(),
        }
    }

    /// The calls since the store opened.
    pub const fn calls(&self) -> &Calls {
        &self.calls
    }

    /// Runs one call, counts it, and holds the Sprite while it runs (issue
    /// #289). A pause would freeze the call, and its timeout would count
    /// the pause, so the call would fail on the next wake. The guard covers
    /// every caller, held work or not. A call of a few milliseconds holds
    /// nothing.
    async fn timed<T>(&self, kind: Kind, call: impl Future<Output = DbResult<T>>) -> DbResult<T> {
        let _busy = littleguy_core::sprite_hold::busy_soon();
        let started = Instant::now();
        let result = call.await;
        self.calls.record(kind, started, &result);
        result
    }

    /// [`AletheiaDb::read`], counted.
    pub(crate) async fn read<T, F>(&self, body: F) -> DbResult<T>
    where
        F: FnOnce(&ReadTx<'_>) -> DbResult<T> + Send + 'static,
        T: Send + 'static,
    {
        self.timed(Kind::Read, self.inner.read(body)).await
    }

    /// [`AletheiaDb::write`], counted.
    pub(crate) async fn write<T, F>(&self, body: F) -> DbResult<T>
    where
        F: FnOnce(&mut WriteTx<'_>) -> DbResult<T> + Send + 'static,
        T: Send + 'static,
    {
        self.timed(Kind::Write, self.inner.write(body)).await
    }

    /// Counts an error that a write found after it committed, so health
    /// reports it as the last error of a write.
    pub(crate) fn write_failed(&self, message: String) {
        self.calls.fail(Kind::Write, message);
    }

    /// [`AletheiaDb::semantic_search`], counted.
    pub(crate) async fn semantic_search(
        &self,
        query: &SemanticQuery,
    ) -> DbResult<Vec<SimilarityHit>> {
        self.timed(Kind::Search, self.inner.semantic_search(query))
            .await
    }

    /// [`AletheiaDb::get_node`], counted. Only tests read one node by id.
    #[cfg(test)]
    pub(crate) async fn get_node(&self, id: u64) -> DbResult<NodeView> {
        self.timed(Kind::Node, self.inner.get_node(id)).await
    }

    /// [`AletheiaDb::node_history`], counted.
    pub(crate) async fn node_history(&self, id: u64) -> DbResult<Vec<HistoryEntry>> {
        self.timed(Kind::Node, self.inner.node_history(id)).await
    }

    /// [`AletheiaDb::temporal_vector_snapshot_count`], counted.
    pub(crate) async fn temporal_vector_snapshot_count(&self) -> DbResult<Option<usize>> {
        self.timed(Kind::Engine, self.inner.temporal_vector_snapshot_count())
            .await
    }

    /// [`AletheiaDb::with_engine`], counted.
    pub(crate) async fn with_engine<T, E, F>(&self, operation: &'static str, run: F) -> DbResult<T>
    where
        F: FnOnce(
                &std::sync::Arc<autumn_plugin_aletheiadb::aletheiadb::AletheiaDB>,
            ) -> std::result::Result<T, E>
            + Send
            + 'static,
        E: Into<AletheiaDbError>,
        T: Send + 'static,
    {
        self.timed(Kind::Engine, self.inner.with_engine(operation, run))
            .await
    }
}

/// What the engine reports in one call.
struct EngineStats {
    nodes: u64,
    edges: u64,
    vectors: u64,
    labels: Vec<LabelCount>,
    versions: Versions,
    wal: Wal,
}

/// A count as `u64`.
fn count(value: usize) -> u64 {
    u64::try_from(value).unwrap_or(u64::MAX)
}

/// The nodes, the edges, the versions and the WAL of `read`. A read that
/// panicked takes the nodes and the edges from the current state, which
/// keeps no version counters. Its versions and its WAL stay empty.
fn from_read(
    read: super::recount::StatsRead,
    engine: &autumn_plugin_aletheiadb::aletheiadb::AletheiaDB,
) -> (u64, u64, Versions, Wal) {
    use super::recount::StatsRead;
    let (stats, miscounted) = match read {
        StatsRead::Counted(stats) => (stats, false),
        StatsRead::Miscounted(stats) => (stats, true),
        StatsRead::Unread => {
            let versions = Versions {
                miscounted: true,
                ..Versions::default()
            };
            return (
                count(engine.node_count()),
                count(engine.edge_count()),
                versions,
                Wal::default(),
            );
        }
    };
    let historical = &stats.historical;
    let versions = Versions {
        node_versions: count(historical.total_node_versions),
        edge_versions: count(historical.total_edge_versions),
        anchors: count(historical.anchor_count),
        deltas: count(historical.delta_count),
        miscounted,
    };
    let wal = Wal {
        durability: stats.wal.durability_mode.clone(),
        lsn: stats.wal.current_lsn,
        appends: stats.wal.total_appends,
        healthy: stats.wal.healthy,
    };
    (
        count(stats.current.node_count),
        count(stats.current.edge_count),
        versions,
        wal,
    )
}

/// The bytes under `path`, with each file in each directory under it. A
/// link counts as itself, never as what it points to.
fn bytes_under(path: &Path) -> u64 {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return 0;
    };
    if !meta.is_dir() {
        return meta.len();
    }
    std::fs::read_dir(path).map_or(0, |entries| {
        entries
            .filter_map(std::result::Result::ok)
            .map(|entry| bytes_under(&entry.path()))
            .fold(0, u64::saturating_add)
    })
}

/// The sizes of the directory `dir` and the backups beside it.
pub fn disk_of(dir: &Path) -> Disk {
    let mut parts: Vec<Part> = std::fs::read_dir(dir).map_or_else(
        |_| Vec::new(),
        |entries| {
            entries
                .filter_map(std::result::Result::ok)
                .map(|entry| Part {
                    name: entry.file_name().to_string_lossy().into_owned(),
                    bytes: bytes_under(&entry.path()),
                })
                .collect()
        },
    );
    parts.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.name.cmp(&b.name)));
    let bytes = parts
        .iter()
        .map(|part| part.bytes)
        .fold(0, u64::saturating_add);
    let mut backups = Vec::new();
    if let (Some(parent), Some(name)) = (dir.parent(), dir.file_name()) {
        let prefix = format!("{}.backup-", name.to_string_lossy());
        if let Ok(entries) = std::fs::read_dir(if parent.as_os_str().is_empty() {
            Path::new(".")
        } else {
            parent
        }) {
            for entry in entries.filter_map(std::result::Result::ok) {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with(&prefix) {
                    backups.push(Part {
                        bytes: bytes_under(&entry.path()),
                        name,
                    });
                }
            }
        }
    }
    backups.sort_by(|a, b| a.name.cmp(&b.name));
    Disk {
        bytes,
        parts,
        backups,
    }
}

/// `properties` without the embedding, which no page shows.
fn shown(mut properties: Map<String, Value>) -> Map<String, Value> {
    properties.remove(EMBEDDING);
    properties
}

fn memory_node(node: NodeView) -> MemoryNode {
    MemoryNode {
        id: node.id,
        label: node.label,
        properties: shown(node.properties),
    }
}

fn memory_edge(edge: autumn_plugin_aletheiadb::EdgeView) -> MemoryEdge {
    MemoryEdge {
        id: edge.id,
        label: edge.label,
        source: edge.source,
        target: edge.target,
    }
}

impl AletheiaStores {
    /// The counts, sizes and timings of the store. The samples stay empty:
    /// the SQLite store keeps them.
    ///
    /// # Errors
    ///
    /// Returns an error when the engine does not answer.
    pub async fn health(&self) -> Result<Health, AgentError> {
        let stats = self
            .db
            .with_engine("memory_health", |engine| {
                // Counters that disagree make `stats()` panic in a debug
                // build, and give an incorrect count in a release build
                // (issue #228). Neither fails the read.
                let read = super::recount::read_stats(engine);
                // The planner counts the labels and the vectors. A refresh
                // reads index lengths, never each node.
                engine.refresh_statistics();
                let planner = engine.statistics();
                let labels = LABELS
                    .iter()
                    .map(|label| LabelCount {
                        label: (*label).to_owned(),
                        nodes: GLOBAL_INTERNER
                            .get_id(label)
                            .and_then(|id| planner.label_cardinality(&id))
                            .map_or(0, count),
                    })
                    .filter(|label| label.nodes > 0)
                    .collect();
                let (nodes, edges, versions, wal) = from_read(read, engine);
                Ok::<_, AletheiaDbError>(EngineStats {
                    nodes,
                    edges,
                    vectors: count(planner.vector_count()),
                    labels,
                    versions,
                    wal,
                })
            })
            .await
            .map_err(|e| agent(&e))?;
        // The planner counts the entities as it counts each label.
        let entities = stats
            .labels
            .iter()
            .find(|label| label.label == ENTITY)
            .map_or(0, |label| label.nodes);
        let relations = self.relations().await?;
        let history = self.history_snapshots().await?.map(|snapshots| History {
            snapshots: count(snapshots),
            max_snapshots: count(self.history),
        });
        let disk = match &self.dir {
            Some(dir) => {
                let dir = dir.clone();
                tokio::task::spawn_blocking(move || disk_of(&dir))
                    .await
                    .unwrap_or_default()
            }
            None => Disk::default(),
        };
        Ok(Health {
            embedder: self.embedder.name().to_owned(),
            dimensions: self.embedder.dimensions(),
            nodes: stats.nodes,
            edges: stats.edges,
            vectors: stats.vectors,
            labels: stats.labels,
            versions: stats.versions,
            history,
            wal: stats.wal,
            disk,
            opened_ms: self.opened_ms,
            open_millis: self.open_millis,
            calls: self.db.calls().stats(),
            last_error: self.db.calls().last_error(),
            samples: Vec::new(),
            embedding: self.filler.progress(),
            held: crate::held::HeldStats::default(),
            entities,
            relations,
        })
    }

    /// The `SUBJECT` edges into the current entities: one for each fact
    /// version that links entities (ADR `memory-is-an-entity-graph`). The
    /// engine keeps no count of an edge label, so it reads the edges of
    /// each entity once.
    async fn relations(&self) -> Result<u64, AgentError> {
        self.db
            .read(|tx| {
                let mut relations = 0;
                for id in tx.find_nodes(ENTITY, "kind", &Value::from(ENTITY))? {
                    relations += count(tx.incoming(id, Some(SUBJECT))?.len());
                }
                Ok(relations)
            })
            .await
            .map_err(|e| agent(&e))
    }

    /// The newest `limit` current nodes of `label`, newest first, at most
    /// [`MAX_BROWSE`]. Only the labels of [`LABELS`] browse.
    ///
    /// # Errors
    ///
    /// Returns an error for another label, or when the store cannot read.
    pub async fn browse(&self, label: &str, limit: usize) -> Result<Vec<MemoryNode>, AgentError> {
        let Some(label) = LABELS.iter().find(|known| **known == label) else {
            return Err(AgentError::new(
                autumn_harvest_agent::ErrorKind::Tool,
                format!(
                    "{label} is not a label of the memory: try one of {}",
                    LABELS.join(", ")
                ),
            ));
        };
        let limit = limit.clamp(1, MAX_BROWSE);
        let ids = self
            .db
            .with_engine("memory_browse", move |engine| {
                let mut ids: Vec<u64> = engine
                    .scan_nodes_by_label(label)
                    .map(autumn_plugin_aletheiadb::aletheiadb::NodeId::as_u64)
                    .collect();
                // Ids grow with each new node, so the last ones are the newest.
                ids.sort_unstable();
                ids.reverse();
                ids.truncate(limit);
                Ok::<_, AletheiaDbError>(ids)
            })
            .await
            .map_err(|e| agent(&e))?;
        let nodes = self
            .db
            .read(move |tx| {
                Ok(ids
                    .into_iter()
                    .filter_map(|id| tx.get_node(id).ok())
                    .map(memory_node)
                    .collect())
            })
            .await
            .map_err(|e| agent(&e))?;
        Ok(nodes)
    }

    /// The node `id` with its versions and edges, or `None` when no current
    /// node has it.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot read.
    pub async fn node_detail(&self, id: u64) -> Result<Option<NodeDetail>, AgentError> {
        let found = self
            .db
            .read(move |tx| {
                let Ok(node) = tx.get_node(id) else {
                    return Ok(None);
                };
                let outgoing = tx.outgoing(id, None)?;
                let incoming = tx.incoming(id, None)?;
                Ok(Some((node, outgoing, incoming)))
            })
            .await
            .map_err(|e| agent(&e))?;
        let Some((node, outgoing, incoming)) = found else {
            return Ok(None);
        };
        let versions = self
            .db
            .node_history(id)
            .await
            .map_err(|e| agent(&e))?
            .into_iter()
            .map(|entry| NodeVersion {
                version: entry.version_number,
                valid_from_micros: entry.valid_from,
                valid_to_micros: entry.valid_to,
                properties: shown(entry.properties),
            })
            .collect();
        Ok(Some(NodeDetail {
            node: memory_node(node),
            versions,
            outgoing: outgoing.into_iter().map(memory_edge).collect(),
            incoming: incoming.into_iter().map(memory_edge).collect(),
        }))
    }

    /// The directory of the store, or `None` in memory.
    #[must_use]
    pub fn directory(&self) -> Option<&Path> {
        self.dir.as_deref()
    }
}

/// The directory of an open, or `None` for a store in memory.
pub(super) fn dir_of(path: &str, on_disk: bool) -> Option<PathBuf> {
    on_disk.then(|| PathBuf::from(path))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};

    use littleguy_core::embed::HashingEmbedder;

    use super::*;

    /// The guards of the test holder that are alive.
    static LIVE: AtomicU64 = AtomicU64::new(0);

    struct Counted;

    impl Drop for Counted {
        fn drop(&mut self) {
            LIVE.fetch_sub(1, Ordering::SeqCst);
        }
    }

    fn counted() -> Box<dyn Send + Sync> {
        LIVE.fetch_add(1, Ordering::SeqCst);
        Box::new(Counted)
    }

    /// Regression for issue #289: the background fill read the store with
    /// no hold, a pause froze the read, and the read timed out at the wake.
    /// Each call through `Db` now holds the Sprite while it runs, whoever
    /// calls it.
    #[tokio::test]
    async fn every_store_call_holds_the_sprite_while_it_runs() {
        littleguy_core::sprite_hold::install(counted);
        let stores = AletheiaStores::open_in_memory(Arc::new(HashingEmbedder::default()), 0)
            .await
            .unwrap();
        let in_read = stores
            .db
            .read(|_| Ok(LIVE.load(Ordering::SeqCst)))
            .await
            .unwrap();
        assert!(in_read >= 1, "a read runs under a guard");
        let in_write = stores
            .db
            .write(|_| Ok(LIVE.load(Ordering::SeqCst)))
            .await
            .unwrap();
        assert!(in_write >= 1, "a write runs under a guard");
        let in_engine = stores
            .db
            .with_engine("count", |_| {
                Ok::<_, AletheiaDbError>(LIVE.load(Ordering::SeqCst))
            })
            .await
            .unwrap();
        assert!(in_engine >= 1, "an engine call runs under a guard");
    }

    #[test]
    fn a_failed_call_counts_and_keeps_its_error() {
        let calls = Calls::default();
        let started = Instant::now();
        calls.record(Kind::Search, started, &Ok::<_, AletheiaDbError>(()));
        calls.record::<()>(
            Kind::Search,
            started,
            &Err(AletheiaDbError::InvalidInput(String::from(
                "the query is empty",
            ))),
        );
        let stats = calls.stats();
        assert_eq!(stats.len(), 1, "a kind with no call is left out");
        assert_eq!(stats[0].kind, "search");
        assert_eq!(stats[0].calls, 2);
        assert_eq!(stats[0].errors, 1);
        let last = calls.last_error().unwrap();
        assert_eq!(last.kind, "search");
        assert!(
            last.message.contains("the query is empty"),
            "{}",
            last.message
        );
    }
}
