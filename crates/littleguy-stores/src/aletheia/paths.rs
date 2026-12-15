//! The paths of `connect` in the entity graph (ADR
//! `memory-is-an-entity-graph`).
//!
//! Each topic resolves to entities. A breadth-first search finds the
//! shortest chain of clean, current facts between two of them. Each pair
//! of topics gets an outcome: a path, no path, or no entity.

use std::collections::{HashMap, VecDeque};

use autumn_harvest_agent::AgentError;
use autumn_plugin_aletheiadb::{AletheiaDbError, EdgeView, ReadTx};
use littleguy_core::entity::triple;
use serde_json::Value;

use super::connect::{Found, Link, Step};
use super::entities::{lookup, outside_of};
use super::graph::{FACT, OBJECT, Reads, SAME_AS, SUBJECT, flag, text};
use super::{AletheiaStores, agent};

/// The most facts in one path of `connect`.
pub const MAX_PATH: usize = 4;

/// The most entities that one search for a path visits.
pub const MAX_VISITS: usize = 2_000;

/// An entity of more facts than this is never the middle of a path.
pub const MAX_HUB: usize = 64;

/// The entities that `topic` names: the entity of its key and its group,
/// else the clean entities of its seed fact.
fn resolve(
    tx: &ReadTx<'_>,
    scope: &str,
    topic: &str,
    seed: Option<u64>,
) -> Result<Vec<u64>, AletheiaDbError> {
    if let Some((_, members)) = lookup(tx, scope, topic)? {
        return Ok(members);
    }
    let Some(seed) = seed else {
        return Ok(Vec::new());
    };
    if tx.node(seed)?.label != FACT {
        return Ok(Vec::new());
    }
    let mut links = tx.out(seed, SUBJECT)?;
    links.extend(tx.out(seed, OBJECT)?);
    let mut ends: Vec<u64> = links
        .iter()
        .filter(|e| !outside_of(e))
        .map(|e| e.target)
        .collect();
    ends.sort_unstable();
    ends.dedup();
    Ok(ends)
}

/// The steps from a start of the search to `end`, first step first.
fn walk(prev: &HashMap<u64, Option<(u64, Step)>>, end: u64) -> Vec<Step> {
    let mut steps = Vec::new();
    let mut at = end;
    while let Some(Some((from, step))) = prev.get(&at) {
        steps.push(step.clone());
        at = *from;
    }
    steps.reverse();
    steps
}

/// The name of the entity `id`.
fn name_of(tx: &ReadTx<'_>, id: u64) -> Result<String, AletheiaDbError> {
    Ok(text(&tx.node(id)?, "name").unwrap_or_default())
}

/// The shortest chain of clean, current facts from an entity of `starts`
/// to an entity of `goals`, or `None`. A chain holds at most [`MAX_PATH`]
/// facts, and the search visits at most [`MAX_VISITS`] entities. An
/// outside entity and a hub of more than [`MAX_HUB`] facts are never the
/// middle of a chain. Ties go to the lowest node ids.
fn search(
    tx: &ReadTx<'_>,
    starts: &[u64],
    goals: &[u64],
) -> Result<Option<Vec<Step>>, AletheiaDbError> {
    let mut prev: HashMap<u64, Option<(u64, Step)>> = HashMap::new();
    let mut queue = VecDeque::new();
    for start in starts {
        prev.insert(*start, None);
        queue.push_back((*start, 0));
    }
    let mut visits = 0;
    while let Some((at, depth)) = queue.pop_front() {
        if goals.contains(&at) {
            return Ok(Some(walk(&prev, at)));
        }
        visits += 1;
        if visits > MAX_VISITS || depth == MAX_PATH {
            continue;
        }
        let node = tx.node(at)?;
        if depth > 0 && flag(&node, "outside") {
            continue;
        }
        let name = text(&node, "name").unwrap_or_default();
        let mut naming: Vec<(EdgeView, bool)> = tx
            .inward(at, SUBJECT)?
            .into_iter()
            .map(|e| (e, true))
            .chain(tx.inward(at, OBJECT)?.into_iter().map(|e| (e, false)))
            .filter(|(e, _)| !outside_of(e))
            .collect();
        if depth > 0 && naming.len() > MAX_HUB {
            continue;
        }
        naming.sort_by_key(|(e, _)| e.source);
        for (edge, subject) in naming {
            let fact = tx.node(edge.source)?;
            if !fact.properties.get("ended_ms").is_none_or(Value::is_null) {
                continue;
            }
            let Some(triple) = text(&fact, "text").and_then(|t| triple(&t)) else {
                continue;
            };
            let mut others = if subject {
                tx.out(edge.source, OBJECT)?
            } else {
                tx.out(edge.source, SUBJECT)?
            };
            others.sort_by_key(|e| e.target);
            for other in others {
                if outside_of(&other) || prev.contains_key(&other.target) {
                    continue;
                }
                let step = Step {
                    from: name.clone(),
                    relation: triple.relation.clone(),
                    to: name_of(tx, other.target)?,
                    forward: subject,
                };
                prev.insert(other.target, Some((at, step)));
                queue.push_back((other.target, depth + 1));
            }
        }
        let mut same: Vec<u64> = tx
            .out(at, SAME_AS)?
            .iter()
            .map(|e| e.target)
            .chain(tx.inward(at, SAME_AS)?.iter().map(|e| e.source))
            .collect();
        same.sort_unstable();
        for other in same {
            if prev.contains_key(&other) {
                continue;
            }
            let step = Step {
                from: name.clone(),
                relation: String::from("same as"),
                to: name_of(tx, other)?,
                forward: true,
            };
            prev.insert(other, Some((at, step)));
            queue.push_back((other, depth));
        }
    }
    Ok(None)
}

impl AletheiaStores {
    /// The path between each pair of `topics` in the memory scope `scope`.
    /// `seeds` holds the seed node of each topic.
    pub(super) async fn paths(
        &self,
        topics: &[String],
        scope: &str,
        seeds: &[Option<u64>],
    ) -> Result<Vec<Link>, AgentError> {
        let (topics, scope, seeds) = (topics.to_vec(), scope.to_owned(), seeds.to_vec());
        self.db
            .read(move |tx| {
                let mut ends = Vec::with_capacity(topics.len());
                for (topic, seed) in topics.iter().zip(&seeds) {
                    ends.push(resolve(tx, &scope, topic, *seed)?);
                }
                let mut links = Vec::new();
                for i in 0..topics.len() {
                    for j in i + 1..topics.len() {
                        let found = if ends[i].is_empty() || ends[j].is_empty() {
                            Found::NoEntity
                        } else {
                            search(tx, &ends[i], &ends[j])?.map_or(Found::NoPath, Found::Path)
                        };
                        links.push(Link {
                            from: topics[i].clone(),
                            to: topics[j].clone(),
                            found,
                        });
                    }
                }
                Ok(links)
            })
            .await
            .map_err(|e| agent(&e))
    }
}
