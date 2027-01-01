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
use std::time::{Duration, Instant};

use autumn_harvest_agent::AgentError;
use autumn_plugin_aletheiadb::aletheiadb::core::interning::GLOBAL_INTERNER;
use autumn_plugin_aletheiadb::aletheiadb::{PropertyValue, ReadOps as _, SimilarityQuery};
use autumn_plugin_aletheiadb::{
    AletheiaDb, AletheiaDbError, AletheiaTime, HistoryEntry, NodeView, ReadTx, Result as DbResult,
    SimilarityHit, WriteTx, aletheiadb,
};
use littleguy_core::awake_limit::{awake_left, slice};
use littleguy_core::latency::{self, Histogram};
use serde_json::{Map, Value};

use super::graph::{
    CLEAR, DERIVED, EDIT_KEY, EMBEDDING, ENTITY, EPISODE, FACT, FINDING, GOAL, IDEA, LOG,
    LOG_ENTRY, LOG_KEY, META, NOTE, PAGE, SCOPE, SCRIPT, SKILL, SUBJECT, TOOL, plain,
};
use super::lookup::covered;
use super::{AletheiaStores, CALL_TIMEOUT_MS, agent, now_ms};
use crate::memory_health::{
    CallStats, Disk, Health, History, LabelCount, LastError, MemoryEdge, MemoryNode, NodeDetail,
    NodeVersion, Part, Versions, Wal,
};
use crate::sql_profile;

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
    /// Counts one call of `kind` that ran for `took`.
    fn record<T>(&self, kind: Kind, took: Duration, result: &DbResult<T>) {
        let counter = &self.kinds[kind.index()];
        counter.latency.record(took);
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

/// Runs `call`, and fails it after `limit_ms` of awake time. A pause of the
/// machine does not count: see [`awake_left`].
async fn within<T>(
    limit_ms: u64,
    operation: &'static str,
    call: impl Future<Output = DbResult<T>>,
) -> DbResult<T> {
    let mut call = std::pin::pin!(call);
    let mut left = limit_ms;
    while left > 0 {
        let from = tokio::time::Instant::now();
        tokio::select! {
            // At a wake the answer and the timer are often both ready. The
            // answer wins.
            biased;
            out = &mut call => return out,
            () = tokio::time::sleep(Duration::from_millis(slice(left))) => {}
        }
        let gap = u64::try_from(from.elapsed().as_millis()).unwrap_or(u64::MAX);
        left = awake_left(left, gap);
    }
    Err(AletheiaDbError::Timeout(limit_ms, operation.to_owned()))
}

/// The time from `started` to now, less the pauses of the Sprite.
fn awake_since(started: Instant) -> Duration {
    let now = Instant::now();
    now.saturating_duration_since(started)
        .saturating_sub(sql_profile::global().paused_within(started, now))
}

/// One search of the vector index.
#[derive(Debug, Clone)]
pub(crate) struct Search {
    /// The vector to search by.
    pub embedding: Vec<f32>,
    /// How many nodes to find.
    pub k: usize,
    /// The label of the nodes, or every label. The engine refuses a label
    /// together with a time.
    pub label: Option<&'static str>,
    /// The past time to search as of, or now.
    pub as_of: Option<AletheiaTime>,
}

const fn small_memory(total_nodes: usize) -> bool {
    total_nodes <= super::recall::MAX_SEARCH
}

/// A restored HNSW graph can miss hits even when asked for every vector
/// (#836). Bound the scan by the total node count, an O(1) check. Sort
/// before projecting nodes so only the best k need their JSON fields.
fn exact(
    engine: &aletheiadb::AletheiaDB,
    search: &Search,
) -> Result<Vec<SimilarityHit>, aletheiadb::Error> {
    use aletheiadb::core::vector::cosine_similarity;

    let mut scored = Vec::new();
    for label in super::reembed::EMBEDDED {
        if search.label.is_some_and(|only| only != label) {
            continue;
        }
        for node in engine.get_nodes_by_label(label) {
            if let Some(vector) = node
                .properties
                .get(EMBEDDING)
                .and_then(PropertyValue::as_vector)
            {
                let score = cosine_similarity(&search.embedding, vector)?;
                scored.push((node, score));
            }
        }
    }
    scored.sort_unstable_by(|(a, x), (b, y)| y.total_cmp(x).then_with(|| a.id.cmp(&b.id)));
    Ok(scored
        .into_iter()
        .take(search.k)
        .map(|(node, score)| SimilarityHit {
            node: plain(&node),
            score,
        })
        .collect())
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
    /// #289). The guard covers every caller, held work or not. A call of a
    /// few milliseconds holds nothing, and a Sprite can pause in it. So the
    /// limit and the latency leave the pauses out.
    async fn timed<T>(
        &self,
        kind: Kind,
        operation: &'static str,
        call: impl Future<Output = DbResult<T>>,
    ) -> DbResult<T> {
        let _busy = littleguy_core::sprite_hold::busy_soon();
        let started = Instant::now();
        let result = within(CALL_TIMEOUT_MS, operation, call).await;
        self.calls.record(kind, awake_since(started), &result);
        result
    }

    /// [`AletheiaDb::read`], counted.
    pub(crate) async fn read<T, F>(&self, body: F) -> DbResult<T>
    where
        F: FnOnce(&ReadTx<'_>) -> DbResult<T> + Send + 'static,
        T: Send + 'static,
    {
        self.timed(Kind::Read, "read", self.inner.read(body)).await
    }

    /// [`AletheiaDb::write`], counted.
    pub(crate) async fn write<T, F>(&self, body: F) -> DbResult<T>
    where
        F: FnOnce(&mut WriteTx<'_>) -> DbResult<T> + Send + 'static,
        T: Send + 'static,
    {
        self.timed(Kind::Write, "write", self.inner.write(body))
            .await
    }

    /// Counts an error that a write found after it committed, so health
    /// reports it as the last error of a write.
    pub(crate) fn write_failed(&self, message: String) {
        self.calls.fail(Kind::Write, message);
    }

    /// The nodes closest to `search`, closest first, counted. It answers as
    /// [`AletheiaDb::semantic_search`] does, but each node is [`plain`].
    pub(crate) async fn semantic_search(&self, search: Search) -> DbResult<Vec<SimilarityHit>> {
        self.search(search, false).await
    }

    /// Search live vectors exactly in small memories, including those
    /// whose index was already incomplete before this open.
    pub(super) async fn recall_search(&self, search: Search) -> DbResult<Vec<SimilarityHit>> {
        self.search(search, true).await
    }

    async fn search(&self, search: Search, exact_if_small: bool) -> DbResult<Vec<SimilarityHit>> {
        let run = self.inner.with_engine("semantic_search", move |engine| {
            if exact_if_small && search.as_of.is_none() && small_memory(engine.node_count()) {
                return exact(engine, &search);
            }
            let mut query = SimilarityQuery::from_embedding(search.embedding)
                .k(search.k)
                .property(EMBEDDING);
            if let Some(label) = search.label {
                query = query.with_label(label);
            }
            if let Some(at) = search.as_of {
                query = query.at_time(at.inner());
            }
            engine
                .similarity_search(query)?
                .into_iter()
                .map(|(id, score)| {
                    // The node may be gone now, so a past search reads it as
                    // it was then.
                    let node = search.as_of.map_or_else(
                        || engine.get_node(id),
                        |at| engine.get_node_at_time(id, at.inner(), at.inner()),
                    )?;
                    Ok(SimilarityHit {
                        node: plain(&node),
                        score,
                    })
                })
                .collect::<Result<Vec<_>, aletheiadb::Error>>()
        });
        self.timed(Kind::Search, "semantic_search", run).await
    }

    /// Each node with `label` whose `property` equals `value`, in id order and
    /// in one snapshot, counted as a read. Each node is [`plain`].
    pub(crate) async fn find_plain(
        &self,
        label: &'static str,
        property: &'static str,
        value: &str,
    ) -> DbResult<Vec<NodeView>> {
        debug_assert!(covered(label, property), "{label}.{property} has no index");
        let value = PropertyValue::from(value);
        let run = self.inner.with_engine("read", move |engine| {
            engine.read(|tx| {
                let mut ids = tx.find_nodes_by_property(label, property, &value);
                ids.sort_unstable();
                ids.into_iter()
                    .map(|id| tx.get_node(id).map(|node| plain(&node)))
                    .collect::<Result<Vec<_>, aletheiadb::Error>>()
            })
        });
        self.timed(Kind::Read, "read", run).await
    }

    /// [`AletheiaDb::get_node`], counted. Only tests read one node by id.
    #[cfg(test)]
    pub(crate) async fn get_node(&self, id: u64) -> DbResult<NodeView> {
        self.timed(Kind::Node, "get_node", self.inner.get_node(id))
            .await
    }

    /// [`AletheiaDb::node_history`], counted.
    pub(crate) async fn node_history(&self, id: u64) -> DbResult<Vec<HistoryEntry>> {
        self.timed(Kind::Node, "node_history", self.inner.node_history(id))
            .await
    }

    /// [`AletheiaDb::temporal_vector_snapshot_count`], counted.
    pub(crate) async fn temporal_vector_snapshot_count(&self) -> DbResult<Option<usize>> {
        self.timed(
            Kind::Engine,
            "temporal_vector_snapshot_count",
            self.inner.temporal_vector_snapshot_count(),
        )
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
        self.timed(
            Kind::Engine,
            operation,
            self.inner.with_engine(operation, run),
        )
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
                let stats = engine.stats();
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
                let historical = &stats.historical;
                // The counts of the engine are those of the tier in memory.
                let (cold_nodes, cold_edges) = stats.cold_storage.details.map_or((0, 0), |cold| {
                    (cold.node_versions_stored, cold.edge_versions_stored)
                });
                let flushes = engine.history_flush_stats();
                Ok::<_, AletheiaDbError>(EngineStats {
                    nodes: count(stats.current.node_count),
                    edges: count(stats.current.edge_count),
                    vectors: count(planner.vector_count()),
                    labels,
                    versions: Versions {
                        node_versions: count(historical.total_node_versions)
                            .saturating_add(cold_nodes),
                        edge_versions: count(historical.total_edge_versions)
                            .saturating_add(cold_edges),
                        anchors: count(historical.anchor_count),
                        deltas: count(historical.delta_count),
                        on_disk: cold_nodes.saturating_add(cold_edges),
                        flush_error: flushes.and_then(|flushes| flushes.last_error),
                    },
                    wal: Wal {
                        durability: stats.wal.durability_mode.clone(),
                        lsn: stats.wal.current_lsn,
                        appends: stats.wal.total_appends,
                        healthy: stats.wal.healthy,
                    },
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

    use autumn_harvest_agent::memory::{EditKey, MemoryStore as _};
    use autumn_plugin_aletheiadb::SemanticQuery;
    use littleguy_core::embed::HashingEmbedder;

    use super::super::graph::find_all;
    use super::super::tests::{add, embedder, replace, scope, store};
    use super::*;

    #[test]
    fn exact_search_has_a_total_node_budget() {
        assert!(small_memory(4_096));
        assert!(!small_memory(4_097));
    }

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

    /// The view of the plugin with its embedding taken out.
    fn bare(mut node: NodeView) -> NodeView {
        let vector = node.properties.remove(EMBEDDING);
        assert!(vector.is_some_and(|v| v.is_array()), "{:?}", node.label);
        node
    }

    /// A search and a read of the store answer as those of the plugin do,
    /// now and as of a past time, but no node carries its vector.
    #[tokio::test]
    async fn a_search_and_a_read_leave_only_the_vector_out() {
        let stores = store().await;
        for (n, text) in ["green tea", "black tea", "a green bicycle"]
            .iter()
            .enumerate()
        {
            let key = EditKey::new(format!("k{n}"));
            stores.apply(&scope(), add(text), &key).await.unwrap();
        }
        let then = AletheiaTime::from_unix_micros(now_ms() * 1_000 + 999).unwrap();
        tokio::time::sleep(Duration::from_millis(5)).await;
        let change = replace("green tea", "mint tea");
        let key = EditKey::new("k9");
        stores.apply(&scope(), change, &key).await.unwrap();
        let words = [String::from("green tea")];
        let vector = embedder().embed(&words).await.unwrap().remove(0);

        for (label, as_of, k) in [
            (None, None, 10),
            (Some(FACT), None, 2),
            (Some(EPISODE), None, 10),
            (None, Some(then), 10),
        ] {
            let mut query = SemanticQuery::new(vector.clone()).with_k(k);
            if let Some(label) = label {
                query = query.with_label(label);
            }
            if let Some(as_of) = as_of {
                query = query.as_of(as_of);
            }
            let whole = stores.db.inner.semantic_search(&query).await.unwrap();
            let search = Search {
                embedding: vector.clone(),
                k,
                label,
                as_of,
            };
            let found = stores.db.semantic_search(search).await.unwrap();
            assert_eq!(whole.is_empty(), label == Some(EPISODE));
            let pairs = |hits: Vec<SimilarityHit>| -> Vec<(NodeView, u32)> {
                hits.into_iter()
                    .map(|hit| (hit.node, hit.score.to_bits()))
                    .collect()
            };
            let whole: Vec<_> = pairs(whole)
                .into_iter()
                .map(|(node, score)| (bare(node), score))
                .collect();
            assert_eq!(pairs(found), whole, "{label:?} {as_of:?}");
        }

        let place = scope().as_str().to_owned();
        let plain = stores.db.find_plain(FACT, "scope", &place).await.unwrap();
        let whole = stores
            .db
            .read(move |tx| find_all(tx, FACT, "scope", &place))
            .await
            .unwrap();
        assert_eq!(plain.len(), 4, "the replaced fact keeps its node");
        assert_eq!(plain, whole.into_iter().map(bare).collect::<Vec<_>>());
    }

    /// Regression for the ticks of 2026-12-28: a Sprite paused in the middle
    /// of a read, and the limit counted the pause. The read then failed at
    /// the wake, though the store was fast.
    #[tokio::test(start_paused = true)]
    async fn a_read_that_a_pause_freezes_answers_at_the_wake() {
        let stores = Arc::new(
            AletheiaStores::open_in_memory(Arc::new(HashingEmbedder::default()), 0)
                .await
                .unwrap(),
        );
        let (wake, asleep) = std::sync::mpsc::channel::<()>();
        let (began, begins) = tokio::sync::oneshot::channel();
        let reader = Arc::clone(&stores);
        let read = tokio::spawn(async move {
            reader
                .db
                .read(move |_| {
                    let _ = began.send(());
                    let _ = asleep.recv();
                    Ok(7)
                })
                .await
        });
        begins.await.unwrap();
        // The pause: the clock runs ten minutes on, and no code runs.
        tokio::time::advance(Duration::from_mins(10)).await;
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
        wake.send(()).unwrap();
        assert_eq!(read.await.unwrap().unwrap(), 7);
        let read = &stores.db.calls().stats()[0];
        assert_eq!((read.kind.as_str(), read.errors), ("read", 0));
        assert!(stores.db.calls().last_error().is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn a_call_that_hangs_on_an_awake_machine_ends_at_its_limit() {
        let from = tokio::time::Instant::now();
        let hung = std::future::pending::<DbResult<()>>();
        let error = within(120_000, "read", hung).await.unwrap_err();
        assert_eq!(error.to_string(), "timed out after 120000ms: read");
        let took = from.elapsed();
        assert!(took >= Duration::from_secs(120), "{took:?}");
        assert!(took < Duration::from_secs(121), "{took:?}");
    }

    #[test]
    fn a_failed_call_counts_and_keeps_its_error() {
        let calls = Calls::default();
        let took = Duration::from_millis(1);
        calls.record(Kind::Search, took, &Ok::<_, AletheiaDbError>(()));
        calls.record::<()>(
            Kind::Search,
            took,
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
