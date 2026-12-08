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
//! Each write of a node writes its edges in the same transaction. A retract
//! of a node ends its edges first. AletheiaDB keeps the edges of a
//! retracted node, and refuses a new edge to it.
//!
//! [`AletheiaStores::link_existing`] writes the edges that an older
//! directory records in its nodes. The `Meta` node records that it ran.

use std::collections::{BTreeMap, BTreeSet};

use autumn_harvest_agent::AgentError;
use autumn_plugin_aletheiadb::{AletheiaDbError, AletheiaTime, WriteTx};
use serde_json::{Map, Value};

use super::graph::{
    EDGES, EPISODE, FACT, FROM, GOAL, IDEA, META, NEXT, NOTE, REPLACES, Reads, SCRIPT, SKILL,
    find_all, find_one, int, patch, text,
};
use super::{AletheiaStores, agent};

/// The edge layout that this build writes. A directory that records less
/// gets [`AletheiaStores::link_existing`] at its open.
pub const EDGES_VERSION: i64 = 1;

/// The labels whose new version records the old one in `replaces`.
pub const VERSIONED: [&str; 6] = [FACT, NOTE, IDEA, GOAL, SKILL, SCRIPT];

/// The most edges that one write of the backfill holds. A transaction
/// holds at most 50 000 operations.
const LINKS_PER_WRITE: usize = 10_000;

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
    for edge in edges {
        tx.retract_edge(edge, at)?;
    }
    for id in ids {
        tx.retract_node(*id, at)?;
    }
    Ok(())
}

/// Links the new fact `fact` to each current episode of the run `run`.
pub fn link_fact(tx: &mut WriteTx<'_>, fact: u64, run: &str) -> Result<(), AletheiaDbError> {
    for episode in tx.find(EPISODE, "episode_id", &Value::from(run))? {
        link(tx, fact, episode, FROM)?;
    }
    Ok(())
}

/// Links each current fact of the run `run` to its new episode `episode`.
pub fn link_run(tx: &mut WriteTx<'_>, episode: u64, run: &str) -> Result<(), AletheiaDbError> {
    for fact in tx.find(FACT, "run", &Value::from(run))? {
        link(tx, fact, episode, FROM)?;
    }
    Ok(())
}

/// The newest current episode of `scope`, or `None`.
pub fn last_episode(tx: &impl Reads, scope: &str) -> Result<Option<u64>, AletheiaDbError> {
    Ok(tx
        .find(EPISODE, "scope", &Value::from(scope))?
        .into_iter()
        .max())
}

/// The edges that the current nodes record and the store does not hold:
/// each `replaces` to a current node, and each pair of episodes of one
/// scope in id order.
fn missing(tx: &impl Reads) -> Result<Vec<(u64, u64, &'static str)>, AletheiaDbError> {
    let mut links = Vec::new();
    for label in VERSIONED {
        for node in find_all(tx, label, "kind", label)? {
            let Some(old) = node.properties.get("replaces").and_then(Value::as_u64) else {
                continue;
            };
            if tx.node(old).is_ok() && tx.out(node.id, REPLACES)?.is_empty() {
                links.push((node.id, old, REPLACES));
            }
        }
    }
    let mut scopes: BTreeMap<String, Vec<u64>> = BTreeMap::new();
    for node in find_all(tx, EPISODE, "kind", EPISODE)? {
        scopes
            .entry(text(&node, "scope").unwrap_or_default())
            .or_default()
            .push(node.id);
    }
    for ids in scopes.values_mut() {
        ids.sort_unstable();
        for pair in ids.windows(2) {
            if tx.out(pair[0], NEXT)?.is_empty() {
                links.push((pair[0], pair[1], NEXT));
            }
        }
    }
    Ok(links)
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
    /// A fact from before keeps no edit key, so it gets no `FROM` edge.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot read or write.
    pub async fn link_existing(&self) -> Result<usize, AgentError> {
        let _writer = self.writer.lock().await;
        let links = self
            .db
            .read(|tx| missing(tx))
            .await
            .map_err(|e| agent(&e))?;
        for chunk in links.chunks(LINKS_PER_WRITE) {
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
        self.db
            .write(|tx| {
                if let Some(meta) = find_one(tx, META, "kind", META)? {
                    tx.update_node(meta.id, &patch(vec![(EDGES, Value::from(EDGES_VERSION))]))?;
                }
                Ok(())
            })
            .await
            .map_err(|e| agent(&e))?;
        Ok(links.len())
    }
}
