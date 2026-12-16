//! `duplicates`: the facts that say the same thing twice.
//!
//! Each candidate fact asks `find_similar_with_predicate` for its nearest
//! current facts. The predicate runs inside the vector index, so a node of
//! another scope, another kind or an ended version never takes a place.
//! Only one version of an entry is current, so two versions of one entry
//! are never a pair. The kernel `littleguy_core::explore` keeps each pair
//! once, and never a fact with itself.
//!
//! The view changes nothing. The assistant edits the memory with the
//! `memory` tool, under its rules.

use std::collections::BTreeMap;

use autumn_harvest_agent::AgentError;
use autumn_plugin_aletheiadb::aletheiadb;
use autumn_plugin_aletheiadb::aletheiadb::core::id::NodeId;
use autumn_plugin_aletheiadb::{AletheiaDbError, NodeView};
use littleguy_core::explore::{kept, pair_key, permille};

use super::super::graph::{EMBEDDING, FACT, find_all, flag, int};
use super::{AletheiaStores, Recall, RecallKind, Recalled, agent, finite, words};

/// The most candidate facts of one call.
pub const CANDIDATES: usize = 50;

/// The nearest facts that each candidate asks for.
pub const NEIGHBOURS: usize = 5;

/// The lowest threshold, in thousandths. Below it, two facts that share a
/// subject read as one.
pub const MIN_THRESHOLD: u64 = 800;

/// The highest threshold, in thousandths.
pub const MAX_THRESHOLD: u64 = 990;

/// The threshold when the call names none, in thousandths.
pub const DEFAULT_THRESHOLD: u64 = 920;

/// One `duplicates` query.
#[derive(Debug, Clone)]
pub struct Duplicates {
    /// The scope of the facts. Its query, limit, kinds and time are not
    /// read.
    pub scopes: Recall,
    /// The topic of the candidates, or `None` for the newest facts.
    pub topic: Option<String>,
    /// How close two facts must be, from 0 to 1.
    pub threshold: f32,
    /// The most pairs.
    pub limit: usize,
}

/// Two current facts that say nearly the same thing.
#[derive(Debug, Clone, PartialEq)]
pub struct Pair {
    /// The older fact of the two.
    pub older: Recalled,
    /// The newer fact of the two.
    pub newer: Recalled,
    /// The cosine similarity of the two, from -1 to 1.
    pub score: f32,
}

/// Whether `node` is a current fact of the facts scope `scope`. The
/// predicate of the search reads the raw node of the engine.
fn current_fact(node: &aletheiadb::Node, scope: &str) -> bool {
    let text = |key: &str| node.get_property(key).and_then(|value| value.as_str());
    let ended = node
        .get_property("ended_ms")
        .is_some_and(|value| !value.is_null());
    text("kind") == Some(FACT) && text("scope") == Some(scope) && !ended
}

impl AletheiaStores {
    /// The pairs of current facts of `duplicates` that reach its threshold,
    /// the closest first, and the count of pairs past the limit.
    ///
    /// # Errors
    ///
    /// Returns a `Tool` error for a topic with no words. Returns an error
    /// when the embedder fails or the store cannot read.
    pub async fn duplicates(
        &self,
        duplicates: &Duplicates,
    ) -> Result<(Vec<Pair>, usize), AgentError> {
        let scopes = &duplicates.scopes;
        let facts = [RecallKind::Fact];
        let candidates: Vec<u64> = match &duplicates.topic {
            Some(topic) => {
                let vector = self.embed_one(&words(topic, "topic")?).await?;
                self.nearest(&vector, scopes, &facts, CANDIDATES)
                    .await?
                    .into_iter()
                    .map(|(id, _)| id)
                    .collect()
            }
            None => self.newest_facts(scopes.facts.as_str()).await?,
        };
        // With no topic, a short list of candidates holds each current
        // fact of the scope. Then a fact has no more neighbours than the
        // others, and a search for more would read the whole shared index
        // to find none. A topic leaves out the facts far from it, so its
        // list says nothing of the scope.
        let neighbours = if duplicates.topic.is_none() && candidates.len() < CANDIDATES {
            NEIGHBOURS.min(candidates.len().saturating_sub(1))
        } else {
            NEIGHBOURS
        };
        if neighbours == 0 {
            return Ok((Vec::new(), 0));
        }
        let found = self
            .neighbours(candidates, scopes.facts.as_str(), neighbours)
            .await?;
        let threshold = permille(duplicates.threshold);
        let mut pairs: BTreeMap<(u64, u64), f32> = BTreeMap::new();
        for (a, b, score) in found {
            if kept(a, b, permille(score), threshold) {
                let best = pairs.entry(pair_key(a, b)).or_insert(score);
                *best = best.max(score);
            }
        }
        let ids: Vec<(u64, f32)> = pairs
            .keys()
            .flat_map(|(a, b)| [(*a, 0.0), (*b, 0.0)])
            .collect();
        let nodes: BTreeMap<u64, Recalled> = self
            .current(&ids, scopes, &facts)
            .await?
            .into_iter()
            .map(|(id, _, hit)| (id, hit))
            .collect();
        let mut shown: Vec<Pair> = pairs
            .into_iter()
            .filter_map(|((a, b), score)| {
                let (a, b) = (nodes.get(&a)?, nodes.get(&b)?);
                let (older, newer) = if a.at_ms <= b.at_ms { (a, b) } else { (b, a) };
                Some(Pair {
                    older: Recalled {
                        score,
                        ..older.clone()
                    },
                    newer: Recalled {
                        score,
                        ..newer.clone()
                    },
                    score,
                })
            })
            .collect();
        shown.sort_by(|a, b| {
            b.score
                .total_cmp(&a.score)
                .then_with(|| b.newer.at_ms.cmp(&a.newer.at_ms))
        });
        let more = shown.len().saturating_sub(duplicates.limit);
        shown.truncate(duplicates.limit);
        Ok((shown, more))
    }

    /// Each candidate with its `neighbours` nearest current facts of
    /// `scope`, and the score of each.
    async fn neighbours(
        &self,
        candidates: Vec<u64>,
        scope: &str,
        neighbours: usize,
    ) -> Result<Vec<(u64, u64, f32)>, AgentError> {
        let scope = scope.to_owned();
        self.db
            .with_engine("explore_duplicates", move |engine| {
                let mut found = Vec::new();
                for candidate in candidates {
                    let id = NodeId::new(candidate).map_err(aletheiadb::Error::from)?;
                    let vector = engine.with_node(id, |node| {
                        node.get_property(EMBEDDING)
                            .and_then(|value| value.as_vector())
                            .map(<[f32]>::to_vec)
                    });
                    // A fact that went since the search, or waits for its
                    // vector, has no neighbours yet.
                    let Ok(Some(vector)) = vector else { continue };
                    if !finite(&vector) {
                        continue;
                    }
                    let near = engine.find_similar_with_predicate(
                        EMBEDDING,
                        &vector,
                        neighbours,
                        |other| {
                            *other != id
                                && engine
                                    .with_node(*other, |node| current_fact(node, &scope))
                                    .unwrap_or(false)
                        },
                    )?;
                    for (other, score) in near {
                        found.push((candidate, other.as_u64(), score));
                    }
                }
                Ok::<_, aletheiadb::Error>(found)
            })
            .await
            .map_err(|e| agent(&e))
    }

    /// The ids of the newest current facts of `scope`, at most
    /// [`CANDIDATES`].
    async fn newest_facts(&self, scope: &str) -> Result<Vec<u64>, AgentError> {
        let scope = scope.to_owned();
        self.db
            .read(move |tx| {
                let mut facts: Vec<NodeView> = find_all(tx, FACT, "scope", &scope)?
                    .into_iter()
                    .filter(|node| {
                        node.properties
                            .get("ended_ms")
                            .is_none_or(serde_json::Value::is_null)
                    })
                    .collect();
                // The newest dated facts first, then the facts of the move
                // from `memory.db`, which have no add time.
                facts.sort_by_key(|node| {
                    (
                        flag(node, "undated"),
                        std::cmp::Reverse(int(node, "added_ms")),
                    )
                });
                Ok::<_, AletheiaDbError>(
                    facts
                        .into_iter()
                        .take(CANDIDATES)
                        .map(|node| node.id)
                        .collect(),
                )
            })
            .await
            .map_err(|e| agent(&e))
    }
}
