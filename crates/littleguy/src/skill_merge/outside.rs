//! Merges across agents (ADR `skills-consolidate-before-accept`).
//!
//! zerg finds a cluster of kept skills across the agents of one owner. It
//! sends `propose_merge` to the agent that keeps the merged skill, with
//! the text, record, kept cases and kept mean of each source. lg keeps
//! the ask, and `list_plans` lists it in `merges_due` with the texts, as
//! the assistant cannot load a skill of another agent. The assistant
//! writes the merged draft with `propose_skill` and a `merge` that names
//! the ask. The draft is measured and reviewed like a merge here: each
//! case of a source keeps the floor of that source's own kept mean.
//!
//! A source is named `agent/name`, since two agents may keep skills of one
//! name. An accept retires only the sources of this agent. zerg retires
//! the others, on the owner's tap.

use std::collections::BTreeSet;

use autumn_harvest_agent::AgentError;
use littleguy_core::skill_gate::{self, EvalCase};
use littleguy_stores::SqliteStores;

use super::{
    MergeAsk, MergeContext, MergeOf, MergeSource, cases_of, check_sections, keeps_harm_case,
};
use crate::protocol::{OpenMergeAsk, OutsideSource};
use crate::skill_evals::text_digest;
use crate::skills::Skill;

/// The fewest sources of an ask.
pub const MIN_SOURCES: usize = 2;

/// The most sources of an ask.
pub const MAX_SOURCES: usize = 8;

/// The most asks that `list_plans` lists at once, the oldest first. Each
/// one carries the whole text of its sources, so the read stays small. The
/// next ask is listed once a draft answers one or the owner closes one.
pub const MAX_DUE: usize = 5;

/// The most characters of the key of an ask, and of an agent name.
const MAX_KEY_CHARS: usize = 200;

/// One open ask, as the assistant and the merge plan read it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ask {
    /// Its number.
    pub id: i64,
    /// The digest of its sources.
    pub digest: String,
    /// The sources, as the owner call sent them.
    pub sources: Vec<OutsideSource>,
    /// The name of its waiting merge draft, if one waits.
    pub drafted: Option<String>,
    /// The merge draft that answers it, waiting or closed as `no_gain`.
    pub draft: Option<i64>,
    /// Whether the gate closed its merge draft as `no_gain`. The owner
    /// then decides on that draft, and no new draft is asked for.
    pub failed: bool,
}

impl Ask {
    /// Whether the assistant owes a merged draft for it.
    #[must_use]
    pub const fn due(&self) -> bool {
        self.drafted.is_none() && !self.failed
    }
}

/// The name of `source` in a merge across agents: `agent/name`.
#[must_use]
pub fn label(source: &OutsideSource) -> String {
    format!("{}/{}", source.agent, source.name)
}

/// The digest of `sources`: each label, text and record, in label order.
#[must_use]
pub fn digest(sources: &[OutsideSource]) -> String {
    let mut parts: Vec<(String, String)> = sources
        .iter()
        .map(|source| {
            let record = serde_json::to_string(&source.record).unwrap_or_default();
            (
                label(source),
                format!("{}\n{}\n{record}", source.description, source.body),
            )
        })
        .collect();
    parts.sort();
    crate::skill_evals::digest(
        parts
            .iter()
            .flat_map(|(label, text)| [label.as_bytes(), text.as_bytes()]),
    )
}

/// Why the ask `key` with `sources` is refused, or `None`. `present` are
/// the kept skills of this agent.
#[must_use]
pub fn refusal(key: &str, sources: &[OutsideSource], present: &[String]) -> Option<String> {
    if key.trim().is_empty() || key.chars().count() > MAX_KEY_CHARS {
        return Some(format!("`key` must hold 1 to {MAX_KEY_CHARS} characters"));
    }
    // The store joins the key of a closed ask and its number with a control
    // character.
    if key.chars().any(char::is_control) {
        return Some(String::from("`key` must hold no control character"));
    }
    if !(MIN_SOURCES..=MAX_SOURCES).contains(&sources.len()) {
        return Some(format!(
            "a merge takes {MIN_SOURCES} to {MAX_SOURCES} sources"
        ));
    }
    let labels: BTreeSet<String> = sources.iter().map(label).collect();
    if labels.len() != sources.len() {
        return Some(String::from("two sources have one agent and name"));
    }
    if sources.iter().all(|source| source.here) {
        return Some(String::from(
            "every source is a skill of this agent. Its own consolidation merges those",
        ));
    }
    sources
        .iter()
        .find_map(|source| source_refusal(source, present))
}

/// Why the source `source` is refused, or `None`.
fn source_refusal(source: &OutsideSource, present: &[String]) -> Option<String> {
    let agent = source.agent.trim();
    if agent.is_empty()
        || agent != source.agent
        || source.agent.chars().count() > MAX_KEY_CHARS
        || source.agent.contains('/')
        || source.agent.chars().any(char::is_control)
    {
        return Some(format!(
            "the agent `{}` must be a name of 1 to {MAX_KEY_CHARS} characters with no `/`",
            source.agent
        ));
    }
    let name = label(source);
    if let Err(reason) = crate::skills::check(&Skill {
        name: source.name.clone(),
        description: source.description.clone(),
        body: source.body.clone(),
        author: None,
        category: None,
        path: std::path::PathBuf::new(),
    }) {
        return Some(format!("`{name}`: {reason}"));
    }
    if let Some(reason) = littleguy_core::skill_overlap::refusal(&source.record) {
        return Some(format!("the record of `{name}`: {reason}"));
    }
    // A source that is itself a merge keeps up to MAX_MERGE_CASES cases, so
    // the count bound is the merge bound, and each case takes the case check.
    if source.cases.len() > super::MAX_MERGE_CASES {
        return Some(format!(
            "`{name}` has more than {} cases",
            super::MAX_MERGE_CASES
        ));
    }
    if let Some(reason) = source
        .cases
        .iter()
        .find_map(|case| skill_gate::refusal(&name, std::slice::from_ref(case)))
    {
        return Some(format!("the cases of `{name}`: {reason}"));
    }
    if source.kept_mean.is_some_and(|mean| mean > skill_gate::FULL) {
        return Some(format!(
            "the kept mean of `{name}` is over {}",
            skill_gate::FULL
        ));
    }
    if source.here && !present.contains(&source.name) {
        return Some(format!(
            "`{}` is not a kept skill of this agent",
            source.name
        ));
    }
    None
}

/// Whether the merge of the accepted ask `id` is still in place among the
/// skills `kept`. It is while the merged skill is kept, also after a
/// revision. It is not once that skill is gone, or once a source that gave
/// it its name is back with the text of the ask.
///
/// # Errors
///
/// Returns an error when the store fails.
fn in_place(stores: &SqliteStores, kept: &[Skill], id: i64) -> Result<bool, AgentError> {
    let accepted = stores
        .accepted_skill_merges()?
        .into_iter()
        .find_map(|draft| {
            super::of(&draft)
                .filter(|merge| merge.outside == Some(id))
                .map(|merge| (draft, merge))
        });
    let Some((draft, merge)) = accepted else {
        return Ok(false);
    };
    let Some(skill) = kept.iter().find(|skill| skill.name == draft.name) else {
        return Ok(false);
    };
    let now = text_digest(&skill.description, &skill.body);
    let source_is_back = merge
        .sources
        .iter()
        .any(|source| source.here.as_ref() == Some(&skill.name) && source.text == now);
    // A merge may keep the text of that source as it was.
    Ok(!source_is_back || now == text_digest(&draft.description, &draft.body))
}

/// Keeps the ask `key` with `sources` and returns its number, or the
/// reason it is refused. `kept` are the kept skills of this agent, and
/// `on` whether the owner turned the consolidation on.
///
/// A retry of an ask whose merge the owner accepted returns that ask while
/// the merge is in place. That check comes first, since the accept retired
/// the sources here that a new ask must name.
///
/// # Errors
///
/// Returns an error when the store fails.
pub fn take(
    stores: &SqliteStores,
    kept: &[Skill],
    on: bool,
    key: &str,
    sources: &[OutsideSource],
) -> Result<Result<i64, String>, AgentError> {
    if !on {
        return Ok(Err(String::from(
            "the owner turned the consolidation off on this agent",
        )));
    }
    let digest = digest(sources);
    let accepted = stores.accepted_outside_merge(key, &digest)?;
    if let Some(ask) = &accepted
        && in_place(stores, kept, ask.id)?
    {
        return Ok(Ok(ask.id));
    }
    let present: Vec<String> = kept.iter().map(|skill| skill.name.clone()).collect();
    if let Some(reason) = refusal(key, sources, &present) {
        return Ok(Err(reason));
    }
    let encoded = serde_json::to_string(sources).map_err(|error| {
        AgentError::new(autumn_harvest_agent::ErrorKind::Tool, error.to_string())
    })?;
    let id = stores.add_outside_merge(
        key,
        &encoded,
        &digest,
        accepted.map(|ask| ask.id),
        jiff::Timestamp::now().as_millisecond(),
    )?;
    tracing::info!(
        ask = id,
        sources = sources.len(),
        "the owner asked for a merge across agents"
    );
    Ok(Ok(id))
}

/// The open asks, each with its merge draft, oldest first. An ask whose
/// sources do not read is left out.
///
/// # Errors
///
/// Returns an error when the store fails.
pub fn asks(stores: &SqliteStores) -> Result<Vec<Ask>, AgentError> {
    let waiting = super::waiting(stores)?;
    let failed: Vec<(i64, MergeOf)> = stores
        .failed_skill_merges(i64::MAX)?
        .iter()
        .filter_map(|draft| super::of(draft).map(|merge| (draft.id, merge)))
        .collect();
    Ok(stores
        .open_outside_merges()?
        .into_iter()
        .filter_map(|open| {
            let sources: Vec<OutsideSource> = serde_json::from_str(&open.sources).ok()?;
            let drafted = waiting
                .iter()
                .find(|(_, merge)| merge.outside == Some(open.id))
                .map(|(draft, _)| draft);
            let failed = failed
                .iter()
                .find(|(_, merge)| merge.outside == Some(open.id))
                .map(|(draft, _)| *draft);
            Some(Ask {
                id: open.id,
                drafted: drafted.map(|draft| draft.name.clone()),
                draft: drafted.map(|draft| draft.id).or(failed),
                failed: failed.is_some(),
                digest: open.digest,
                sources,
            })
        })
        .collect())
}

/// Checks the merge `ask` of the draft `name` with `body` against the
/// owner's ask `id`, and builds its eval cases and its [`MergeOf`]. The
/// error is the reason for the assistant.
///
/// # Errors
///
/// Returns the reason when the merge is refused.
pub fn plan(
    ask: &MergeAsk,
    id: i64,
    name: &str,
    body: &str,
    own: &[EvalCase],
    context: &MergeContext,
) -> Result<(Vec<EvalCase>, MergeOf), String> {
    let found = context
        .asks
        .iter()
        .find(|open| open.id == id)
        .ok_or_else(|| {
            format!("no merge {id} is open. `merges_due` of list_plans lists the open ones")
        })?;
    if found.failed {
        return Err(String::from(
            "the gate closed the merge draft of this ask, and the owner decides on it",
        ));
    }
    if let Some(drafted) = &found.drafted
        && drafted != name
    {
        return Err(format!(
            "the merge `{drafted}` of this ask waits. Revise that draft by its name"
        ));
    }
    let mut sources: Vec<(String, &OutsideSource)> = found
        .sources
        .iter()
        .map(|source| (label(source), source))
        .collect();
    sources.sort_by(|a, b| a.0.cmp(&b.0));
    let asked: BTreeSet<&str> = ask.sources.iter().map(String::as_str).collect();
    let labels: BTreeSet<&str> = sources.iter().map(|(label, _)| label.as_str()).collect();
    if asked.len() != ask.sources.len() || asked != labels {
        return Err(format!(
            "`merge.sources` must name each source of merge {id} once, as `agent/name`: {}",
            labels.into_iter().collect::<Vec<_>>().join(", ")
        ));
    }
    let here: Vec<&str> = sources
        .iter()
        .filter(|(_, source)| source.here)
        .map(|(_, source)| source.name.as_str())
        .collect();
    if context
        .kept
        .iter()
        .any(|kept| kept == name && !here.contains(&kept.as_str()))
    {
        return Err(format!(
            "`{name}` is a kept skill that the merge does not absorb. Name the merge \
             after one of its sources or a new name"
        ));
    }
    if let Some(busy) = here
        .iter()
        .find(|source| context.measuring.iter().any(|busy| busy == *source))
    {
        return Err(format!(
            "the evals of `{busy}` run again now, so its kept mean is not known. \
             Merge after that run ends"
        ));
    }
    check_sections(ask, body)?;
    let kept: Vec<&[EvalCase]> = sources
        .iter()
        .map(|(_, source)| source.cases.as_slice())
        .collect();
    let (cases, case_sources) = cases_of(&kept, own);
    keeps_harm_case(own, &cases)?;
    let merge = MergeOf {
        cluster: found.digest.clone(),
        sources: sources
            .iter()
            .map(|(label, source)| MergeSource {
                name: label.clone(),
                kept_mean: source.kept_mean,
                agent: Some(source.agent.clone()),
                here: source.here.then(|| source.name.clone()),
                trigger: source.record.trigger.clone(),
                boundary: source.record.boundary.clone(),
                text: if source.here {
                    text_digest(&source.description, &source.body)
                } else {
                    String::new()
                },
            })
            .collect(),
        case_sources,
        sections: ask.sections.clone(),
        outside: Some(id),
    };
    Ok((cases, merge))
}

/// Why the merge across agents `merge` no longer fits the skills of this
/// agent in `dir`, if it does not: a source here is gone, or its text
/// changed since the ask.
///
/// # Errors
///
/// Returns an error when the folder does not read.
pub fn changed_here(dir: &std::path::Path, merge: &MergeOf) -> anyhow::Result<Option<String>> {
    let present = crate::skills::load(dir)?.skills;
    for source in &merge.sources {
        let Some(name) = source.here.as_deref() else {
            continue;
        };
        let Some(skill) = present.iter().find(|skill| skill.name == name) else {
            return Ok(Some(format!(
                "`{name}`, a skill of this agent that this merge absorbs, is gone since the \
                 merge was drafted. Decline it, and ask for a new merge"
            )));
        };
        let now = text_digest(&skill.description, &skill.body);
        if !source.text.is_empty() && source.text != now {
            return Ok(Some(format!(
                "`{name}` changed since the merge was asked for. Decline it, and ask for \
                 a new merge"
            )));
        }
    }
    Ok(None)
}

/// Closes the open ask whose digest is `digest` and that no draft
/// answers yet, as the owner keeps its skills apart. Returns whether one
/// closed.
///
/// # Errors
///
/// Returns an error when the store fails.
pub fn decline(stores: &SqliteStores, digest: &str) -> Result<bool, AgentError> {
    for open in asks(stores)? {
        if open.digest == digest && open.due() {
            return stores.close_outside_merge(open.id, littleguy_stores::outside_merges::DECLINED);
        }
    }
    Ok(false)
}

/// The ask `ask` as the owner reads it.
#[must_use]
pub fn open_row(ask: &Ask) -> OpenMergeAsk {
    OpenMergeAsk {
        id: ask.id,
        digest: ask.digest.clone(),
        sources: ask.sources.iter().map(label).collect(),
        draft: ask.draft,
        failed: ask.failed,
    }
}

/// The oldest [`MAX_DUE`] open asks that wait for a merged draft, for
/// `list_plans`.
#[must_use]
pub fn due(asks: &[Ask]) -> Vec<serde_json::Value> {
    asks.iter()
        .filter(|ask| ask.due())
        .take(MAX_DUE)
        .map(|ask| {
            let sources: Vec<serde_json::Value> = ask
                .sources
                .iter()
                .map(|source| {
                    serde_json::json!({
                        "source": label(source),
                        "description": source.description,
                        "body": source.body,
                        "here": source.here,
                    })
                })
                .collect();
            serde_json::json!({
                "outside": ask.id,
                "sources": sources,
                "how": "The owner asks to merge these skills of several agents into one \
                        skill of this agent. Draft one skill that does what each does, with \
                        propose_skill and its `merge`: `outside` is this number, and \
                        `sources` names each `source` as written here.",
            })
        })
        .collect()
}

#[cfg(test)]
mod tests;
