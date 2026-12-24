//! `typical`: the core and the outliers of a topic, through Archetype.
//!
//! The pool is the current nodes nearest to the topic, as `recall` finds
//! them. Archetype scores the purity of each: its closeness to the
//! centroid of the pool, from 0 to 1. The purest nodes are the core of the
//! topic. The outliers are the least pure of the nodes that stand apart:
//! the kernel `littleguy_core::explore::far` compares the distance of a node
//! from the centroid with the median of the pool. So an even pool has no
//! outliers (issue #471). The kernel `split` cuts the two sides, so no node
//! is in both.
//!
//! Archetype sorts by purity with `partial_cmp(..).unwrap()`, so a `NaN`
//! would panic in the engine. Only nodes with a finite vector reach it.

use autumn_harvest_agent::AgentError;
use autumn_plugin_aletheiadb::aletheiadb;
use autumn_plugin_aletheiadb::aletheiadb::core::id::NodeId;
use autumn_plugin_aletheiadb::aletheiadb::experimental::archetype::Archetype;
use littleguy_core::explore::{FULL, MIN_SHAPE, far, permille, split};

use super::super::graph::EMBEDDING;
use super::{AletheiaStores, Recall, RecallKind, Recalled, agent, finite, words};

/// The smallest pool. A smaller one has no shape.
pub const MIN_POOL: u64 = MIN_SHAPE as u64;

/// The largest pool.
pub const MAX_POOL: u64 = 50;

/// The pool when the call names none.
pub const DEFAULT_POOL: u64 = 20;

/// The most rows of each side.
pub const MAX_SIDE: u64 = 10;

/// The rows of each side when the call names none.
pub const DEFAULT_SIDE: u64 = 3;

/// One `typical` query.
#[derive(Debug, Clone)]
pub struct Typical {
    /// The scopes of each kind. Its query, limit, kinds and time are not
    /// read.
    pub scopes: Recall,
    /// The topic of the pool.
    pub topic: String,
    /// The most nodes of the pool.
    pub pool: usize,
    /// The most rows of each side.
    pub limit: usize,
}

/// The shape of a topic.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Shape {
    /// The purest nodes, the purest first. Each score is its purity.
    pub core: Vec<Recalled>,
    /// The least pure of the nodes that stand apart from the pool, the
    /// least pure first. Each score is its purity. No node of the core is
    /// here. Empty when no node stands apart.
    pub outliers: Vec<Recalled>,
    /// The nodes that Archetype scored.
    pub pool: usize,
}

impl AletheiaStores {
    /// The core and the outliers of the topic of `typical`.
    ///
    /// # Errors
    ///
    /// Returns a `Tool` error for an empty topic. Returns an error when the
    /// embedder fails, the store cannot read, or the pool holds vectors of
    /// two sizes, as during a move to new embeddings.
    pub async fn typical(&self, typical: &Typical) -> Result<Shape, AgentError> {
        let topic = words(&typical.topic, "topic")?;
        let vector = self.embed_one(&topic).await?;
        let pool = self
            .nearest(&vector, &typical.scopes, &RecallKind::ALL, typical.pool)
            .await?;
        let ids: Vec<u64> = pool.iter().map(|(id, _)| *id).collect();
        self.shape(ids, typical).await
    }

    /// The shape of the nodes `ids`, scored by Archetype. Only the nodes
    /// that are current after the scoring are rows.
    pub(super) async fn shape(
        &self,
        ids: Vec<u64>,
        typical: &Typical,
    ) -> Result<Shape, AgentError> {
        let scored = self
            .db
            .with_engine("explore_typical", move |engine| {
                let mut ready = Vec::with_capacity(ids.len());
                for id in ids {
                    let node = NodeId::new(id).map_err(aletheiadb::Error::from)?;
                    let vector = engine.with_node(node, |node| {
                        node.get_property(EMBEDDING)
                            .and_then(|value| value.as_vector())
                            .is_some_and(finite)
                    });
                    if matches!(vector, Ok(true)) {
                        ready.push(node);
                    }
                }
                if ready.is_empty() {
                    return Ok(Vec::new());
                }
                let shape = match Archetype::new(engine).analyze(&ready, EMBEDDING) {
                    Ok(shape) => shape,
                    Err(error) => {
                        // Archetype reads the nodes again. A clear that
                        // retracted each one since the check above leaves
                        // no pool, which is no error.
                        let left = ready.iter().any(|node| {
                            engine
                                .with_node(*node, |node| node.get_property(EMBEDDING).is_some())
                                .unwrap_or(false)
                        });
                        if left {
                            return Err(error);
                        }
                        return Ok(Vec::new());
                    }
                };
                Ok::<_, aletheiadb::Error>(
                    shape
                        .nodes
                        .into_iter()
                        .map(|node| (node.node_id.as_u64(), node.purity_score))
                        .collect::<Vec<_>>(),
                )
            })
            .await
            .map_err(|e| agent(&e))?;
        // An edit can end a fact, or a clear can retract a node, after the
        // pool passed `keep`. The old node keeps its vector, so Archetype
        // still scores it. Each scored node passes `keep` again here, and
        // the order of the purity stays.
        let ranked: Vec<Recalled> = self
            .current(&scored, &typical.scopes, &RecallKind::ALL)
            .await?
            .into_iter()
            .map(|(_, _, hit)| hit)
            .collect();
        let (core, outliers) = split(ranked.len(), apart(&ranked), typical.limit);
        Ok(Shape {
            core: ranked[..core].to_vec(),
            outliers: ranked[outliers..].iter().rev().cloned().collect(),
            pool: ranked.len(),
        })
    }
}

/// How many rows of `ranked`, the purest first, stand apart from the rest.
/// They are the last ones.
fn apart(ranked: &[Recalled]) -> usize {
    let distance = |hit: &Recalled| FULL - permille(hit.score);
    let Some(median) = ranked.get(ranked.len() / 2).map(distance) else {
        return 0;
    };
    ranked
        .iter()
        .rev()
        .take_while(|hit| far(distance(hit), median))
        .count()
}
