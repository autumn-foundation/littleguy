//! The prompt requests of the daemon (ADR `a-prompt-edit-proves-itself`):
//! the cases, a case drafted from a wrong reply, a start of a run, a measure
//! of a text of the owner and the runs. The runs themselves go on beside the loop, in
//! `crate::prompt_evals`. Every request here is the owner's.

use anyhow::{Result, bail};
use autumn_harvest_agent::ProfileOverlay;
use littleguy_core::coach::MAX_TEXT_BYTES;
use littleguy_core::config::OptimizeConfig;
use littleguy_core::prompt_gate::{self, Side};
use littleguy_core::skill_gate::{self, Check, EvalCase};
use littleguy_core::{MessageId, RefineConfig};
use littleguy_stores::SqliteStores;
use littleguy_stores::prompt_evals::{OPTIMIZE, PromptCase, PromptRun};

use super::Daemon;
use crate::prompt_evals::{self, MAX_SURVIVORS, OWNER};
use crate::protocol::{
    PromptCaseEntry, PromptEstimate, PromptRunEntry, PromptTrialEntry, Request, Response,
};

/// The runs that the listing shows.
const LISTED_RUNS: u32 = 20;

/// The recent trials whose mean cost the estimate shows.
pub(super) const COSTED_TRIALS: u32 = 50;

/// The id prefix of the read-only cases of skills.
const SKILL_PREFIX: &str = "skill:";

/// Why a second run cannot start.
const RUN_OPEN: &str = "a prompt run is open already: wait for it to end";

/// The system prompt of a case drafted from a wrong reply.
const DRAFT_SYSTEM: &str = "The owner of an assistant marked a reply as wrong. Write one to \
     three checks that a right answer to the same message passes and the wrong reply fails. \
     A check is {\"contains\": \"text\"}, which the answer must hold, or {\"absent\": \
     \"text\"}, which it must not, in any case. Keep each text short and literal. Answer with \
     a JSON array of checks only.";

impl Daemon {
    /// Runs one prompt request of the owner.
    ///
    /// # Errors
    ///
    /// Returns an error when the store or the model fails.
    pub(super) async fn prompt_request(&mut self, request: Request) -> Result<Response> {
        let stores = self.kit.stores()?;
        let optimize = self.kit.config.refine.as_ref().map(RefineConfig::optimize);
        let now = jiff::Timestamp::now().as_millisecond();
        Ok(match request {
            Request::PromptCases => listing(&stores, optimize)?,
            Request::PromptCasePut { id, task, checks } => {
                let case = EvalCase::new(task, checks);
                if let Some(refusal) = skill_gate::refusal("case", std::slice::from_ref(&case)) {
                    return Ok(Response::Error {
                        message: refusal.replace("case 1", "the case"),
                    });
                }
                let id = match id {
                    Some(id) if id.starts_with(SKILL_PREFIX) => {
                        bail!("case {id} belongs to a skill: change it with the skill")
                    }
                    Some(id) => id,
                    None => fresh_id(&stores, now)?,
                };
                stores.put_prompt_case(&PromptCase {
                    side: Side::of(&id).label().to_owned(),
                    task: case.task,
                    checks: serde_json::to_string(&case.checks)?,
                    source: String::from(OWNER),
                    created_ms: now,
                    id,
                })?;
                listing(&stores, optimize)?
            }
            Request::PromptCaseDelete { id } => {
                if id.starts_with(SKILL_PREFIX) {
                    bail!("case {id} belongs to a skill: retire the skill to drop it");
                }
                if !stores.delete_prompt_case(&id)? {
                    bail!("no prompt case {id}");
                }
                listing(&stores, optimize)?
            }
            Request::PromptCaseDraft { task, reply, why } => {
                let Some(refine) = self.refine.clone() else {
                    bail!("the refine loop is off: add a [refine] section to the config");
                };
                let brief = serde_json::json!({
                    "message": task,
                    "wrong_reply": reply,
                    "what_was_wrong": why,
                });
                let answer = refine
                    .ask(DRAFT_SYSTEM, &serde_json::to_string_pretty(&brief)?)
                    .await?;
                let checks = drafted_checks(&answer);
                let case = EvalCase::new(task, checks);
                if let Some(refusal) = skill_gate::refusal("case", std::slice::from_ref(&case)) {
                    bail!(
                        "the draft is not a case: {}",
                        refusal.replace("case 1", "the case")
                    );
                }
                Response::PromptCaseDraft {
                    task: case.task,
                    checks: case.checks,
                }
            }
            Request::PromptOptimize { key } => {
                queue_optimize(&stores, optimize, self.refine.is_some(), key.as_ref(), now)?
            }
            Request::PromptMeasure { system, key } => {
                let running = self.kit.config.system.clone();
                let active = match self.refine.clone() {
                    Some(refine) => Some(refine.active_overlay().await?),
                    None => None,
                };
                queue_measure(
                    &stores,
                    optimize,
                    active.as_ref(),
                    &running,
                    &system,
                    key.as_ref(),
                    now,
                )?
            }
            Request::PromptRun { id } => shown(&stores, id)?,
            other => bail!("not a prompt request: {other:?}"),
        })
    }
}

/// The run `id`, with its report and its trials.
fn shown(stores: &SqliteStores, id: i64) -> Result<Response> {
    let Some(run) = stores.prompt_run(id)? else {
        bail!("no prompt run {id}");
    };
    let trials = stores
        .prompt_trials(id)?
        .into_iter()
        .map(|trial| PromptTrialEntry {
            case_id: trial.case_id,
            arm: trial.arm,
            side: trial.side,
            round: trial.round,
            score: trial.score,
            status: trial.status,
            ms: trial.ms,
        })
        .collect();
    Ok(Response::PromptRun {
        report: run.report.clone(),
        run: Box::new(entry(run)),
        trials,
    })
}

/// Queues a measure of `system` (ADR `an-owner-edit-is-measured`). `active`
/// is the overlay that runs, or `None` with the refine loop off. `running`
/// is the system prompt of the config. The alert of the active edit stays,
/// since this run does not test it.
///
/// # Errors
///
/// Returns an error when the run cannot start or the store fails.
fn queue_measure(
    stores: &SqliteStores,
    optimize: Option<OptimizeConfig>,
    active: Option<&ProfileOverlay>,
    running: &str,
    system: &str,
    key: Option<&MessageId>,
    now: i64,
) -> Result<Response> {
    if let Some(key) = key
        && let Some(id) = stores.keyed_prompt_run(key.as_str())?
    {
        return Ok(Response::PromptRunQueued { id });
    }
    if let Some(why) = off(optimize, active.is_some()) {
        bail!(why);
    }
    if system.trim().is_empty() {
        bail!("the text to measure is empty");
    }
    if system.len() > MAX_TEXT_BYTES {
        bail!(
            "the text has {} bytes, over the cap of {MAX_TEXT_BYTES}",
            system.len()
        );
    }
    if active.is_some_and(|active| active.system.is_some()) {
        bail!(prompt_evals::PROMPT_ACTIVE);
    }
    if system.trim() == running.trim() {
        bail!("this text runs already, so there is no edit to measure");
    }
    if let Some(why) = too_few_held_out(side_counts(stores)?.1) {
        bail!(why);
    }
    let config = optimize.unwrap_or_default();
    let Some(id) = prompt_evals::queue_measure(stores, &config, system, key, now)? else {
        bail!(RUN_OPEN);
    };
    Ok(Response::PromptRunQueued { id })
}

/// Queues an optimize run of the owner. A new run answers the alert of a
/// prompt edit that no longer helps. A request with the key of an earlier
/// run gets that run, also after that run ends (issue 313).
///
/// # Errors
///
/// Returns an error when the run cannot start or the store fails.
fn queue_optimize(
    stores: &SqliteStores,
    optimize: Option<OptimizeConfig>,
    refine_on: bool,
    key: Option<&MessageId>,
    now: i64,
) -> Result<Response> {
    if let Some(key) = key
        && let Some(id) = stores.keyed_prompt_run(key.as_str())?
    {
        // A retry skips the gate. It does not clear the alert.
        return Ok(Response::PromptRunQueued { id });
    }
    if let Some(blocked) = blocked(stores, optimize, refine_on)? {
        bail!(blocked);
    }
    let config = optimize.unwrap_or_default();
    let Some(id) = prompt_evals::queue(stores, &config, OPTIMIZE, OWNER, key, now)? else {
        bail!(RUN_OPEN);
    };
    stores.clear_prompt_alert()?;
    Ok(Response::PromptRunQueued { id })
}

/// The cases, the newest runs and the size of the next run.
fn listing(stores: &SqliteStores, optimize: Option<OptimizeConfig>) -> Result<Response> {
    let cases: Vec<PromptCaseEntry> = prompt_evals::cases(stores)?
        .into_iter()
        .map(|case| PromptCaseEntry {
            read_only: case.id.starts_with(SKILL_PREFIX),
            checks: serde_json::from_str::<Vec<Check>>(&case.checks).unwrap_or_default(),
            id: case.id,
            task: case.task,
            side: case.side,
            source: case.source,
        })
        .collect();
    let count = |side: Side| {
        let n = cases
            .iter()
            .filter(|case| case.side == side.label())
            .count();
        u32::try_from(n).unwrap_or(u32::MAX)
    };
    let (train, held_out) = (count(Side::Train), count(Side::HeldOut));
    let config = optimize.unwrap_or_default();
    let survivors = u64::try_from(MAX_SURVIVORS).unwrap_or(2);
    let trials = u64::from(config.trials)
        * (u64::from(train) * (1 + u64::from(config.k)) + u64::from(held_out) * (1 + survivors));
    let estimate = PromptEstimate {
        train,
        held_out,
        trials,
        mean_trial_usd_micros: stores.prompt_trial_mean_cost(COSTED_TRIALS)?,
        max_trials: config.max_trials,
        blocked: blocked_by(optimize, true, train, held_out),
        measure_trials: u64::from(config.trials) * u64::from(held_out) * 2,
        measure_blocked: off(optimize, true).or_else(|| too_few_held_out(held_out)),
    };
    let runs = stores
        .prompt_runs(LISTED_RUNS)?
        .into_iter()
        .map(entry)
        .collect();
    Ok(Response::PromptCases {
        cases,
        runs,
        estimate: Box::new(estimate),
    })
}

/// Why a run cannot start now, if it cannot.
fn blocked(
    stores: &SqliteStores,
    optimize: Option<OptimizeConfig>,
    has_refine: bool,
) -> Result<Option<String>> {
    let (train, held_out) = side_counts(stores)?;
    Ok(blocked_by(optimize, has_refine, train, held_out))
}

/// The train cases and the held-out cases.
fn side_counts(stores: &SqliteStores) -> Result<(u32, u32)> {
    let cases = prompt_evals::cases(stores)?;
    let count = |side: Side| {
        let n = cases
            .iter()
            .filter(|case| Side::from_label(&case.side) == Some(side))
            .count();
        u32::try_from(n).unwrap_or(u32::MAX)
    };
    Ok((count(Side::Train), count(Side::HeldOut)))
}

fn blocked_by(
    optimize: Option<OptimizeConfig>,
    has_refine: bool,
    train: u32,
    held_out: u32,
) -> Option<String> {
    off(optimize, has_refine).or_else(|| prompt_gate::too_few(to_usize(train), to_usize(held_out)))
}

/// Why no run of any kind can start with this config, if none can.
fn off(optimize: Option<OptimizeConfig>, has_refine: bool) -> Option<String> {
    let Some(config) = optimize.filter(|_| has_refine) else {
        return Some(String::from(
            "the refine loop is off: add a [refine] section to the config",
        ));
    };
    (!config.on)
        .then(|| String::from("the prompt optimizer is off: set [refine.optimize] on = true"))
}

fn too_few_held_out(held_out: u32) -> Option<String> {
    prompt_gate::too_few_held_out(to_usize(held_out))
}

fn to_usize(n: u32) -> usize {
    usize::try_from(n).unwrap_or(usize::MAX)
}

/// A new case id that no case has.
fn fresh_id(stores: &SqliteStores, now_ms: i64) -> Result<String> {
    let taken: Vec<String> = stores
        .prompt_cases()?
        .into_iter()
        .map(|case| case.id)
        .collect();
    let base = format!("case-{now_ms}");
    let id = (0..u32::MAX)
        .map(|n| {
            if n == 0 {
                base.clone()
            } else {
                format!("{base}-{n}")
            }
        })
        .find(|id| !taken.contains(id))
        .unwrap_or(base);
    Ok(id)
}

/// The checks in the answer of a draft: the first JSON array in it.
fn drafted_checks(answer: &str) -> Vec<Check> {
    let (Some(start), Some(end)) = (answer.find('['), answer.rfind(']')) else {
        return Vec::new();
    };
    answer
        .get(start..=end)
        .and_then(|json| serde_json::from_str::<Vec<serde_json::Value>>(json).ok())
        .unwrap_or_default()
        .into_iter()
        .filter_map(|value| serde_json::from_value::<Check>(value).ok())
        .take(skill_gate::MAX_CHECKS)
        .collect()
}

pub(super) fn entry(run: PromptRun) -> PromptRunEntry {
    PromptRunEntry {
        id: run.id,
        kind: run.kind,
        skill: run.skill,
        reason: run.reason,
        state: run.state,
        trials: run.trials,
        margin: run.margin,
        k: run.k,
        note: run.note,
        version: run.version,
        created_ms: run.created_ms,
        finished_ms: run.finished_ms,
    }
}

#[cfg(test)]
mod tests;
