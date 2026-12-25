//! The reader: the [`RunRecord`] of one op, from the engine history.
//!
//! It opens the runtime database read only, so it needs no writer lock. It
//! works beside a live daemon and after the daemon is gone. It adds no SQL
//! of its own: it reads through the engine reader.
//!
//! The assistant is the durable `agent` workflow, and its workflow id is
//! the agent id. Each op is one segment with the run id
//! `<incarnation>:s<segment>`, and the input of each model turn and each
//! tool call names that run id. So the reader keeps the turns and the
//! calls of one run id, in history order, from each execution of the
//! assistant.

use std::collections::HashMap;
use std::path::Path;

use anyhow::{Context, Result, bail};
use autumn_harvest_agent::context_reset::{RESET_NOTICE, RESTORED_CALL_ID};
use autumn_harvest_agent::{
    AGENT_WORKFLOW_NAME, AgentState, ChatMessage, ChatRole, ContentPart, ModelTurn,
    ModelTurnRequest, ToolCallRequest, ToolDecision, ToolOutcome,
};
use autumn_harvest_sqlite::{
    ExecutionFilter, ExecutionId, HistoryFilter, LlmLedgerRow, MAX_HISTORY_PAGE, PagedEvent,
    SqliteReader, WorkflowEvent,
};
use jiff::Timestamp;
use serde_json::{Value, json};

use super::Op;
use super::build::{Before, CallResult, Origin, Prompt, RunRecord, Said, Turn, Usage};
use crate::daemon::one_shot::state_in;

/// The activity of one model turn.
const MODEL_TURN: &str = "agent_model_turn";

/// The activity of one tool call.
const TOOL_CALL: &str = "agent_tool_call";

/// The signal that carries each op.
const OP_SIGNAL: &str = autumn_harvest::entity::ENTITY_OP_SIGNAL;

/// The record of `op` of the agent `agent`, from the database `db`.
///
/// # Errors
///
/// Returns an error when the file cannot be read, when the agent has no
/// state that names its last op, when no model turn of the run is in the
/// history, or when the run of [`Op::Message`] is not the op of its
/// message.
pub fn record(db: &Path, agent: &str, op: Op) -> Result<RunRecord> {
    let reader =
        SqliteReader::open(db).with_context(|| format!("opening {} to read", db.display()))?;
    let mut history = History {
        reader: &reader,
        execs: executions(&reader, agent)?,
        events: HashMap::new(),
    };
    if history.execs.is_empty() {
        bail!("the database holds no run of the agent {agent}");
    }
    let (run_id, message) = match op {
        Op::Run(run_id) => (run_id, None),
        Op::Last => (history.last_run(agent)?, None),
        Op::Message(message) => (history.last_run(agent)?, Some(message)),
    };
    // An op runs in one execution: the engine takes its checkpoint after
    // the op. The walk still takes each execution that names the run.
    let mut found = Vec::new();
    for (index, exec) in history.execs.clone().into_iter().enumerate() {
        let names = history
            .events(exec)?
            .iter()
            .any(|event| run_of(&event.event) == Some(run_id.as_str()));
        if names {
            found.push(index);
        } else if !found.is_empty() {
            break;
        }
    }
    let Some(&oldest) = found.last() else {
        bail!("the history of the agent {agent} holds no model turn of the run {run_id}");
    };
    let mut scan = Scan::new(&run_id);
    for &index in found.iter().rev() {
        let exec = history.execs[index];
        let ledger = reader
            .llm_ledger(exec)
            .with_context(|| format!("reading the cost ledger of {exec}"))?;
        scan.read(history.events(exec)?, &ledger);
    }
    let mut record = scan.finish();
    // The last op belongs to a message only when the op signal before its
    // run carries the id of that message.
    if let Some(message) = message
        && record.message_id.as_deref() != Some(message.as_str())
    {
        bail!(
            "the last op of the agent {agent} is not the op of the message {message}: it is the run {run_id} of the message {}",
            record.message_id.as_deref().unwrap_or("with no id")
        );
    }
    if record.system.is_none() {
        // A delta window starts on the window of an earlier op, so its
        // system prompt is in the last full window before it.
        record.system = history.earlier_system(oldest + 1)?;
    }
    Ok(record)
}

/// The id of the only assistant in the database `db`. The database of a
/// trial is fresh, so it holds one.
///
/// # Errors
///
/// Returns an error when the file cannot be read, or when it holds no
/// assistant or more than one.
#[cfg(feature = "skills")]
pub fn sole_agent(db: &Path) -> Result<String> {
    let reader =
        SqliteReader::open(db).with_context(|| format!("opening {} to read", db.display()))?;
    let filter = ExecutionFilter::new().workflow_name(AGENT_WORKFLOW_NAME);
    let mut sole: Option<String> = None;
    let mut page = filter.clone();
    loop {
        let found = reader
            .list_executions(&page)
            .context("listing the runs of the database")?;
        for run in &found.executions {
            let Some(id) = run.workflow_id.value() else {
                bail!("a run of the database has no readable id");
            };
            match &sole {
                Some(known) if known != id => bail!("the database holds more than one agent"),
                Some(_) => {}
                None => sole = Some(id.clone()),
            }
        }
        match found.next {
            Some(next) => page = filter.clone().before(next),
            None => return sole.context("the database holds no run of an agent"),
        }
    }
}

/// The executions of the assistant, newest first.
fn executions(reader: &SqliteReader, agent: &str) -> Result<Vec<ExecutionId>> {
    let filter = ExecutionFilter::new()
        .workflow_name(AGENT_WORKFLOW_NAME)
        .workflow_id(agent);
    let mut execs = Vec::new();
    let mut page = filter.clone();
    loop {
        let found = reader
            .list_executions(&page)
            .context("listing the runs of the agent")?;
        execs.extend(
            found
                .executions
                .iter()
                .filter_map(autumn_harvest_sqlite::ExecutionSummary::execution_id),
        );
        match found.next {
            Some(next) => page = filter.clone().before(next),
            None => return Ok(execs),
        }
    }
}

/// The executions of the assistant and the events read so far.
struct History<'a> {
    reader: &'a SqliteReader,
    /// Newest first.
    execs: Vec<ExecutionId>,
    events: HashMap<ExecutionId, Vec<PagedEvent>>,
}

impl History<'_> {
    /// The events of `exec`, oldest first.
    fn events(&mut self, exec: ExecutionId) -> Result<&[PagedEvent]> {
        if !self.events.contains_key(&exec) {
            let mut events = Vec::new();
            let mut after = None;
            loop {
                let filter = HistoryFilter::new().after(after).limit(MAX_HISTORY_PAGE);
                let page = self
                    .reader
                    .history_page(exec, &filter)
                    .with_context(|| format!("reading the history of {exec}"))?;
                events.extend(page.events);
                match page.next {
                    Some(next) => after = Some(next),
                    None => break,
                }
            }
            self.events.insert(exec, events);
        }
        Ok(self.events.get(&exec).map_or(&[], Vec::as_slice))
    }

    /// The run id of the last op: the state that the newest execution holds
    /// counts the segments, and the last one ran the op. An op in flight,
    /// such as one that the `--timeout` of `lg run` cut, has no state after
    /// it yet. Each op ends its execution, so a model turn or a tool call in
    /// the newest execution names the run of that op.
    fn last_run(&mut self, agent: &str) -> Result<String> {
        if let Some(&newest) = self.execs.first()
            && let Some(run) = self
                .events(newest)?
                .iter()
                .rev()
                .find_map(|event| run_of(&event.event))
        {
            return Ok(run.to_owned());
        }
        for exec in self.execs.clone() {
            let Some(state) = self
                .events(exec)?
                .iter()
                .rev()
                .find_map(|event| state_in(&event.event))
            else {
                continue;
            };
            let Some(segment) = state.segments.checked_sub(1) else {
                bail!("the agent {agent} has run no op yet");
            };
            return Ok(format!("{}:s{segment}", state.incarnation));
        }
        bail!("the history of the agent {agent} holds no state; name the run id")
    }

    /// The system prompt of the newest full window in the executions from
    /// `from` on, marked as copied.
    fn earlier_system(&mut self, from: usize) -> Result<Option<Prompt>> {
        for exec in self.execs.clone().into_iter().skip(from) {
            let found = self.events(exec)?.iter().rev().find_map(|event| {
                let WorkflowEvent::ActivityScheduled { name, input, .. } = &event.event else {
                    return None;
                };
                if name != MODEL_TURN || input.get("prefix").is_some_and(|p| !p.is_null()) {
                    return None;
                }
                let request: ModelTurnRequest = serde_json::from_value(input.clone()).ok()?;
                let text = system_of(&request.messages)?;
                Some(Prompt {
                    text,
                    at: event.recorded_at,
                    copied: true,
                })
            });
            if found.is_some() {
                return Ok(found);
            }
        }
        Ok(None)
    }
}

/// The run id that the input of a model turn or a tool call names.
fn run_of(event: &WorkflowEvent) -> Option<&str> {
    let WorkflowEvent::ActivityScheduled { name, input, .. } = event else {
        return None;
    };
    if name != MODEL_TURN && name != TOOL_CALL {
        return None;
    }
    input.get("run_id").and_then(Value::as_str)
}

/// One scheduled model turn of the run.
#[derive(Debug)]
struct Pending {
    request: ModelTurnRequest,
    at: Option<Timestamp>,
}

/// One completed model turn of the run, before the results join it.
#[derive(Debug)]
struct Done {
    request: ModelTurnRequest,
    scheduled_at: Option<Timestamp>,
    turn: ModelTurn,
    at: Option<Timestamp>,
    ledger: Vec<LlmLedgerRow>,
    /// The outcome of each tool-call activity, by call id.
    outcomes: HashMap<String, ToolOutcome>,
}

/// What the walk over the events of the run found.
#[derive(Debug)]
struct Scan<'a> {
    run_id: &'a str,
    /// The model turns that wait for their outcome, by activity id.
    turns: HashMap<String, Pending>,
    /// The call id of each tool call that waits for its outcome, by
    /// activity id.
    calls: HashMap<String, String>,
    done: Vec<Done>,
    /// The first turn of the run, also when it failed.
    first: Option<Pending>,
    /// The system prompt of the first full window of the run.
    system: Option<Prompt>,
    /// The text, the message id and the time of the last op signal before
    /// the run.
    signal: Option<(Option<String>, Option<String>, Option<Timestamp>)>,
    /// Whether the walk has reached the run.
    seen: bool,
    /// The failed ops in the last state before the run.
    failures: u64,
    /// The first state after the last event of the run.
    state: Option<AgentState>,
}

impl<'a> Scan<'a> {
    fn new(run_id: &'a str) -> Self {
        Self {
            run_id,
            turns: HashMap::new(),
            calls: HashMap::new(),
            done: Vec::new(),
            first: None,
            system: None,
            signal: None,
            seen: false,
            failures: 0,
            state: None,
        }
    }

    /// Reads the events of one execution, with its ledger rows.
    fn read(&mut self, events: &[PagedEvent], ledger: &[LlmLedgerRow]) {
        let mut last = None;
        for (index, event) in events.iter().enumerate() {
            if run_of(&event.event) == Some(self.run_id) {
                last = Some(index);
            }
        }
        for (index, event) in events.iter().enumerate() {
            if !self.seen
                && let Some(before) = state_in(&event.event)
            {
                self.failures = before.failures;
            }
            match &event.event {
                WorkflowEvent::SignalReceived {
                    signal_name,
                    payload,
                } if signal_name == OP_SIGNAL && !self.seen => {
                    let op = payload.get("op").unwrap_or(payload);
                    let text = op.get("text").and_then(Value::as_str).map(String::from);
                    let id = op
                        .get("message_id")
                        .and_then(Value::as_str)
                        .map(String::from);
                    self.signal = Some((text, id, event.recorded_at));
                }
                WorkflowEvent::ActivityScheduled {
                    activity_id,
                    name,
                    input,
                    ..
                } if run_of(&event.event) == Some(self.run_id) => {
                    self.seen = true;
                    self.scheduled(&activity_id.to_string(), name, input, event.recorded_at);
                }
                WorkflowEvent::ActivityCompleted {
                    activity_id,
                    output,
                } => {
                    let rows = ledger
                        .iter()
                        .filter(|row| row.event_seq == event.event_id)
                        .cloned()
                        .collect();
                    self.completed(&activity_id.to_string(), output, event.recorded_at, rows);
                }
                WorkflowEvent::ActivityFailed { activity_id, .. } => {
                    self.turns.remove(&activity_id.to_string());
                    self.calls.remove(&activity_id.to_string());
                }
                _ => {}
            }
            if self.state.is_none() && last.is_some_and(|last| index > last) {
                self.state = state_in(&event.event);
            }
        }
    }

    /// Keeps a scheduled turn or call of the run.
    fn scheduled(&mut self, id: &str, name: &str, input: &Value, at: Option<Timestamp>) {
        if name == TOOL_CALL {
            if let Ok(request) = serde_json::from_value::<ToolCallRequest>(input.clone()) {
                self.calls.insert(String::from(id), request.call.id);
            }
            return;
        }
        let Ok(request) = serde_json::from_value::<ModelTurnRequest>(input.clone()) else {
            return;
        };
        if self.system.is_none() && request.prefix.is_none() {
            self.system = system_of(&request.messages).map(|text| Prompt {
                text,
                at,
                copied: false,
            });
        }
        if self.first.is_none() {
            self.first = Some(Pending {
                request: request.clone(),
                at,
            });
        }
        self.turns.insert(String::from(id), Pending { request, at });
    }

    /// Joins a completed activity to its turn or call.
    fn completed(
        &mut self,
        id: &str,
        output: &Value,
        at: Option<Timestamp>,
        ledger: Vec<LlmLedgerRow>,
    ) {
        if let Some(pending) = self.turns.remove(id) {
            if let Ok(turn) = serde_json::from_value::<ModelTurn>(output.clone()) {
                self.done.push(Done {
                    request: pending.request,
                    scheduled_at: pending.at,
                    turn,
                    at,
                    ledger,
                    outcomes: HashMap::new(),
                });
            }
        } else if let Some(call) = self.calls.remove(id)
            && let Ok(outcome) = serde_json::from_value::<ToolOutcome>(output.clone())
            && let Some(done) = self.done.last_mut()
        {
            // A tool round runs between its turn and the next one.
            done.outcomes.insert(call, outcome);
        }
    }

    /// The record of the run.
    fn finish(self) -> RunRecord {
        let (said, message_id, said_at) = self.signal.unwrap_or_default();
        let user = self
            .first
            .as_ref()
            .and_then(|first| user_in(&first.request.messages))
            .or(said)
            .map(|text| Said {
                text,
                at: said_at.or_else(|| self.first.as_ref().and_then(|first| first.at)),
            });
        // A failed op counts one failure and leaves the answer, the stop
        // and the transcript of the op before it in the state. So the state
        // after a failed run holds nothing of the run.
        let state = self.state.filter(|state| {
            state.failures <= self.failures
                && run_number(self.run_id).is_some_and(|segment| {
                    state.segments == segment.saturating_add(1)
                        && self.run_id.starts_with(&format!("{}:", state.incarnation))
                })
        });
        let transcript = state
            .as_ref()
            .map_or(&[][..], |state| state.transcript.as_slice());
        let mut turns = Vec::with_capacity(self.done.len());
        for (index, done) in self.done.iter().enumerate() {
            let before = match index.checked_sub(1) {
                Some(previous) => before(&self.done[previous], done),
                None => Vec::new(),
            };
            let next = self.done.get(index + 1);
            turns.push(turn(done, before, next, transcript));
        }
        // The system prompt opens the op, so it is no later than the
        // message that started it.
        let system = self.system.map(|mut system| {
            if let Some(said) = user.as_ref().and_then(|user| user.at) {
                system.at = Some(system.at.map_or(said, |at| at.min(said)));
            }
            system
        });
        RunRecord {
            run_id: self.run_id.to_owned(),
            message_id,
            system,
            user,
            turns,
            answer: state.as_ref().and_then(|state| state.last_answer.clone()),
            stop: state
                .as_ref()
                .and_then(|state| state.last_stop)
                .and_then(|stop| serde_json::to_value(stop).ok())
                .and_then(|stop| stop.as_str().map(String::from)),
        }
    }
}

/// The segment number of a run id `<incarnation>:s<segment>`.
fn run_number(run_id: &str) -> Option<u64> {
    run_id.rsplit_once(":s")?.1.parse().ok()
}

/// The record of one completed turn.
fn turn(done: &Done, before: Vec<Before>, next: Option<&Done>, transcript: &[ChatMessage]) -> Turn {
    let results = done
        .turn
        .calls()
        .iter()
        .zip(
            done.turn
                .decisions
                .iter()
                .map(Some)
                .chain(std::iter::repeat(None)),
        )
        .filter_map(|(call, decision)| result(done, call, decision, next, transcript))
        .collect();
    let (usage, cost_usd_micros, llm_calls) = spend(&done.turn, &done.ledger);
    Turn {
        at: done.at,
        before,
        model: done.ledger.first().map(|row| row.model.clone()),
        content: done.turn.content.clone(),
        stop: done.turn.stop,
        usage,
        cost_usd_micros,
        latency_ms: (!done.ledger.is_empty())
            .then(|| done.ledger.iter().map(|row| row.latency_ms).sum()),
        llm_calls,
        results,
    }
}

/// The result of `call`: from its activity, else from the window of the
/// next turn, else from the transcript that the op left, else from a
/// denial in its decision.
fn result(
    done: &Done,
    call: &autumn_harvest_agent::ToolCall,
    decision: Option<&ToolDecision>,
    next: Option<&Done>,
    transcript: &[ChatMessage],
) -> Option<CallResult> {
    let denied = match decision {
        Some(ToolDecision::Deny { reason }) => Some(reason.as_str()),
        _ => None,
    };
    let found = |content: String, is_error: Option<bool>, from: Origin| CallResult {
        call_id: call.id.clone(),
        content,
        is_error,
        from,
    };
    if let Some(outcome) = done.outcomes.get(&call.id) {
        return Some(found(
            outcome.content.clone(),
            Some(outcome.is_error),
            Origin::Activity,
        ));
    }
    let denial = denied.map(|_| true);
    if let Some(content) = next.and_then(|next| result_in(&next.request.messages, &call.id)) {
        return Some(found(content, denial, Origin::Window));
    }
    if let Some(content) = result_in(transcript, &call.id) {
        return Some(found(content, denial, Origin::Transcript));
    }
    denied.map(|reason| {
        found(
            json!({ "error": reason }).to_string(),
            Some(true),
            Origin::Decision,
        )
    })
}

/// The result for `call_id` in `messages`: the result of the last call with
/// that id. A provider can use one call id again, so an older result never
/// answers a later call. With no call in `messages`, the last result with
/// that id.
fn result_in(messages: &[ChatMessage], call_id: &str) -> Option<String> {
    let pairs = crate::tool_pairs::Pairs::of(messages);
    if let Some(call) = pairs.calls().iter().rev().find(|call| call.id == call_id) {
        return call.result.map(str::to_owned);
    }
    messages.iter().rev().find_map(|message| {
        message.content.iter().find_map(|part| match part {
            ContentPart::ToolResult {
                tool_call_id,
                content,
            } if tool_call_id == call_id => Some(content.clone()),
            _ => None,
        })
    })
}

/// The tokens, the cost and the model calls of a turn.
///
/// The ledger has a row per model call of the turn. With one row, the
/// tokens of the turn are its tokens. With more rows, the tokens are the
/// sums of the rows, and the cache counts stay those of the turn. A cache
/// hit has no row and made no call.
fn spend(turn: &ModelTurn, ledger: &[LlmLedgerRow]) -> (Usage, Option<u64>, u32) {
    let mut usage = Usage {
        prompt: u64::from(turn.usage.input_tokens),
        completion: u64::from(turn.usage.output_tokens),
        cached: u64::from(turn.usage.cache_read_tokens),
        cache_write: u64::from(turn.usage.cache_write_tokens),
    };
    if ledger.len() > 1 {
        usage.prompt = ledger.iter().map(|row| row.input_tokens).sum();
        usage.completion = ledger.iter().map(|row| row.output_tokens).sum();
    }
    let priced: Vec<u64> = ledger
        .iter()
        .filter_map(|row| row.cost_usd_micros)
        .collect();
    let cost = if priced.is_empty() {
        turn.cost_usd_micros
    } else {
        Some(priced.iter().sum())
    };
    let calls = match ledger.len() {
        0 if turn.cache_hit => 0,
        0 => 1,
        n => u32::try_from(n).unwrap_or(u32::MAX),
    };
    (usage, cost, calls)
}

/// What the engine put in the window of `done` after the reply of
/// `previous`, besides the tool results.
///
/// A window that still holds the reply of `previous` goes on from it: each
/// later user message is a message of a person, or a notice of the engine.
/// A window that does not hold it was reset.
fn before(previous: &Done, done: &Done) -> Vec<Before> {
    let messages = &done.request.messages;
    let reply = messages.iter().rposition(|message| {
        message.role == ChatRole::Assistant && message.content == previous.turn.content
    });
    let Some(reply) = reply.or_else(|| done.request.prefix.as_ref().map(|_| 0)) else {
        return vec![Before::Reset {
            system: system_of(messages).unwrap_or_default(),
            notes: notes_in(messages),
            at: done.scheduled_at,
        }];
    };
    messages
        .iter()
        .skip(reply + 1)
        .filter(|message| message.role == ChatRole::User)
        .filter_map(text_only)
        .map(|text| {
            let notice = is_notice(&text);
            let said = Said {
                text,
                at: done.scheduled_at,
            };
            if notice {
                Before::Notice(said)
            } else {
                Before::User(said)
            }
        })
        .collect()
}

/// The text of the system message that opens `messages`.
fn system_of(messages: &[ChatMessage]) -> Option<String> {
    let first = messages.first()?;
    (first.role == ChatRole::System).then(|| joined(first))
}

/// The message of the person in the first window of an op: the last user
/// message after the last reply of the model. Restored notes and the
/// notices of the engine do not count.
fn user_in(messages: &[ChatMessage]) -> Option<String> {
    let reply = messages
        .iter()
        .rposition(|message| message.role == ChatRole::Assistant && !restored(message))
        .map_or(0, |reply| reply + 1);
    messages[reply..]
        .iter()
        .filter(|message| message.role == ChatRole::User)
        .filter_map(text_only)
        .rfind(|text| !is_notice(text))
}

/// Whether `text` is a notice of the engine: the reset notice or the note
/// of an undo.
fn is_notice(text: &str) -> bool {
    text == RESET_NOTICE || crate::engine_note::is_text(text)
}

/// Whether `message` is the call of restored progress notes.
fn restored(message: &ChatMessage) -> bool {
    message.content.iter().any(|part| {
        matches!(part, ContentPart::ToolCall { id, .. } | ContentPart::ToolResult { tool_call_id: id, .. } if id == RESTORED_CALL_ID)
    })
}

/// The progress notes that a reset window restores.
fn notes_in(messages: &[ChatMessage]) -> Option<String> {
    messages.iter().find_map(|message| {
        message.content.iter().find_map(|part| match part {
            ContentPart::ToolCall { id, arguments, .. } if id == RESTORED_CALL_ID => arguments
                .get("notes")
                .and_then(Value::as_str)
                .map(String::from),
            _ => None,
        })
    })
}

/// The text of a message that holds only text.
fn text_only(message: &ChatMessage) -> Option<String> {
    message
        .content
        .iter()
        .all(|part| matches!(part, ContentPart::Text(_)))
        .then(|| joined(message))
}

/// The text parts of a message, joined.
fn joined(message: &ChatMessage) -> String {
    message
        .content
        .iter()
        .filter_map(|part| match part {
            ContentPart::Text(text) => Some(text.as_str()),
            ContentPart::ToolCall { .. } | ContentPart::ToolResult { .. } => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use autumn_harvest_agent::TokenUsage;

    use super::*;

    fn text(role: ChatRole, text: &str) -> ChatMessage {
        ChatMessage::text(role, text)
    }

    fn model_turn(content: &[ContentPart]) -> ModelTurn {
        serde_json::from_value(json!({
            "content": content,
            "stop": "end_turn",
            "usage": TokenUsage::new(10, 2),
            "decisions": [],
        }))
        .unwrap()
    }

    fn row(input: u64, output: u64, cost: Option<u64>) -> LlmLedgerRow {
        LlmLedgerRow {
            exec_id: ExecutionId::new(),
            event_seq: 3,
            call_index: 0,
            activity_name: String::from(MODEL_TURN),
            model: String::from("openai:m"),
            input_tokens: input,
            output_tokens: output,
            cost_usd_micros: cost,
            latency_ms: 40,
            recorded_at: Timestamp::UNIX_EPOCH,
        }
    }

    #[test]
    fn one_ledger_row_keeps_the_tokens_of_the_turn() {
        let mut turn = model_turn(&[]);
        turn.usage.cache_read_tokens = 4;
        turn.usage.cache_write_tokens = 1;
        turn.cost_usd_micros = Some(9);
        let (usage, cost, calls) = spend(&turn, &[row(10, 2, Some(7))]);
        assert_eq!(
            usage,
            Usage {
                prompt: 10,
                completion: 2,
                cached: 4,
                cache_write: 1
            }
        );
        assert_eq!(cost, Some(7), "the ledger prices the call");
        assert_eq!(calls, 1);
    }

    #[test]
    fn more_ledger_rows_sum_their_tokens_and_costs() {
        let turn = model_turn(&[]);
        let (usage, cost, calls) = spend(&turn, &[row(10, 2, Some(7)), row(5, 1, None)]);
        assert_eq!((usage.prompt, usage.completion), (15, 3));
        assert_eq!(cost, Some(7));
        assert_eq!(calls, 2);
    }

    #[test]
    fn a_cache_hit_made_no_call_and_a_turn_with_no_row_made_one() {
        let mut turn = model_turn(&[]);
        turn.cost_usd_micros = Some(3);
        assert_eq!(
            spend(&turn, &[]).1,
            Some(3),
            "an unpriced ledger keeps the turn cost"
        );
        assert_eq!(spend(&turn, &[]).2, 1);
        turn.cache_hit = true;
        assert_eq!(spend(&turn, &[]).2, 0);
    }

    #[test]
    fn the_person_spoke_after_the_last_reply_and_before_the_restored_notes() {
        let messages = [
            text(ChatRole::System, "be kind"),
            text(ChatRole::User, "earlier"),
            text(ChatRole::Assistant, "an earlier answer"),
            text(ChatRole::User, "now this"),
            ChatMessage {
                role: ChatRole::Assistant,
                content: vec![ContentPart::ToolCall {
                    id: String::from(RESTORED_CALL_ID),
                    name: String::from("save_progress"),
                    arguments: json!({"notes": "n"}),
                }],
            },
            ChatMessage {
                role: ChatRole::Tool,
                content: vec![ContentPart::ToolResult {
                    tool_call_id: String::from(RESTORED_CALL_ID),
                    content: String::from("{}"),
                }],
            },
        ];
        assert_eq!(user_in(&messages).as_deref(), Some("now this"));
        assert_eq!(notes_in(&messages).as_deref(), Some("n"));
        assert_eq!(system_of(&messages).as_deref(), Some("be kind"));
        assert_eq!(user_in(&messages[..3]), None, "no message after the reply");
        assert_eq!(system_of(&messages[1..]), None);
    }

    fn done(messages: &[ChatMessage], prefix: bool, content: &[ContentPart]) -> Done {
        let mut request: ModelTurnRequest = serde_json::from_value(json!({
            "run_id": "i:s0",
            "steps_used": 0,
            "max_steps": 5,
            "usage": TokenUsage::default(),
            "messages": messages,
        }))
        .unwrap();
        if prefix {
            request.prefix = serde_json::from_value(json!({"digest": "d", "len": 2})).unwrap();
        }
        Done {
            request,
            scheduled_at: None,
            turn: model_turn(content),
            at: None,
            ledger: Vec::new(),
            outcomes: HashMap::new(),
        }
    }

    #[test]
    fn a_later_window_names_the_steers_and_notices_after_the_last_reply() {
        let reply = vec![ContentPart::Text(String::from("working"))];
        let previous = done(&[], false, &reply);
        let next = done(
            &[
                ChatMessage {
                    role: ChatRole::Assistant,
                    content: reply,
                },
                text(ChatRole::User, "also this"),
                text(ChatRole::User, RESET_NOTICE),
                crate::engine_note::tests::note(),
            ],
            true,
            &[],
        );
        let found = before(&previous, &next);
        assert!(
            matches!(&found[..], [Before::User(user), Before::Notice(_), Before::Notice(_)] if user.text == "also this")
        );
    }

    #[test]
    fn a_full_window_without_the_last_reply_is_a_reset() {
        let previous = done(&[], false, &[ContentPart::Text(String::from("a"))]);
        let next = done(
            &[text(ChatRole::System, "sys"), text(ChatRole::User, "task")],
            false,
            &[],
        );
        assert_eq!(
            before(&previous, &next),
            [Before::Reset {
                system: String::from("sys"),
                notes: None,
                at: None
            }]
        );
    }

    #[test]
    fn a_call_finds_its_result_in_the_next_window_the_transcript_or_its_denial() {
        let call = autumn_harvest_agent::ToolCall {
            id: String::from("c1"),
            name: String::from("t"),
            arguments: json!({}),
        };
        let answered = [ChatMessage {
            role: ChatRole::Tool,
            content: vec![ContentPart::ToolResult {
                tool_call_id: String::from("c1"),
                content: String::from("seen"),
            }],
        }];
        let this = done(&[], false, &[]);
        let next = done(&answered, true, &[]);
        let deny = ToolDecision::Deny {
            reason: String::from("no"),
        };
        let window = result(&this, &call, Some(&deny), Some(&next), &[]).unwrap();
        assert_eq!((window.from, window.is_error), (Origin::Window, Some(true)));
        let kept = result(&this, &call, None, None, &answered).unwrap();
        assert_eq!((kept.from, kept.is_error), (Origin::Transcript, None));
        let denied = result(&this, &call, Some(&deny), None, &[]).unwrap();
        assert_eq!(denied.from, Origin::Decision);
        assert_eq!(denied.content, r#"{"error":"no"}"#);
        assert_eq!(result(&this, &call, None, None, &[]), None);
    }

    #[test]
    fn a_reused_call_id_never_takes_the_result_of_an_earlier_round() {
        let call = autumn_harvest_agent::ToolCall {
            id: String::from("call_0"),
            name: String::from("t"),
            arguments: json!({}),
        };
        let asked = |id: &str| ChatMessage {
            role: ChatRole::Assistant,
            content: vec![ContentPart::ToolCall {
                id: id.to_owned(),
                name: String::from("t"),
                arguments: json!({}),
            }],
        };
        let answered = ChatMessage {
            role: ChatRole::Tool,
            content: vec![ContentPart::ToolResult {
                tool_call_id: String::from("call_0"),
                content: String::from("old"),
            }],
        };
        // The op stopped before the last call got its result.
        let transcript = [asked("call_0"), answered, asked("call_0")];
        let this = done(&[], false, &[]);
        assert_eq!(result(&this, &call, None, None, &transcript), None);
    }

    #[test]
    fn a_run_id_names_its_segment() {
        assert_eq!(run_number("abc:s12"), Some(12));
        assert_eq!(run_number("abc"), None);
    }
}
