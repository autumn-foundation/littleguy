//! The runs that improve a kept skill, for the owner (ADR
//! `a-kept-skill-improves`).
//!
//! `skill_improvements` lists what a run of each skill would learn from,
//! what it costs and why it cannot start. `improve_skill` starts one. Only
//! the owner sends it, so littleguy never starts a run by itself.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Result, bail};
use littleguy_core::SessionCaseId;
use littleguy_core::config::SkillsConfig;
use littleguy_core::prompt_gate::Side;
use littleguy_core::session_case::Kind;
use littleguy_stores::SqliteStores;
use littleguy_stores::prompt_evals::PromptRun;
use littleguy_stores::session_cases::CaseOf;

use super::Daemon;
use super::prompts::{COSTED_TRIALS, entry};
use crate::prompt_evals::{MAX_SURVIVORS, Report, improve};
use crate::protocol::{CaseUse, Request, Response, SkillImproveEntry};

/// The newest runs that the listing shows, and counts the uses of a case
/// in.
const LISTED_RUNS: u32 = 50;

/// Why a second run of one skill cannot start.
const RUN_OPEN: &str = "a run on this skill is open already: wait for it to end";

/// Why no run on any skill can start, or `None`.
fn off(config: &SkillsConfig, has_refine: bool) -> Option<String> {
    if !has_refine {
        return Some(String::from(
            "the refine loop is off: add a [refine] section to the config",
        ));
    }
    (!config.evals.on)
        .then(|| String::from("the skill evals are off: set [skills.evals] on = true"))
}

/// How many held-out judgements of the newest runs used each case from a
/// past message. The owner accepts what won there, so each use wears a
/// case out a little.
fn uses(reports: &[Report]) -> BTreeMap<SessionCaseId, u32> {
    let mut uses = BTreeMap::new();
    for report in reports.iter().filter(|report| !report.held_out.is_empty()) {
        for case in report
            .cases
            .iter()
            .filter(|case| case.side == Side::HeldOut)
        {
            if let Some(id) = improve::session_case_of(case) {
                *uses.entry(id).or_default() += 1;
            }
        }
    }
    uses
}

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// What a run on the skill `name` would learn from and cost.
fn estimate(
    stores: &SqliteStores,
    config: &SkillsConfig,
    dir: Option<&Path>,
    has_refine: bool,
    name: &str,
) -> Result<SkillImproveEntry> {
    let cases = improve::cases(stores, name)?;
    let on = |side: Side, real: bool| {
        let counted = cases.iter().filter(|case| {
            case.side == side && (!real || improve::session_case_of(case).is_some())
        });
        count(counted.count())
    };
    let runs = stores.improve_runs(Some(name), LISTED_RUNS)?;
    let last = runs.first().map_or(i64::MIN, |run| run.created_ms);
    let corrections = stores
        .session_cases(CaseOf::Skill(name))?
        .iter()
        .filter(|found| found.case.kind == Kind::Correction && found.created_ms > last)
        .count();
    let reports: Vec<Report> = runs
        .iter()
        .filter_map(|run| serde_json::from_str(&run.report).ok())
        .collect();
    let survivors = u64::try_from(MAX_SURVIVORS).unwrap_or(2);
    let train = u64::from(on(Side::Train, false)) * (1 + u64::from(config.improve.edits));
    let held_out = u64::from(on(Side::HeldOut, false)) * (1 + survivors);
    let blocked = match off(config, has_refine) {
        Some(why) => Some(why),
        None if runs.first().is_some_and(PromptRun::is_open) => Some(RUN_OPEN.to_owned()),
        None => improve::blocked(stores, dir, name)?,
    };
    Ok(SkillImproveEntry {
        name: name.to_owned(),
        train: on(Side::Train, true),
        held_out: on(Side::HeldOut, true),
        new_corrections: count(corrections),
        has_run: !runs.is_empty(),
        trials: u64::from(config.evals.trials) * (train + held_out),
        max_trials: config.improve.max_trials,
        mean_trial_usd_micros: stores.prompt_trial_mean_cost(COSTED_TRIALS)?,
        blocked,
        uses: uses(&reports)
            .into_iter()
            .map(|(case, runs)| CaseUse { case, runs })
            .collect(),
    })
}

/// The kept skills of `dir`, or the one named `only`, with their estimates
/// and their newest runs.
fn listing(
    stores: &SqliteStores,
    config: &SkillsConfig,
    dir: Option<&Path>,
    has_refine: bool,
    only: Option<&str>,
) -> Result<Response> {
    let mut names: Vec<String> = match dir {
        Some(dir) => crate::skills::load(dir)?
            .skills
            .into_iter()
            .map(|skill| skill.name)
            .filter(|name| only.is_none_or(|only| only == name))
            .collect(),
        None => Vec::new(),
    };
    if let Some(only) = only.filter(|_| names.is_empty()) {
        bail!("no kept skill has the name {only}");
    }
    names.sort();
    Ok(Response::SkillImprovements {
        skills: names
            .iter()
            .map(|name| estimate(stores, config, dir, has_refine, name))
            .collect::<Result<_>>()?,
        runs: stores
            .improve_runs(only, LISTED_RUNS)?
            .into_iter()
            .map(entry)
            .collect(),
    })
}

impl Daemon {
    /// Answers one request of the owner on the runs that improve a skill.
    pub(super) fn improve_request(&mut self, request: Request) -> Result<Response> {
        let stores = self.kit.stores()?;
        let config = &self.kit.config.skills.clone();
        let dir = self.skills_dir();
        let (dir, has_refine) = (dir.as_deref(), self.refine.is_some());
        let (name, key) = match request {
            Request::SkillImprovements { name } => {
                return listing(&stores, config, dir, has_refine, name.as_deref());
            }
            Request::ImproveSkill { name, key } => (name, key),
            other => bail!("not a request on a run of a skill: {other:?}"),
        };
        if let Some(key) = &key
            && let Some(id) = stores.keyed_prompt_run(key.as_str())?
        {
            return Ok(Response::PromptRunQueued { id });
        }
        if let Some(why) = off(config, has_refine) {
            bail!(why);
        }
        if let Some(why) = improve::blocked(&stores, dir, &name)? {
            bail!(why);
        }
        let now = jiff::Timestamp::now().as_millisecond();
        let (evals, improve) = (&config.evals, &config.improve);
        let Some(id) = improve::queue(&stores, evals, improve, &name, key.as_ref(), now)? else {
            bail!(RUN_OPEN);
        };
        Ok(Response::PromptRunQueued { id })
    }
}

#[cfg(test)]
mod tests;
