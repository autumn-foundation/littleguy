//! Merges of kept skills that do the same thing (ADR
//! `skills-consolidate-before-accept`, step 2).
//!
//! A cluster of `cluster_min` kept skills makes a merge due. The assistant
//! writes the merged skill with `propose_skill` and its `merge`, so the one
//! model call of the merge is the assistant's own turn. The draft names
//! each source, and the source sections that each of its sections
//! replaces. Its eval cases are the kept cases of every source, then its
//! own, up to [`MAX_MERGE_CASES`].
//!
//! The regression rule is mechanical. On every case of a source, no trial
//! with the merged skill may fall more than the margin below the kept mean
//! of that source. It is the margin rule of `skill_gate`, run per source.
//! An accept retires every source into `.retired/`. A decline records the
//! cluster, so no merge of the same skills is proposed again until one of
//! them changes.

use std::collections::BTreeSet;
use std::path::Path;

use anyhow::Result;
use autumn_harvest_agent::AgentError;
use littleguy_core::config::SkillConsolidateConfig;
use littleguy_core::skill_gate::{self, CaseScores, EvalCase};
use littleguy_stores::SqliteStores;
use littleguy_stores::skill_drafts::SkillDraft;
use littleguy_stores::skill_evals::{Arm, EvalRun, Trial};
use serde::{Deserialize, Serialize};

use crate::protocol::{MergeRow, MergeState, PendingMerge, SkillConsolidation};
use crate::skill_consolidate::Rival;

/// The most eval cases of a merge: the kept cases of its sources, then
/// the assistant's own.
pub const MAX_MERGE_CASES: usize = 15;

/// The most merges closed as `no_gain` that the review shows.
const FAILED_SHOWN: i64 = 5;

/// The sources of a merge draft and its evidence, as the draft keeps them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeOf {
    /// The digest of the cluster of the sources when the draft was written.
    pub cluster: String,
    /// The kept skills that the merge absorbs, in name order.
    pub sources: Vec<MergeSource>,
    /// For each eval case, the index of the source that it comes from.
    /// `None` marks a case of the assistant's own.
    pub case_sources: Vec<Option<usize>>,
    /// The sections of the merged text and the sources that each replaces.
    pub sections: Vec<MergeSection>,
    /// The ask of the owner, for a merge across agents. Its sources are
    /// named `agent/name`, and only those of this agent retire here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outside: Option<i64>,
}

impl MergeOf {
    /// The kept skills of this agent that the merge retires: every source
    /// of a merge here, and the sources of this agent of a merge across
    /// agents.
    #[must_use]
    pub fn local(&self) -> Vec<&str> {
        self.sources
            .iter()
            .filter_map(|source| match self.outside {
                None => Some(source.name.as_str()),
                Some(_) => source.here.as_deref(),
            })
            .collect()
    }
}

/// One kept skill that a merge absorbs.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeSource {
    /// Its name.
    pub name: String,
    /// The mean of its own kept run, the floor of its cases. `None` when
    /// it has no measured run, so its cases have no floor.
    pub kept_mean: Option<u32>,
    /// The agent that keeps it, for a merge across agents.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// Its name here, when a merge across agents absorbs a kept skill of
    /// this agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub here: Option<String>,
    /// When it applies, for a source of another agent, which has no
    /// record here.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub trigger: String,
    /// When not to use it, for a source of another agent.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub boundary: String,
    /// The text digest of a source of this agent in a merge across agents,
    /// as the ask sent it. An accept checks it, so a revision of the source
    /// after the ask stops the merge.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
}

/// One section of a merged text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MergeSection {
    /// Its heading path, such as `Deploy / Check`.
    pub heading: String,
    /// The sources whose sections it replaces.
    pub from: Vec<String>,
}

/// The `merge` of a `propose_skill` call.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MergeAsk {
    /// The kept skills to merge: every kept skill of one cluster.
    pub sources: Vec<String>,
    /// Each heading of the merged text, with the sources that it replaces.
    pub sections: Vec<MergeSection>,
    /// The ask of the owner that `merges_due` lists, for a merge across
    /// agents. Its sources are then the `agent/name` of each.
    #[serde(default)]
    pub outside: Option<i64>,
}

/// What a merge is checked against.
#[derive(Debug, Clone, Default)]
pub struct MergeContext {
    /// The clusters, marked by [`mark`].
    pub consolidation: SkillConsolidation,
    /// The kept skills that load now.
    pub kept: Vec<String>,
    /// The kept cases of each kept skill, by name.
    pub kept_cases: Vec<(String, Vec<EvalCase>)>,
    /// The kept mean of each kept skill that has a measured run.
    pub kept_means: Vec<(String, u32)>,
    /// The waiting merge drafts: name and sources.
    pub waiting: Vec<(String, Vec<String>)>,
    /// The kept skills whose evals run again now. Their kept mean is not
    /// known until the run ends.
    pub measuring: Vec<String>,
    /// The open asks of the owner for merges across agents.
    pub asks: Vec<outside::Ask>,
}

/// The digest of the kept skills of a cluster: each name and record, in
/// name order.
#[must_use]
pub fn cluster_digest(members: &[&Rival]) -> String {
    let mut parts: Vec<(String, String)> = members
        .iter()
        .map(|rival| {
            (
                rival.name.clone(),
                serde_json::to_string(&rival.record).unwrap_or_default(),
            )
        })
        .collect();
    parts.sort();
    crate::skill_evals::digest(
        parts
            .iter()
            .flat_map(|(name, record)| [name.as_bytes(), record.as_bytes()]),
    )
}

/// Marks each cluster of `consolidation` with its digest and the state of
/// its merge. `declined` holds the digests that the owner declined, and
/// `waiting` the sources of each waiting merge draft.
pub fn mark(
    consolidation: &mut SkillConsolidation,
    rivals: &[Rival],
    declined: &[String],
    waiting: &[Vec<String>],
) {
    let cluster_min = usize::try_from(consolidation.cluster_min).unwrap_or(usize::MAX);
    for cluster in &mut consolidation.clusters {
        let kept: Vec<&Rival> = cluster
            .members
            .iter()
            .filter(|member| member.kept)
            .filter_map(|member| {
                rivals
                    .iter()
                    .find(|rival| rival.kept && rival.name == member.name)
            })
            .collect();
        cluster.digest = cluster_digest(&kept);
        let names: BTreeSet<&str> = kept.iter().map(|rival| rival.name.as_str()).collect();
        cluster.merge = if !consolidation.on || kept.len() < cluster_min {
            MergeState::Short
        } else if waiting
            .iter()
            .any(|sources| sources.iter().map(String::as_str).collect::<BTreeSet<_>>() == names)
        {
            MergeState::Waiting
        } else if declined.contains(&cluster.digest) {
            MergeState::Declined
        } else {
            MergeState::Due
        };
    }
}

/// Checks the merge `ask` of the draft `name` with `body`, and builds its
/// eval cases and its [`MergeOf`]. `own` are the assistant's cases. The
/// error is the reason for the assistant.
///
/// # Errors
///
/// Returns the reason when the merge is refused.
pub fn plan(
    ask: &MergeAsk,
    name: &str,
    body: &str,
    own: &[EvalCase],
    context: &MergeContext,
) -> Result<(Vec<EvalCase>, MergeOf), String> {
    if !context.consolidation.on {
        return Err(String::from("the owner turned the consolidation off"));
    }
    if let Some(id) = ask.outside {
        return outside::plan(ask, id, name, body, own, context);
    }
    let asked: BTreeSet<&str> = ask.sources.iter().map(String::as_str).collect();
    if asked.len() != ask.sources.len() {
        return Err(String::from("`merge.sources` names a skill twice"));
    }
    let cluster = context
        .consolidation
        .clusters
        .iter()
        .find(|cluster| {
            let kept: BTreeSet<&str> = cluster
                .members
                .iter()
                .filter(|member| member.kept)
                .map(|member| member.name.as_str())
                .collect();
            kept == asked
        })
        .ok_or_else(|| {
            String::from(
                "`merge.sources` must name every kept skill of one cluster, as \
                 `merges_due` of list_plans lists them",
            )
        })?;
    // Only the waiting merge of these same skills may be revised.
    let revises = context.waiting.iter().any(|(waiting, sources)| {
        waiting == name && sources.iter().map(String::as_str).collect::<BTreeSet<_>>() == asked
    });
    match cluster.merge {
        MergeState::Short => {
            return Err(String::from(
                "the cluster has too few kept skills for a merge",
            ));
        }
        MergeState::Declined => {
            return Err(String::from(
                "the owner keeps these skills apart until one of them changes",
            ));
        }
        MergeState::Waiting if !revises => {
            return Err(String::from(
                "a merge of these skills waits. Revise that draft by its name",
            ));
        }
        MergeState::Waiting | MergeState::Due => {}
    }
    if context
        .kept
        .iter()
        .any(|kept| kept == name && !asked.contains(kept.as_str()))
    {
        return Err(format!(
            "`{name}` is a kept skill that the merge does not absorb. Name the merge \
             after one of its sources or a new name"
        ));
    }
    if let Some(busy) = ask
        .sources
        .iter()
        .find(|source| context.measuring.contains(source))
    {
        return Err(format!(
            "the evals of `{busy}` run again now, so its kept mean is not known. \
             Merge after that run ends"
        ));
    }
    check_sections(ask, body)?;
    let mut sources: Vec<String> = ask.sources.clone();
    sources.sort();
    let (cases, case_sources) = cases_of(&kept_cases_of(&sources, context), own);
    keeps_harm_case(own, &cases)?;
    let merge = MergeOf {
        cluster: cluster.digest.clone(),
        sources: sources
            .iter()
            .map(|source| MergeSource {
                name: source.clone(),
                kept_mean: context
                    .kept_means
                    .iter()
                    .find(|(kept, _)| kept == source)
                    .map(|(_, mean)| *mean),
                agent: None,
                here: None,
                trigger: String::new(),
                boundary: String::new(),
                text: String::new(),
            })
            .collect(),
        case_sources,
        sections: ask.sections.clone(),
        outside: None,
    };
    Ok((cases, merge))
}

/// The kept cases of each of `sources`, in order. A source with none has
/// an empty list.
fn kept_cases_of<'a>(sources: &[String], context: &'a MergeContext) -> Vec<&'a [EvalCase]> {
    sources
        .iter()
        .map(|source| {
            context
                .kept_cases
                .iter()
                .find(|(name, _)| name == source)
                .map_or(&[][..], |(_, cases)| cases.as_slice())
        })
        .collect()
}

/// Checks that each heading of `body` is in `ask.sections`, each section
/// names only sources, and each source is named.
fn check_sections(ask: &MergeAsk, body: &str) -> Result<(), String> {
    let headings: Vec<String> = crate::skill_consolidate::sections(body)
        .into_iter()
        .map(|(heading, _)| heading)
        .filter(|heading| !heading.is_empty())
        .collect();
    if headings.is_empty() {
        return Err(String::from(
            "a merged skill needs headings, so each section can name its sources",
        ));
    }
    for heading in &headings {
        if !ask
            .sections
            .iter()
            .any(|section| &section.heading == heading)
        {
            return Err(format!(
                "`merge.sections` does not name the heading `{heading}`. Name each \
                 heading path, such as `Deploy / Check`, with the sources it replaces"
            ));
        }
    }
    for section in &ask.sections {
        if !headings.contains(&section.heading) {
            return Err(format!("the body has no heading `{}`", section.heading));
        }
        if section.from.is_empty() {
            return Err(format!(
                "the section `{}` replaces no source. Name at least one",
                section.heading
            ));
        }
        if let Some(stranger) = section.from.iter().find(|from| !ask.sources.contains(from)) {
            return Err(format!(
                "the section `{}` names `{stranger}`, which is not a source",
                section.heading
            ));
        }
    }
    if let Some(missing) = ask.sources.iter().find(|source| {
        !ask.sections
            .iter()
            .any(|section| section.from.contains(source))
    }) {
        return Err(format!(
            "no section replaces a section of `{missing}`. A merge keeps what each \
             source does, its boundary too"
        ));
    }
    Ok(())
}

/// The eval cases of a merge: the kept cases of `sources`, one of each in
/// turn, then `own` with its do-no-harm cases first, up to [`MAX_MERGE_CASES`]. The first case of each
/// source comes before any case of the assistant, so no measured source
/// goes unchecked. Later cases leave room for the assistant's own, and
/// each source gets a fair share when they do not all fit.
fn cases_of(kept: &[&[EvalCase]], own: &[EvalCase]) -> (Vec<EvalCase>, Vec<Option<usize>>) {
    let room = MAX_MERGE_CASES.saturating_sub(own.len());
    let mut cases = Vec::new();
    let mut case_sources = Vec::new();
    let deepest = kept.iter().map(|cases| cases.len()).max().unwrap_or(0);
    'rounds: for round in 0..deepest {
        for (at, source_cases) in kept.iter().enumerate() {
            let limit = if round == 0 { MAX_MERGE_CASES } else { room };
            if cases.len() >= limit {
                break 'rounds;
            }
            if let Some(case) = source_cases.get(round) {
                cases.push(case.clone());
                case_sources.push(Some(at));
            }
        }
    }
    // The do-no-harm cases come first, so they are the last to be cut.
    let (harm, rest): (Vec<_>, Vec<_>) = own.iter().partition(|case| case.differs.is_some());
    for case in harm
        .into_iter()
        .chain(rest)
        .take(MAX_MERGE_CASES.saturating_sub(cases.len()))
    {
        cases.push(case.clone());
        case_sources.push(None);
    }
    (cases, case_sources)
}

/// Refuses a merge whose sources fill the case cap, when that cuts each
/// do-no-harm case of `own` and no source brings one. The merge would then
/// gain with no test for harm (ADR `a-skill-proves-its-gain`).
fn keeps_harm_case(own: &[EvalCase], cases: &[EvalCase]) -> Result<(), String> {
    let has = |cases: &[EvalCase]| cases.iter().any(|case| case.differs.is_some());
    if has(own) && !has(cases) {
        return Err(format!(
            "a merge measures at most {MAX_MERGE_CASES} cases, and the kept cases of its \
             sources leave no room for your do-no-harm case. Ask the owner to retire a \
             source first"
        ));
    }
    Ok(())
}

/// The first source whose case fell, if any: a `with` trial on one of its
/// cases more than `margin` below its kept mean. The note says which.
#[must_use]
pub fn regression(cases: &[CaseScores], merge: &MergeOf, margin: u32) -> Option<String> {
    for (case, source) in cases.iter().zip(&merge.case_sources) {
        let Some(source) = source.and_then(|at| merge.sources.get(at)) else {
            continue;
        };
        let Some(floor) = source.kept_mean else {
            continue;
        };
        if !skill_gate::case_holds(&case.with, 0, margin, u64::from(floor), 1) {
            return Some(format!(
                "on a case of `{}`, a trial with the merged skill fell more than the \
                 margin below its kept mean of {floor}",
                source.name
            ));
        }
    }
    None
}

/// Which cases of `merge` have a floor: the kept mean of their source. A
/// merge that holds a floor is measured, also when every trial ties.
#[must_use]
pub fn floors(merge: &MergeOf) -> Vec<bool> {
    merge
        .case_sources
        .iter()
        .map(|source| {
            source
                .and_then(|at| merge.sources.get(at))
                .is_some_and(|source| source.kept_mean.is_some())
        })
        .collect()
}

/// The merge of `draft`, if it is one and its JSON reads.
#[must_use]
pub fn of(draft: &SkillDraft) -> Option<MergeOf> {
    if draft.merge_of.is_empty() {
        return None;
    }
    serde_json::from_str(&draft.merge_of).ok()
}

/// Why the merge `merge` no longer fits the skills of `dir`, if it does
/// not: a source is gone, or its record changed since the merge was
/// drafted. Its text and its evals then cover skills that no longer
/// exist, so it must be drafted and measured again. For a merge across
/// agents, only the sources of this agent are checked, by their text: the
/// others live on other agents, and zerg shows them.
///
/// # Errors
///
/// Returns an error when the folder or the store fails.
pub fn changed_since(stores: &SqliteStores, dir: &Path, merge: &MergeOf) -> Result<Option<String>> {
    if merge.outside.is_some() {
        return outside::changed_here(dir, merge);
    }
    let kept = crate::skills::load(dir)?.skills;
    let rivals = crate::skill_consolidate::rivals(stores, &kept)?;
    if !stands(&rivals, merge) {
        return Ok(Some(String::from(
            "a skill that this merge absorbs changed or is gone since the merge was \
             drafted. Decline it, and littleguy drafts a new merge when one is due",
        )));
    }
    Ok(None)
}

/// Whether the sources of `merge` are kept among `rivals` with the
/// records that the merge saw. A merge across agents stands while its
/// ask does, since the other sources live on other agents.
fn stands(rivals: &[Rival], merge: &MergeOf) -> bool {
    if merge.outside.is_some() {
        return true;
    }
    let sources: Vec<&Rival> = rivals
        .iter()
        .filter(|rival| rival.kept && merge.sources.iter().any(|source| source.name == rival.name))
        .collect();
    sources.len() == merge.sources.len() && cluster_digest(&sources) == merge.cluster
}

/// Retires every source of `merge` from `dir` into `.retired/` with a line
/// that names `into`, and forgets its evals and its record. Its session
/// cases go to the merged skill (ADR `skill-cases-come-from-real-work`). The merged
/// skill keeps its own when it is accepted.
///
/// # Errors
///
/// Returns an error when the folder or the store fails.
pub fn absorb(dir: &Path, stores: &SqliteStores, merge: &MergeOf, into: &str) -> Result<()> {
    let now = jiff::Timestamp::now().as_millisecond();
    for source in merge.local() {
        // A merge across agents may take the name of a source here. The
        // merged skill then replaces it, and keeps its own evals.
        #[cfg(feature = "aletheia")]
        let _guard = crate::mirror::lock_shelf();
        #[cfg(feature = "aletheia")]
        let before = crate::skills::load(dir)?;
        crate::skills::retire_merged(dir, source, into)?;
        #[cfg(feature = "aletheia")]
        crate::mirror::record_shelf(stores, &before, dir);
        #[cfg(feature = "session-cases")]
        stores.merge_session_cases(source, into)?;
        stores.forget_skill_evals(source, now)?;
        stores.forget_skill_record(source)?;
    }
    if let Some(id) = merge.outside {
        stores.close_outside_merge(id, littleguy_stores::outside_merges::ACCEPTED)?;
    }
    tracing::info!(skill = %into, sources = merge.sources.len(), "a merge absorbed its sources");
    Ok(())
}

/// Records the decline of the merge `draft`, so its cluster is not
/// proposed again until it changes. A draft that is no merge records
/// nothing.
///
/// # Errors
///
/// Returns an error when the store fails.
pub fn note_decline(stores: &SqliteStores, draft: &SkillDraft) -> Result<(), AgentError> {
    let Some(merge) = of(draft) else {
        return Ok(());
    };
    if let Some(id) = merge.outside {
        stores.close_outside_merge(id, littleguy_stores::outside_merges::DECLINED)?;
        return Ok(());
    }
    let members: Vec<&str> = merge
        .sources
        .iter()
        .map(|source| source.name.as_str())
        .collect();
    stores.decline_skill_merge(
        &merge.cluster,
        &members.join(","),
        jiff::Timestamp::now().as_millisecond(),
    )
}

/// The context of a merge from the store, the kept skills `kept` and the
/// marked `consolidation`.
///
/// # Errors
///
/// Returns an error when the store fails.
pub fn context(
    stores: &SqliteStores,
    kept: Vec<String>,
    consolidation: SkillConsolidation,
) -> Result<MergeContext, AgentError> {
    let kept_cases = stores
        .kept_skill_evals()?
        .into_iter()
        .map(|evals| {
            let cases = serde_json::from_str(&evals.evals).unwrap_or_default();
            (evals.name, cases)
        })
        .collect();
    let runs = stores.kept_skill_runs()?;
    let measuring = runs
        .iter()
        .filter(|run| run.is_open())
        .map(|run| run.name.clone())
        .collect();
    let kept_means = runs
        .into_iter()
        .filter(|run| matches!(run.state.as_str(), "gain" | "no_gain"))
        .filter_map(|run| Some((run.name, run.with_mean?)))
        .collect();
    let waiting = waiting(stores)?
        .into_iter()
        .map(|(draft, merge)| {
            let sources = merge
                .sources
                .into_iter()
                .map(|source| source.name)
                .collect();
            (draft.name, sources)
        })
        .collect();
    Ok(MergeContext {
        consolidation,
        kept,
        kept_cases,
        kept_means,
        waiting,
        measuring,
        asks: outside::asks(stores)?,
    })
}

/// The waiting merge drafts, each with its merge.
///
/// # Errors
///
/// Returns an error when the store fails.
pub fn waiting(stores: &SqliteStores) -> Result<Vec<(SkillDraft, MergeOf)>, AgentError> {
    Ok(stores
        .skill_drafts()?
        .into_iter()
        .filter_map(|draft| of(&draft).map(|merge| (draft, merge)))
        .collect())
}

/// The consolidation of the kept skills `kept`, marked
/// with each merge state, and each waiting merge with its evidence.
///
/// # Errors
///
/// Returns an error when the store fails.
pub fn standing(
    stores: &SqliteStores,
    kept: &[crate::skills::Skill],
    config: SkillConsolidateConfig,
) -> Result<SkillConsolidation, AgentError> {
    let rivals = crate::skill_consolidate::rivals(stores, kept)?;
    let categories: Vec<(String, Option<String>)> = kept
        .iter()
        .map(|skill| (skill.name.clone(), skill.category.clone()))
        .collect();
    let mut consolidation = crate::skill_consolidate::consolidation(&rivals, &categories, config);
    let waiting = waiting(stores)?;
    let sources: Vec<Vec<String>> = waiting
        .iter()
        .map(|(_, merge)| {
            merge
                .sources
                .iter()
                .map(|source| source.name.clone())
                .collect()
        })
        .collect();
    mark(
        &mut consolidation,
        &rivals,
        &stores.declined_skill_merges()?,
        &sources,
    );
    // A merge that the gate closed keeps its evidence in view while its
    // sources stand as they were, since the owner may accept it anyway.
    let failed = stores.failed_skill_merges(FAILED_SHOWN)?;
    let shown: Vec<(SkillDraft, MergeOf)> = waiting
        .into_iter()
        .chain(
            failed
                .into_iter()
                .filter_map(|draft| of(&draft).map(|merge| (draft, merge)))
                .filter(|(_, merge)| stands(&rivals, merge)),
        )
        .collect();
    let drafts: Vec<i64> = shown.iter().map(|(draft, _)| draft.id).collect();
    let runs = stores.draft_eval_runs(&drafts)?;
    let ids: Vec<i64> = runs.values().map(|run| run.id).collect();
    let trials = stores.trials_of_runs(&ids)?;
    for (draft, merge) in &shown {
        let run = runs.get(&draft.id);
        let trials = run
            .and_then(|run| trials.get(&run.id))
            .map_or(&[][..], Vec::as_slice);
        consolidation
            .merges
            .push(pending(&rivals, draft, merge, run, trials));
    }
    // The owner closes an ask by its digest, so each open one is in view,
    // also while the consolidation is off.
    consolidation.asks = outside::asks(stores)?
        .iter()
        .map(outside::open_row)
        .collect();
    Ok(consolidation)
}

/// The review of the waiting merge `draft`: one row per source, with the
/// `trials` of the merged skill in its newest `run` on its cases.
fn pending(
    rivals: &[Rival],
    draft: &SkillDraft,
    merge: &MergeOf,
    run: Option<&EvalRun>,
    trials: &[Trial],
) -> PendingMerge {
    let margin = run.map_or(0, |run| run.margin);
    let record: Option<littleguy_core::skill_overlap::Record> =
        serde_json::from_str(&draft.record).ok();
    let rows = merge
        .sources
        .iter()
        .enumerate()
        .map(|(at, source)| {
            let numbers: Vec<u32> = merge
                .case_sources
                .iter()
                .zip(0_u32..)
                .filter(|(from, _)| **from == Some(at))
                .map(|(_, case_no)| case_no)
                .collect();
            let with: Vec<u32> = trials
                .iter()
                .filter(|trial| trial.arm == Arm::With && numbers.contains(&trial.case_no))
                .map(|trial| trial.score)
                .collect();
            let own = rivals
                .iter()
                .find(|rival| rival.kept && rival.name == source.name);
            let count = u64::try_from(with.len()).unwrap_or(u64::MAX);
            MergeRow {
                name: source.name.clone(),
                agent: source.agent.clone(),
                trigger: own.map_or_else(
                    || source.trigger.clone(),
                    |rival| rival.record.trigger.clone(),
                ),
                boundary: own.map_or_else(
                    || source.boundary.clone(),
                    |rival| rival.record.boundary.clone(),
                ),
                kept_mean: source.kept_mean,
                cases: u32::try_from(numbers.len()).unwrap_or(u32::MAX),
                merged_mean: skill_gate::sum_from(&with, 0)
                    .checked_div(count)
                    .and_then(|mean| u32::try_from(mean).ok()),
                merged_low: with.iter().copied().min(),
                regressed: source.kept_mean.is_some_and(|floor| {
                    !skill_gate::case_holds(&with, 0, margin, u64::from(floor), 1)
                }),
                sections: merge
                    .sections
                    .iter()
                    .filter(|section| section.from.contains(&source.name))
                    .map(|section| section.heading.clone())
                    .collect(),
            }
        })
        .collect();
    PendingMerge {
        draft: draft.id,
        name: draft.name.clone(),
        evals: run.map_or_else(|| String::from("unmeasured"), |run| run.state.clone()),
        trigger: record
            .as_ref()
            .map(|record| record.trigger.clone())
            .unwrap_or_default(),
        boundary: record.map(|record| record.boundary).unwrap_or_default(),
        rows,
        outside: merge.outside,
    }
}

pub mod outside;

#[cfg(test)]
mod tests;
