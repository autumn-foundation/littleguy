//! `drift`: how what the memory held about a topic moved over time,
//! through Kairos, Aura and Thermos on a copy, and the drift math of
//! AletheiaDB (ADR `drift-of-a-topic`).
//!
//! Aura, Thermos and Kairos read the versions of one node. The store keeps
//! each version of a fact as a node of its own, so no node of the store
//! has a history that means anything. The view builds the history instead:
//!
//! - The pool is the facts nearest to the topic, ended ones included, with
//!   a finite vector of the size of the store. A fact with no add time
//!   came from `memory.db`, so the view counts it and leaves it out. So it
//!   does with a fact that holds the outside tag: a page that the assistant
//!   read must not move the centre of a topic.
//! - The span from the oldest add to now splits into equal buckets. At the
//!   end of each bucket the memory held the facts added by then and not
//!   ended by then. Their normalized mean is the centre of the topic then.
//! - A copy holds one node, the topic. Each centre is a version of it, with
//!   the end of its bucket as its valid time. Kairos finds the jumps, Aura
//!   how far the last centre lies from the mean of all of them, and Thermos
//!   the Euclidean length of the whole path. The straight line from the
//!   first centre to the last is `reach`, on the same scale.
//!
//! The times are when the memory held a fact, not when the fact was true.
//! An ended fact counts inside a centre and a count, and never shows as a
//! row. The rows of a jump are the facts that entered since the last jump
//! and stand now.

use std::collections::HashMap;

use autumn_harvest_agent::AgentError;
use autumn_plugin_aletheiadb::aletheiadb::core::temporal::{TimeRange, Timestamp};
use autumn_plugin_aletheiadb::aletheiadb::core::vector::ops::{
    cosine_similarity, normalize_in_place,
};
use autumn_plugin_aletheiadb::aletheiadb::experimental::aura::AuraEngine;
use autumn_plugin_aletheiadb::aletheiadb::experimental::drift_alarm::{centroid, metric_distance};
use autumn_plugin_aletheiadb::aletheiadb::experimental::kairos::{EventType, Kairos};
use autumn_plugin_aletheiadb::aletheiadb::experimental::thermos::Thermos;
use autumn_plugin_aletheiadb::aletheiadb::index::vector::temporal::DriftMetric;
use autumn_plugin_aletheiadb::aletheiadb::{self, PropertyMapBuilder, PropertyValue};
use littleguy_core::explore::{bound, bucket_end};
use littleguy_core::held::tagged;
use littleguy_core::recall_window::{Window, fits};

use super::super::graph::{EMBEDDING, FACT};
use super::{AletheiaStores, Recall, RecallKind, Recalled, agent, finite, words};

/// The fewest buckets that a call may ask for.
pub const MIN_BUCKETS: u64 = 2;

/// The most buckets that a call may ask for.
pub const MAX_BUCKETS: u64 = 12;

/// The buckets of a call that names none.
pub const DEFAULT_BUCKETS: u64 = 6;

/// The smallest pool that a call may ask for.
pub const MIN_POOL: u64 = 10;

/// The largest pool that a call may ask for.
pub const MAX_POOL: u64 = 1_000;

/// The pool of a call that names none.
pub const DEFAULT_POOL: u64 = 200;

/// The lowest jump threshold that a call may set, in thousandths of
/// cosine distance.
pub const MIN_THRESHOLD: u64 = 10;

/// The highest jump threshold that a call may set, in thousandths.
pub const MAX_THRESHOLD: u64 = 1_000;

/// The jump threshold of a call that names none, in thousandths.
pub const DEFAULT_THRESHOLD: u64 = 100;

/// The most rows of one jump.
pub const MAX_ROWS: u64 = 10;

/// The rows of one jump when the call names none.
pub const DEFAULT_ROWS: u64 = 3;

/// The fewest facts that a bucket needs for a centre. A centre of one or
/// two facts moves with each fact.
pub const MIN_HELD: usize = 3;

/// The label of the node of the copy.
const TOPIC: &str = "Topic";

/// How to ask `drift` for less.
const HINT: &str = "ask with fewer buckets";

/// One `drift` query.
#[derive(Debug, Clone)]
pub struct Drift {
    /// The scope of the facts. Its query, limit, kinds and time are not
    /// read.
    pub scopes: Recall,
    /// The topic, in words.
    pub topic: String,
    /// How many buckets the span splits into.
    pub buckets: usize,
    /// The most facts in the pool.
    pub pool: usize,
    /// The cosine distance from the last jump that makes a new one, from 0
    /// to 1.
    pub threshold: f32,
    /// The most rows of one jump.
    pub limit: usize,
    /// The time now, in epoch milliseconds: the end of the span.
    pub now_ms: i64,
}

/// One bucket of the span.
#[derive(Debug, Clone, PartialEq)]
pub struct Bucket {
    /// The end of the bucket, in epoch milliseconds.
    pub end_ms: i64,
    /// The facts of the pool that the memory held at the end.
    pub held: usize,
    /// The facts of the pool added in the bucket.
    pub entered: usize,
    /// The facts of the pool that ended in the bucket.
    pub left: usize,
    /// The cosine distance of its centre from the centre before, or `None`
    /// for the first centre and a bucket with no centre.
    pub step: Option<f32>,
    /// Whether the bucket held enough facts for a centre.
    pub centred: bool,
}

/// A jump of the topic: a centre that lies at least the threshold from the
/// last jump.
#[derive(Debug, Clone, PartialEq)]
pub struct Jump {
    /// The end of the bucket of the jump.
    pub end_ms: i64,
    /// The cosine distance from the centre of the last jump.
    pub distance: f32,
    /// The facts that entered since the last jump and stand now, closest
    /// to the new centre first.
    pub rows: Vec<Recalled>,
    /// The rows past the limit.
    pub more: usize,
}

/// The answer of `drift`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Drifted {
    /// The start of the span: the oldest add of the pool.
    pub from_ms: Option<i64>,
    /// The end of the span: now.
    pub to_ms: i64,
    /// The facts of the pool.
    pub pool: usize,
    /// The facts of the scope with no add time, left out.
    pub undated: usize,
    /// The facts of the scope with the outside tag, left out.
    pub outside: usize,
    /// The facts of the scope that wait for a vector, left out.
    pub waiting: usize,
    /// Whether the pool holds too little for two centres.
    pub insufficient: bool,
    /// The buckets, oldest first.
    pub buckets: Vec<Bucket>,
    /// The cosine distance of the last centre from the first, as each
    /// step is.
    pub net: Option<f32>,
    /// The Euclidean distance of the last centre from the first.
    pub reach: Option<f32>,
    /// The Euclidean length of the path through the centres (Thermos). It
    /// equals `reach` when the topic moved in a straight line.
    pub path: Option<f32>,
    /// How far the last centre lies from the mean of the centres (Aura).
    pub divergence: Option<f32>,
    /// The jumps, oldest first (Kairos).
    pub jumps: Vec<Jump>,
}

/// A fact of the pool.
#[derive(Debug, Clone)]
struct Point {
    id: u64,
    added: i64,
    ended: Option<i64>,
    vector: Vec<f32>,
}

/// What the scan of the facts gives: the pool, and the facts left out.
#[derive(Debug, Default)]
struct Scan {
    pool: Vec<Point>,
    undated: usize,
    outside: usize,
    waiting: usize,
}

/// What the engines give on the copy: the jumps as kept centres with their
/// distances, the divergence and the path.
type Engines = (Vec<(usize, f32)>, f32, f32);

/// The facts of `facts` nearest to `topic`, at most `pool`, in id order.
/// Each holds a finite vector of `size` numbers that points the same way
/// as the topic. The first pass scores each vector where it lies, and only
/// the facts that the pool keeps copy their vector.
fn scan(
    engine: &aletheiadb::AletheiaDB,
    facts: &str,
    topic: &[f32],
    size: usize,
    pool: usize,
) -> Scan {
    let mut found = Scan::default();
    let mut scored: Vec<(f32, aletheiadb::NodeId, i64, Option<i64>)> = Vec::new();
    let value = PropertyValue::from(facts);
    for node in engine.find_nodes_by_property(FACT, "scope", &value) {
        let read = engine.with_node(node, |node| {
            let outside = node
                .get_property("text")
                .and_then(PropertyValue::as_str)
                .is_some_and(tagged);
            let undated = node
                .get_property("undated")
                .and_then(PropertyValue::as_bool)
                .unwrap_or(false);
            let added = node
                .get_property("added_ms")
                .and_then(PropertyValue::as_int)
                .filter(|_| !undated);
            let ended = node
                .get_property("ended_ms")
                .and_then(PropertyValue::as_int);
            let score = node
                .get_property(EMBEDDING)
                .and_then(PropertyValue::as_vector)
                .filter(|vector| vector.len() == size && finite(vector))
                .map(|vector| cosine_similarity(topic, vector).unwrap_or(0.0));
            (outside, added, ended, score)
        });
        let Ok((outside, added, ended, score)) = read else {
            continue;
        };
        if outside {
            found.outside += 1;
            continue;
        }
        let Some(added) = added else {
            found.undated += 1;
            continue;
        };
        let Some(score) = score else {
            found.waiting += 1;
            continue;
        };
        if score > 0.0 {
            scored.push((score, node, added, ended));
        }
    }
    scored.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    scored.truncate(pool);
    for (_, node, added, ended) in scored {
        let vector = engine.with_node(node, |node| {
            node.get_property(EMBEDDING)
                .and_then(PropertyValue::as_vector)
                .map(<[f32]>::to_vec)
        });
        if let Ok(Some(vector)) = vector {
            found.pool.push(Point {
                id: node.as_u64(),
                added,
                ended,
                vector,
            });
        }
    }
    // The mean sums in id order, so it is the same on each call.
    found.pool.sort_by_key(|point| point.id);
    found
}

/// The normalized centre of `held`, or `None` for too few facts or a
/// centre of almost no length.
fn centre(held: &[&Point]) -> Option<Vec<f32>> {
    if held.len() < MIN_HELD {
        return None;
    }
    let vectors: Vec<&[f32]> = held.iter().map(|point| point.vector.as_slice()).collect();
    let mut mean = centroid(&vectors)?;
    let length: f32 = mean.iter().map(|x| x * x).sum::<f32>().sqrt();
    if !length.is_finite() || length < 1e-6 {
        return None;
    }
    normalize_in_place(&mut mean);
    Some(mean)
}

/// The buckets of `pool` from `from` to `to`, and the centres of the
/// buckets that have one, with their index.
fn buckets(pool: &[Point], from: i64, to: i64, n: u64) -> (Vec<Bucket>, Vec<(usize, Vec<f32>)>) {
    let mut list = Vec::new();
    let mut centres = Vec::new();
    let mut start = i64::MIN;
    for i in 0..n {
        let end = bucket_end(from, to, n, i);
        let inside = |at: i64| at > start && at <= end;
        let held: Vec<&Point> = pool
            .iter()
            .filter(|point| fits(Window::Then(end), point.added, false, point.ended))
            .collect();
        let mean = centre(&held);
        list.push(Bucket {
            end_ms: end,
            held: held.len(),
            entered: pool.iter().filter(|point| inside(point.added)).count(),
            left: pool
                .iter()
                .filter(|point| point.ended.is_some_and(inside))
                .count(),
            step: None,
            centred: mean.is_some(),
        });
        if let Some(mean) = mean {
            centres.push((list.len() - 1, mean));
        }
        start = end;
    }
    (list, centres)
}

/// Writes one version of the topic for each centre of `centres`, at the
/// end of its bucket, and runs the engines on it.
fn engines(
    db: &aletheiadb::AletheiaDB,
    centres: &[(i64, Vec<f32>)],
    threshold: f32,
) -> Result<Engines, aletheiadb::Error> {
    let mut topic = None;
    for (end, vector) in centres {
        let at = Timestamp::new(end.saturating_mul(1_000), 0)?;
        let properties = PropertyMapBuilder::new()
            .insert(EMBEDDING, PropertyValue::from(vector.clone()))
            .build();
        match topic {
            None => topic = Some(db.create_node_with_valid_time(TOPIC, properties, Some(at))?),
            Some(id) => db.update_node_with_valid_time(id, properties, Some(at))?,
        }
    }
    let (Some(topic), Some((first, _)), Some((last, _))) = (topic, centres.first(), centres.last())
    else {
        return Ok((Vec::new(), 0.0, 0.0));
    };
    let jumps = Kairos::new(db)
        .extract_timeline(topic, EMBEDDING, threshold)?
        .into_iter()
        .filter_map(|event| match event.event_type {
            // Version 1 is the first centre, so version `k` is centre
            // `k - 1`.
            EventType::SemanticJump { distance } => usize::try_from(event.version_id)
                .ok()
                .and_then(|version| version.checked_sub(1))
                .map(|kept| (kept, distance)),
            _ => None,
        })
        .collect();
    // Equal weights: the mean of every centre, whatever the clock says.
    let divergence = AuraEngine::new(db)
        .calculate_aura(topic, EMBEDDING, 0)?
        .divergence_score;
    let window = TimeRange::new(
        Timestamp::new(first.saturating_mul(1_000), 0)?,
        Timestamp::new(last.saturating_mul(1_000).saturating_add(1), 0)?,
    )?;
    let path = Thermos::new(db)
        .measure_node(topic, window, EMBEDDING)?
        .volatility;
    Ok((jumps, divergence, path))
}

impl AletheiaStores {
    /// How what the memory held about the topic of `drift` moved from the
    /// oldest fact of the pool to now.
    ///
    /// # Errors
    ///
    /// Returns a `Tool` error for a topic with no words, and an error when
    /// the embedder fails, the store cannot read or the engines fail.
    pub async fn drift(&self, drift: &Drift) -> Result<Drifted, AgentError> {
        let topic = words(&drift.topic, "topic")?;
        let vector = self.embed_one(&topic).await?;
        let size = vector.len();
        let facts = drift.scopes.facts.as_str().to_owned();
        let pool = drift.pool;
        let found = self
            .db
            .with_engine("explore_drift", move |engine| {
                Ok::<_, aletheiadb::Error>(scan(engine, &facts, &vector, size, pool))
            })
            .await
            .map_err(|e| agent(&e))?;
        let mut answer = Drifted {
            to_ms: drift.now_ms,
            pool: found.pool.len(),
            undated: found.undated,
            outside: found.outside,
            waiting: found.waiting,
            ..Drifted::default()
        };
        let Some(from) = found.pool.iter().map(|point| point.added).min() else {
            answer.insufficient = true;
            return Ok(answer);
        };
        answer.from_ms = Some(from);
        // The copy holds at most MAX_BUCKETS versions, whoever calls.
        let n = bound(
            u64::try_from(drift.buckets).unwrap_or(MAX_BUCKETS),
            MIN_BUCKETS,
            MAX_BUCKETS,
        );
        // Too short a span gives two buckets one end.
        if i128::from(drift.now_ms) - i128::from(from) < i128::from(n) {
            answer.insufficient = true;
            return Ok(answer);
        }
        let (mut table, centres) = buckets(&found.pool, from, drift.now_ms, n);
        for pair in centres.windows(2) {
            let step = metric_distance(&pair[0].1, &pair[1].1, DriftMetric::Cosine)
                .map_err(|e| agent(&e.into()))?;
            table[pair[1].0].step = Some(step);
        }
        answer.buckets = table;
        let (Some(first), Some(last)) = (centres.first(), centres.last()) else {
            answer.insufficient = true;
            return Ok(answer);
        };
        if centres.len() < 2 {
            answer.insufficient = true;
            return Ok(answer);
        }
        answer.net = Some(
            metric_distance(&first.1, &last.1, DriftMetric::Cosine)
                .map_err(|e| agent(&e.into()))?,
        );
        answer.reach = Some(
            metric_distance(&first.1, &last.1, DriftMetric::Euclidean)
                .map_err(|e| agent(&e.into()))?,
        );
        let timed: Vec<(i64, Vec<f32>)> = centres
            .iter()
            .map(|(index, vector)| (answer.buckets[*index].end_ms, vector.clone()))
            .collect();
        let threshold = drift.threshold;
        let cap = usize::try_from(MAX_BUCKETS).unwrap_or(usize::MAX);
        let (jumps, divergence, path) = self
            .with_copy(Vec::new(), Vec::new(), cap, HINT, move |copy| {
                engines(copy.db(), &timed, threshold)
            })
            .await?;
        answer.divergence = Some(divergence);
        answer.path = Some(path);
        answer.jumps = self
            .jumps(drift, &found.pool, &centres, &answer.buckets, &jumps)
            .await?;
        Ok(answer)
    }

    /// The rows of each jump of `jumps`: the facts of `pool` that entered
    /// after the centre before the jump and by the jump, and stand now.
    async fn jumps(
        &self,
        drift: &Drift,
        pool: &[Point],
        centres: &[(usize, Vec<f32>)],
        buckets: &[Bucket],
        jumps: &[(usize, f32)],
    ) -> Result<Vec<Jump>, AgentError> {
        let mut list = Vec::new();
        // The first centre is the first baseline of Kairos.
        let mut baseline = 0;
        for (kept, distance) in jumps {
            let Some((index, centre)) = centres.get(*kept) else {
                continue;
            };
            let start = buckets[centres[baseline].0].end_ms;
            let end = buckets[*index].end_ms;
            let scores: HashMap<u64, f32> = pool
                .iter()
                .filter(|point| point.added > start && point.added <= end)
                .map(|point| {
                    let score = cosine_similarity(centre, &point.vector).unwrap_or(0.0);
                    (point.id, score)
                })
                .collect();
            let found: Vec<(u64, f32)> = scores.into_iter().collect();
            let mut rows: Vec<(f32, u64, Recalled)> = self
                .current(&found, &drift.scopes, &[RecallKind::Fact])
                .await?
                .into_iter()
                .map(|(id, _, hit)| (hit.score, id, hit))
                .collect();
            rows.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
            let more = rows.len().saturating_sub(drift.limit);
            list.push(Jump {
                end_ms: end,
                distance: *distance,
                rows: rows
                    .into_iter()
                    .take(drift.limit)
                    .map(|(_, _, hit)| hit)
                    .collect(),
                more,
            });
            baseline = *kept;
        }
        Ok(list)
    }
}

#[cfg(test)]
mod tests;
