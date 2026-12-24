//! The paths of `connect` in the entity graph (ADR
//! `memory-is-an-entity-graph`).
//!
//! Each topic resolves to entities. A breadth-first search finds the
//! shortest chain of clean, current facts between two of them. Each pair
//! of topics gets an outcome: a path, no path, or no entity.

use std::collections::{HashMap, VecDeque};

use autumn_harvest_agent::AgentError;
use autumn_plugin_aletheiadb::{AletheiaDbError, EdgeView, ErrorKind as DbErrorKind, ReadTx};
use littleguy_core::entity::triple;
use serde_json::Value;

use super::connect::{Found, Link, Step};
use super::entities::{lookup_read, outside_of};
use super::graph::{FACT, OBJECT, Reads, SAME_AS, SUBJECT, flag, text};
use super::{AletheiaStores, agent};

/// The most facts in one path of `connect`.
pub const MAX_PATH: usize = 4;

/// The most entities that one search for a path visits.
pub const MAX_VISITS: usize = 2_000;

/// An entity of more facts than this is never the middle of a path.
pub const MAX_HUB: usize = 64;

/// The most reads of nodes and edge lists that one search makes. A start
/// entity can be a hub, and the visit cap counts no read.
pub const MAX_READS: usize = 20_000;

/// The reads that a search has left.
struct Budget(usize);

impl Budget {
    /// Spends one read. Returns `false` when none was left.
    const fn spend(&mut self) -> bool {
        if self.0 == 0 {
            return false;
        }
        self.0 -= 1;
        true
    }
}

/// The entities that `topic` names: the entity of its key and its group,
/// else the clean entities of its seed fact.
fn resolve(
    tx: &ReadTx<'_>,
    scope: &str,
    topic: &str,
    seed: Option<u64>,
) -> Result<Vec<u64>, AletheiaDbError> {
    if let Some((_, members)) = lookup_read(tx, scope, topic)? {
        return Ok(members);
    }
    let Some(seed) = seed else {
        return Ok(Vec::new());
    };
    // A clear can retract the seed after the recall that found it.
    match tx.get_node(seed) {
        Ok(node) if node.label == FACT => {}
        Err(error) if error.kind() != DbErrorKind::NotFound => return Err(error),
        _ => return Ok(Vec::new()),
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

/// The name of the entity `id`.
fn name_of(tx: &ReadTx<'_>, id: u64) -> Result<String, AletheiaDbError> {
    Ok(text(&tx.node(id)?, "name").unwrap_or_default())
}

/// The fewest facts that reach each entity, and the step that reaches it.
type Best = HashMap<u64, (usize, Option<(u64, Step)>)>;

/// Records the step to `to` at `depth` when no shorter route reaches it.
/// A step through a fact goes to the back of the queue. A `SAME_AS` step
/// costs no fact, so it goes to the front. The queue thus stays in depth
/// order.
fn offer(
    best: &mut Best,
    queue: &mut VecDeque<(u64, usize)>,
    to: u64,
    depth: usize,
    step: (u64, Step),
    free: bool,
) {
    if best.get(&to).is_some_and(|(known, _)| *known <= depth) {
        return;
    }
    best.insert(to, (depth, Some(step)));
    if free {
        queue.push_front((to, depth));
    } else {
        queue.push_back((to, depth));
    }
}

/// The steps from a start of the search to `end`, first step first.
fn walk(best: &Best, end: u64) -> Vec<Step> {
    let mut steps = Vec::new();
    let mut at = end;
    while let Some((_, Some((from, step)))) = best.get(&at) {
        steps.push(step.clone());
        at = *from;
    }
    steps.reverse();
    steps
}

/// The edges into an entity that a search follows.
struct Around {
    /// The clean facts that name the entity, each with `true` when the
    /// entity is their subject.
    naming: Vec<(EdgeView, bool)>,
    /// The entities that a `SAME_AS` edge merges into the entity.
    same: Vec<u64>,
}

/// The edges into `at`. One read gives its facts and its merges.
fn around(tx: &ReadTx<'_>, at: u64) -> Result<Around, AletheiaDbError> {
    let mut naming = Vec::new();
    let mut same = Vec::new();
    for edge in tx.incoming(at, None)? {
        match edge.label.as_str() {
            SUBJECT if !outside_of(&edge) => naming.push((edge, true)),
            OBJECT if !outside_of(&edge) => naming.push((edge, false)),
            SAME_AS => same.push(edge.source),
            _ => {}
        }
    }
    Ok(Around { naming, same })
}

/// The shortest chain of clean, current facts from an entity of `starts`
/// to an entity of `goals`, or `None`. A chain holds at most [`MAX_PATH`]
/// facts, and a `SAME_AS` step adds no fact. The search visits at most
/// [`MAX_VISITS`] entities. An outside entity and a hub of more than
/// [`MAX_HUB`] facts are never the middle of a chain. Ties go to the
/// lowest node ids.
fn search(
    tx: &ReadTx<'_>,
    starts: &[u64],
    goals: &[u64],
) -> Result<Option<Vec<Step>>, AletheiaDbError> {
    let mut best = Best::new();
    let mut queue = VecDeque::new();
    for start in starts {
        best.insert(*start, (0, None));
        queue.push_back((*start, 0));
    }
    let mut visits = 0;
    let mut budget = Budget(MAX_READS);
    while let Some((at, depth)) = queue.pop_front() {
        // A shorter route reached this entity after the push.
        if best.get(&at).is_some_and(|(known, _)| *known < depth) {
            continue;
        }
        if goals.contains(&at) {
            return Ok(Some(walk(&best, at)));
        }
        visits += 1;
        if visits > MAX_VISITS || !budget.spend() {
            break;
        }
        let node = tx.node(at)?;
        if depth > 0 && flag(&node, "outside") {
            continue;
        }
        let name = text(&node, "name").unwrap_or_default();
        if !budget.spend() {
            break;
        }
        let Around {
            mut naming,
            mut same,
        } = around(tx, at)?;
        if depth > 0 && naming.len() > MAX_HUB {
            continue;
        }
        if depth < MAX_PATH {
            naming.sort_by_key(|(e, _)| e.source);
            for (edge, subject) in naming {
                if !budget.spend() {
                    return Ok(None);
                }
                let fact = tx.node(edge.source)?;
                if !fact.properties.get("ended_ms").is_none_or(Value::is_null) {
                    continue;
                }
                let Some(triple) = text(&fact, "text").and_then(|t| triple(&t)) else {
                    continue;
                };
                if !budget.spend() {
                    return Ok(None);
                }
                let mut others = if subject {
                    tx.out(edge.source, OBJECT)?
                } else {
                    tx.out(edge.source, SUBJECT)?
                };
                others.sort_by_key(|e| e.target);
                for other in others {
                    if outside_of(&other) {
                        continue;
                    }
                    if !budget.spend() {
                        return Ok(None);
                    }
                    let step = Step {
                        from: name.clone(),
                        relation: triple.relation.clone(),
                        to: name_of(tx, other.target)?,
                        forward: subject,
                    };
                    offer(
                        &mut best,
                        &mut queue,
                        other.target,
                        depth + 1,
                        (at, step),
                        false,
                    );
                }
            }
        }
        if !budget.spend() {
            break;
        }
        same.extend(tx.out(at, SAME_AS)?.iter().map(|e| e.target));
        same.sort_unstable();
        same.dedup();
        // The front of the queue pops last pushed first, so push in reverse
        // to keep the lowest id first.
        for other in same.into_iter().rev() {
            if !budget.spend() {
                return Ok(None);
            }
            let step = Step {
                from: name.clone(),
                relation: String::from("same as"),
                to: name_of(tx, other)?,
                forward: true,
            };
            offer(&mut best, &mut queue, other, depth, (at, step), true);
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
                        let shared = ends[i].iter().find(|id| ends[j].contains(id));
                        let found = if ends[i].is_empty() || ends[j].is_empty() {
                            Found::NoEntity
                        } else if let Some(id) = shared {
                            Found::SameEntity(name_of(tx, *id)?)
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
