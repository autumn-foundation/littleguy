//! `propose_metaskill_edit` (ADR `a-metaskill-writes-the-skill`, step 3).
//!
//! The agent proposes a new text for one section of its metaskill, with a
//! null hypothesis and one to five eval cases. lg checks the edited
//! metaskill, keeps the edit, and queues its eval run. The run measures
//! the agent's own cases and up to [`MAX_KEPT_CASES`] kept cases of the
//! skill evals, each with task skills written from the edited metaskill
//! and from the one in use. The owner accepts an edit on the Skills tab.

use std::sync::Arc;

use autumn_harvest_agent::{AgentError, FnTool, Tool, ToolEffect};
use littleguy_core::metaskill_gate::MAX_KEPT_CASES;
use littleguy_core::refusal::{as_refusal, refused, unsure};
use littleguy_core::skill_gate::EvalCase;
use littleguy_stores::SqliteStores;
use littleguy_stores::metaskill_edits::{Edit, NewEdit};
use serde_json::{Value, json};

use crate::plans::SkillsDir;

/// The name of the tool.
pub const TOOL: &str = "propose_metaskill_edit";

fn text<'a>(input: &'a Value, name: &str) -> Result<&'a str, AgentError> {
    littleguy_core::tool_args::text(input, name).map_err(refused)
}

/// Up to `most` kept cases of the skill evals: the first case
/// of each skill, then the second, and so on, so the set spreads over the
/// skills.
///
/// # Errors
///
/// Returns an error when the store fails.
pub fn kept_cases(stores: &SqliteStores, most: usize) -> Result<Vec<EvalCase>, AgentError> {
    let by_skill: Vec<Vec<EvalCase>> = stores
        .kept_skill_evals()?
        .into_iter()
        .map(|kept| serde_json::from_str(&kept.evals).unwrap_or_default())
        .collect();
    let deepest = by_skill.iter().map(Vec::len).max().unwrap_or(0);
    Ok((0..deepest)
        .flat_map(|at| by_skill.iter().filter_map(move |cases| cases.get(at)))
        .take(most)
        .cloned()
        .collect())
}

/// The answer of the tool for the kept edit `edit`.
fn answer(edit: &Edit, kept: Option<usize>) -> Value {
    let mut answer = json!({
        "metaskill_edit": edit.id,
        "section": edit.section,
        "status": "the harness measures it: each case runs with task skills written from \
                   the edited metaskill and from the one in use. The owner sees it with the \
                   result",
    });
    if let Some(kept) = kept {
        answer["kept_cases"] = json!(kept);
    }
    answer
}

/// The edit that `input` asks for, checked against the metaskill of
/// `dir`, and stored under `key`.
fn propose(
    stores: &SqliteStores,
    dir: &std::path::Path,
    key: &str,
    input: &Value,
) -> Result<Value, AgentError> {
    // A retried call answers with the edit that it stored.
    if let Some(stored) = stores.metaskill_edit_by_key(key).map_err(as_refusal)? {
        return Ok(answer(&stored, None));
    }
    let asked = text(input, "section")?;
    let section = littleguy_core::metaskill::heading(asked).ok_or_else(|| {
        refused(format!(
            "{asked:?} is not a section of the metaskill: name one of {}",
            littleguy_core::metaskill::SECTIONS.join(", ")
        ))
    })?;
    let body = text(input, "text")?.trim();
    let hypothesis = text(input, "null_hypothesis")?;
    let own = crate::plans::parsed_evals(hypothesis, &input["evals"]).map_err(as_refusal)?;
    let in_use = crate::metaskill::load(dir)
        .map_err(|error| refused(format!("the metaskill cannot be read: {error:#}")))?;
    let current = littleguy_core::metaskill::parse(in_use.in_use())
        .map_err(|problems| refused(problems.join(" ")))?;
    if current
        .iter()
        .any(|found| found.heading == section && found.body == body)
    {
        return Err(refused(format!(
            "the section {section:?} already says that: change its text"
        )));
    }
    let edited = littleguy_core::metaskill::with_section(in_use.in_use(), section, body)
        .map_err(|problems| refused(format!("the edit is refused: {}", problems.join(" "))))?;
    let mut cases: Vec<EvalCase> = serde_json::from_str(&own)
        .map_err(|error| refused(format!("the evals do not read: {error}")))?;
    let kept = kept_cases(stores, MAX_KEPT_CASES).map_err(as_refusal)?;
    let kept_count = kept.len();
    cases.extend(kept);
    let run_evals = serde_json::to_string(&cases)
        .map_err(|error| refused(format!("the evals do not encode: {error}")))?;
    let edit = NewEdit {
        key,
        section,
        body,
        text: &edited,
        base: &in_use.digest,
        null_hypothesis: hypothesis.trim(),
        evals: &own,
        run_evals: &run_evals,
        at_ms: jiff::Timestamp::now().as_millisecond(),
    };
    let id = stores.add_metaskill_edit(&edit).map_err(as_refusal)?;
    let found = stores
        .metaskill_edit(id)?
        .ok_or_else(|| unsure("the edit was not kept"))?;
    Ok(answer(&found, Some(kept_count)))
}

/// `propose_metaskill_edit`: an edit of one section that the harness
/// measures and the owner accepts.
#[must_use]
pub fn tool(stores: &Arc<SqliteStores>, skills: &SkillsDir) -> Arc<dyn Tool> {
    let stores = Arc::clone(stores);
    let skills = skills.clone();
    FnTool::with_context(
        TOOL,
        "Propose a new text for one section of your metaskill, the guide that your \
         task skills are written from. Propose one when the task skills of one kind \
         of task keep missing the same step. Change one section only, and keep it \
         true for every task: never name a file, a path, a column or a person. Say \
         in null_hypothesis what the task skills do now and what concretely changes, \
         and give 1 to 5 evals, each a task with checks on its answer. The harness \
         runs each case at least 5 times with task skills from the edited metaskill \
         and 5 times from the one in use, on your cases and on kept cases of your \
         skills. The edit gains only when it fixes more than twice as many cases as \
         it breaks. The owner accepts it on the Skills tab. A new edit of a section \
         replaces the waiting one.",
        json!({
            "type": "object",
            "properties": {
                "section": {
                    "type": "string",
                    "description": format!(
                        "The heading of the section: one of {}.",
                        littleguy_core::metaskill::SECTIONS.join(", ")
                    ),
                },
                "text": {"type": "string", "description": "The whole new text of the section."},
                "null_hypothesis": {
                    "type": "string",
                    "description": "What the task skills do now, and what concretely changes with the edit.",
                },
                "evals": crate::plans::evals_schema(),
            },
            "required": ["section", "text", "null_hypothesis", "evals"],
        }),
        move |input, ctx| {
            let stores = Arc::clone(&stores);
            let skills = skills.clone();
            async move {
                let dir = skills
                    .get()
                    .ok_or_else(|| refused("the agent has no skills folder"))?;
                let key = littleguy_core::call_key(&ctx);
                propose(&stores, &dir, &key, &input)
            }
        },
    )
    .effect(ToolEffect::Internal)
    // The store keys each write by the call key, so a call that a
    // restart starts again lands once (issue #474).
    .idempotent()
    .shared()
}

#[cfg(test)]
mod tests;
