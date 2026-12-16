//! `stale`: how long a fact lasts, through the Kaplan-Meier estimator of
//! AletheiaDB, and the oldest current facts.
//!
//! Each version of each fact of the scope is one observation. An ended
//! version lived from its add time to its end: an event. A current version
//! is censored at its age. A fact of the move from `memory.db` has no add
//! time, so it is left out. The half-life is the age by which half of the
//! versions changed or went.
//!
//! An end is a correction or a clean-up. So the view says "changed or
//! dropped", never "wrong".

use autumn_harvest_agent::AgentError;
use autumn_plugin_aletheiadb::aletheiadb::experimental::half_life::{
    Cohort, Observation, summarize_with_curve,
};
use autumn_plugin_aletheiadb::{AletheiaDbError, NodeView};
use littleguy_core::recall_window::Window;

use super::super::graph::{FACT, find_all, flag, int};
use super::super::recall::keep;
use super::{AletheiaStores, Recall, RecallKind, Recalled, agent};

/// The fewest observations of a half-life. Fewer is noise.
pub const MIN_OBSERVATIONS: usize = 20;

/// Milliseconds in a day.
const DAY_MS: f64 = 86_400_000.0;

/// One `stale` query.
#[derive(Debug, Clone)]
pub struct Stale {
    /// The scope of the facts. Its query, limit, kinds and time are not
    /// read.
    pub scopes: Recall,
    /// The most old facts to list.
    pub limit: usize,
    /// The time of the call, in epoch milliseconds.
    pub now_ms: i64,
}

/// How long the facts of a scope last.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Staleness {
    /// The age by which half of the versions changed or went, in days.
    /// `None` with too few observations, or when fewer than half ever
    /// changed.
    pub half_life_days: Option<f64>,
    /// The ages by which a quarter and three quarters changed or went, in
    /// days, when the curve reaches both.
    pub quartiles_days: Option<(f64, f64)>,
    /// The versions with an add time.
    pub observations: usize,
    /// The versions that ended.
    pub changed: usize,
    /// The versions that stand now.
    pub current: usize,
    /// Whether there were fewer than [`MIN_OBSERVATIONS`].
    pub insufficient_data: bool,
    /// The oldest current facts, the oldest first, each with its age in
    /// days and the chance that a version of that age still stands.
    pub oldest: Vec<Old>,
    /// The current facts past the limit.
    pub more: usize,
}

/// One old current fact.
#[derive(Debug, Clone, PartialEq)]
pub struct Old {
    /// The fact.
    pub fact: Recalled,
    /// Its age in days.
    pub age_days: f64,
    /// The chance that a version of that age still stands, from 0 to 1, or
    /// `None` with too few observations.
    pub survival: Option<f64>,
}

#[expect(
    clippy::cast_precision_loss,
    reason = "an age in milliseconds fits an f64 to the millisecond for 285 000 years"
)]
fn days(ms: i64) -> f64 {
    ms as f64 / DAY_MS
}

fn micros(ms: i64) -> i64 {
    ms.max(0).saturating_mul(1_000)
}

impl AletheiaStores {
    /// The half-life of the facts of `stale`, and its oldest current facts.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot read.
    pub async fn stale(&self, stale: &Stale) -> Result<Staleness, AgentError> {
        let scope = stale.scopes.facts.as_str().to_owned();
        let facts: Vec<NodeView> = self
            .db
            .read(move |tx| find_all(tx, FACT, "scope", &scope))
            .await
            .map_err(|e: AletheiaDbError| agent(&e))?;
        let now = stale.now_ms;
        let mut observations = Vec::with_capacity(facts.len());
        let mut current = Vec::new();
        for node in &facts {
            if flag(node, "undated") {
                continue;
            }
            let added = int(node, "added_ms");
            match node
                .properties
                .get("ended_ms")
                .and_then(serde_json::Value::as_i64)
            {
                Some(ended) => observations.push(Observation::event(micros(ended - added))),
                None => {
                    observations.push(Observation::censored(micros(now - added)));
                    let kinds = [RecallKind::Fact];
                    if let Some(hit) = keep(node, 1.0, Window::Now, &stale.scopes, &kinds) {
                        current.push((now - added, hit));
                    }
                }
            }
        }
        let (stats, curve) = summarize_with_curve(
            Cohort::NodeLabel(FACT.to_owned()),
            &observations,
            MIN_OBSERVATIONS,
        );
        current.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.text.cmp(&b.1.text)));
        let more = current.len().saturating_sub(stale.limit);
        let oldest = current
            .into_iter()
            .take(stale.limit)
            .map(|(age, fact)| Old {
                fact,
                age_days: days(age),
                survival: (!stats.insufficient_data).then(|| curve.survival_at(micros(age))),
            })
            .collect();
        let to_days = |d: std::time::Duration| d.as_secs_f64() / 86_400.0;
        Ok(Staleness {
            half_life_days: stats.half_life.map(to_days),
            quartiles_days: stats.iqr.map(|(low, high)| (to_days(low), to_days(high))),
            observations: stats.observation_count,
            changed: stats.event_count,
            current: stats.censored_count,
            insufficient_data: stats.insufficient_data,
            oldest,
            more,
        })
    }
}
