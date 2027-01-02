//! What the owner can undo while a call waits (ADR
//! `the-owner-undoes-a-step`).
//!
//! Under `[reversibility] mode = "enforce"`, a call that can be taken back
//! leaves an undo token in the history of its run. [`reach_of`] reads that
//! history and the signal of the call that waits. It finds the earlier
//! calls of the same op that an undo still reaches, and whether an approval
//! of the call that waits would end them.
//!
//! The engine decides each undo again when it runs it. So a step that this
//! module shows in error costs one refused undo, never a wrong write.

use std::collections::{HashMap, HashSet};

use autumn_harvest_agent::reversibility::kernel::{TokenState, fold_token, role_in};
use autumn_harvest_agent::reversibility::{
    CallClass, CompensateRequest, Compensated, OutcomeKind, Role,
};
use autumn_harvest_agent::{
    ContentPart, ModelTurn, ModelTurnRequest, ToolCall, ToolCallRequest, ToolOutcome,
};
use autumn_harvest_sqlite::WorkflowEvent;
use littleguy_core::op_plan::UPDATE_PLAN_TOOL;
use littleguy_core::undo_reach;
use serde_json::Value;

/// The activity of one model turn. The engine does not export the names.
const MODEL_TURN: &str = "agent_model_turn";
/// The activity of a call with no undo.
const TOOL_CALL: &str = "agent_tool_call";
/// The activity of a call that can leave an undo token.
const TOOL_EFFECT: &str = "agent_tool_effect";
/// The activity that takes one call back.
const COMPENSATE: &str = "agent_tool_compensate";

/// The most characters of the arguments that a step shows.
const MAX_SHOWN: usize = 120;

/// The place of a call in its run: the round and the position that the
/// signals of the engine name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Place {
    /// The tool round, over the life of the assistant.
    pub round: u32,
    /// The position of the call in its round.
    pub position: usize,
}

impl std::fmt::Display for Place {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}", self.round, self.position)
    }
}

impl Place {
    /// The place that `text` names as `round:position`.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let (round, position) = text.split_once(':')?;
        Some(Self {
            round: round.parse().ok()?,
            position: position.parse().ok()?,
        })
    }
}

/// One earlier call that an undo reaches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    /// Where the call is.
    pub place: Place,
    /// The id of the call.
    pub call_id: String,
    /// The tool.
    pub tool: String,
    /// The start of the arguments, on one line.
    pub text: String,
}

/// What an undo reaches while a call waits.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reach {
    /// The steps, newest first. The undo of one also undoes each newer one.
    pub steps: Vec<Step>,
    /// The oldest step whose undo is on its way.
    pub asked: Option<Step>,
    /// Whether an approval of the call that waits ends them: nobody can
    /// take that call back, and an undo runs only after it.
    pub approval_ends: bool,
}

/// The place and the call id that the signal `signal` of a wait names.
#[must_use]
pub fn wait_place(signal: &str) -> Option<(Place, &str)> {
    use autumn_harvest_agent::approval::approval_call_id;
    use autumn_harvest_agent::authorization::authorization_call_id;

    let call_id = approval_call_id(signal).or_else(|| authorization_call_id(signal))?;
    let mut parts = signal.splitn(4, ':').skip(1);
    let place = Place {
        round: parts.next()?.parse().ok()?,
        position: parts.next()?.parse().ok()?,
    };
    Some((place, call_id))
}

/// One tool call of a recorded turn.
#[derive(Debug, Clone)]
struct Call {
    id: String,
    tool: String,
    arguments: Value,
    /// The class at the decision, then the class of the outcome.
    class: Option<CallClass>,
    /// The step of its request, once it ran.
    step: Option<u32>,
    /// Whether it ran to its end. A call that waits for a connect runs
    /// again.
    ended: bool,
    /// Whether nobody can take the call back, once it ran.
    pivot: bool,
    /// The end of the undo window, when the outcome holds a token.
    until_ms: Option<i64>,
    /// Whether an undo of the token ran.
    token: TokenState,
}

/// One recorded turn that asked for a tool.
#[derive(Debug, Clone)]
struct Turn {
    run_id: String,
    calls: Vec<Call>,
}

/// An activity that the history scheduled and did not end yet.
enum Open {
    Model(String),
    Tool(Box<ToolCallRequest>),
    Undo(CompensateRequest),
}

/// The scheduled activity `name` with `input`, when this module reads it.
fn open_of(name: &str, input: &Value) -> Option<Open> {
    fn read<T: serde::de::DeserializeOwned>(input: &Value) -> Option<T> {
        serde_json::from_value(input.clone()).ok()
    }
    match name {
        MODEL_TURN => read::<ModelTurnRequest>(input).map(|request| Open::Model(request.run_id)),
        TOOL_CALL | TOOL_EFFECT => read(input).map(|request| Open::Tool(Box::new(request))),
        COMPENSATE => read(input).map(Open::Undo),
        _ => None,
    }
}

/// The calls of `turn`, before any of them ran.
fn calls_of(turn: &ModelTurn) -> Vec<Call> {
    turn.content
        .iter()
        .filter_map(|part| match part {
            ContentPart::ToolCall {
                id,
                name,
                arguments,
            } => Some((id, name, arguments)),
            _ => None,
        })
        .enumerate()
        .map(|(position, (id, tool, arguments))| Call {
            id: id.clone(),
            tool: tool.clone(),
            arguments: arguments.clone(),
            class: turn.classes.get(position).cloned(),
            step: None,
            ended: false,
            pivot: false,
            until_ms: None,
            token: TokenState::Open,
        })
        .collect()
}

/// Whether a call of `class` ends its unit of work.
const fn is_pivot(class: Option<&CallClass>) -> bool {
    matches!(role_in(class, true), Role::P | Role::R)
}

/// The call of one turn that `ran` names. A turn can hold two calls with
/// one id. The calls run in order, so the first one that has not ended is
/// the one, and equal arguments win: a call that the owner denied never
/// ends.
fn occurrence<'a>(calls: &'a mut [Call], ran: &ToolCall) -> Option<&'a mut Call> {
    let waits = |call: &Call| call.id == ran.id && !call.ended;
    let at = calls
        .iter()
        .position(|call| waits(call) && call.arguments == ran.arguments)
        .or_else(|| calls.iter().position(waits))
        .or_else(|| calls.iter().rposition(|call| call.id == ran.id))?;
    calls.get_mut(at)
}

/// Notes `outcome` of the call that `request` ran.
fn note_outcome(turns: &mut [Turn], request: &ToolCallRequest, outcome: &ToolOutcome) {
    // A provider can use one call id again, so the newest turn with the id
    // is the one that ran.
    let Some(turn) = turns.iter_mut().rev().find(|turn| {
        turn.run_id == request.run_id && turn.calls.iter().any(|call| call.id == request.call.id)
    }) else {
        return;
    };
    let Some(call) = occurrence(&mut turn.calls, &request.call) else {
        return;
    };
    // A person can edit the arguments, so the request says what ran.
    call.arguments.clone_from(&request.call.arguments);
    call.step = Some(request.step);
    call.ended = outcome.kind != Some(OutcomeKind::AwaitingAuthorization);
    if outcome.class.is_some() {
        call.class.clone_from(&outcome.class);
    }
    let no_effect = matches!(
        outcome.kind,
        Some(OutcomeKind::NoEffect | OutcomeKind::AwaitingAuthorization)
    );
    call.pivot = !no_effect && is_pivot(call.class.as_ref());
    call.until_ms = outcome
        .undo
        .as_ref()
        .and_then(|token| token.valid_until())
        .map(autumn_harvest::jiff::Timestamp::as_millisecond);
}

/// The turns of `events` that asked for a tool, with what their calls did.
fn turns_of(events: &[WorkflowEvent]) -> Vec<Turn> {
    let mut open = HashMap::new();
    let mut turns: Vec<Turn> = Vec::new();
    for event in events {
        match event {
            WorkflowEvent::ActivityScheduled {
                activity_id,
                name,
                input,
                ..
            } => {
                if let Some(found) = open_of(name, input) {
                    open.insert(*activity_id, found);
                }
            }
            WorkflowEvent::ActivityCompleted {
                activity_id,
                output,
            } => match open.remove(activity_id) {
                Some(Open::Model(run_id)) => {
                    let calls = serde_json::from_value::<ModelTurn>(output.clone())
                        .map(|turn| calls_of(&turn))
                        .unwrap_or_default();
                    if !calls.is_empty() {
                        turns.push(Turn { run_id, calls });
                    }
                }
                Some(Open::Tool(request)) => {
                    if let Ok(outcome) = serde_json::from_value::<ToolOutcome>(output.clone()) {
                        note_outcome(&mut turns, &request, &outcome);
                    }
                }
                Some(Open::Undo(request)) => {
                    let status = serde_json::from_value::<Compensated>(output.clone())
                        .map(|done| done.status);
                    let call = turns
                        .iter_mut()
                        .rev()
                        // The engine takes the newest call back first.
                        .flat_map(|turn| turn.calls.iter_mut().rev())
                        .find(|call| {
                            call.id == request.call.call_id
                                && call.step == Some(request.call.step)
                                && call.until_ms.is_some()
                                && call.token == TokenState::Open
                        });
                    if let (Ok(status), Some(call)) = (status, call) {
                        call.token = fold_token(call.token, status.kernel());
                    }
                }
                None => {}
            },
            _ => {}
        }
    }
    turns
}

/// What an undo reaches at `now_ms`, while the run with the history
/// `events` waits on `signal`. `asked` holds the places whose undo is on
/// its way. An undo also covers each newer step. An `update_plan` call
/// changes nothing, so it is no step.
///
/// The round of a signal counts over the life of the assistant, and a run
/// holds the history of one op. So the round of the call that waits gives
/// the round of each earlier turn.
#[must_use]
pub fn reach_of(
    events: &[WorkflowEvent],
    signal: &str,
    asked: &HashSet<Place>,
    now_ms: i64,
) -> Reach {
    let Some((wait, call_id)) = wait_place(signal) else {
        return Reach::default();
    };
    let turns = turns_of(events);
    let Some(anchor) = turns.iter().rposition(|turn| {
        turn.calls
            .get(wait.position)
            .is_some_and(|call| call.id == call_id)
    }) else {
        return Reach::default();
    };
    let run_id = &turns[anchor].run_id;
    let mut calls = Vec::new();
    for (index, turn) in turns.iter().enumerate().take(anchor + 1) {
        let Some(round) = u32::try_from(anchor - index)
            .ok()
            .and_then(|back| wait.round.checked_sub(back))
        else {
            continue;
        };
        for (position, call) in turn.calls.iter().enumerate() {
            // A call that did not run changed nothing.
            if call.step.is_some() {
                calls.push((Place { round, position }, turn, call));
            }
        }
    }
    let pivots: Vec<bool> = calls.iter().map(|(_, _, call)| call.pivot).collect();
    let first = undo_reach::reach(&pivots, pivots.len());
    let oldest_asked = asked.iter().min();
    let steps: Vec<Step> = calls
        .iter()
        .enumerate()
        .rev()
        .filter(|(index, (place, turn, call))| {
            turn.run_id == *run_id
                && call.tool != UPDATE_PLAN_TOOL
                && undo_reach::offers(
                    *index >= first,
                    call.token == TokenState::Open,
                    call.until_ms,
                    now_ms,
                    oldest_asked.is_some_and(|asked| asked <= place),
                )
        })
        .map(|(_, (place, _, call))| Step {
            place: *place,
            call_id: call.id.clone(),
            tool: call.tool.clone(),
            text: shown(&call.arguments),
        })
        .collect();
    Reach {
        steps,
        asked: None,
        approval_ends: is_pivot(turns[anchor].calls[wait.position].class.as_ref()),
    }
}

/// `arguments` on one line, for a person: each field as `name: value`, cut
/// at [`MAX_SHOWN`] characters. A mark stands for each character that does
/// not show.
fn shown(arguments: &Value) -> String {
    let plain = |value: &Value| {
        value
            .as_str()
            .map_or_else(|| value.to_string(), str::to_owned)
    };
    let text = arguments.as_object().map_or_else(
        || plain(arguments),
        |fields| {
            fields
                .iter()
                .map(|(name, value)| format!("{name}: {}", plain(value)))
                .collect::<Vec<_>>()
                .join(", ")
        },
    );
    let mut chars = text.chars().map(|c| if c.is_control() { ' ' } else { c });
    let mut line: String = chars.by_ref().take(MAX_SHOWN).collect();
    if chars.next().is_some() {
        line.push('…');
    }
    littleguy_core::code_text::text(&line)
}

/// An earlier call of the same tool whose outcome nobody knows. The call
/// that waits holds until the owner says what happened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unsure {
    /// The signal that takes the answer.
    pub signal: String,
    /// Whether only a clear of the whole tool lifts the hold.
    pub clear_only: bool,
}

/// What the engine writes before the signal of the unknown outcome.
const PENDING_ANSWER: &str = "pending: answer ";
/// What it writes when too many outcomes are unknown.
const PENDING_CLEAR: &str = "pending: only an operator ClearAll on ";
/// What it writes when a call would end the undo of the earlier steps.
const NO_RETURN: &str = "point of no return: ";

/// The unknown outcome that `reason`, the reason of a call that waits,
/// names. The engine puts the signal in the reason only.
#[must_use]
pub fn unsure_in(reason: &str) -> Option<Unsure> {
    let (text, end, clear_only) = if let Some((_, text)) = reason.split_once(PENDING_ANSWER) {
        (text, " to lift this gate", false)
    } else {
        let (_, text) = reason.split_once(PENDING_CLEAR)?;
        (text, " lifts this gate", true)
    };
    let (signal, _) = text.split_once(end)?;
    signal
        .starts_with(autumn_harvest_agent::reserved::TOOL_RECONCILE_PREFIX)
        .then(|| Unsure {
            signal: signal.to_owned(),
            clear_only,
        })
}

/// Whether `reason` tells the owner something that the reviewer of
/// `approve = "auto"` cannot judge: an unknown outcome, or the end of the
/// undo of the earlier steps.
#[must_use]
pub fn owner_decides(reason: &str) -> bool {
    reason.contains(NO_RETURN) || reason.contains("pending: ")
}

#[cfg(test)]
mod tests;
