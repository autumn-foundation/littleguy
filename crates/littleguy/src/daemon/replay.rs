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

use anyhow::Result;
use autumn_harvest_agent::{AgentId, AgentState};
use littleguy_acp::load::{MAX_REPLAY, replay_from};
use littleguy_stores::conversations;
use littleguy_stores::runtime_reads::RuntimeReads;

use super::history;
use crate::protocol::{Response, Speaker, Turn};

/// One kept op: the message of the owner, then the answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Kept {
    /// The text turns. The first one is the message.
    turns: Vec<Turn>,
    /// Whether the history holds the state after the op.
    stated: bool,
}

/// The kept ops of the conversation `conversation`, oldest first.
///
/// It leaves out a failed op. That op leaves no turn in the transcript, so
/// a replay never shows it, whatever the window is.
///
/// # Errors
///
/// Returns an error when the database cannot be read or a snapshot does
/// not decode.
pub(super) fn kept(
    db: &RuntimeReads,
    assistant: &AgentId,
    conversation: Option<i64>,
) -> Result<Vec<Kept>> {
    let ops = conversation
        .map(|id| conversations::conversation(db, history::agent(assistant), id))
        .transpose()?
        .flatten()
        .unwrap_or_default();
    let mut kept = Vec::with_capacity(ops.len());
    for op in &ops {
        let turns = history::op_turns(op)?;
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

/// The replay of `kept` and the window of `state`: the last turns, and how
/// many come before them. Read `kept` before `state`. An op that ends
/// between the two reads is then only in the window, and never looks like
/// one that the window dropped.
pub(super) fn answer(kept: Vec<Kept>, state: Option<&AgentState>) -> Response {
    let window = state.map_or_else(Vec::new, |state| super::turns(&state.transcript));
    let mut turns = joined(kept, window);
    let older = replay_from(turns.len(), MAX_REPLAY);
    turns.drain(..older);
    Response::EditorReplay { turns, older }
}

/// The turns of `kept` that `window` does not hold, then `window`.
///
/// The window drops whole ops from the start. So the ops that it holds are
/// the last ones, in order. The walk goes back from the newest op and finds
/// the message and the answers of each in the window. The answers tell it
/// from the same words on Slack or Discord. The first op that it does not
/// find is the newest that the window dropped.
///
/// The history can hold no state after an op, so a miss of that op says
/// nothing. The newest ops with no state still wait. The walk skips them:
/// one that repeats a message would take the place of the finished op.
fn joined(mut kept: Vec<Kept>, window: Vec<Turn>) -> Vec<Turn> {
    let done = kept.iter().rposition(|op| op.stated).map_or(0, |at| at + 1);
    kept.truncate(done);
    let mut end = window.len();
    let mut older = 0;
    for (index, op) in kept.iter().enumerate().rev() {
        let held = window[..end]
            .windows(op.turns.len().max(1))
            .rposition(|turns| turns == op.turns);
        if let Some(at) = held {
            end = at;
        } else if op.stated {
            older = index + 1;
            break;
        }
    }
    kept.truncate(older);
    if let Some(last) = kept.last_mut() {
        // An op larger than the window loses only its start. The window
        // still shows its last answers, so do not show those twice. An
        // unprompted turn is the answer of a tick, never of the op.
        let rest = window
            .iter()
            .take_while(|turn| turn.from == Speaker::Assistant)
            .count();
        let answers = last.turns.iter().skip(1).rev();
        let shared = answers
            .zip(window[..rest].iter().rev())
            .take_while(|(answer, turn)| answer == turn)
            .count();
        last.turns.truncate(last.turns.len() - shared);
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

    /// The same words on a chat service, with another answer, are not the
    /// op that the window dropped.
    #[test]
    fn the_same_words_on_a_chat_service_hide_no_older_op() {
        let window = vec![
            turn(Speaker::Person, "continue"),
            turn(Speaker::Assistant, "from slack"),
        ];
        let shown = joined(vec![op("continue")], window.clone());
        assert_eq!(shown, [flat(&[op("continue")]), window].concat());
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

    /// The message that waits repeats the one before it. It must not take
    /// the place of that one in the window.
    #[test]
    fn a_repeated_message_that_waits_shows_no_turn_twice() {
        let ops = [op("go"), op("on"), op("on")];
        let mut waits = op("on");
        waits.stated = false;
        waits.turns.truncate(1);
        let shown = joined([ops.to_vec(), vec![waits]].concat(), flat(&ops[1..]));
        assert_eq!(shown, flat(&ops));
    }

    /// The window is newer than the kept ops: an op ended between the two
    /// reads.
    #[test]
    fn an_op_that_ends_between_the_reads_shows_once() {
        let ops = [op("a"), op("b"), op("c")];
        let shown = joined(ops[..2].to_vec(), flat(&ops[1..]));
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

    /// The history holds more answers of the op than the window does.
    #[test]
    fn an_op_that_lost_its_start_keeps_the_answers_that_the_window_lost() {
        let mut long = op("a");
        long.turns.insert(1, turn(Speaker::Assistant, "step"));
        let window = vec![turn(Speaker::Assistant, "re a")];
        assert_eq!(joined(vec![long.clone()], window), flat(&[long]));
    }

    /// A tick that says the same words is not the answer of the op.
    #[test]
    fn a_tick_with_the_same_words_hides_no_answer() {
        let window = vec![turn(Speaker::Unprompted, "re a")];
        let shown = joined(vec![op("a")], window.clone());
        assert_eq!(shown, [flat(&[op("a")]), window].concat());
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
