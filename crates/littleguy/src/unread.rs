//! The unread count of the web chat, over the turns of the conversation.
//!
//! The kernel lives in `littleguy_core::unread`, and Verus proves it. This
//! module gives each turn its print, and makes the seen mark of a thread.

use littleguy_core::unread::{count_from, resume_at};

use crate::protocol::{SeenMark, Speaker, Turn};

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

/// The seen mark of a page that shows `turns`.
#[must_use]
pub fn mark_of(turns: &[Turn]) -> SeenMark {
    SeenMark {
        turns: u64::try_from(turns.len()).unwrap_or(u64::MAX),
        last: turns.last().map_or(0, print),
    }
}

/// The index of the first turn after `mark`. With no mark, every turn is
/// new.
#[must_use]
pub fn resume(turns: &[Turn], mark: Option<SeenMark>) -> usize {
    let Some(mark) = mark else {
        return 0;
    };
    let prints: Vec<u64> = turns.iter().map(print).collect();
    // A count past `usize` names no turn. The kernel takes the end then.
    let seen = usize::try_from(mark.turns).unwrap_or(usize::MAX);
    resume_at(&prints, seen, mark.last)
}

/// How many turns that the assistant sent on its own come after `mark`.
#[must_use]
pub fn count(turns: &[Turn], mark: Option<SeenMark>) -> u64 {
    let news: Vec<bool> = turns
        .iter()
        .map(|turn| turn.from == Speaker::Unprompted)
        .collect();
    let count = count_from(&news, resume(turns, mark));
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
        assert_eq!(mark.last, print(&turns[2]));
        assert_eq!(count(&turns, Some(mark)), 0);
    }

    #[test]
    fn news_after_the_mark_counts_and_a_person_turn_does_not() {
        let mut turns = thread();
        let mark = mark_of(&turns);
        turns.push(turn(Speaker::Person, "nice"));
        turns.push(turn(Speaker::Assistant, "thanks"));
        turns.push(turn(Speaker::Unprompted, "Idea 2 needs you."));
        assert_eq!(resume(&turns, Some(mark)), 3);
        assert_eq!(count(&turns, Some(mark)), 1);
    }

    #[test]
    fn the_mark_of_an_empty_thread_is_empty() {
        assert_eq!(mark_of(&[]), SeenMark { turns: 0, last: 0 });
        assert_eq!(count(&thread(), Some(mark_of(&[]))), 1);
    }
}
