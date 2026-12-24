//! The turns that a reopened thread of an editor shows (ADR
//! `an-editor-thread-outlives-a-restart`, issue #590).
//!
//! The transcript holds only the last `window` messages. So a replay from
//! it alone begins in the middle of a longer conversation. The runtime
//! database still keeps the older ops, as `lg history` shows them. The
//! replay puts the kept turns that the window dropped before the turns of
//! the window.
//!
//! The kept turns are those of the web, the CLI and the editor. A Slack or
//! Discord message shows only while the window holds it.

use std::path::Path;

use anyhow::Result;
use autumn_harvest_agent::{AgentId, AgentState};
use littleguy_acp::load::{MAX_REPLAY, replay_from};
use littleguy_stores::conversations::{self, PastOp};

use super::history;
use crate::protocol::{Response, Speaker, Turn};

/// One kept op: the message of the owner, then the answers.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Kept {
    /// The text turns. The first one is the message.
    turns: Vec<Turn>,
    /// Whether the history holds the state after the op.
    stated: bool,
}

/// The replay of the conversation that goes on. `conversation` is its id
/// in the listing, and `state` is the state of the assistant.
///
/// # Errors
///
/// Returns an error when the database cannot be read or a snapshot does
/// not decode.
pub(super) fn answer(
    db: &Path,
    assistant: &AgentId,
    conversation: Option<i64>,
    state: Option<&AgentState>,
) -> Result<Response> {
    let ops = conversation
        .map(|id| conversations::conversation(db, history::agent(assistant), id))
        .transpose()?
        .flatten()
        .unwrap_or_default();
    let window = state.map_or_else(Vec::new, |state| super::turns(&state.transcript));
    let mut turns = joined(kept(&ops)?, window);
    let older = replay_from(turns.len(), MAX_REPLAY);
    turns.drain(..older);
    Ok(Response::EditorReplay { turns, older })
}

/// The text turns of each op that did not fail. A failed op leaves no turn
/// in the transcript, so a replay never shows it, whatever the window is.
fn kept(ops: &[PastOp]) -> Result<Vec<Kept>> {
    let mut failures = None;
    let mut kept = Vec::with_capacity(ops.len());
    for op in ops {
        let turns = history::op_turns(op, &mut failures)?;
        if turns.iter().any(|turn| turn.failed) {
            continue;
        }
        kept.push(Kept {
            turns: turns
                .into_iter()
                .filter(|turn| !turn.text.is_empty())
                .map(|turn| Turn {
                    from: turn.from,
                    text: turn.text,
                })
                .collect(),
            stated: op.after.is_some(),
        });
    }
    Ok(kept)
}

/// The turns of `kept` that `window` does not hold, then `window`.
///
/// The window drops whole ops from the start. So the ops that it holds are
/// the last ones, in order. The walk goes back from the newest op and finds
/// the message of each in the window. The first op that it does not find is
/// the newest that the window dropped. An op with no state may still wait,
/// so a miss of one says nothing.
fn joined(mut kept: Vec<Kept>, window: Vec<Turn>) -> Vec<Turn> {
    let mut said = window
        .iter()
        .rev()
        .filter(|turn| turn.from == Speaker::Person);
    let mut older = 0;
    for (index, op) in kept.iter().enumerate().rev() {
        let Some(message) = op.turns.first() else {
            continue;
        };
        // A miss reads the rest of the window, so look on a copy.
        let mut ahead = said.clone();
        if ahead.any(|turn| turn.text == message.text) {
            said = ahead;
        } else if op.stated {
            older = index + 1;
            break;
        }
    }
    kept.truncate(older);
    if let Some(last) = kept.last_mut() {
        // An op larger than the window loses only its start. The window
        // still shows its last answer, so do not show that twice.
        let mut rest = window
            .iter()
            .take_while(|turn| turn.from != Speaker::Person);
        if last.turns.len() > 1
            && last
                .turns
                .last()
                .is_some_and(|answer| rest.any(|turn| turn.text == answer.text))
        {
            last.turns.truncate(1);
        }
    }
    kept.into_iter()
        .flat_map(|op| op.turns)
        .chain(window)
        .collect()
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn turn(from: Speaker, text: &str) -> Turn {
        Turn {
            from,
            text: text.to_owned(),
        }
    }

    fn op(message: &str) -> Kept {
        Kept {
            turns: vec![
                turn(Speaker::Person, message),
                turn(Speaker::Assistant, &format!("re {message}")),
            ],
            stated: true,
        }
    }

    fn flat(ops: &[Kept]) -> Vec<Turn> {
        ops.iter().flat_map(|op| op.turns.clone()).collect()
    }

    /// A chat service shares the window, and its message is no kept op.
    #[test]
    fn a_message_of_a_chat_service_stays_in_its_place() {
        let ops = [op("a"), op("b"), op("c")];
        let window = [flat(&[op("slack")]), flat(&ops[1..])].concat();
        let shown = joined(ops.to_vec(), window.clone());
        assert_eq!(shown, [flat(&ops[..1]), window].concat());
    }

    /// The newest message waits for its answer, so no window holds it.
    #[test]
    fn a_message_that_waits_is_not_an_older_turn() {
        let ops = [op("a"), op("b")];
        let mut waits = op("c");
        waits.stated = false;
        waits.turns.truncate(1);
        let shown = joined([ops.to_vec(), vec![waits]].concat(), flat(&ops[1..]));
        assert_eq!(shown, flat(&ops));
    }

    /// The window began inside the only op that it holds.
    #[test]
    fn an_op_that_lost_its_start_shows_its_answer_once() {
        let window = vec![
            turn(Speaker::Assistant, "step"),
            turn(Speaker::Assistant, "re b"),
        ];
        let shown = joined(vec![op("a"), op("b")], window.clone());
        let before = [flat(&[op("a")]), vec![turn(Speaker::Person, "b")]].concat();
        assert_eq!(shown, [before, window].concat());
    }

    #[test]
    fn a_window_with_no_kept_op_shows_whole() {
        let window = flat(&[op("slack")]);
        assert_eq!(joined(Vec::new(), window.clone()), window);
    }

    proptest! {
        /// The replay shows each turn once, in order, for each window. The
        /// few words make the owner repeat a message.
        #[test]
        fn the_replay_does_not_depend_on_the_window(
            words in proptest::collection::vec("[ab]", 0..30),
            dropped in 0..31_usize,
        ) {
            let ops: Vec<Kept> = words.iter().map(|word| op(word)).collect();
            let window = flat(&ops[dropped.min(ops.len())..]);
            prop_assert_eq!(joined(ops.clone(), window), flat(&ops));
        }
    }
}
