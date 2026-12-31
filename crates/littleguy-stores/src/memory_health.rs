//! The health of the memory store, as the owner reads it (ADR
//! `memory-health`).
//!
//! The types here cross the owner hook, so zerg and the pages of `lg`
//! read them. They hold counts, sizes and timings, and the error text of
//! the store. They hold no memory text. A browse of the graph returns
//! [`MemoryNode`]s, and only the owner may ask for one.
//!
//! The store also keeps a sample of the counts each hour in
//! `memory_samples`, so a page can show how the memory grew. The table
//! keeps the newest [`MAX_SAMPLES`] rows.

use autumn_harvest_agent::AgentError;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

use super::SqliteStores;

/// The most samples that the store keeps: 30 days of one an hour.
pub const MAX_SAMPLES: i64 = 720;

/// The health of the AletheiaDB store of the memory.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Health {
    /// The name of the embedder that the directory records.
    pub embedder: String,
    /// The length of each vector.
    pub dimensions: u32,
    /// The nodes in the current state.
    pub nodes: u64,
    /// The edges in the current state.
    pub edges: u64,
    /// The vectors in the vector index. A node without an embedding has
    /// none, so this can be below the count of nodes.
    pub vectors: u64,
    /// The current nodes of each label that littleguy writes.
    pub labels: Vec<LabelCount>,
    /// The versions that the history of the store keeps.
    pub versions: Versions,
    /// The temporal vector index, or `None` when `[memory] history` is 0.
    pub history: Option<History>,
    /// The write-ahead log.
    pub wal: Wal,
    /// The size of the directory on disk.
    pub disk: Disk,
    /// When the store opened, in epoch milliseconds.
    pub opened_ms: i64,
    /// How long the open took, in milliseconds. It counts the restore of
    /// the indexes and the rebuild of the vector index.
    pub open_millis: u64,
    /// The calls to the store since it opened, by kind.
    pub calls: Vec<CallStats>,
    /// The last call that failed since the store opened.
    pub last_error: Option<LastError>,
    /// The hourly samples, oldest first.
    #[serde(default)]
    pub samples: Vec<Sample>,
    /// The fill of the vectors that wait, in the background.
    #[serde(default)]
    pub embedding: Fill,
    /// How the held memory writes of the last 30 days went (ADR
    /// `outside-text-is-held-apart`). zerg reads the share kept.
    #[serde(default)]
    pub held: crate::held::HeldStats,
    /// The entities of the memory (ADR `memory-is-an-entity-graph`).
    #[serde(default)]
    pub entities: u64,
    /// The facts that link entities: the `SUBJECT` edges.
    #[serde(default)]
    pub relations: u64,
}

/// The fill of the vectors that wait (ADR
/// `embeddings-fill-in-the-background`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fill {
    /// A pass runs now.
    pub running: bool,
    /// The nodes that waited when the last pass started.
    pub waiting: u64,
    /// The nodes of those that the pass embedded or found embedded.
    pub done: u64,
    /// When the last pass ended, in epoch milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_ms: Option<i64>,
    /// Why the last pass stopped, when it failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    /// The texts that the embedder refused in the last pass. Each one
    /// waits, and the next pass tries it again.
    #[serde(default)]
    pub skipped: u64,
    /// Why the embedder refused the last text that the pass skipped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skip_error: Option<String>,
}

/// The current nodes of one label.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LabelCount {
    /// The label, such as `Fact` or `Episode`.
    pub label: String,
    /// Its current nodes.
    pub nodes: u64,
}

/// The versions that the history keeps.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Versions {
    /// The versions of nodes.
    pub node_versions: u64,
    /// The versions of edges.
    pub edge_versions: u64,
    /// The versions in memory that are stored whole.
    pub anchors: u64,
    /// The versions in memory stored as a change to the one before. More deltas
    /// per anchor is better compression.
    pub deltas: u64,
    /// The versions on disk, in the sorted files of the cold tier (ADR
    /// `old-history-goes-to-disk`). `node_versions` and `edge_versions`
    /// count them too. The whole versions and the deltas do not.
    #[serde(default)]
    pub on_disk: u64,
    /// Why the last background flush of old versions failed. They stay in
    /// memory then, and the next flush tries again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flush_error: Option<String>,
}

/// The temporal vector index.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct History {
    /// The snapshots that the index holds now.
    pub snapshots: u64,
    /// The most snapshots that it keeps (`[memory] history`).
    pub max_snapshots: u64,
}

/// The write-ahead log.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Wal {
    /// `synchronous`, `async`, `group_commit` or `async_batched`.
    pub durability: String,
    /// The next log sequence number.
    pub lsn: u64,
    /// The entries appended since the store opened.
    pub appends: u64,
    /// Whether the last flush passed and the flusher still runs.
    pub healthy: bool,
}

/// The size of the store on disk.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Disk {
    /// The bytes of the whole directory.
    pub bytes: u64,
    /// The bytes of each entry at the top of the directory.
    pub parts: Vec<Part>,
    /// The backups that a move to new embeddings left beside it.
    pub backups: Vec<Part>,
}

/// One file or directory, and its bytes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Part {
    /// Its name.
    pub name: String,
    /// Its bytes, with each file under it.
    pub bytes: u64,
}

/// The calls of one kind.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallStats {
    /// `read`, `write`, `search`, `node` or `engine`.
    pub kind: String,
    /// The calls that passed and failed.
    pub calls: u64,
    /// The calls that failed.
    pub errors: u64,
    /// The bound of the median, in microseconds.
    pub p50_micros: u64,
    /// The bound of the 95th percentile, in microseconds.
    pub p95_micros: u64,
    /// The bound of the 99th percentile, in microseconds.
    pub p99_micros: u64,
    /// The bound of the slowest call, in microseconds.
    pub max_micros: u64,
}

/// A call that failed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastError {
    /// When, in epoch milliseconds.
    pub at_ms: i64,
    /// The kind of the call.
    pub kind: String,
    /// The error. AletheiaDB keeps values and paths out of it.
    pub message: String,
}

/// The counts of the store at one time.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sample {
    /// When, in epoch milliseconds.
    pub at_ms: i64,
    /// The current nodes.
    pub nodes: u64,
    /// The current edges.
    pub edges: u64,
    /// The vectors in the index.
    pub vectors: u64,
    /// The node and edge versions of the history.
    pub versions: u64,
    /// The bytes of the directory.
    pub bytes: u64,
    /// The entities of the memory.
    #[serde(default)]
    pub entities: u64,
    /// The facts that link entities.
    #[serde(default)]
    pub relations: u64,
}

impl Health {
    /// The sample of these counts at `at_ms`.
    #[must_use]
    pub const fn sample(&self, at_ms: i64) -> Sample {
        Sample {
            at_ms,
            nodes: self.nodes,
            edges: self.edges,
            vectors: self.vectors,
            versions: self
                .versions
                .node_versions
                .saturating_add(self.versions.edge_versions),
            bytes: self.disk.bytes,
            entities: self.entities,
            relations: self.relations,
        }
    }
}

/// One node of the graph, for a read-only browse. The embedding is left
/// out.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryNode {
    /// The node id.
    pub id: u64,
    /// The label.
    pub label: String,
    /// The properties, without the embedding.
    pub properties: serde_json::Map<String, serde_json::Value>,
}

/// One version of a node.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeVersion {
    /// The version, from 1.
    pub version: u64,
    /// When it started to hold, in epoch microseconds.
    pub valid_from_micros: i64,
    /// When it stopped, or `None` while it holds.
    pub valid_to_micros: Option<i64>,
    /// The properties of the version, without the embedding.
    pub properties: serde_json::Map<String, serde_json::Value>,
}

/// One edge of a node.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryEdge {
    /// The edge id.
    pub id: u64,
    /// The label, such as `replaces`.
    pub label: String,
    /// The node it leaves.
    pub source: u64,
    /// The node it reaches.
    pub target: u64,
}

/// A node with its versions and its edges.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeDetail {
    /// The node now.
    pub node: MemoryNode,
    /// Each version, oldest first.
    pub versions: Vec<NodeVersion>,
    /// The edges that leave it.
    pub outgoing: Vec<MemoryEdge>,
    /// The edges that reach it.
    pub incoming: Vec<MemoryEdge>,
}

/// Converts a count to `i64` for SQLite. A count past `i64::MAX` saturates.
fn stored(count: u64) -> i64 {
    i64::try_from(count).unwrap_or(i64::MAX)
}

/// Reads a stored count back. A negative value reads as 0.
fn loaded(count: i64) -> u64 {
    u64::try_from(count).unwrap_or(0)
}

impl SqliteStores {
    /// Records one sample, and keeps the newest [`MAX_SAMPLES`].
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot write.
    pub fn record_memory_sample(&self, sample: &Sample) -> Result<(), AgentError> {
        self.write(|tx| {
            tx.execute(
                "INSERT INTO memory_samples \
                 (at_ms, nodes, edges, vectors, versions, bytes, entities, relations) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    sample.at_ms,
                    stored(sample.nodes),
                    stored(sample.edges),
                    stored(sample.vectors),
                    stored(sample.versions),
                    stored(sample.bytes),
                    stored(sample.entities),
                    stored(sample.relations),
                ],
            )?;
            tx.execute(
                "DELETE FROM memory_samples WHERE id <= (SELECT MAX(id) FROM memory_samples) - ?1",
                params![MAX_SAMPLES],
            )?;
            Ok(())
        })
    }

    /// The time of the newest sample, in epoch milliseconds.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn last_memory_sample_ms(&self) -> Result<Option<i64>, AgentError> {
        self.read(|conn| {
            // The newest row by id, so the read takes one row and no scan.
            Ok(conn
                .query_row(
                    "SELECT at_ms FROM memory_samples ORDER BY id DESC LIMIT 1",
                    [],
                    |row| row.get::<_, i64>(0),
                )
                .optional()?)
        })
    }

    /// The newest `limit` samples, oldest first.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn memory_samples(&self, limit: u32) -> Result<Vec<Sample>, AgentError> {
        self.read(|conn| {
            let mut statement = conn.prepare(
                "SELECT at_ms, nodes, edges, vectors, versions, bytes, entities, relations \
                 FROM memory_samples ORDER BY id DESC LIMIT ?1",
            )?;
            let rows = statement.query_map(params![limit], |row| {
                Ok(Sample {
                    at_ms: row.get(0)?,
                    nodes: loaded(row.get(1)?),
                    edges: loaded(row.get(2)?),
                    vectors: loaded(row.get(3)?),
                    versions: loaded(row.get(4)?),
                    bytes: loaded(row.get(5)?),
                    entities: loaded(row.get(6)?),
                    relations: loaded(row.get(7)?),
                })
            })?;
            let mut samples = rows.collect::<rusqlite::Result<Vec<_>>>()?;
            samples.reverse();
            Ok(samples)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(at_ms: i64, nodes: u64) -> Sample {
        Sample {
            at_ms,
            nodes,
            edges: 1,
            vectors: nodes,
            versions: 2,
            bytes: 4_096,
            entities: nodes / 2,
            relations: nodes / 3,
        }
    }

    #[test]
    fn samples_come_back_oldest_first() {
        let stores = SqliteStores::open_in_memory().unwrap();
        assert_eq!(stores.last_memory_sample_ms().unwrap(), None);
        assert_eq!(stores.memory_samples(10).unwrap().len(), 0);
        stores.record_memory_sample(&sample(1_000, 3)).unwrap();
        stores.record_memory_sample(&sample(2_000, 5)).unwrap();
        assert_eq!(stores.last_memory_sample_ms().unwrap(), Some(2_000));
        let samples = stores.memory_samples(10).unwrap();
        assert_eq!(samples, vec![sample(1_000, 3), sample(2_000, 5)]);
        // A short limit keeps the newest.
        assert_eq!(stores.memory_samples(1).unwrap(), vec![sample(2_000, 5)]);
    }

    #[test]
    fn the_table_keeps_the_newest_samples_only() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let extra = 5;
        for i in 0..MAX_SAMPLES + extra {
            stores
                .record_memory_sample(&sample(i, u64::try_from(i).unwrap()))
                .unwrap();
        }
        let samples = stores.memory_samples(10_000).unwrap();
        assert_eq!(samples.len(), usize::try_from(MAX_SAMPLES).unwrap());
        assert_eq!(samples[0].at_ms, extra);
    }

    #[test]
    fn a_count_past_the_sqlite_range_saturates() {
        let stores = SqliteStores::open_in_memory().unwrap();
        stores
            .record_memory_sample(&Sample {
                bytes: u64::MAX,
                ..sample(1, 1)
            })
            .unwrap();
        assert_eq!(
            stores.memory_samples(1).unwrap()[0].bytes,
            u64::try_from(i64::MAX).unwrap()
        );
    }

    #[test]
    fn a_health_sample_sums_the_versions() {
        let health = Health {
            nodes: 7,
            edges: 2,
            vectors: 6,
            versions: Versions {
                node_versions: 10,
                edge_versions: 3,
                ..Versions::default()
            },
            disk: Disk {
                bytes: 99,
                ..Disk::default()
            },
            entities: 4,
            relations: 3,
            ..Health::default()
        };
        assert_eq!(
            health.sample(5),
            Sample {
                at_ms: 5,
                nodes: 7,
                edges: 2,
                vectors: 6,
                versions: 13,
                bytes: 99,
                entities: 4,
                relations: 3,
            }
        );
    }

    #[test]
    fn an_old_health_without_samples_decodes() {
        let mut json = serde_json::to_value(Health::default()).unwrap();
        json.as_object_mut().unwrap().remove("samples");
        let health: Health = serde_json::from_value(json).unwrap();
        assert_eq!(health.samples.len(), 0);
    }
}
