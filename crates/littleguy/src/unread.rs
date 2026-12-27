//! The unread count of the web chat, over the turns of the conversation.
//!
//! The kernel lives in `littleguy_core::unread`, and Verus proves it. This
//! module gives each turn its print, and makes the seen mark of a thread.
//! [`kept`] keeps the news that leaves the window.

use littleguy_core::unread::{TAIL, count_from, resume_at};

use crate::protocol::{SeenMark, Speaker, Turn};

pub mod kept;

/// The print of `turn`: the hash of its speaker and its text.
#[must_use]
pub fn print(turn: &Turn) -> u64 {
    let speaker = match turn.from {
        Speaker::Person => "person",
        Speaker::Assistant => "assistant",
        Speaker::Unprompted => "unprompted",
    };
    crate::fnv::fnv1a(&format!("{speaker}\n{}", turn.text))
}

/// The seen mark of a page that shows `turns`: their count, and the
/// prints of the last [`TAIL`].
#[must_use]
pub fn mark_of(turns: &[Turn]) -> SeenMark {
    let start = turns.len().saturating_sub(TAIL);
    SeenMark {
        turns: u64::try_from(turns.len()).unwrap_or(u64::MAX),
        tail: turns[start..].iter().map(print).collect(),
    }
}

/// The index of the first turn after `mark`. With no mark, every turn is
/// new.
#[must_use]
pub fn resume(turns: &[Turn], mark: Option<&SeenMark>) -> usize {
    // With no mark, no print counts.
    if mark.is_none() {
        return 0;
    }
    let prints: Vec<u64> = turns.iter().map(print).collect();
    resume_in(&prints, mark)
}

/// The index of the first turn after `mark`, over the prints of the turns.
fn resume_in(prints: &[u64], mark: Option<&SeenMark>) -> usize {
    let Some(mark) = mark else {
        return 0;
    };
    // A count past `usize` names no turn. The kernel takes the end then.
    let seen = usize::try_from(mark.turns).unwrap_or(usize::MAX);
    // A mark from outside can be long. Only the last prints count.
    let tail = &mark.tail[mark.tail.len().saturating_sub(TAIL)..];
    resume_at(prints, seen, tail)
}

/// How many turns that the assistant sent on its own come after `mark`.
/// It hashes each turn, and the tests hold [`kept::count`] to it.
#[cfg(test)]
pub fn count(turns: &[Turn], mark: Option<&SeenMark>) -> u64 {
    news_from(turns, resume(turns, mark))
}

/// How many turns of `turns` from the index `from` on the assistant sent
/// on its own.
fn news_from(turns: &[Turn], from: usize) -> u64 {
    let news: Vec<bool> = turns
        .iter()
        .map(|turn| turn.from == Speaker::Unprompted)
        .collect();
    let count = count_from(&news, from);
    u64::try_from(count).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turn(from: Speaker, text: &str) -> Turn {
        Turn {
            from,
            text: String::from(text),
        }
    }

    fn thread() -> Vec<Turn> {
        vec![
            turn(Speaker::Person, "hi"),
            turn(Speaker::Assistant, "hello"),
            turn(Speaker::Unprompted, "Goal 1 shipped."),
        ]
    }

    #[test]
    fn a_print_tells_the_speaker_apart() {
        let said = turn(Speaker::Assistant, "ok");
        let news = turn(Speaker::Unprompted, "ok");
        assert_ne!(print(&said), print(&news));
        assert_eq!(print(&said), print(&said.clone()));
    }

    #[test]
    fn with_no_mark_every_news_turn_is_unread() {
        assert_eq!(resume(&thread(), None), 0);
        assert_eq!(count(&thread(), None), 1);
    }

    #[test]
    fn a_mark_of_the_thread_leaves_nothing_unread() {
        let turns = thread();
        let mark = mark_of(&turns);
        assert_eq!(mark.turns, 3);
        assert_eq!(mark.tail, turns.iter().map(print).collect::<Vec<_>>());
        assert_eq!(count(&turns, Some(&mark)), 0);
    }

    #[test]
    fn news_after_the_mark_counts_and_a_person_turn_does_not() {
        let mut turns = thread();
        let mark = mark_of(&turns);
        turns.push(turn(Speaker::Person, "nice"));
        turns.push(turn(Speaker::Assistant, "thanks"));
        turns.push(turn(Speaker::Unprompted, "Idea 2 needs you."));
        assert_eq!(resume(&turns, Some(&mark)), 3);
        assert_eq!(count(&turns, Some(&mark)), 1);
    }

    #[test]
    fn a_repeated_short_reply_after_a_window_drop_hides_no_news() {
        let mut turns = vec![
            turn(Speaker::Person, "a"),
            turn(Speaker::Person, "save it"),
            turn(Speaker::Assistant, "Done."),
        ];
        let mark = mark_of(&turns);
        // The window drops two turns. News comes, then the same reply.
        turns.drain(..2);
        turns.push(turn(Speaker::Unprompted, "Goal 2 is due."));
        turns.push(turn(Speaker::Assistant, "Done."));
        assert_eq!(resume(&turns, Some(&mark)), 1);
        assert_eq!(count(&turns, Some(&mark)), 1);
    }

    #[test]
    fn a_long_tail_from_outside_counts_only_its_end() {
        let turns = thread();
        let mut mark = mark_of(&turns);
        mark.tail.insert(0, 42);
        assert_eq!(count(&turns, Some(&mark)), 0);
    }

    #[test]
    fn the_mark_of_an_empty_thread_is_empty() {
        assert_eq!(mark_of(&[]), SeenMark::default());
        assert_eq!(count(&thread(), Some(&mark_of(&[]))), 1);
    }
}
