//! `unlinked`: the memories that are close in meaning but that nothing
//! ties together, through Wormhole on an indexed copy (ADR
//! `unlinked-memories`).
//!
//! Wormhole takes each node of a list, finds its nearest nodes in the
//! vector index, and keeps those that no path of a few edges reaches. On
//! the store the nearest nodes are crowded with ended versions and other
//! kinds, and the paths run through versions and hubs. So the view builds
//! a copy:
//!
//! - The pool is the newest current facts and episodes with a vector, each
//!   tied to at least one clean entity. A memory that names no entity, or
//!   a fact of outside text, is untied by construction, so the view counts
//!   it and leaves it out.
//! - Two memories are linked when they share an entity (one `SAME_AS`
//!   group), when they come from one run, or when one is the run of the
//!   other. Each tie is a middle node of the copy, with an edge each way.
//! - A middle node that ties fewer than two memories of the pool ties
//!   nothing, so it stays out. An entity that ties more than
//!   [`MAX_DEGREE`] is a hub: it would tie almost everything, so it stays
//!   out too, and the answer names it. A run is never a hub: its facts
//!   come from one call.
//!
//! A pair of facts as close as a pair of `duplicates` shows there, not
//! here. The view counts it.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use autumn_harvest_agent::AgentError;
use autumn_plugin_aletheiadb::aletheiadb::experimental::wormhole::WormholeDetector;
use autumn_plugin_aletheiadb::aletheiadb::{self, NodeId, PropertyMapBuilder, PropertyValue};
use autumn_plugin_aletheiadb::{AletheiaDbError, EdgeView, ErrorKind as DbErrorKind, ReadTx};
use littleguy_core::explore::{hub, kept, pair_key, permille};

use super::super::entities::outside_of;
use super::super::graph::{EMBEDDING, EPISODE, FACT, FROM, MENTIONS, OBJECT, SUBJECT, text};
use super::super::projection::{Link, Row};
use super::related::{Groups, representative};
use super::{AletheiaStores, Recall, RecallKind, Recalled, agent, finite};

/// The smallest pool that a call may ask for.
pub const MIN_POOL: u64 = 10;

/// The largest pool that a call may ask for.
pub const MAX_POOL: u64 = 500;

/// The pool of a call that names none.
pub const DEFAULT_POOL: u64 = 200;

/// The lowest closeness that a call may ask for, in thousandths.
pub const MIN_THRESHOLD: u64 = 500;

/// The highest closeness that a call may ask for, in thousandths.
pub const MAX_THRESHOLD: u64 = 990;

/// The closeness of a call that names none, in thousandths.
pub const DEFAULT_THRESHOLD: u64 = 750;

/// The closeness of two facts that `duplicates` shows, in thousandths.
#[expect(
    clippy::cast_possible_truncation,
    reason = "the threshold of duplicates is at most 1000"
)]
pub const DUPLICATE: u16 = super::duplicates::DEFAULT_THRESHOLD as u16;

/// The most memories of the pool that one entity may tie. Past it the
/// entity is a hub. A run is never a hub: its facts come from one call.
pub const MAX_DEGREE: u64 = 64;

/// The nearest memories that Wormhole checks for each memory. Memories of
/// one run are each other's nearest, so a small number would hide the
/// unlinked ones behind them.
pub const NEAREST: usize = 24;

/// The most edges between two linked memories: memory, tie, memory.
const MAX_HOPS: usize = 2;

/// The most entities and runs in one copy, beside the pool.
const MAX_NODES: usize = 4_000;

/// The most hubs that an answer names.
pub const MAX_HUBS: usize = 5;

/// The label of a tie in the copy.
const TIE: &str = "Tie";

/// The label of an edge of the copy.
const TIES: &str = "TIES";

/// How to ask `unlinked` for less.
const HINT: &str = "ask with a smaller pool";

/// One `unlinked` query.
#[derive(Debug, Clone)]
pub struct Unlinked {
    /// The scopes of the facts and the episodes. Its query, limit, kinds
    /// and time are not read.
    pub scopes: Recall,
    /// How close two memories must be, from 0 to 1.
    pub threshold: f32,
    /// The newest memories to look at.
    pub pool: usize,
    /// The most pairs.
    pub limit: usize,
}

/// Two memories that are close in meaning but that nothing ties together.
#[derive(Debug, Clone, PartialEq)]
pub struct Gap {
    /// The newer memory of the two.
    pub newer: Recalled,
    /// The older memory of the two.
    pub older: Recalled,
    /// The cosine similarity of the two.
    pub similarity: f32,
}

/// The answer of `unlinked`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Gaps {
    /// The pairs, the closest first.
    pub pairs: Vec<Gap>,
    /// The pairs past the limit.
    pub more: usize,
    /// The pairs of facts close enough for `duplicates`, left out.
    pub duplicates: usize,
    /// The newest memories left out of the pool: they name no entity, or
    /// hold outside text.
    pub untied: usize,
    /// The entity hubs left out of the ties: at most [`MAX_HUBS`] names.
    pub hubs: Vec<String>,
    /// How many entities were hubs.
    pub hub_count: usize,
    /// The memories of the pool.
    pub pool: usize,
}

/// A current memory with a vector, as the engine read it.
#[derive(Debug, Clone)]
struct Candidate {
    id: u64,
    label: &'static str,
    vector: PropertyValue,
}

/// What ties a memory: an entity or a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Tie {
    Entity(u64),
    Run(u64),
}

impl Tie {
    const fn id(self) -> u64 {
        match self {
            Self::Entity(id) | Self::Run(id) => id,
        }
    }
}

/// The pool and its ties, as the store holds them.
#[derive(Debug, Default)]
struct Ties {
    /// The memories of the pool, newest first.
    pool: Vec<Candidate>,
    /// The memories of the pool that each tie joins.
    joins: BTreeMap<Tie, BTreeSet<u64>>,
    untied: usize,
}

/// The current memories of `wanted` with a finite vector of `size` numbers
/// that is not zero, newest first.
fn candidates(
    engine: &aletheiadb::AletheiaDB,
    wanted: &[(&'static str, String, &'static str)],
    size: usize,
) -> Vec<Candidate> {
    let mut found = Vec::new();
    for (label, scope, at_key) in wanted {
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
                let vector = node.get_property(EMBEDDING).filter(|value| {
                    value.as_vector().is_some_and(|vector| {
                        vector.len() == size
                            && finite(vector)
                            && vector.iter().any(|x| x.abs() > f32::EPSILON)
                    })
                });
                (!ended).then(|| vector.cloned()).flatten().map(|v| (at, v))
            });
            if let Ok(Some((at, vector))) = read {
                found.push((at, node.as_u64(), *label, vector));
            }
        }
    }
    // The newest first, and the larger id first at one time.
    found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    found
        .into_iter()
        .map(|(_, id, label, vector)| Candidate { id, label, vector })
        .collect()
}

/// The edges of `label` out of `id`, or none when a clear retracted it.
fn out(tx: &ReadTx<'_>, id: u64, label: &str) -> Result<Vec<EdgeView>, AletheiaDbError> {
    match tx.outgoing(id, Some(label)) {
        Err(error) if error.kind() == DbErrorKind::NotFound => Ok(Vec::new()),
        other => other,
    }
}

/// The ties of the memory `candidate`: its entity groups, and for a fact
/// the episodes of its run. A run can keep an episode in more than one
/// scope, so a fact keeps each. A fact with an edge of outside text ties
/// nothing, as `recall` does not follow it.
fn ties_of(
    tx: &ReadTx<'_>,
    candidate: &Candidate,
    groups: &mut Groups,
) -> Result<(Vec<Tie>, Vec<u64>), AletheiaDbError> {
    let (named, runs) = if candidate.label == FACT {
        let mut named = out(tx, candidate.id, SUBJECT)?;
        named.extend(out(tx, candidate.id, OBJECT)?);
        if named.iter().any(outside_of) {
            return Ok((Vec::new(), Vec::new()));
        }
        let runs = out(tx, candidate.id, FROM)?
            .into_iter()
            .map(|edge| edge.target)
            .collect();
        (named, runs)
    } else {
        (out(tx, candidate.id, MENTIONS)?, Vec::new())
    };
    let mut ties = Vec::new();
    for edge in named {
        ties.extend(representative(tx, edge.target, groups)?.map(Tie::Entity));
    }
    ties.sort_unstable();
    ties.dedup();
    Ok((ties, runs))
}

/// The newest `pool` memories of `candidates` that name an entity, and the
/// memories of the pool that each tie joins.
fn ties(tx: &ReadTx<'_>, candidates: Vec<Candidate>, pool: usize) -> Result<Ties, AletheiaDbError> {
    let mut found = Ties::default();
    let mut groups = Groups::new();
    let mut runs: Vec<(u64, u64)> = Vec::new();
    for candidate in candidates {
        if found.pool.len() == pool {
            break;
        }
        let (entities, episodes) = ties_of(tx, &candidate, &mut groups)?;
        if entities.is_empty() {
            found.untied += 1;
            continue;
        }
        for tie in entities {
            found.joins.entry(tie).or_default().insert(candidate.id);
        }
        runs.extend(episodes.into_iter().map(|run| (candidate.id, run)));
        found.pool.push(candidate);
    }
    // A run ties the facts it wrote, and itself when it is in the pool.
    let in_pool: BTreeSet<u64> = found.pool.iter().map(|candidate| candidate.id).collect();
    for (fact, run) in runs {
        let joined = found.joins.entry(Tie::Run(run)).or_default();
        joined.insert(fact);
        if in_pool.contains(&run) {
            joined.insert(run);
        }
    }
    Ok(found)
}

/// The rows and the links of the copy, and the ties left out as hubs.
fn copy(ties: &Ties) -> (Vec<Row>, Vec<Link>, Vec<Tie>) {
    let mut rows: Vec<Row> = ties
        .pool
        .iter()
        .map(|candidate| Row {
            id: candidate.id,
            label: candidate.label.to_owned(),
            properties: PropertyMapBuilder::new()
                .insert(EMBEDDING, candidate.vector.clone())
                .build(),
        })
        .collect();
    let in_pool: BTreeSet<u64> = ties.pool.iter().map(|candidate| candidate.id).collect();
    let mut links = Vec::new();
    let mut hubs = Vec::new();
    let link = |links: &mut Vec<Link>, a: u64, b: u64| {
        for (source, target) in [(a, b), (b, a)] {
            links.push(Link {
                source,
                target,
                label: TIES.to_owned(),
            });
        }
    };
    for (tie, joined) in &ties.joins {
        let degree = u64::try_from(joined.len()).unwrap_or(u64::MAX);
        if matches!(tie, Tie::Entity(_)) && hub(degree, MAX_DEGREE) {
            hubs.push(*tie);
            continue;
        }
        // A run in the pool ties its facts to itself, with no middle node.
        if let Tie::Run(run) = tie
            && in_pool.contains(run)
        {
            for fact in joined.iter().filter(|id| **id != *run) {
                link(&mut links, *fact, *run);
            }
            continue;
        }
        if joined.len() < 2 {
            continue;
        }
        rows.push(Row {
            id: tie.id(),
            label: TIE.to_owned(),
            properties: PropertyMapBuilder::new().build(),
        });
        for member in joined {
            link(&mut links, *member, tie.id());
        }
    }
    (rows, links, hubs)
}

/// The pairs of `found` at or above `threshold` thousandths, each once
/// with its best score, and the count of pairs of facts that `duplicates`
/// shows instead. Wormhole finds a pair from each end.
fn pairs(
    found: &[(u64, u64, f32)],
    labels: &HashMap<u64, &'static str>,
    threshold: u16,
) -> (BTreeMap<(u64, u64), f32>, usize) {
    let mut best: BTreeMap<(u64, u64), f32> = BTreeMap::new();
    let mut duplicates: BTreeSet<(u64, u64)> = BTreeSet::new();
    for (a, b, similarity) in found {
        if !kept(*a, *b, permille(*similarity), threshold) {
            continue;
        }
        let both_facts = labels.get(a) == Some(&FACT) && labels.get(b) == Some(&FACT);
        let key = pair_key(*a, *b);
        if both_facts && permille(*similarity) >= DUPLICATE {
            duplicates.insert(key);
            continue;
        }
        let entry = best.entry(key).or_insert(*similarity);
        *entry = entry.max(*similarity);
    }
    best.retain(|key, _| !duplicates.contains(key));
    (best, duplicates.len())
}

impl AletheiaStores {
    /// The memories of the pool of `unlinked` that are close in meaning but
    /// that no entity or run ties together, the closest first.
    ///
    /// # Errors
    ///
    /// Returns a `Refused` error when the copy would hold too many nodes,
    /// and an error when the store cannot read or the engine fails.
    pub async fn unlinked(&self, unlinked: &Unlinked) -> Result<Gaps, AgentError> {
        let size = usize::try_from(self.embedder.dimensions()).unwrap_or(usize::MAX);
        let wanted = vec![
            (FACT, unlinked.scopes.facts.as_str().to_owned(), "added_ms"),
            (
                EPISODE,
                unlinked.scopes.episodes.as_str().to_owned(),
                "at_ms",
            ),
        ];
        let found = self
            .db
            .with_engine("explore_unlinked", move |engine| {
                Ok::<_, aletheiadb::Error>(candidates(engine, &wanted, size))
            })
            .await
            .map_err(|e| agent(&e))?;
        let pool = unlinked.pool;
        let tied = self
            .db
            .read(move |tx| ties(tx, found, pool))
            .await
            .map_err(|e| agent(&e))?;
        let (rows, links, hubs) = copy(&tied);
        let mut answer = Gaps {
            untied: tied.untied,
            pool: tied.pool.len(),
            hub_count: hubs.len(),
            ..Gaps::default()
        };
        answer.hubs = self.hub_names(&hubs).await?;
        if tied.pool.len() < 2 {
            return Ok(answer);
        }
        let labels: HashMap<u64, &'static str> = tied
            .pool
            .iter()
            .map(|candidate| (candidate.id, candidate.label))
            .collect();
        let pool_ids: Vec<u64> = tied.pool.iter().map(|candidate| candidate.id).collect();
        let cap = usize::try_from(MAX_POOL).unwrap_or(usize::MAX) + MAX_NODES;
        let found = self
            .with_indexed_copy(rows, links, cap, HINT, Some(size), move |copy| {
                let ids: Vec<NodeId> = pool_ids.iter().filter_map(|id| copy.copied(*id)).collect();
                let found =
                    WormholeDetector::new(copy.db()).find_wormholes(&ids, NEAREST, MAX_HOPS)?;
                Ok(found
                    .into_iter()
                    .filter_map(|gap| {
                        Some((
                            copy.real(gap.source)?,
                            copy.real(gap.target)?,
                            gap.similarity,
                        ))
                    })
                    .collect::<Vec<_>>())
            })
            .await?;
        let (best, duplicates) = pairs(&found, &labels, permille(unlinked.threshold));
        answer.duplicates = duplicates;
        self.gaps(unlinked, best, &mut answer).await?;
        Ok(answer)
    }

    /// The pairs of `best` whose two memories stand now, the closest first,
    /// then the newest.
    async fn gaps(
        &self,
        unlinked: &Unlinked,
        best: BTreeMap<(u64, u64), f32>,
        answer: &mut Gaps,
    ) -> Result<(), AgentError> {
        let ends: Vec<(u64, f32)> = best
            .keys()
            .flat_map(|(a, b)| [(*a, 0.0), (*b, 0.0)])
            .collect::<BTreeMap<u64, f32>>()
            .into_iter()
            .collect();
        // The pool holds facts and episodes only.
        let kinds = [RecallKind::Fact, RecallKind::Episode];
        let hits: HashMap<u64, Recalled> = self
            .current(&ends, &unlinked.scopes, &kinds)
            .await?
            .into_iter()
            .map(|(id, _, hit)| (id, hit))
            .collect();
        let mut pairs: Vec<Gap> = best
            .into_iter()
            .filter_map(|((a, b), similarity)| {
                let (first, second) = (hits.get(&a)?, hits.get(&b)?);
                let (newer, older) = if (first.at_ms, a) >= (second.at_ms, b) {
                    (first, second)
                } else {
                    (second, first)
                };
                let mut newer = newer.clone();
                let mut older = older.clone();
                newer.score = similarity;
                older.score = similarity;
                Some(Gap {
                    newer,
                    older,
                    similarity,
                })
            })
            .collect();
        pairs.sort_by(|a, b| {
            b.similarity
                .total_cmp(&a.similarity)
                .then_with(|| b.newer.at_ms.cmp(&a.newer.at_ms))
                .then_with(|| a.newer.text.cmp(&b.newer.text))
        });
        answer.more = pairs.len().saturating_sub(unlinked.limit);
        pairs.truncate(unlinked.limit);
        answer.pairs = pairs;
        Ok(())
    }

    /// The names of the entity hubs of `hubs`, at most [`MAX_HUBS`].
    async fn hub_names(&self, hubs: &[Tie]) -> Result<Vec<String>, AgentError> {
        let ids: Vec<u64> = hubs
            .iter()
            .filter_map(|tie| match tie {
                Tie::Entity(id) => Some(*id),
                Tie::Run(_) => None,
            })
            .take(MAX_HUBS)
            .collect();
        self.db
            .read(move |tx| {
                let mut names = Vec::new();
                for id in ids {
                    match tx.get_node(id) {
                        Ok(node) => names.extend(text(&node, "name")),
                        Err(error) if error.kind() == DbErrorKind::NotFound => {}
                        Err(error) => return Err(error),
                    }
                }
                Ok::<_, AletheiaDbError>(names)
            })
            .await
            .map_err(|e| agent(&e))
    }
}

#[cfg(test)]
mod tests;
