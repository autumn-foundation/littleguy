//! Whose answer it is (ADR `an-answer-goes-to-its-asker`).
//!
//! All persons share one conversation, and `last_answer` of the agent state
//! is the answer of the newest op. That op can belong to another person, or
//! to a tick. So the daemon sends `last_answer` to a person only when the
//! op of that person is the newest op. Else the answer comes from the turn
//! of that op in the transcript, or there is no answer.

use autumn_harvest_agent::approval::approval_call_id;
use autumn_harvest_agent::authorization::authorization_call_id;
use autumn_harvest_agent::{AgentState, ChatMessage, ChatRole, ContentPart};
use littleguy_stores::ApprovalRecord;

use super::{answer_in, answer_of, message_text};
use crate::protocol::Response;

/// Where the assistant stood before an op.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Mark {
    /// The life of the assistant.
    incarnation: String,
    /// The ops that ran.
    segments: u64,
    /// The ops that failed.
    failures: u64,
}

impl Mark {
    /// The mark of `state`.
    pub(super) fn of(state: &AgentState) -> Self {
        Self {
            incarnation: state.incarnation.clone(),
            segments: state.segments,
            failures: state.failures,
        }
    }
}

/// Whether `state` is the state right after the one op that ran since
/// `before`. With no state before it, the op was the first op.
pub(super) fn alone(before: Option<&Mark>, state: &AgentState) -> bool {
    before.map_or(state.segments == 1, |before| {
        before.incarnation == state.incarnation && state.segments == before.segments + 1
    })
}

/// A request that waits, and where the assistant stood before its op. The
/// state holds an op only once the op ends, so a state read during the wait
/// gives the mark.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Waited {
    /// The number of the request.
    pub(super) approval: i64,
    /// The mark. `None` when the op is the first op.
    pub(super) before: Option<Mark>,
}

/// The answer of the op that waited on `record`, from the `state` after it.
///
/// `waited` is what the daemon noted during the wait. After a restart it
/// can be missing, and then the transcript gives the answer.
pub(super) fn of_request(
    record: &ApprovalRecord,
    waited: Option<&Waited>,
    state: &AgentState,
) -> Response {
    let noted = waited.filter(|waited| waited.approval == record.id);
    if let Some(waited) = noted
        && alone(waited.before.as_ref(), state)
    {
        let failures = waited.before.as_ref().map_or(0, |before| before.failures);
        if state.failures > failures {
            return Response::NoAnswer {
                reason: state
                    .last_error
                    .clone()
                    .unwrap_or_else(|| String::from("the op failed")),
            };
        }
        return answer_of(
            state.last_stop,
            state.last_answer.as_deref().unwrap_or_default(),
        );
    }
    // The op did not end yet, such as while it waits to ask the model again.
    let runs_on = noted.is_some_and(|waited| {
        waited
            .before
            .as_ref()
            .map_or(state.segments == 0, |before| {
                before.incarnation == state.incarnation && before.segments == state.segments
            })
    });
    let call = record
        .signal
        .as_deref()
        .and_then(|signal| approval_call_id(signal).or_else(|| authorization_call_id(signal)))
        .filter(|_| !runs_on);
    answer_of(
        None,
        &call
            .and_then(|call| after_call(&state.transcript, call))
            .unwrap_or_default(),
    )
}

/// The last text of the newest turn that made the call `call`. A turn of a
/// tick never counts, because no person asked for it.
fn after_call(transcript: &[ChatMessage], call: &str) -> Option<String> {
    let mut end = transcript.len();
    while end > 0 {
        let start = transcript[..end]
            .iter()
            .rposition(crate::engine_note::opens_turn)
            .unwrap_or(0);
        let turn = &transcript[start..end];
        let of_tick = crate::wake::is_tick(&message_text(&transcript[start]));
        let called = turn
            .iter()
            .flat_map(|message| &message.content)
            .any(|part| matches!(part, ContentPart::ToolCall { id, .. } if id.as_str() == call));
        if called && !of_tick {
            return last_text(turn);
        }
        end = start;
    }
    None
}

/// The last text that the assistant wrote in `turn`.
fn last_text(turn: &[ChatMessage]) -> Option<String> {
    turn.iter()
        .rev()
        .filter(|message| message.role == ChatRole::Assistant)
        .map(message_text)
        .find(|text| !text.is_empty())
}

/// The answer to a message that comes again, whose words are `asked`. The
/// transcript keeps no message id, so the words find the turn. When two
/// turns have these words, nobody can tell which person wrote which one.
/// Then there is no answer.
pub(super) fn again(transcript: &[ChatMessage], asked: &str) -> Option<String> {
    let turns = transcript
        .iter()
        .filter(|message| message.role == ChatRole::User && message_text(message) == asked.trim())
        .count();
    if turns != 1 {
        return None;
    }
    match answer_in(transcript, asked) {
        Response::Reply { text, .. } => Some(text),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn user(text: &str) -> ChatMessage {
        ChatMessage::text(ChatRole::User, text)
    }

    fn said(text: &str) -> ChatMessage {
        ChatMessage::text(ChatRole::Assistant, text)
    }

    fn call(id: &str) -> ChatMessage {
        ChatMessage {
            role: ChatRole::Assistant,
            content: vec![ContentPart::ToolCall {
                id: String::from(id),
                name: String::from("run_code"),
                arguments: json!({}),
            }],
        }
    }

    fn tick() -> ChatMessage {
        user(&format!("{}\ncheck in", crate::wake::BRIEF_MARK))
    }

    fn record(id: i64, call: &str) -> ApprovalRecord {
        ApprovalRecord {
            id,
            tool: String::from("run_code"),
            arguments: Value::Null,
            truncated: false,
            reason: String::new(),
            signal: Some(autumn_harvest_agent::approval::approval_signal(1, 0, call)),
            execution: None,
            requester: None,
            verdict: None,
            closed: false,
        }
    }

    fn state(segments: u64, last: &str, transcript: Vec<ChatMessage>) -> AgentState {
        let mut state = AgentState::default();
        state.segments = segments;
        state.last_answer = Some(String::from(last));
        state.transcript = transcript;
        state
    }

    fn text(response: Response) -> Option<String> {
        match response {
            Response::Reply { text, .. } => Some(text),
            _ => None,
        }
    }

    #[test]
    fn the_newest_op_answers_only_when_it_is_the_op_that_waited() {
        let turns = || {
            vec![
                user("mine"),
                call("c-1"),
                said("my answer"),
                tick(),
                said("private news"),
            ]
        };
        let waited = Waited {
            approval: 1,
            before: Some(Mark::of(&state(3, "older", Vec::new()))),
        };
        let one = state(4, "my answer", turns()[..3].to_vec());
        assert_eq!(
            text(of_request(&record(1, "c-1"), Some(&waited), &one)).as_deref(),
            Some("my answer")
        );
        let two = state(5, "private news", turns());
        assert_eq!(
            text(of_request(&record(1, "c-1"), Some(&waited), &two)).as_deref(),
            Some("my answer")
        );
        // A message of another person can run in the same drive too.
        let mut queued = turns()[..3].to_vec();
        queued.extend([user("theirs"), said("their answer")]);
        let queued = state(5, "their answer", queued);
        assert_eq!(
            text(of_request(&record(1, "c-1"), Some(&waited), &queued)).as_deref(),
            Some("my answer")
        );
        // A restart loses the note, and the transcript still tells.
        assert_eq!(
            text(of_request(&record(1, "c-1"), None, &two)).as_deref(),
            Some("my answer")
        );
    }

    /// The note of an undo comes between the call and the answer, and it
    /// starts no turn (issue #657).
    #[test]
    fn an_undo_in_the_op_keeps_its_answer() {
        let note = crate::engine_note::tests::note;
        let mine = vec![user("mine"), call("c-1"), note(), said("my answer")];
        let found = |turns| text(of_request(&record(1, "c-1"), None, &state(4, "", turns)));
        assert_eq!(found(mine).as_deref(), Some("my answer"));
        let news = vec![tick(), note(), call("c-1"), said("private news")];
        assert_eq!(found(news), None, "a tick answers no person");
    }

    #[test]
    fn an_op_that_left_no_turn_never_borrows_an_older_answer() {
        let older = vec![user("the owner asks"), call("c-0"), said("private")];
        let waited = Waited {
            approval: 1,
            before: Some(Mark::of(&state(3, "private", Vec::new()))),
        };
        // The op still waits for a retry of the model. Some providers use
        // a call id again, and that gives no older answer either.
        let running = state(3, "private", older.clone());
        for id in ["c-1", "c-0"] {
            assert_eq!(
                text(of_request(&record(1, id), Some(&waited), &running)),
                None
            );
        }
        // The op failed, so the state keeps the older answer.
        let mut failed = state(4, "private", older);
        failed.failures = 1;
        failed.last_error = Some(String::from("no model"));
        assert_eq!(
            of_request(&record(1, "c-1"), Some(&waited), &failed),
            Response::NoAnswer {
                reason: String::from("no model")
            }
        );
        assert_eq!(text(of_request(&record(1, "c-1"), None, &failed)), None);
    }

    #[test]
    fn a_message_that_comes_again_gets_only_the_answer_to_its_words() {
        let turns = vec![user("ping"), said("pong"), user("secret"), said("private")];
        assert_eq!(again(&turns, " ping ").as_deref(), Some("pong"));
        assert_eq!(again(&turns, "gone from the window"), None);
        let twice = vec![user("news?"), said("none"), user("news?"), said("private")];
        assert_eq!(again(&twice, "news?"), None);
    }
}
