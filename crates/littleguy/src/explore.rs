//! The `explore` tool: read-only views of the memory through more engines
//! of AletheiaDB (ADR `explore-the-memory`).
//!
//! `recall` finds what is near one query, and `connect` what lies between
//! several. `explore` asks other questions, one `view` per call:
//!
//! - `thread`: how far a topic reaches, and where it turns (Horizon).
//! - `about`: the facts and episodes of one entity, best first for a topic
//!   (the hybrid query). It needs the entity graph.
//! - `duplicates`: the facts that say the same thing twice (the filtered
//!   vector search).
//! - `typical`: the core and the outliers of a topic (Archetype).
//! - `stale`: how long a fact lasts, and the oldest current facts (the
//!   Kaplan-Meier half-life).
//! - `audit`: the ends, replaces and disputes whose two entries share
//!   little meaning (Polygraph, ADR `audit-the-ends`).
//! - `themes`: the main themes of the memory, by k-means (Cartographer on
//!   a copy of the memory of the owner, ADR `explore-through-a-copy`).
//! - `drift`: how what the memory held about a topic moved over time
//!   (Kairos, Aura and Thermos on a copy that rebuilds a history, ADR
//!   `drift-of-a-topic`).
//! - `changes`: what came, went and changed in the memory between two
//!   times, with the old words of an entry beside the new (ADR
//!   `changes-between-two-times`).
//! - `unlinked`: the memories close in meaning that no entity or run ties
//!   together (Wormhole on an indexed copy, ADR `unlinked-memories`). It
//!   needs the entity graph.
//! - `related`: the entities that share neighbours with one entity but no
//!   fact (Prophet on a copy of the entity graph, ADR
//!   `related-through-shared-entities`). It needs the entity graph.
//!
//! Each view shows current nodes of the scopes of the owner only. `audit`
//! also shows the ended entries of its flags, and `changes` what the memory
//! held at one of its two times. A fact or an episode can hold
//! what a page said, so the tool carries the `untrusted_input` label, as
//! `recall` does.
//!
//! The tool changes nothing. A `suggest` of `duplicates` or of `audit` is a
//! `memory` edit, verbatim. The assistant sends it with the `memory` tool,
//! so the held writes apply to it as to any edit.

use std::collections::BTreeMap;
use std::sync::Arc;

use autumn_harvest_agent::flow::labels;
use autumn_harvest_agent::memory::{MemoryOp, MemoryScope, MemoryStore};
use autumn_harvest_agent::{AgentError, ErrorKind, FnTool, Tool, ToolEffect};
use littleguy_core::explore::bound;
use littleguy_core::held::{guarded, tagged};
use littleguy_core::refusal::as_refusal;
#[cfg(feature = "entity-graph")]
use littleguy_stores::aletheia::explore::{About, Known, Role};
use littleguy_stores::aletheia::explore::{
    Audit, Audited, Checked, DEFAULT_ROWS, Duplicates, MAX_ROWS, Origin, Pair, Shape, Stale,
    Staleness, Thread, Threaded, Typical, audit_limits, duplicates_limits, thread_limits,
    typical_limits,
};
#[cfg(feature = "explore-history")]
use littleguy_stores::aletheia::explore::{Changes, Diff, Drift, Drifted, Listed, drift_limits};
#[cfg(all(feature = "explore-copy", feature = "entity-graph"))]
use littleguy_stores::aletheia::explore::{Gaps, Related, Relation, Unlinked, unlinked_limits};
#[cfg(feature = "explore-copy")]
use littleguy_stores::aletheia::explore::{Map, Themes, themes_limits};
use littleguy_stores::aletheia::{AletheiaStores, RecallKind, Recalled};
use serde_json::{Value, json};

/// The views that this build offers.
pub const VIEWS: &[&str] = &[
    "thread",
    #[cfg(feature = "entity-graph")]
    "about",
    "duplicates",
    "typical",
    "stale",
    "audit",
    #[cfg(feature = "explore-copy")]
    "themes",
    #[cfg(all(feature = "explore-copy", feature = "entity-graph"))]
    "related",
    #[cfg(all(feature = "explore-copy", feature = "entity-graph"))]
    "unlinked",
    #[cfg(feature = "explore-history")]
    "drift",
    #[cfg(feature = "explore-history")]
    "changes",
];

fn refuse(message: impl Into<String>) -> AgentError {
    AgentError::new(ErrorKind::Tool, message)
}

/// One call of the tool, parsed.
#[derive(Debug, Clone)]
pub enum View {
    /// How far a topic reaches.
    Thread(Thread),
    /// The facts and episodes of one entity.
    #[cfg(feature = "entity-graph")]
    About(About),
    /// The facts that say the same thing twice.
    Duplicates(Duplicates),
    /// The core and the outliers of a topic.
    Typical(Typical),
    /// How long a fact lasts.
    Stale(Stale),
    /// The links whose two entries share little meaning.
    Audit(Audit),
    /// The main themes of the memory.
    #[cfg(feature = "explore-copy")]
    Themes(Themes),
    /// The entities that share neighbours with one entity, but no fact.
    #[cfg(all(feature = "explore-copy", feature = "entity-graph"))]
    Related(Related),
    /// The memories close in meaning that nothing ties together.
    #[cfg(all(feature = "explore-copy", feature = "entity-graph"))]
    Unlinked(Unlinked),
    /// How what the memory held about a topic moved over time.
    #[cfg(feature = "explore-history")]
    Drift(Drift),
    /// What changed in the memory between two times.
    #[cfg(feature = "explore-history")]
    Changes(Changes),
}

/// The whole number at `key`, held in `low..=high`, or `default` when the
/// call names none.
fn count(
    input: &Value,
    key: &str,
    (low, high, default): (u64, u64, u64),
) -> Result<usize, AgentError> {
    let value = match &input[key] {
        Value::Null => default,
        value => littleguy_core::tool_args::whole_u64(value)
            .filter(|n| *n > 0)
            .ok_or_else(|| refuse(format!("`{key}` must be a whole number from 1")))?,
    };
    usize::try_from(bound(value, low, high)).map_err(|_| refuse(format!("`{key}` is too large")))
}

/// The score at `key`, from 0 to 1, held in `low..=high` thousandths, or
/// `default` thousandths when the call names none.
fn score(
    input: &Value,
    key: &str,
    (low, high, default): (u64, u64, u64),
) -> Result<f32, AgentError> {
    Ok(maybe_score(input, key, (low, high))?.unwrap_or_else(|| thousandths(default)))
}

/// `thousandths` as a number from 0 to 1.
fn thousandths(thousandths: u64) -> f32 {
    #[expect(
        clippy::cast_precision_loss,
        reason = "a value of at most 1000 is exact in an f32"
    )]
    let value = thousandths.min(1000) as f32 / 1000.0;
    value
}

/// The score at `key`, from 0 to 1, held in `low..=high` thousandths, or
/// `None` when the call names none.
fn maybe_score(
    input: &Value,
    key: &str,
    (low, high): (u64, u64),
) -> Result<Option<f32>, AgentError> {
    let asked = match &input[key] {
        Value::Null => return Ok(None),
        value => {
            let value = value
                .as_f64()
                .filter(|x| (0.0..=1.0).contains(x))
                .ok_or_else(|| refuse(format!("`{key}` must be a number from 0 to 1")))?;
            // The filter keeps the value from 0 to 1, so the product fits.
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "the value is from 0 to 1"
            )]
            let asked = (value * 1000.0).round() as u64;
            asked
        }
    };
    Ok(Some(thousandths(bound(asked, low, high))))
}

/// The words at `key`, or a `Tool` error.
fn words(input: &Value, key: &str, what: &str) -> Result<String, AgentError> {
    input[key]
        .as_str()
        .filter(|words| !words.trim().is_empty())
        .map(str::to_owned)
        .ok_or_else(|| refuse(format!("`{key}` must be {what}")))
}

/// The words at `key`, `None` when the call names none, or a `Tool` error.
fn maybe_words(input: &Value, key: &str) -> Result<Option<String>, AgentError> {
    match &input[key] {
        Value::Null => Ok(None),
        Value::String(words) if !words.trim().is_empty() => Ok(Some(words.clone())),
        _ => Err(refuse(format!("`{key}` must hold words"))),
    }
}

/// The `themes` view that `input` asks for, in `scopes`.
#[cfg(feature = "explore-copy")]
fn themes(input: &Value, scopes: littleguy_stores::aletheia::Recall) -> Result<View, AgentError> {
    Ok(View::Themes(Themes {
        scopes,
        topic: maybe_words(input, "topic")?,
        count: count(
            input,
            "count",
            (
                themes_limits::MIN_COUNT,
                themes_limits::MAX_COUNT,
                themes_limits::DEFAULT_COUNT,
            ),
        )?,
        pool: count(
            input,
            "pool",
            (
                themes_limits::MIN_POOL,
                themes_limits::MAX_POOL,
                themes_limits::DEFAULT_POOL,
            ),
        )?,
        limit: count(
            input,
            "limit",
            (
                1,
                themes_limits::MAX_MEMBERS,
                themes_limits::DEFAULT_MEMBERS,
            ),
        )?,
    }))
}

/// The `drift` view that `input` asks for, in `scopes`, at `now_ms`.
#[cfg(feature = "explore-history")]
fn drift(
    input: &Value,
    scopes: littleguy_stores::aletheia::Recall,
    now_ms: i64,
) -> Result<View, AgentError> {
    Ok(View::Drift(Drift {
        scopes,
        topic: words(input, "topic", "the topic to follow over time")?,
        buckets: count(
            input,
            "buckets",
            (
                drift_limits::MIN_BUCKETS,
                drift_limits::MAX_BUCKETS,
                drift_limits::DEFAULT_BUCKETS,
            ),
        )?,
        pool: count(
            input,
            "pool",
            (
                drift_limits::MIN_POOL,
                drift_limits::MAX_POOL,
                drift_limits::DEFAULT_POOL,
            ),
        )?,
        threshold: score(
            input,
            "threshold",
            (
                drift_limits::MIN_THRESHOLD,
                drift_limits::MAX_THRESHOLD,
                drift_limits::DEFAULT_THRESHOLD,
            ),
        )?,
        limit: count(
            input,
            "limit",
            (1, drift_limits::MAX_ROWS, drift_limits::DEFAULT_ROWS),
        )?,
        now_ms,
    }))
}

/// How long before `until` a `changes` view starts when the call names no
/// `since`: 7 days.
#[cfg(feature = "explore-history")]
const CHANGES_SPAN_MS: i64 = 7 * 86_400_000;

/// The `changes` view that `input` asks for, in `scopes`, at `now_ms`. A
/// date is a whole day, so `since` takes its start and `until` its end.
#[cfg(feature = "explore-history")]
fn changes(
    input: &Value,
    scopes: littleguy_stores::aletheia::Recall,
    now_ms: i64,
) -> Result<View, AgentError> {
    use jiff::civil::Time;

    use crate::recall::time_of;
    let until_ms = maybe_words(input, "until")?
        .filter(|text| !text.trim().eq_ignore_ascii_case("now"))
        .map(|text| time_of("until", &text, Time::MAX))
        .transpose()?
        .map_or(now_ms, |until| until.min(now_ms));
    let since_ms = maybe_words(input, "since")?
        .map(|text| time_of("since", &text, Time::midnight()))
        .transpose()?
        .unwrap_or_else(|| until_ms.saturating_sub(CHANGES_SPAN_MS));
    if since_ms >= until_ms {
        return Err(refuse("`since` must be before `until`, and before now"));
    }
    Ok(View::Changes(Changes {
        scopes,
        since_ms,
        until_ms,
        limit: count(input, "limit", (1, MAX_ROWS, DEFAULT_ROWS))?,
    }))
}

/// The `unlinked` view that `input` asks for, in `scopes`.
#[cfg(all(feature = "explore-copy", feature = "entity-graph"))]
fn unlinked(input: &Value, scopes: littleguy_stores::aletheia::Recall) -> Result<View, AgentError> {
    Ok(View::Unlinked(Unlinked {
        scopes,
        threshold: score(
            input,
            "threshold",
            (
                unlinked_limits::MIN_THRESHOLD,
                unlinked_limits::MAX_THRESHOLD,
                unlinked_limits::DEFAULT_THRESHOLD,
            ),
        )?,
        pool: count(
            input,
            "pool",
            (
                unlinked_limits::MIN_POOL,
                unlinked_limits::MAX_POOL,
                unlinked_limits::DEFAULT_POOL,
            ),
        )?,
        limit: count(input, "limit", (1, MAX_ROWS, DEFAULT_ROWS))?,
    }))
}

/// The `thread` view that `input` asks for, in `scopes`.
fn thread(input: &Value, scopes: littleguy_stores::aletheia::Recall) -> Result<View, AgentError> {
    Ok(View::Thread(Thread {
        scopes,
        topic: words(input, "topic", "the topic to follow")?,
        depth: count(
            input,
            "depth",
            (
                thread_limits::MIN_DEPTH,
                thread_limits::MAX_DEPTH,
                thread_limits::DEFAULT_DEPTH,
            ),
        )?,
        threshold: score(
            input,
            "threshold",
            (
                thread_limits::MIN_THRESHOLD,
                thread_limits::MAX_THRESHOLD,
                thread_limits::DEFAULT_THRESHOLD,
            ),
        )?,
        limit: count(input, "limit", (1, MAX_ROWS, DEFAULT_ROWS))?,
    }))
}

/// The view that `input` asks for, in the memory of `scope`, at `now_ms`.
///
/// # Errors
///
/// Returns a `Tool` error for an unknown view, a missing topic or entity,
/// or a limit, depth, pool or threshold that is not a number.
pub fn parse(input: &Value, scope: &MemoryScope, now_ms: i64) -> Result<View, AgentError> {
    let scopes = crate::recall::scopes(scope);
    let rows = (1, MAX_ROWS, DEFAULT_ROWS);
    match input["view"].as_str().unwrap_or_default() {
        "thread" => thread(input, scopes),
        #[cfg(feature = "entity-graph")]
        "about" => Ok(View::About(About {
            scopes,
            entity: words(input, "entity", "the name of a person, place or thing")?,
            topic: maybe_words(input, "topic")?,
            limit: count(input, "limit", rows)?,
        })),
        "duplicates" => Ok(View::Duplicates(Duplicates {
            scopes,
            topic: maybe_words(input, "topic")?,
            threshold: score(
                input,
                "threshold",
                (
                    duplicates_limits::MIN_THRESHOLD,
                    duplicates_limits::MAX_THRESHOLD,
                    duplicates_limits::DEFAULT_THRESHOLD,
                ),
            )?,
            limit: count(input, "limit", rows)?,
        })),
        "typical" => Ok(View::Typical(Typical {
            scopes,
            topic: words(input, "topic", "the topic to shape")?,
            pool: count(
                input,
                "pool",
                (
                    typical_limits::MIN_POOL,
                    typical_limits::MAX_POOL,
                    typical_limits::DEFAULT_POOL,
                ),
            )?,
            limit: count(
                input,
                "limit",
                (1, typical_limits::MAX_SIDE, typical_limits::DEFAULT_SIDE),
            )?,
        })),
        "stale" => Ok(View::Stale(Stale {
            scopes,
            limit: count(input, "limit", rows)?,
            now_ms,
        })),
        "audit" => Ok(View::Audit(Audit {
            scopes,
            threshold: maybe_score(
                input,
                "threshold",
                (audit_limits::MIN_THRESHOLD, audit_limits::MAX_THRESHOLD),
            )?,
            limit: count(input, "limit", rows)?,
        })),
        #[cfg(feature = "explore-copy")]
        "themes" => themes(input, scopes),
        #[cfg(all(feature = "explore-copy", feature = "entity-graph"))]
        "related" => Ok(View::Related(Related {
            scopes,
            entity: words(input, "entity", "the name of a person, place or thing")?,
            limit: count(input, "limit", rows)?,
        })),
        #[cfg(feature = "explore-history")]
        "drift" => drift(input, scopes, now_ms),
        #[cfg(feature = "explore-history")]
        "changes" => changes(input, scopes, now_ms),
        #[cfg(all(feature = "explore-copy", feature = "entity-graph"))]
        "unlinked" => unlinked(input, scopes),
        other => Err(refuse(format!(
            "`view` is one of {}, not `{other}`",
            VIEWS
                .iter()
                .map(|view| format!("`{view}`"))
                .collect::<Vec<_>>()
                .join(", ")
        ))),
    }
}

fn round(score: f64) -> f64 {
    (score * 1000.0).round() / 1000.0
}

fn tenth(days: f64) -> f64 {
    (days * 10.0).round() / 10.0
}

/// The `recall` row of `hit` with its score under `name`, or with no score.
/// A fact with the outside tag says `"outside": true`, in every view.
fn row_as(hit: &Recalled, name: Option<&str>) -> Value {
    let mut row = crate::recall::row(hit);
    if let Some(map) = row.as_object_mut() {
        let score = map.remove("score");
        if let (Some(name), Some(score)) = (name, score) {
            map.insert(name.to_owned(), score);
        }
    }
    if hit.kind == RecallKind::Fact && tagged(&hit.text) {
        row["outside"] = json!(true);
    }
    row
}

/// The reply for a thread.
#[must_use]
pub fn thread_reply(found: &Threaded) -> Value {
    json!({
        "view": "thread",
        "seed": found.seed.as_ref().map_or(Value::Null, |seed| row_as(seed, Some("score"))),
        "inside": found.inside.iter().map(|hit| row_as(hit, Some("closeness"))).collect::<Vec<_>>(),
        "edge": found.edge.iter().map(|hit| row_as(hit, Some("closeness"))).collect::<Vec<_>>(),
        "more_inside": found.more_inside,
        "more_edge": found.more_edge,
    })
}

/// The reply for the facts of an entity.
#[cfg(feature = "entity-graph")]
#[must_use]
pub fn about_reply(known: &Known, ranked: bool) -> Value {
    match known {
        Known::NoEntity => json!({"view": "about", "outcome": "no_entity"}),
        Known::Entity { name, rows, more } => {
            let rows: Vec<Value> = rows
                .iter()
                .map(|found| {
                    let mut row = row_as(&found.hit, ranked.then_some("score"));
                    row["role"] = json!(match found.role {
                        Role::Subject => "subject",
                        Role::Object => "object",
                        Role::Mentions => "mentions",
                    });
                    if found.outside {
                        row["outside"] = json!(true);
                    }
                    row
                })
                .collect();
            json!({"view": "about", "entity": name, "rows": rows, "more": more})
        }
    }
}

/// Why `duplicates` suggests to drop the older of two facts.
const WHY_OLDER: &str = "the two say the same thing; this removes the older";
/// Why `duplicates` suggests to drop the fact with the outside tag.
const WHY_OUTSIDE: &str = "the two say the same thing; this removes the one that holds outside \
                           text and keeps your own words";
/// Why `duplicates` suggests no edit to a block that held writes do not
/// guard.
const WHY_UNGUARDED: &str = "the fact to drop is in a block that held writes do not guard, so \
                             the view suggests no edit to it";
/// Why `duplicates` suggests no edit when another entry holds the text.
const WHY_INSIDE: &str = "the text of the fact to drop is part of another entry of its block, \
                          so a remove cannot name it alone; edit them by hand";

/// The current entries of each block of the facts.
pub type Blocks = BTreeMap<String, Vec<String>>;

/// Whether `text` names one entry of `block` for the `memory` tool. The
/// tool finds an entry by a part of its text, and refuses a part that two
/// different entries hold.
fn names_one(blocks: &Blocks, block: &str, text: &str) -> bool {
    blocks.get(block).is_none_or(|entries| {
        entries
            .iter()
            .filter(|entry| entry.contains(text))
            .all(|entry| entry == text)
    })
}

/// The `memory` edit that removes one fact of `pair`, and why: the one with
/// the outside tag when only one has it, else the older. `blocks` holds
/// the current entries of each block. A fact of a block that held writes
/// do not guard gets no edit. Nor does a fact whose text is part of
/// another entry of its block, the other fact of the pair included: its
/// remove would match both.
#[must_use]
pub fn duplicate_suggest(pair: &Pair, blocks: &Blocks) -> (Option<MemoryOp>, &'static str) {
    let (drop, keep, why) = match (tagged(&pair.older.text), tagged(&pair.newer.text)) {
        (false, true) => (&pair.newer, &pair.older, WHY_OUTSIDE),
        (true, false) => (&pair.older, &pair.newer, WHY_OUTSIDE),
        _ => (&pair.older, &pair.newer, WHY_OLDER),
    };
    let Some(block) = drop.block.as_deref().filter(|block| guarded(block)) else {
        return (None, WHY_UNGUARDED);
    };
    let inside = drop.block == keep.block && keep.text.contains(drop.text.as_str());
    if inside || !names_one(blocks, block, &drop.text) {
        return (None, WHY_INSIDE);
    }
    let op = MemoryOp::Remove {
        block: block.to_owned(),
        old: drop.text.clone(),
    };
    (Some(op), why)
}

/// `op` as the JSON input of the `memory` tool, or null.
fn op_value(op: Option<&MemoryOp>) -> Value {
    op.and_then(|op| serde_json::to_value(op).ok())
        .unwrap_or(Value::Null)
}

/// The reply for the pairs of duplicates, with the current entries of each
/// block of the facts in `blocks`.
#[must_use]
pub fn duplicates_reply(pairs: &[Pair], more: usize, blocks: &Blocks) -> Value {
    let pairs: Vec<Value> = pairs
        .iter()
        .map(|pair| {
            let (suggest, why) = duplicate_suggest(pair, blocks);
            json!({
                "older": row_as(&pair.older, None),
                "newer": row_as(&pair.newer, None),
                "similarity": round(f64::from(pair.score)),
                "suggest": op_value(suggest.as_ref()),
                "why": why,
            })
        })
        .collect();
    json!({"view": "duplicates", "pairs": pairs, "more": more})
}

/// The reply for the shape of a topic.
#[must_use]
pub fn typical_reply(shape: &Shape) -> Value {
    json!({
        "view": "typical",
        "core": shape.core.iter().map(|hit| row_as(hit, Some("purity"))).collect::<Vec<_>>(),
        "outliers": shape.outliers.iter().map(|hit| row_as(hit, Some("purity"))).collect::<Vec<_>>(),
        "pool": shape.pool,
    })
}

/// The reply for the half-life of the facts.
#[must_use]
pub fn stale_reply(found: &Staleness) -> Value {
    let oldest: Vec<Value> = found
        .oldest
        .iter()
        .map(|old| {
            let mut row = row_as(&old.fact, None);
            row["age_days"] = json!(tenth(old.age_days));
            row["survival"] = old.survival.map_or(Value::Null, |s| json!(round(s)));
            row
        })
        .collect();
    json!({
        "view": "stale",
        "half_life_days": found.half_life_days.map(tenth),
        "quartiles_days": found.quartiles_days.map(|(low, high)| [tenth(low), tenth(high)]),
        "observations": found.observations,
        "changed": found.changed,
        "current": found.current,
        "insufficient_data": found.insufficient_data,
        "oldest": oldest,
        "more": found.more,
    })
}

/// The reply for an audit.
#[must_use]
pub fn audit_reply(found: &Audited) -> Value {
    let flags: Vec<Value> = found
        .flags
        .iter()
        .map(|flag| {
            let mut row = json!({
                "edge": match flag.edge {
                    Checked::Ends => "ends",
                    Checked::Replaces => "replaces",
                    Checked::Contradicts => "contradicts",
                },
                "from": row_as(&flag.from, None),
                "to": row_as(&flag.to, None),
                "similarity": round(f64::from(flag.similarity)),
                "at_least": round(f64::from(flag.threshold)),
                "suggest": op_value(flag.suggest.as_ref()),
                "why": flag.why,
            });
            if let Some(by) = &flag.by {
                row["by"] = row_as(by, None);
            }
            if let Some(origin) = flag.origin {
                row["origin"] = json!(match origin {
                    Origin::Pass => "pass",
                    Origin::Edit => "edit",
                });
            }
            row
        })
        .collect();
    json!({
        "view": "audit",
        "flags": flags,
        "more": found.more,
        "checked": found.checked,
        "unchecked": found.unchecked,
    })
}

/// The reply for the themes of the memory.
#[cfg(feature = "explore-copy")]
#[must_use]
pub fn themes_reply(map: &Map) -> Value {
    let themes: Vec<Value> = map
        .themes
        .iter()
        .map(|theme| {
            json!({
                "size": theme.size,
                "members": theme.members.iter().map(|hit| row_as(hit, Some("closeness"))).collect::<Vec<_>>(),
                "more": theme.more,
            })
        })
        .collect();
    json!({
        "view": "themes",
        "themes": themes,
        "pool": map.pool,
        "total": map.total,
        "sampled": map.total.is_some_and(|total| total > map.pool),
    })
}

/// The reply for the entities related to one entity.
#[cfg(all(feature = "explore-copy", feature = "entity-graph"))]
#[must_use]
pub fn related_reply(relation: &Relation) -> Value {
    match relation {
        Relation::NoEntity => json!({"view": "related", "outcome": "no_entity"}),
        Relation::Entity {
            name,
            rows,
            more,
            linked,
            hubs,
            hub_count,
        } => {
            let rows: Vec<Value> = rows
                .iter()
                .map(|row| {
                    json!({
                        "entity": row.name,
                        "strength": round(row.strength),
                        "shared": row.shared,
                        "via": row.via,
                        "bridges": row.bridges.iter().map(|hit| row_as(hit, None)).collect::<Vec<_>>(),
                    })
                })
                .collect();
            json!({
                "view": "related",
                "entity": name,
                "rows": rows,
                "more": more,
                "linked": linked,
                "hubs": hubs,
                "hub_count": hub_count,
            })
        }
    }
}

/// A distance in thousandths, or null.
#[cfg(feature = "explore-history")]
fn distance(value: Option<f32>) -> Value {
    value.map_or(Value::Null, |value| json!(round(f64::from(value))))
}

/// The reply for the drift of a topic.
#[cfg(feature = "explore-history")]
#[must_use]
pub fn drift_reply(found: &Drifted) -> Value {
    let buckets: Vec<Value> = found
        .buckets
        .iter()
        .map(|bucket| {
            json!({
                "end": crate::stamp::from_millis(bucket.end_ms).map_or(Value::Null, |at| {
                    json!(at.strftime("%Y-%m-%dT%H:%M:%SZ").to_string())
                }),
                "held": bucket.held,
                "entered": bucket.entered,
                "left": bucket.left,
                "step": distance(bucket.step),
                "centred": bucket.centred,
            })
        })
        .collect();
    let jumps: Vec<Value> = found
        .jumps
        .iter()
        .map(|jump| {
            json!({
                "end": crate::stamp::from_millis(jump.end_ms).map_or(Value::Null, |at| {
                    json!(at.strftime("%Y-%m-%dT%H:%M:%SZ").to_string())
                }),
                "distance": distance(Some(jump.distance)),
                "facts": jump.rows.iter().map(|hit| row_as(hit, None)).collect::<Vec<_>>(),
                "more": jump.more,
            })
        })
        .collect();
    json!({
        "view": "drift",
        "insufficient": found.insufficient,
        "pool": found.pool,
        "undated": found.undated,
        "outside": found.outside,
        "waiting": found.waiting,
        "buckets": buckets,
        "net": distance(found.net),
        "reach": distance(found.reach),
        "path": distance(found.path),
        "divergence": distance(found.divergence),
        "jumps": jumps,
    })
}

/// `ms` as an RFC 3339 time in UTC, or null when it is out of range.
#[cfg(feature = "explore-history")]
fn stamped(ms: i64) -> Value {
    crate::stamp::from_millis(ms).map_or(Value::Null, |at| {
        json!(at.strftime("%Y-%m-%dT%H:%M:%SZ").to_string())
    })
}

/// One list of a `changes` reply, each row through `row`.
#[cfg(feature = "explore-history")]
fn listed<T>(list: &Listed<T>, row: impl Fn(&T) -> Value) -> Value {
    json!({
        "rows": list.rows.iter().map(row).collect::<Vec<_>>(),
        "more": list.more,
    })
}

/// The reply for what changed between the two times of `asked`.
#[cfg(feature = "explore-history")]
#[must_use]
pub fn changes_reply(asked: &Changes, found: &Diff) -> Value {
    json!({
        "view": "changes",
        "since": stamped(asked.since_ms),
        "until": stamped(asked.until_ms),
        "held_since": found.held_since,
        "held_until": found.held_until,
        "undated": found.undated,
        "passed": found.passed,
        "added": listed(&found.added, |hit| row_as(hit, None)),
        "ended": listed(&found.ended, |ended| {
            let mut row = row_as(&ended.entry, None);
            row["ended"] = stamped(ended.ended_ms);
            if let Some(by) = &ended.ended_by {
                row["ended_by"] = json!(by);
            }
            row
        }),
        "changed": listed(&found.changed, |changed| {
            json!({
                "from": row_as(&changed.from, None),
                "to": row_as(&changed.to, None),
            })
        }),
    })
}

/// The reply for the memories that nothing ties together.
#[cfg(all(feature = "explore-copy", feature = "entity-graph"))]
#[must_use]
pub fn unlinked_reply(found: &Gaps) -> Value {
    let pairs: Vec<Value> = found
        .pairs
        .iter()
        .map(|gap| {
            json!({
                "newer": row_as(&gap.newer, None),
                "older": row_as(&gap.older, None),
                "similarity": round(f64::from(gap.similarity)),
            })
        })
        .collect();
    json!({
        "view": "unlinked",
        "pairs": pairs,
        "more": found.more,
        "duplicates": found.duplicates,
        "untied": found.untied,
        "hubs": found.hubs,
        "hub_count": found.hub_count,
        "pool": found.pool,
    })
}

/// Runs `view` on `stores` and gives the reply.
///
/// # Errors
///
/// Returns the error of the view.
pub async fn run(stores: &AletheiaStores, view: &View) -> Result<Value, AgentError> {
    Ok(match view {
        View::Thread(thread) => thread_reply(&stores.thread(thread).await?),
        #[cfg(feature = "entity-graph")]
        View::About(about) => about_reply(&stores.about(about).await?, about.topic.is_some()),
        View::Duplicates(duplicates) => {
            let (pairs, more) = stores.duplicates(duplicates).await?;
            let blocks: Blocks = MemoryStore::load(stores, &duplicates.scopes.facts)
                .await?
                .into_iter()
                .map(|block| (block.label, block.entries))
                .collect();
            duplicates_reply(&pairs, more, &blocks)
        }
        View::Typical(typical) => typical_reply(&stores.typical(typical).await?),
        View::Stale(stale) => stale_reply(&stores.stale(stale).await?),
        View::Audit(audit) => audit_reply(&stores.audit(audit).await?),
        #[cfg(feature = "explore-copy")]
        View::Themes(themes) => themes_reply(&stores.themes(themes).await?),
        #[cfg(all(feature = "explore-copy", feature = "entity-graph"))]
        View::Related(related) => related_reply(&stores.related(related).await?),
        #[cfg(all(feature = "explore-copy", feature = "entity-graph"))]
        View::Unlinked(unlinked) => unlinked_reply(&stores.unlinked(unlinked).await?),
        #[cfg(feature = "explore-history")]
        View::Drift(drift) => drift_reply(&stores.drift(drift).await?),
        #[cfg(feature = "explore-history")]
        View::Changes(changes) => changes_reply(changes, &stores.changes(changes).await?),
    })
}

/// The time now, in epoch milliseconds.
fn now_ms() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

/// The description of the tool, with the views of this build.
fn description() -> String {
    let mut text = String::from(
        "Look at your memory in ways that `recall` cannot. It only reads, and shows current \
         entries only, unless a view says more. A fact with `outside: true` came from outside \
         text. Pick one `view`: `thread` follows a `topic` through your episodes and \
         facts: `inside` stays on the topic, oldest first, and `edge` is where it turns into \
         something else. ",
    );
    if cfg!(feature = "entity-graph") {
        text.push_str(
            "`about` lists what you know about one `entity` (a person, place or thing that your \
             facts name as `subject`, `object`, or that an episode `mentions`), best first for an \
             optional `topic`, else newest first. ",
        );
    }
    text.push_str(
        "`duplicates` finds facts that say the same thing twice, near an optional `topic` or \
         among your newest. `typical` gives the `core` of a `topic`, by `purity`, and the \
         `outliers` that stand apart from it, if any. `stale` gives how many days a fact lasts before you change or drop it \
         (`half_life_days`), and your oldest current facts with the chance that a fact of that \
         age still stands. `audit` checks the links between your entries: a fact that ended or \
         replaced another, and two findings marked as a dispute. It lists each link whose two \
         ends share little meaning (`similarity` below `at_least`), newest first; `by` is the \
         fact that now stands for an ended one. A row of `duplicates` or `audit` can carry a \
         `suggest`: the input of one `memory` call that fixes it, with `why`. Send it with the \
         `memory` tool only if you agree.",
    );
    if cfg!(feature = "explore-copy") {
        text.push_str(
            " `themes` groups your newest entries, or those near an optional `topic`, into \
             `count` themes: each theme lists its `members` closest to its centre first, by \
             `closeness`, with its `size`; `sampled: true` means the `pool` held only your newest \
             `pool` of `total` entries.",
        );
    }
    if cfg!(feature = "explore-history") {
        text.push_str(
            " `drift` follows what your memory held about a `topic` over time, ended facts \
             included, in `buckets` from your oldest fact on it to now: each bucket gives the \
             facts `held` at its end, those that `entered` and `left`, and the `step` its centre \
             moved, as a cosine distance. `net` is the cosine distance of the last centre from \
             the first, and `divergence` how far now lies from the usual. `reach` and `path` are \
             Euclidean: `reach` is the straight line from the first centre to the last, and \
             `path` the whole way it went, equal to `reach` when the topic moved straight. Each \
             of `jumps` moved at least `threshold` from the jump before, with the `facts` that \
             came in since and still stand. Facts from outside text \
             never count, and `outside` says how many it left out. The times are when your \
             memory held a fact, not when it was true. `changes` says what your memory gained \
             and lost between `since` and `until`, by default in the last 7 days: `added` and \
             `ended` entries, and `changed` ones with their words `from` before `to` after. It \
             covers facts, notes, ideas, goals, skills and scripts, and it does show entries \
             that ended (`current: false`). `ended_by` is the newer fact that made one false, \
             `passed` counts the versions that came and went in between, and `undated` the \
             entries that may be newer than `since`. Use it for what is new, or what you \
             dropped.",
        );
    }
    if cfg!(all(feature = "explore-copy", feature = "entity-graph")) {
        text.push_str(
            " `unlinked` lists pairs of your newest facts and episodes that are close in \
             meaning (`similarity` at least `threshold`) but that nothing ties together: no \
             shared entity, no shared run, and neither is the run of the other. Such a pair may \
             name one thing twice, or miss a fact that links them. `duplicates` counts the pairs \
             of facts close enough for the `duplicates` view, `untied` the memories that name no \
             entity or hold outside text, and `hubs` the entities that tie almost everything, \
             which count as no tie.",
        );
    }
    if cfg!(all(feature = "explore-copy", feature = "entity-graph")) {
        text.push_str(
            " `related` lists the entities that share neighbours with one `entity` in your facts, \
             but no fact with it: each row gives its `strength` (more and rarer shared \
             neighbours score higher; not a probability), how many it `shared`, the shared \
             neighbours `via`, and the `bridges` facts that join them. `linked` counts the \
             entities that already share a fact with it. A `hubs` entity links almost \
             everything, so it is no path and never a row.",
        );
    }
    text
}

/// The largest `pool` of any view of this build.
const fn max_pool() -> u64 {
    #[cfg(feature = "explore-copy")]
    {
        themes_limits::MAX_POOL
    }
    #[cfg(not(feature = "explore-copy"))]
    {
        typical_limits::MAX_POOL
    }
}

/// The input schema of the tool, with the keys of the views of this build.
fn schema() -> Value {
    #[cfg_attr(
        not(feature = "explore-copy"),
        expect(
            unused_mut,
            reason = "only the views on a copy and of the history add a key"
        )
    )]
    let mut schema = json!({
        "type": "object",
        "properties": {
            "view": {"type": "string", "enum": VIEWS, "description": "What to look at."},
            "topic": {"type": "string", "description": "The topic, in your own words. Needed by `thread` and `typical`."},
            "entity": {"type": "string", "description": "The name for `about` and `related`."},
            "limit": {"type": "integer", "minimum": 1, "maximum": MAX_ROWS, "description": "The most rows of each list. Default 10, and 3 for `typical` and `themes`."},
            "depth": {"type": "integer", "minimum": thread_limits::MIN_DEPTH, "maximum": thread_limits::MAX_DEPTH, "description": "`thread`: the most hops. Default 3."},
            "threshold": {"type": "number", "minimum": 0, "maximum": 1, "description": "`thread`: how close a node stays on the topic, default 0.5. `duplicates`: how close two facts are, default 0.92. `audit`: how alike the two ends of a link must be, from 0.2 to 0.9; default 0.5, and 0.4 for a replace."},
            "pool": {"type": "integer", "minimum": typical_limits::MIN_POOL, "maximum": max_pool(), "description": "`typical`: the nodes to shape. Default 20."},
        },
        "required": ["view"],
    });
    #[cfg(feature = "explore-copy")]
    {
        schema["properties"]["count"] = json!({
            "type": "integer",
            "minimum": themes_limits::MIN_COUNT,
            "maximum": themes_limits::MAX_COUNT,
            "description": "`themes`: the most themes. Default 4.",
        });
        schema["properties"]["pool"]["description"] = json!(
            "`typical`: the nodes to shape, at most 50, default 20. `themes`: the entries to \
             group, from 10, default 300."
        );
    }
    #[cfg(feature = "explore-history")]
    {
        schema["properties"]["buckets"] = json!({
            "type": "integer",
            "minimum": drift_limits::MIN_BUCKETS,
            "maximum": drift_limits::MAX_BUCKETS,
            "description": "`drift`: the spans of time to compare. Default 6.",
        });
        schema["properties"]["since"] = json!({
            "type": "string",
            "description": "`changes`: the first time, RFC 3339 or a date (its start, in UTC). Default 7 days before `until`.",
        });
        schema["properties"]["until"] = json!({
            "type": "string",
            "description": "`changes`: the second time, RFC 3339 or a date (its end, in UTC). Default now.",
        });
        schema["properties"]["pool"]["description"] = json!(
            "`typical`: the nodes to shape, at most 50, default 20. `themes`: the entries to \
             group, from 10, default 300. `drift`: the facts nearest the topic, from 10 to \
             1000, default 200."
        );
        schema["properties"]["topic"]["description"] =
            json!("The topic, in your own words. Needed by `thread`, `typical` and `drift`.");
        schema["properties"]["limit"]["description"] = json!(
            "The most rows of each list. Default 10, and 3 for `typical`, `themes` and each \
             jump of `drift`."
        );
        schema["properties"]["threshold"]["description"] = json!(
            "`thread`: how close a node stays on the topic, default 0.5. `duplicates`: how \
             close two facts are, default 0.92. `audit`: how alike the two ends of a link must \
             be, from 0.2 to 0.9; default 0.5, and 0.4 for a replace. `drift`: the distance \
             that makes a jump, from 0.01, default 0.1."
        );
    }
    #[cfg(all(feature = "explore-copy", feature = "entity-graph"))]
    for (key, more) in [
        (
            "threshold",
            " `unlinked`: how close two memories are, from 0.5 to 0.99, default 0.75.",
        ),
        (
            "pool",
            " `unlinked`: the newest facts and episodes to compare, from 10 to 500, default 200.",
        ),
    ] {
        let text = schema["properties"][key]["description"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        schema["properties"][key]["description"] = json!(format!("{text}{more}"));
    }
    schema
}

/// The `explore` tool over `stores`, for the assistant of `owner`. Each
/// call runs `refresh` first, so the mirrors are level with `memory.db`.
#[must_use]
pub fn tool(
    stores: &Arc<AletheiaStores>,
    owner: &str,
    refresh: Option<Arc<dyn crate::mirror::Refresh>>,
) -> Arc<dyn Tool> {
    let stores = Arc::clone(stores);
    let scope = crate::recall::scope_of(owner);
    FnTool::new("explore", description(), schema(), move |input| {
        let stores = Arc::clone(&stores);
        let scope = scope.clone();
        let refresh = refresh.clone();
        async move {
            let view = parse(&input, &scope, now_ms()).map_err(as_refusal)?;
            if let Some(refresh) = &refresh {
                refresh.refresh().await;
            }
            run(&stores, &view).await.map_err(as_refusal)
        }
    })
    .effect(ToolEffect::ReadOnly)
    .idempotent()
    .label(labels::UNTRUSTED_INPUT)
    .shared()
}

#[cfg(test)]
mod tests;
