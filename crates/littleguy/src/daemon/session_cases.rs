//! The past work that a look for real cases reads (ADR
//! `skill-cases-come-from-real-work`): the messages of the owner and the
//! ops behind them, from the runtime database.

use std::collections::BTreeSet;
use std::sync::Arc;

use anyhow::{Context, Result};
use autumn_harvest_agent::{AgentId, AgentState, BoxFuture, ChatRole};
use littleguy_core::catalog::{DISCOVER_SKILLS, EXECUTE_TOOL, META_TOOLS};
use littleguy_core::skill_gate::{self, EvalCase};
use littleguy_core::{MessageId, SessionCaseId};
use littleguy_stores::SqliteStores;
use littleguy_stores::conversations::{self, Agent, PastOp};
use littleguy_stores::runtime_reads::RuntimeReads;
use littleguy_stores::session_cases::{Edited, OwnedCase, SessionCase};

use super::{Daemon, history};
use crate::protocol::{PastCall, Request, Response, SessionCaseEntry, Speaker};
use crate::refine::Refine;
use crate::session_cases::{Exchange, MAX_EARLIER, MAX_PICK_CHARS, MAX_READ, Said, Work};

/// The work of the assistant of this daemon.
pub(super) struct PastWork {
    pub(super) runtime: Arc<RuntimeReads>,
    pub(super) assistant: AgentId,
    /// The model of the refine loop makes the calls.
    pub(super) refine: Arc<Refine>,
    pub(super) secrets: Vec<String>,
    /// The tools of the assistant that only read.
    pub(super) reads: BTreeSet<String>,
}

impl PastWork {
    /// Whether `call` only reads. A trial is read-only, so it could not do
    /// the work of another call.
    fn only_reads(&self, call: &PastCall) -> bool {
        let inner = (call.tool == EXECUTE_TOOL)
            .then(|| serde_json::from_str::<serde_json::Value>(&call.arguments).ok())
            .flatten()
            .and_then(|input| input.get("name")?.as_str().map(str::to_owned));
        let name = inner.as_deref().unwrap_or(&call.tool);
        self.reads.contains(name)
            || name == autumn_harvest_agent::skill::LOAD_SKILL_TOOL
            || name == DISCOVER_SKILLS
            || (META_TOOLS.contains(&name) && name != EXECUTE_TOOL)
    }

    /// The answer of `op`, when it ended with one, its state holds the whole
    /// op and each call of it only read.
    fn answer(&self, op: &PastOp) -> Result<Option<String>> {
        let (turns, whole) = history::op_history(op)?;
        // The calls that the window dropped can have written.
        if !whole {
            return Ok(None);
        }
        let mut answer = None;
        for turn in turns
            .into_iter()
            .filter(|turn| turn.from == Speaker::Assistant)
        {
            if turn.failed || !turn.calls.iter().all(|call| self.only_reads(call)) {
                return Ok(None);
            }
            // The text beside a call is not the answer.
            answer = turn.calls.is_empty().then_some(turn.text);
        }
        Ok(answer.filter(|text| !text.trim().is_empty()))
    }
}

/// The last texts before the message `said` of `op`, oldest first.
fn earlier(op: &PastOp, said: &str) -> Result<Vec<String>> {
    let Some(after) = op.after.as_deref() else {
        return Ok(Vec::new());
    };
    let state: AgentState = serde_json::from_str(after).context("decoding a state snapshot")?;
    let start = state.transcript.iter().rposition(|message| {
        message.role == ChatRole::User && super::message_text(message) == said
    });
    let mut texts: Vec<String> = state
        .transcript
        .iter()
        .take(start.unwrap_or_default())
        .rev()
        .filter(|message| matches!(message.role, ChatRole::User | ChatRole::Assistant))
        .map(super::message_text)
        .filter(|text| !text.is_empty())
        .take(MAX_EARLIER)
        .collect();
    texts.reverse();
    Ok(texts)
}

impl Work for PastWork {
    fn said(&self) -> Result<Vec<Said>> {
        let turns = history::owner_turns(&self.runtime, &self.assistant, MAX_READ)?;
        let seqs: Vec<i64> = turns.iter().map(|turn| turn.seq).collect();
        let mut ids = conversations::message_ids(self.runtime.as_ref(), &seqs)?;
        Ok(turns
            .into_iter()
            .filter_map(|turn| {
                Some(Said {
                    id: MessageId::new(ids.remove(&turn.seq)?).ok()?,
                    text: turn.text.chars().take(MAX_PICK_CHARS).collect(),
                })
            })
            .collect())
    }

    fn exchange(&self, id: &MessageId) -> Result<Option<Exchange>> {
        // Each sender counts, so a message of another one ends the look: the
        // reply to it stands between.
        let any = Agent {
            key_prefix: "",
            ..history::agent(&self.assistant)
        };
        if !history::is_owner_key(id.as_str()) {
            return Ok(None);
        }
        let Some(found) = conversations::exchange(self.runtime.as_ref(), any, id.as_str())? else {
            return Ok(None);
        };
        let (next_id, next) = found.next;
        let Some(next) = history::is_owner_key(&next_id)
            .then(|| history::owner_text(&next))
            .flatten()
        else {
            return Ok(None);
        };
        let Ok(next_id) = MessageId::new(next_id) else {
            return Ok(None);
        };
        let Some(message) = history::owner_text(&found.op.text) else {
            return Ok(None);
        };
        let Some(reply) = self.answer(&found.op)? else {
            return Ok(None);
        };
        Ok(Some(Exchange {
            earlier: earlier(&found.op, &message)?,
            message,
            reply,
            next_id,
            next,
        }))
    }

    fn secrets(&self) -> &[String] {
        &self.secrets
    }

    fn ask<'a>(&'a self, system: &'a str, brief: &'a str) -> BoxFuture<'a, Result<String>> {
        Box::pin(self.refine.ask(system, brief))
    }
}

/// `found` as the owner reads it.
fn entry(found: OwnedCase) -> SessionCaseEntry {
    let SessionCase {
        id,
        case,
        side,
        created_ms,
    } = found.case;
    SessionCaseEntry {
        id,
        skill: found.skill,
        draft: found.draft,
        kind: case.kind.label().to_owned(),
        side: side.label().to_owned(),
        task: case.task,
        checks: case.checks,
        quote: case.quote,
        created_ms,
    }
}

/// Does the change of `request`. Returns why not, or `None` when it is
/// done.
fn change(stores: &SqliteStores, request: &Request) -> Result<Option<String>> {
    let unknown = |id: &SessionCaseId| Some(format!("no test case has the number {}", id.get()));
    Ok(match request {
        Request::EditSessionCase { id, task, checks } => {
            let case = EvalCase::new(task.trim().to_owned(), checks.clone());
            if let Some(reason) = skill_gate::refusal("a test case", std::slice::from_ref(&case)) {
                return Ok(Some(reason));
            }
            match stores.edit_session_case(*id, &case.task, &case.checks)? {
                Edited::Done => None,
                Edited::Unknown => unknown(id),
                Edited::OtherSide => Some(String::from(
                    "the case is not changed: another case, which judges the edits of this \
                     skill, has one of these check texts. Use another text",
                )),
            }
        }
        Request::DropSessionCase { id } if !stores.drop_session_case(*id)? => unknown(id),
        _ => None,
    })
}

impl Daemon {
    /// Answers one request of the owner on the session cases.
    pub(super) fn session_cases_request(&self, request: &Request) -> Result<Response> {
        let Some(stores) = self.kit.stores.as_deref() else {
            return Ok(Response::Error {
                message: String::from("the test cases need the memory store"),
            });
        };
        if let Some(message) = change(stores, request)? {
            return Ok(Response::Error { message });
        }
        let only = match request {
            Request::SessionCases { name } => name.as_deref(),
            _ => None,
        };
        Ok(Response::SessionCases {
            cases: stores
                .all_session_cases()?
                .into_iter()
                .filter(|found| only.is_none_or(|name| found.skill == name))
                .map(entry)
                .collect(),
        })
    }
}

#[cfg(test)]
mod tests;
