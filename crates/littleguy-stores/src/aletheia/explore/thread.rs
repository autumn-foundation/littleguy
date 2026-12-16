//! `thread`: how far a topic reaches, through the Horizon engine.
//!
//! The topic finds its seed, the closest current node of the memory. Horizon
//! walks the edges of the seed both ways. A neighbour as close to the seed
//! as the threshold is inside the thread, and the walk goes on from it. A
//! neighbour below the threshold is the edge of the thread, where the topic
//! turns into something else.
//!
//! The walk crosses the edges that the store writes between records:
//! `REPLACES`, `FROM`, `NEXT`, `ENDS` and `CONTRADICTS`. An entity, a scope
//! node and a bookkeeping node have no embedding, so the walk stops at
//! each. So the thread follows the timeline of the conversation, and each
//! node that carries the walk is close to the seed itself.

use autumn_harvest_agent::AgentError;
use autumn_plugin_aletheiadb::aletheiadb;
use autumn_plugin_aletheiadb::aletheiadb::core::error::StorageError;
use autumn_plugin_aletheiadb::aletheiadb::core::id::NodeId;
use autumn_plugin_aletheiadb::aletheiadb::core::vector::ops::cosine_similarity;
use autumn_plugin_aletheiadb::aletheiadb::semantic_search::horizon::HorizonEngine;

use super::super::graph::EMBEDDING;
use super::{AletheiaStores, Recall, RecallKind, Recalled, agent, finite, refuse, words};

/// The fewest hops of a walk.
pub const MIN_DEPTH: u64 = 1;

/// The most hops of a walk. Horizon also refuses a walk that visits more
/// than its own cap of nodes, and the call then asks for a narrower one.
pub const MAX_DEPTH: u64 = 6;

/// The hops of a walk when the call names none.
pub const DEFAULT_DEPTH: u64 = 3;

/// The lowest threshold, in thousandths. A lower one walks most of the
/// store.
pub const MIN_THRESHOLD: u64 = 300;

/// The highest threshold, in thousandths.
pub const MAX_THRESHOLD: u64 = 950;

/// The threshold when the call names none, in thousandths.
pub const DEFAULT_THRESHOLD: u64 = 500;

/// The most seeds that one call tries. An edit can end the seed while the
/// walk runs, and the next call of `nearest` finds its new version.
const SEED_TRIES: usize = 3;

/// One `thread` query.
#[derive(Debug, Clone)]
pub struct Thread {
    /// The scopes of each kind. Its query, limit, kinds and time are not
    /// read.
    pub scopes: Recall,
    /// The topic to follow.
    pub topic: String,
    /// The most hops from the seed.
    pub depth: usize,
    /// How close to the seed a node must be to carry the walk, from 0 to 1.
    pub threshold: f32,
    /// The most rows of each list.
    pub limit: usize,
}

/// What a thread found.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Threaded {
    /// The closest current node to the topic, or `None` when the memory
    /// holds nothing current for it.
    pub seed: Option<Recalled>,
    /// The current nodes inside the thread, oldest first. The seed is not
    /// one. Each score is its closeness to the seed.
    pub inside: Vec<Recalled>,
    /// The current nodes at the edge of the thread, closest to the seed
    /// first.
    pub edge: Vec<Recalled>,
    /// The rows of `inside` past the limit.
    pub more_inside: usize,
    /// The rows of `edge` past the limit.
    pub more_edge: usize,
}

/// What one walk of Horizon gives.
enum Walk {
    /// The nodes that the walk reached: each id, its closeness to the seed,
    /// and whether it is inside the threshold.
    Reached(Vec<(u64, f32, bool)>),
    /// A clear retracted the seed before the walk.
    Gone,
    /// The walk visited more nodes than Horizon allows.
    TooFar,
}

impl AletheiaStores {
    /// The thread of the topic of `thread`: its seed, the current nodes
    /// that the walk reached inside the threshold, and the ones at its
    /// edge.
    ///
    /// # Errors
    ///
    /// Returns a `Tool` error for an empty topic, and for a walk that
    /// visits more nodes than Horizon allows. Returns an error when the
    /// embedder fails, the store cannot read, or two nodes on the walk have
    /// vectors of two sizes, as during a move to new embeddings.
    pub async fn thread(&self, thread: &Thread) -> Result<Threaded, AgentError> {
        let topic = words(&thread.topic, "topic")?;
        let vector = self.embed_one(&topic).await?;
        for _ in 0..SEED_TRIES {
            let Some((seed_id, seed)) = self
                .nearest(&vector, &thread.scopes, &RecallKind::ALL, 1)
                .await?
                .into_iter()
                .next()
            else {
                return Ok(Threaded::default());
            };
            if let Some(found) = self.walk(seed_id, seed.score, thread).await? {
                return Ok(found);
            }
        }
        // Each seed ended under the walk. The memory moves too fast for a
        // thread now, so it shows none.
        Ok(Threaded::default())
    }

    /// The thread from the node `seed_id`, whose closeness to the topic is
    /// `seed_score`. `None` when the seed is no longer current after the
    /// walk, since an edit ended it or a clear retracted it.
    pub(super) async fn walk(
        &self,
        seed_id: u64,
        seed_score: f32,
        thread: &Thread,
    ) -> Result<Option<Threaded>, AgentError> {
        let scopes = &thread.scopes;
        let (depth, threshold) = (thread.depth, thread.threshold);
        let reached = self.horizon(seed_id, depth, threshold).await?;
        let reached = match reached {
            Walk::Reached(reached) => reached,
            Walk::Gone => return Ok(None),
            Walk::TooFar => {
                return Err(refuse(format!(
                    "the thread of this topic reaches too much of the memory at depth \
                     {depth} and threshold {threshold:.2}: ask again with a smaller \
                     depth or a higher threshold"
                )));
            }
        };
        // An edit ends a fact but keeps its node and its vector, so the
        // seed passes `keep` again with the nodes that the walk reached.
        let scored: Vec<(u64, f32)> = std::iter::once((seed_id, seed_score))
            .chain(reached.iter().map(|(id, score, _)| (*id, *score)))
            .collect();
        let mut kept = self.current(&scored, scopes, &RecallKind::ALL).await?;
        let seed = match kept.first() {
            Some((id, _, _)) if *id == seed_id => kept.remove(0).2,
            _ => return Ok(None),
        };
        let mut inside = Vec::new();
        let mut edge = Vec::new();
        for (id, _, hit) in kept {
            if reached.iter().any(|(at, _, within)| *at == id && *within) {
                inside.push(hit);
            } else {
                edge.push(hit);
            }
        }
        inside.sort_by(|a, b| {
            a.at_ms
                .cmp(&b.at_ms)
                .then_with(|| b.score.total_cmp(&a.score))
        });
        edge.sort_by(|a, b| {
            b.score
                .total_cmp(&a.score)
                .then_with(|| b.at_ms.cmp(&a.at_ms))
        });
        let limit = thread.limit;
        let more_inside = inside.len().saturating_sub(limit);
        let more_edge = edge.len().saturating_sub(limit);
        inside.truncate(limit);
        edge.truncate(limit);
        Ok(Some(Threaded {
            seed: Some(seed),
            inside,
            edge,
            more_inside,
            more_edge,
        }))
    }

    /// The walk of Horizon from `seed_id`, with the closeness of each node
    /// that it reached to the seed.
    async fn horizon(
        &self,
        seed_id: u64,
        depth: usize,
        threshold: f32,
    ) -> Result<Walk, AgentError> {
        self.db
            .with_engine("explore_thread", move |engine| {
                let seed = NodeId::new(seed_id).map_err(aletheiadb::Error::from)?;
                let origin = match engine.with_node(seed, |node| {
                    node.get_property(EMBEDDING)
                        .and_then(|value| value.as_vector())
                        .map(<[f32]>::to_vec)
                }) {
                    Ok(Some(origin)) => origin,
                    // The seed waits for its vector, so the walk has no
                    // closeness to measure.
                    Ok(None) => return Ok(Walk::Reached(Vec::new())),
                    // A clear retracted the seed after `nearest` found it.
                    Err(aletheiadb::Error::Storage(StorageError::NodeNotFound(_))) => {
                        return Ok(Walk::Gone);
                    }
                    Err(error) => return Err(error),
                };
                let found = match HorizonEngine::new(engine)
                    .map_horizon(seed, EMBEDDING, threshold, depth)
                {
                    Ok(found) => found,
                    Err(aletheiadb::Error::Storage(StorageError::NodeNotFound(_))) => {
                        return Ok(Walk::Gone);
                    }
                    // Horizon fails past its cap of visited nodes. It
                    // never cuts the walk short.
                    Err(aletheiadb::Error::Storage(StorageError::CapacityExceeded { .. })) => {
                        return Ok(Walk::TooFar);
                    }
                    Err(error) => return Err(error),
                };
                let mut reached = Vec::new();
                let sides = [(found.interior, true), (found.horizon, false)];
                for (ids, inside) in sides {
                    for id in ids {
                        if id == seed {
                            continue;
                        }
                        let vector = engine.with_node(id, |node| {
                            node.get_property(EMBEDDING)
                                .and_then(|value| value.as_vector())
                                .map(<[f32]>::to_vec)
                        });
                        // A node that went since the walk, or has no
                        // finite vector, is no row.
                        let Ok(Some(vector)) = vector else { continue };
                        if !finite(&vector) {
                            continue;
                        }
                        let score = cosine_similarity(&origin, &vector)?;
                        reached.push((id.as_u64(), score, inside));
                    }
                }
                Ok::<_, aletheiadb::Error>(Walk::Reached(reached))
            })
            .await
            .map_err(|e| agent(&e))
    }
}
