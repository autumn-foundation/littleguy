//! The edges of the store (ADR `memory-writes-its-edges`).
//!
//! The store writes an edge only for a link that it knows as it writes:
//!
//! - `REPLACES`: from a new version of a fact, a note, an idea, a goal, a
//!   skill or a script to the version that it replaces.
//! - `FROM`: from a fact to the episode of the run that wrote it. The edit
//!   key of a tool call names the run ([`littleguy_core::run_key`]). The
//!   fact comes first, because the engine appends the episode at the end
//!   of the op. So the later of the two nodes writes the edge.
//! - `NEXT`: from an episode to the next episode of its scope. The current
//!   episodes of a scope make one chain, in the order of their node ids.
//!
//! Each write of a node writes its edges in the same transaction.
//! AletheiaDB keeps the edges of a retracted node, and refuses a new edge
//! to it. So a retract ends the edges of its nodes. A clear ends them
//! first, in writes of at most [`EDGES_PER_WRITE`], so a clear of a large
//! scope stays below the operation cap of one transaction.
//!
//! A clear that ends edges first marks the `Meta` node as not linked, and
//! its own transaction puts back the layout that it found. So a clear that
//! fails after its edges end leaves the mark, and the next open writes the
//! edges again. Each change of the `Meta` node writes a new node, as for
//! the other nodes that change often.
//!
//! [`AletheiaStores::link_existing`] writes the edges that an older
//! directory records in its nodes. It reads the nodes in pages, so a large
//! directory does not fill the memory. The `Meta` node records that it ran.

use std::collections::{BTreeMap, BTreeSet};

use autumn_harvest_agent::AgentError;
use autumn_plugin_aletheiadb::{AletheiaDbError, AletheiaTime, NodeView, ReadTx, WriteTx};
use serde_json::{Map, Value};

use super::graph::{
    EDGES, EPISODE, FACT, FROM, GOAL, IDEA, META, NEXT, NOTE, REPLACES, Reads, SCRIPT, SKILL, TOOL,
    find_one, int, text,
};
use super::{AletheiaStores, agent, now, now_ms, put_version};

/// The property of the `Meta` node that records the time of the last edge
/// retract.
const EDGES_ENDED: &str = "edges_ended_ms";

/// The edge layout that this build writes. A directory that records an
/// older layout gets [`AletheiaStores::link_existing`] at its open.
pub const EDGES_VERSION: i64 = 1;

/// The labels whose new version records the old one in `replaces`.
pub const VERSIONED: [&str; 7] = [FACT, NOTE, IDEA, GOAL, SKILL, SCRIPT, TOOL];

/// The most edges or nodes that one write of the backfill or of a clear
/// holds. It stays below the entries of one commit
/// ([`LOG_ENTRIES`](super::LOG_ENTRIES)).
pub const EDGES_PER_WRITE: usize = 10_000;

/// The most nodes that one read of the backfill holds.
const NODES_PER_READ: usize = 512;

/// Writes the edge `label` from `source` to `target`.
pub fn link(
    tx: &mut WriteTx<'_>,
    source: u64,
    target: u64,
    label: &str,
) -> Result<(), AletheiaDbError> {
    tx.create_edge(source, target, label, &Map::new()).map(drop)
}

/// Ends the edges of the nodes `ids`, then the nodes, at `at`. An edge
/// between two of the nodes ends once: a second retract of it fails.
pub fn retract(tx: &mut WriteTx<'_>, ids: &[u64], at: AletheiaTime) -> Result<(), AletheiaDbError> {
    let mut edges = BTreeSet::new();
    for id in ids {
        edges.extend(tx.outgoing(*id, None)?.into_iter().map(|edge| edge.id));
        edges.extend(tx.incoming(*id, None)?.into_iter().map(|edge| edge.id));
    }
    let ended = !edges.is_empty();
    for edge in edges {
        tx.retract_edge(edge, at)?;
    }
    for id in ids {
        tx.retract_node(*id, at)?;
    }
    if ended {
        touch_meta(tx)?;
    }
    Ok(())
}

/// Writes a new version of the `Meta` node after an edge retract.
///
/// AletheiaDB 0.4 replays a log with an edge retract and gives the next
/// edge version an id that a retract holds already. Then its counters of
/// the edge versions disagree. A node version after the retract moves the
/// next id past it.
pub(super) fn touch_meta(tx: &mut WriteTx<'_>) -> Result<(), AletheiaDbError> {
    if let Some(meta) = find_one(tx, META, "kind", META)? {
        put_meta(tx, &meta, vec![(EDGES_ENDED, Value::from(now_ms()))])?;
    }
    Ok(())
}

/// Writes `changes` to the `Meta` node `meta` in a new node, and ends
/// `meta`. A clear changes the node, and one node holds a limited number
/// of versions. A new node per change keeps each node at two versions.
fn put_meta(
    tx: &mut WriteTx<'_>,
    meta: &NodeView,
    changes: Vec<(&str, Value)>,
) -> Result<(), AletheiaDbError> {
    put_version(tx, META, "", Some(meta), changes, now()?).map(drop)
}

/// The current episodes of the run `run`.
pub fn episodes_of(tx: &impl Reads, run: &str) -> Result<Vec<u64>, AletheiaDbError> {
    tx.find(EPISODE, "episode_id", &Value::from(run))
}

/// Links each current fact of the run `run` to its new episode `episode`.
pub fn link_run(tx: &mut WriteTx<'_>, episode: u64, run: &str) -> Result<(), AletheiaDbError> {
    for fact in tx.find(FACT, "run", &Value::from(run))? {
        link(tx, fact, episode, FROM)?;
    }
    Ok(())
}

/// The newest current episode of `scope`, or `None`. It reads every
/// episode id, so the log keeps the answer in `last`.
pub fn last_episode(tx: &impl Reads, scope: &str) -> Result<Option<u64>, AletheiaDbError> {
    Ok(tx
        .find(EPISODE, "scope", &Value::from(scope))?
        .into_iter()
        .max())
}

/// One read of the backfill: it reads the nodes of one page and adds what
/// it finds.
pub(super) type PageRead<T> = fn(&ReadTx<'_>, &[u64], &mut Vec<T>) -> Result<(), AletheiaDbError>;

/// Runs `read` on each page of `ids`, one read transaction per page.
pub(super) async fn paged<T: Send + 'static>(
    store: &AletheiaStores,
    ids: &[u64],
    read: PageRead<T>,
) -> Result<Vec<T>, AgentError> {
    let mut out = Vec::new();
    for page in ids.chunks(NODES_PER_READ) {
        let page = page.to_vec();
        let mut found = store
            .db
            .read(move |tx| {
                let mut found = Vec::new();
                read(tx, &page, &mut found)?;
                Ok(found)
            })
            .await
            .map_err(|e| agent(&e))?;
        out.append(&mut found);
    }
    Ok(out)
}

/// Each `FROM` from a fact of `ids` to an episode of its run that the store
/// does not hold. A fact from before the edges has no `run`.
fn missing_from(
    tx: &ReadTx<'_>,
    ids: &[u64],
    out: &mut Vec<(u64, u64, &'static str)>,
) -> Result<(), AletheiaDbError> {
    for id in ids {
        let Some(run) = text(&tx.node(*id)?, "run") else {
            continue;
        };
        let held: BTreeSet<u64> = tx.out(*id, FROM)?.iter().map(|e| e.target).collect();
        for episode in episodes_of(tx, &run)? {
            if !held.contains(&episode) {
                out.push((*id, episode, FROM));
            }
        }
    }
    Ok(())
}

/// Records the edge layout of this build in the `Meta` node.
fn mark_linked(tx: &mut WriteTx<'_>) -> Result<(), AletheiaDbError> {
    set_layout(tx, EDGES_VERSION)
}

/// Records the edge layout `version` in the `Meta` node. It writes
/// nothing when the node records `version` already.
pub fn set_layout(tx: &mut WriteTx<'_>, version: i64) -> Result<(), AletheiaDbError> {
    if let Some(meta) = find_one(tx, META, "kind", META)?
        && int(&meta, EDGES) != version
    {
        put_meta(tx, &meta, vec![(EDGES, Value::from(version))])?;
    }
    Ok(())
}

/// Each `REPLACES` that a node of `ids` records and the store does not
/// hold. A link to a retracted node is left out.
fn missing_replaces(
    tx: &ReadTx<'_>,
    ids: &[u64],
    out: &mut Vec<(u64, u64, &'static str)>,
) -> Result<(), AletheiaDbError> {
    for id in ids {
        let node = tx.node(*id)?;
        let Some(old) = node.properties.get("replaces").and_then(Value::as_u64) else {
            continue;
        };
        if tx.node(old).is_ok() && tx.out(*id, REPLACES)?.is_empty() {
            out.push((*id, old, REPLACES));
        }
    }
    Ok(())
}

/// The scope of each episode of `ids`.
fn scopes_of(
    tx: &ReadTx<'_>,
    ids: &[u64],
    out: &mut Vec<(String, u64)>,
) -> Result<(), AletheiaDbError> {
    for id in ids {
        out.push((text(&tx.node(*id)?, "scope").unwrap_or_default(), *id));
    }
    Ok(())
}

/// The episodes of `ids` that have no `NEXT` edge out.
fn without_next(tx: &ReadTx<'_>, ids: &[u64], out: &mut Vec<u64>) -> Result<(), AletheiaDbError> {
    for id in ids {
        if tx.out(*id, NEXT)?.is_empty() {
            out.push(*id);
        }
    }
    Ok(())
}

impl AletheiaStores {
    /// Whether the directory records an older edge layout.
    pub(super) async fn needs_links(&self) -> Result<bool, AgentError> {
        self.db
            .read(|tx| Ok(find_one(tx, META, "kind", META)?.map(|meta| int(&meta, EDGES))))
            .await
            .map(|version| version.is_some_and(|v| v < EDGES_VERSION))
            .map_err(|e| agent(&e))
    }

    /// Writes the edges that the nodes of an older directory record, and
    /// records the edge layout in the `Meta` node. A second call writes no
    /// edge. Returns how many it wrote.
    ///
    /// A fact keeps its run, so its `FROM` edge comes back. A fact from
    /// before the edges keeps no run, so it gets no `FROM` edge.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot read or write.
    pub async fn link_existing(&self) -> Result<usize, AgentError> {
        let _writer = self.writer.lock().await;
        let (versioned, facts, episodes) = self
            .db
            .read(|tx| {
                let mut versioned = Vec::new();
                for label in VERSIONED {
                    versioned.extend(tx.find(label, "kind", &Value::from(label))?);
                }
                let facts = tx.find(FACT, "kind", &Value::from(FACT))?;
                Ok((
                    versioned,
                    facts,
                    tx.find(EPISODE, "kind", &Value::from(EPISODE))?,
                ))
            })
            .await
            .map_err(|e| agent(&e))?;
        let mut links = paged(self, &versioned, missing_replaces).await?;
        links.extend(paged(self, &facts, missing_from).await?);
        let mut scopes: BTreeMap<String, Vec<u64>> = BTreeMap::new();
        for (scope, id) in paged(self, &episodes, scopes_of).await? {
            scopes.entry(scope).or_default().push(id);
        }
        let mut pairs = BTreeMap::new();
        for ids in scopes.values_mut() {
            ids.sort_unstable();
            pairs.extend(ids.windows(2).map(|pair| (pair[0], pair[1])));
        }
        let sources: Vec<u64> = pairs.keys().copied().collect();
        for source in paged(self, &sources, without_next).await? {
            if let Some(target) = pairs.get(&source) {
                links.push((source, *target, NEXT));
            }
        }
        for chunk in links.chunks(EDGES_PER_WRITE) {
            let chunk = chunk.to_vec();
            self.db
                .write(move |tx| {
                    for (source, target, label) in chunk {
                        link(tx, source, target, label)?;
                    }
                    Ok(())
                })
                .await
                .map_err(|e| agent(&e))?;
        }
        self.db.write(mark_linked).await.map_err(|e| agent(&e))?;
        Ok(links.len())
    }

    /// Ends each edge of the nodes of `label` in `scope`, in writes of at
    /// most [`EDGES_PER_WRITE`]. A clear calls it first, with the write
    /// lock held, so its own transaction stays small.
    ///
    /// It returns the layout that the `Meta` node records. The clear puts
    /// that layout back in its own transaction. When there are edges to
    /// end, it first marks the node as not linked. So when the clear fails,
    /// the next open writes the edges again.
    pub(super) async fn end_edges(
        &self,
        label: &'static str,
        scope: &str,
    ) -> Result<i64, AgentError> {
        let scope = scope.to_owned();
        let (found, edges): (i64, Vec<u64>) = self
            .db
            .read(move |tx| {
                let found = find_one(tx, META, "kind", META)?.map_or(0, |meta| int(&meta, EDGES));
                let mut edges = BTreeSet::new();
                for id in tx.find(label, "scope", &Value::from(scope))? {
                    edges.extend(tx.outgoing(id, None)?.into_iter().map(|edge| edge.id));
                    edges.extend(tx.incoming(id, None)?.into_iter().map(|edge| edge.id));
                }
                Ok((found, edges.into_iter().collect()))
            })
            .await
            .map_err(|e| agent(&e))?;
        if edges.is_empty() {
            return Ok(found);
        }
        self.db
            .write(|tx| set_layout(tx, 0))
            .await
            .map_err(|e| agent(&e))?;
        for chunk in edges.chunks(EDGES_PER_WRITE) {
            let chunk = chunk.to_vec();
            self.db
                .write(move |tx| {
                    let at = now()?;
                    for edge in chunk {
                        tx.retract_edge(edge, at)?;
                    }
                    touch_meta(tx)
                })
                .await
                .map_err(|e| agent(&e))?;
        }
        Ok(found)
    }
}
