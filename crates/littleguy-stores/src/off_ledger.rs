//! The model calls that the cost ledger of the runtime does not hold.
//!
//! A skill trial and a prompt trial run on their own temporary database.
//! A vet and a task skill call the model outside a run. The ledger misses
//! each of these calls, so a store keeps their usage. The spend and the
//! diary both read [`ALL`], so a new store reaches both (ADR
//! `the-owner-reads-the-diary`).

use autumn_harvest_agent::AgentError;
use rusqlite::params;

use super::SqliteStores;

/// The model calls of one trial or one store, for one model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrialUsage {
    /// The model.
    pub model: String,
    /// The calls.
    pub calls: u64,
    /// The input tokens.
    pub input_tokens: u64,
    /// The output tokens.
    pub output_tokens: u64,
    /// The cost of the priced calls, in micro dollars.
    pub cost_usd_micros: u64,
    /// The calls with no price.
    pub unpriced: u64,
}

/// A store of model calls outside the cost ledger.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OffLedger {
    /// The name that the spend shows after the model.
    pub label: &'static str,
    /// A select of the rows since `?1`, one per call or per batch of
    /// calls, with the columns `at_ms`, `model`, `calls`, `input_tokens`,
    /// `output_tokens`, `cost_usd_micros` and `unpriced`.
    rows: &'static str,
}

/// The calls of the eval trials of skills (ADR `a-skill-proves-its-gain`).
#[cfg(feature = "skills")]
pub const SKILL_EVALS: OffLedger = OffLedger {
    label: "skill evals",
    rows: "SELECT at_ms, model, calls, input_tokens, output_tokens, cost_usd_micros, \
           unpriced FROM skill_trial_usage WHERE at_ms >= ?1",
};

/// The calls of the trials of the prompt optimizer (ADR
/// `a-prompt-edit-proves-itself`).
#[cfg(feature = "prompts")]
pub const PROMPT_EVALS: OffLedger = OffLedger {
    label: "prompt evals",
    rows: "SELECT at_ms, model, calls, input_tokens, output_tokens, cost_usd_micros, \
           unpriced FROM prompt_trial_usage u WHERE at_ms >= ?1 AND NOT EXISTS \
           (SELECT 1 FROM prompt_trials t JOIN prompt_runs r ON r.id = t.run \
            WHERE t.id = u.trial AND r.skill IS NOT NULL)",
};

/// The calls of the trials that improve a kept skill (ADR
/// `a-kept-skill-improves`).
#[cfg(feature = "prompts")]
pub const SKILL_IMPROVE: OffLedger = OffLedger {
    label: "skill improve",
    rows: "SELECT at_ms, model, calls, input_tokens, output_tokens, cost_usd_micros, \
           unpriced FROM prompt_trial_usage u WHERE at_ms >= ?1 AND EXISTS \
           (SELECT 1 FROM prompt_trials t JOIN prompt_runs r ON r.id = t.run \
            WHERE t.id = u.trial AND r.skill IS NOT NULL)",
};

/// The vet calls, one per row. A vet with no model made no call (ADR
/// `a-skill-is-vetted-for-its-use`).
#[cfg(feature = "skills")]
pub const SKILL_VETS: OffLedger = OffLedger {
    label: "skill vet",
    rows: "SELECT at_ms, model, 1 AS calls, COALESCE(input_tokens, 0) AS input_tokens, \
           COALESCE(output_tokens, 0) AS output_tokens, \
           COALESCE(cost_usd_micros, 0) AS cost_usd_micros, \
           cost_usd_micros IS NULL AS unpriced FROM skill_vets \
           WHERE at_ms >= ?1 AND model <> ''",
};

/// The writing calls of task skills, one per row (ADR
/// `a-metaskill-writes-the-skill`).
#[cfg(feature = "skills")]
pub const TASK_SKILLS: OffLedger = OffLedger {
    label: "task skills",
    rows: "SELECT at_ms, model, 1 AS calls, COALESCE(input_tokens, 0) AS input_tokens, \
           COALESCE(output_tokens, 0) AS output_tokens, \
           COALESCE(cost_usd_micros, 0) AS cost_usd_micros, \
           cost_usd_micros IS NULL AS unpriced FROM task_skills WHERE at_ms >= ?1",
};

/// Every store of this build, in the order that the spend shows them.
pub const ALL: &[OffLedger] = &[
    #[cfg(feature = "skills")]
    SKILL_EVALS,
    #[cfg(feature = "prompts")]
    PROMPT_EVALS,
    #[cfg(feature = "prompts")]
    SKILL_IMPROVE,
    #[cfg(feature = "skills")]
    SKILL_VETS,
    #[cfg(feature = "skills")]
    TASK_SKILLS,
];

/// The rows of `stores` in one select, each with the column `store`, its
/// place in `stores`.
fn rows_of(stores: &[OffLedger]) -> String {
    stores
        .iter()
        .enumerate()
        .map(|(place, store)| format!("SELECT {place} AS store, * FROM ({})", store.rows))
        .collect::<Vec<_>>()
        .join(" UNION ALL ")
}

impl SqliteStores {
    /// The calls of `stores` since `since_ms`, one row per store and
    /// model, with the label of its store. The rows come in the order of
    /// `stores`, and in each store the most expensive first.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn off_ledger_spend(
        &self,
        stores: &[OffLedger],
        since_ms: i64,
    ) -> Result<Vec<(&'static str, TrialUsage)>, AgentError> {
        if stores.is_empty() {
            return Ok(Vec::new());
        }
        self.read(|conn| {
            let mut statement = conn.prepare(&format!(
                "SELECT store, model, SUM(calls), SUM(input_tokens), SUM(output_tokens), \
                 SUM(cost_usd_micros), SUM(unpriced) FROM ({}) \
                 GROUP BY store, model ORDER BY store, 6 DESC, model",
                rows_of(stores)
            ))?;
            let rows = statement.query_map(params![since_ms], |row| {
                let n = |i: usize| row.get::<_, i64>(i).map(|n| u64::try_from(n).unwrap_or(0));
                let place = usize::try_from(row.get::<_, i64>(0)?).unwrap_or(usize::MAX);
                let label = stores.get(place).map_or("", |store| store.label);
                Ok((
                    label,
                    TrialUsage {
                        model: row.get(1)?,
                        calls: n(2)?,
                        input_tokens: n(3)?,
                        output_tokens: n(4)?,
                        cost_usd_micros: n(5)?,
                        unpriced: n(6)?,
                    },
                ))
            })?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// The calls of `stores` since `since_ms` in slots of `slot_ms`, the
    /// oldest first, as `(start_ms, calls, cost_usd_micros, unpriced)`.
    /// The diary adds them to the days of the owner.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn off_ledger_slots(
        &self,
        stores: &[OffLedger],
        since_ms: i64,
        slot_ms: i64,
    ) -> Result<Vec<(i64, u64, u64, u64)>, AgentError> {
        if stores.is_empty() {
            return Ok(Vec::new());
        }
        self.read(|conn| {
            let mut statement = conn.prepare(&format!(
                "SELECT at_ms / ?2 * ?2, SUM(calls), SUM(cost_usd_micros), SUM(unpriced) \
                 FROM ({}) GROUP BY 1 ORDER BY 1",
                rows_of(stores)
            ))?;
            let rows = statement.query_map(params![since_ms, slot_ms.max(1)], |row| {
                let n = |i: usize| row.get::<_, i64>(i).map(|n| u64::try_from(n).unwrap_or(0));
                Ok((row.get(0)?, n(1)?, n(2)?, n(3)?))
            })?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }
}

#[cfg(test)]
mod tests;
