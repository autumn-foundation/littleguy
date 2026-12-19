//! `themes`: the main themes of the memory, through Cartographer on a copy.
//!
//! The pool is the current nodes of the caller with a vector: the newest
//! of them, or the ones nearest to a topic. Cartographer groups the pool by
//! k-means into themes. Each theme lists its members closest to its centre
//! first, so the model reads a theme through the memories that stand for
//! it best.
//!
//! Cartographer reads every node of its database with no filter. So it
//! runs on a copy of the pool, never on the store. The copy holds only
//! finite vectors of the size of the store, because k-means sizes its sums
//! by the first vector and indexes past them on a longer one.

use std::collections::{BTreeMap, HashMap};

use autumn_harvest_agent::AgentError;
use autumn_plugin_aletheiadb::aletheiadb::core::vector::ops::cosine_similarity;
use autumn_plugin_aletheiadb::aletheiadb::semantic_search::cartographer::Cartographer;
use autumn_plugin_aletheiadb::aletheiadb::{NodeId, PropertyMapBuilder, PropertyValue};

use super::super::graph::EMBEDDING;
use super::super::projection::Row;
use super::super::recall::scope_of;
use super::{AletheiaStores, Recall, RecallKind, Recalled, agent, finite, words};

/// The fewest themes that a call may ask for.
pub const MIN_COUNT: u64 = 2;

/// The most themes that a call may ask for.
pub const MAX_COUNT: u64 = 8;

/// The themes when the call names no count.
pub const DEFAULT_COUNT: u64 = 4;

/// The smallest pool.
pub const MIN_POOL: u64 = 10;

/// The largest pool. k-means reads the pool up to 100 times for each
/// theme, so the pool bounds the cost of a call.
pub const MAX_POOL: u64 = 2_000;

/// The pool when the call names none.
pub const DEFAULT_POOL: u64 = 300;

/// The most members that a theme lists.
pub const MAX_MEMBERS: u64 = 10;

/// The members of a theme when the call names no limit.
pub const DEFAULT_MEMBERS: u64 = 3;

/// How to ask `themes` for less.
const HINT: &str = "ask with a topic or a smaller pool";

/// One `themes` query.
#[derive(Debug, Clone)]
pub struct Themes {
    /// The scopes of each kind. Its query, limit, kinds and time are not
    /// read.
    pub scopes: Recall,
    /// The topic of the pool, or `None` for the newest nodes.
    pub topic: Option<String>,
    /// The most themes.
    pub count: usize,
    /// The most nodes of the pool.
    pub pool: usize,
    /// The most members that each theme lists.
    pub limit: usize,
}

/// One theme of the memory.
#[derive(Debug, Clone, PartialEq)]
pub struct Theme {
    /// The members closest to the centre of the theme first. Each score is
    /// the closeness of the member to the centre, from -1 to 1.
    pub members: Vec<Recalled>,
    /// The current members of the theme in the pool.
    pub size: usize,
    /// The members past the limit.
    pub more: usize,
}

/// The themes of the memory.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Map {
    /// The themes, the largest first.
    pub themes: Vec<Theme>,
    /// The nodes that the copy held.
    pub pool: usize,
    /// With no topic, the current nodes of the scopes with a vector, of
    /// which the pool is the newest. `None` with a topic: the pool is the
    /// nodes nearest to it.
    pub total: Option<usize>,
}

impl AletheiaStores {
    /// The main themes of the memory of `themes`.
    ///
    /// # Errors
    ///
    /// Returns a `Tool` error for a topic with no words. Returns an error
    /// when the embedder fails, the store cannot read, or the copy fails.
    pub async fn themes(&self, themes: &Themes) -> Result<Map, AgentError> {
        let size = usize::try_from(self.embedder.dimensions()).unwrap_or(usize::MAX);
        let (rows, total) = if let Some(topic) = &themes.topic {
            let vector = self.embed_one(&words(topic, "topic")?).await?;
            let ids: Vec<u64> = self
                .nearest(&vector, &themes.scopes, &RecallKind::ALL, themes.pool)
                .await?
                .into_iter()
                .map(|(id, _)| id)
                .collect();
            (self.vectors(ids, size).await?, None)
        } else {
            let (rows, total) = self
                .newest_vectors(&themes.scopes, themes.pool, size)
                .await?;
            (rows, Some(total))
        };
        if rows.is_empty() {
            return Ok(Map {
                total,
                ..Map::default()
            });
        }
        let pool = rows.len();
        let count = themes.count;
        let cap = usize::try_from(MAX_POOL).unwrap_or(usize::MAX);
        let scored = self
            .with_copy(rows, Vec::new(), cap, HINT, move |copy| {
                let found = Cartographer::new(copy.db()).analyze(EMBEDDING, count)?;
                let mut scored = Vec::with_capacity(found.assignments.len());
                for (id, theme) in found.assignments {
                    let (Some(real), Some(centre)) = (copy.real(id), found.centroids.get(theme))
                    else {
                        continue;
                    };
                    let vector = copy.db().with_node(id, |node| {
                        node.get_property(EMBEDDING)
                            .and_then(PropertyValue::as_vector)
                            .map(<[f32]>::to_vec)
                    })?;
                    let score = vector
                        .and_then(|vector| cosine_similarity(&vector, centre).ok())
                        .filter(|score| score.is_finite())
                        .unwrap_or(0.0);
                    scored.push((real, score, theme));
                }
                Ok(scored)
            })
            .await?;
        let theme_of: HashMap<u64, usize> =
            scored.iter().map(|(id, _, theme)| (*id, *theme)).collect();
        let found: Vec<(u64, f32)> = scored.iter().map(|(id, score, _)| (*id, *score)).collect();
        // A node that ended while the copy ran is no member.
        let kept = self
            .current(&found, &themes.scopes, &RecallKind::ALL)
            .await?;
        let mut groups: BTreeMap<usize, Vec<Recalled>> = BTreeMap::new();
        for (id, _, hit) in kept {
            if let Some(theme) = theme_of.get(&id) {
                groups.entry(*theme).or_default().push(hit);
            }
        }
        let mut list: Vec<Theme> = groups
            .into_values()
            .map(|mut members| {
                members.sort_by(|a, b| {
                    b.score
                        .total_cmp(&a.score)
                        .then_with(|| b.at_ms.cmp(&a.at_ms))
                });
                let size = members.len();
                let more = size.saturating_sub(themes.limit);
                members.truncate(themes.limit);
                Theme {
                    members,
                    size,
                    more,
                }
            })
            .collect();
        list.sort_by(|a, b| {
            b.size.cmp(&a.size).then_with(|| {
                let best = |theme: &Theme| theme.members.first().map_or(0.0, |hit| hit.score);
                best(b).total_cmp(&best(a))
            })
        });
        Ok(Map {
            themes: list,
            pool,
            total,
        })
    }

    /// A row of the copy for each node of `ids` with a finite vector of
    /// `size` numbers. A node that went, or waits for its vector, has none.
    async fn vectors(&self, ids: Vec<u64>, size: usize) -> Result<Vec<Row>, AgentError> {
        self.db
            .with_engine("explore_themes", move |engine| {
                let mut rows = Vec::with_capacity(ids.len());
                for id in ids {
                    let Ok(node) = NodeId::new(id) else { continue };
                    let read = engine
                        .with_node(node, |node| (node.label.to_string(), vector_of(node, size)));
                    if let Ok((label, Some(vector))) = read {
                        rows.push(row(id, label, vector));
                    }
                }
                Ok::<_, autumn_plugin_aletheiadb::aletheiadb::Error>(rows)
            })
            .await
            .map_err(|e| agent(&e))
    }

    /// The rows of the `pool` newest current nodes of the scopes with a
    /// finite vector of `size` numbers, and the count of all such nodes.
    async fn newest_vectors(
        &self,
        scopes: &Recall,
        pool: usize,
        size: usize,
    ) -> Result<(Vec<Row>, usize), AgentError> {
        let wanted: Vec<(&'static str, String)> = RecallKind::ALL
            .iter()
            .map(|kind| (kind.label(), scope_of(*kind, scopes).as_str().to_owned()))
            .collect();
        self.db
            .with_engine("explore_themes", move |engine| {
                let mut found = Vec::new();
                for (label, scope) in &wanted {
                    let at_key = if *label == super::super::graph::EPISODE {
                        "at_ms"
                    } else {
                        "added_ms"
                    };
                    let value = PropertyValue::from(scope.as_str());
                    for node in engine.find_nodes_by_property(label, "scope", &value) {
                        let read = engine.with_node(node, |node| {
                            let ended = node
                                .get_property("ended_ms")
                                .is_some_and(|value| !matches!(value, PropertyValue::Null));
                            let at = node
                                .get_property(at_key)
                                .and_then(PropertyValue::as_int)
                                .unwrap_or(0);
                            (!ended)
                                .then(|| vector_of(node, size))
                                .flatten()
                                .map(|v| (at, v))
                        });
                        if let Ok(Some((at, vector))) = read {
                            found.push((at, node.as_u64(), (*label).to_owned(), vector));
                        }
                    }
                }
                let total = found.len();
                // The newest first, and the larger id first at one time.
                found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
                let rows = found
                    .into_iter()
                    .take(pool)
                    .map(|(_, id, label, vector)| row(id, label, vector))
                    .collect();
                Ok::<_, autumn_plugin_aletheiadb::aletheiadb::Error>((rows, total))
            })
            .await
            .map_err(|e| agent(&e))
    }
}

/// The vector of `node`, when it is finite and holds `size` numbers. It
/// shares its numbers with the store.
fn vector_of(
    node: &autumn_plugin_aletheiadb::aletheiadb::core::graph::Node,
    size: usize,
) -> Option<PropertyValue> {
    let value = node.get_property(EMBEDDING)?;
    let vector = value.as_vector()?;
    (vector.len() == size && finite(vector)).then(|| value.clone())
}

/// The row of the copy for the node `id`: its label and its vector only.
fn row(id: u64, label: String, vector: PropertyValue) -> Row {
    Row {
        id,
        label,
        properties: PropertyMapBuilder::new().insert(EMBEDDING, vector).build(),
    }
}

#[cfg(test)]
mod tests;
