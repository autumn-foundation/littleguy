//! Whether an op loaded one skill, from its record (ADR
//! `a-trial-says-whether-it-loaded-the-skill`).
//!
//! It answers with one word and keeps no text of the op. An eval trial
//! uses it as a diagnostic, so it claims a success only when the history
//! leaves no doubt.

use std::path::Path;

use anyhow::Result;
use autumn_harvest_agent::{ContentPart, LOAD_SKILL_TOOL};
use littleguy_stores::skill_evals::LoadObservation;
use serde_json::Value;

use super::Op;
use super::build::{Origin, RunRecord, Turn};
use super::load;

/// Whether the op of the message with the key `message` loaded `skill`,
/// from the runtime database `db` of one assistant.
///
/// The read blocks, so call it on a blocking thread in async code.
///
/// # Errors
///
/// Returns an error when the database does not read, when it does not hold
/// exactly one assistant, or when its last op is not the op of `message`.
pub fn skill_load(db: &Path, skill: &str, message: String) -> Result<LoadObservation> {
    let agent = load::sole_agent(db)?;
    let record = load::record(db, &agent, Op::Message(message))?;
    Ok(observe(&record, skill))
}

/// What `record` says about `skill`. One success wins over each other call.
pub(super) fn observe(record: &RunRecord, skill: &str) -> LoadObservation {
    let mut seen = LoadObservation::NotSeen;
    for turn in &record.turns {
        for id in requests(turn, skill) {
            if succeeded(turn, id) {
                return LoadObservation::Succeeded;
            }
            seen = LoadObservation::Requested;
        }
    }
    seen
}

/// The call ids of `turn` that ask for `skill` by its exact name.
fn requests<'a>(turn: &'a Turn, skill: &'a str) -> impl Iterator<Item = &'a str> {
    turn.content.iter().filter_map(move |part| match part {
        ContentPart::ToolCall {
            id,
            name,
            arguments,
        } if name == LOAD_SKILL_TOOL
            && arguments.get("name").and_then(Value::as_str) == Some(skill) =>
        {
            Some(id.as_str())
        }
        _ => None,
    })
}

/// Whether the call `id` of `turn` certainly gave its text. A provider can
/// use one id again, so only an id with one call and one result in this
/// turn counts. A result from a window or a transcript says nothing about
/// an error, so only the result of the activity counts.
fn succeeded(turn: &Turn, id: &str) -> bool {
    let calls = turn
        .content
        .iter()
        .filter(|part| matches!(part, ContentPart::ToolCall { id: other, .. } if other == id))
        .count();
    let mut results = turn.results.iter().filter(|result| result.call_id == id);
    let (Some(result), None) = (results.next(), results.next()) else {
        return false;
    };
    calls == 1 && result.from == Origin::Activity && result.is_error == Some(false)
}
