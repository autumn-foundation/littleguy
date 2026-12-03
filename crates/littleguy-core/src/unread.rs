//! The unread kernel of the web chat: where the owner stopped reading, and
//! how many turns of news came after.
//!
//! A turn has no time. So the owner's seen mark is the count of turns that
//! the page showed, and the print of the last one. A print is a hash of
//! the speaker and the text of a turn.
//!
//! The window drops turns only from the front, and a new conversation
//! clears all of them. So the seen turn can only move to an earlier index,
//! or go. [`resume_at`] finds the last turn with the seen print, at or
//! before the seen count. When no turn has it, every turn that stays came
//! after the mark. [`count_from`] then counts the news turns after that
//! point.
//!
//! `formal/verus/src/unread.rs` proves both. Each body between the mirror
//! markers matches the proof. `verus_mirror` fails when they drift.

/// The point after the last turn up to `i` whose print is `last`, or 0.
/// The recursion is as deep as the thread is long.
const fn resume_from(prints: &[u64], i: usize, last: u64) -> usize {
    // mirror-begin resume_from
    if i == 0 || i > prints.len() {
        0
    } else if prints[i - 1] == last {
        i
    } else {
        resume_from(prints, i - 1, last)
    }
    // mirror-end resume_from
}

/// The index of the first turn after the seen mark (`seen` turns, the
/// last with print `last`), for a thread with `prints`.
#[must_use]
pub const fn resume_at(prints: &[u64], seen: usize, last: u64) -> usize {
    // mirror-begin resume_at
    resume_from(
        prints,
        if seen < prints.len() {
            seen
        } else {
            prints.len()
        },
        last,
    )
    // mirror-end resume_at
}

/// The number of `true` flags from index `i` to the end. The recursion is
/// as deep as the thread is long.
#[must_use]
pub const fn count_from(flags: &[bool], i: usize) -> usize {
    // mirror-begin count_from
    if i >= flags.len() {
        0
    } else if flags[i] {
        1 + count_from(flags, i + 1)
    } else {
        count_from(flags, i + 1)
    }
    // mirror-end count_from
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn a_mark_of_the_whole_thread_resumes_at_its_end() {
        let prints = [1, 2, 3];
        assert_eq!(resume_at(&prints, 3, 3), 3);
    }

    #[test]
    fn a_thread_that_grew_resumes_after_the_seen_turn() {
        let prints = [1, 2, 3, 4, 5];
        assert_eq!(resume_at(&prints, 3, 3), 3);
    }

    #[test]
    fn a_window_drop_moves_the_seen_turn_to_an_earlier_index() {
        // Turns 1 and 2 left the window. The seen turn 3 is now first.
        let prints = [3, 4, 5];
        assert_eq!(resume_at(&prints, 3, 3), 1);
    }

    #[test]
    fn a_gone_seen_turn_makes_every_turn_new() {
        // A new conversation cleared the thread, then two turns came.
        assert_eq!(resume_at(&[7, 8], 10, 3), 0);
        assert_eq!(resume_at(&[], 10, 3), 0);
    }

    #[test]
    fn an_empty_mark_resumes_at_the_start() {
        assert_eq!(resume_at(&[1, 2], 0, 0), 0);
    }

    #[test]
    fn a_later_turn_with_the_same_print_is_not_the_seen_turn() {
        // The person said the same thing again after the mark.
        let prints = [1, 9, 2, 9];
        assert_eq!(resume_at(&prints, 2, 9), 2);
    }

    #[test]
    fn the_count_takes_only_news_after_the_point() {
        let flags = [true, false, true, true];
        assert_eq!(count_from(&flags, 0), 3);
        assert_eq!(count_from(&flags, 2), 2);
        assert_eq!(count_from(&flags, 4), 0);
        assert_eq!(count_from(&flags, usize::MAX), 0);
    }

    proptest! {
        /// A mark of any thread, then any new turns: the count is the news
        /// among the new turns only.
        #[test]
        fn news_after_a_mark_counts_once(
            old in proptest::collection::vec((0u64..4, any::<bool>()), 1..20),
            new in proptest::collection::vec((4u64..8, any::<bool>()), 0..20),
        ) {
            let all: Vec<(u64, bool)> = old.iter().chain(&new).copied().collect();
            let prints: Vec<u64> = all.iter().map(|turn| turn.0).collect();
            let flags: Vec<bool> = all.iter().map(|turn| turn.1).collect();
            let last = old[old.len() - 1].0;
            let at = resume_at(&prints, old.len(), last);
            prop_assert_eq!(at, old.len());
            let expected = new.iter().filter(|turn| turn.1).count();
            prop_assert_eq!(count_from(&flags, at), expected);
        }

        /// The point is never past the thread or the seen count.
        #[test]
        fn the_point_stays_in_bounds(
            prints in proptest::collection::vec(0u64..4, 0..20),
            seen in 0usize..30,
            last in 0u64..4,
        ) {
            let at = resume_at(&prints, seen, last);
            prop_assert!(at <= prints.len() && at <= seen);
            if at > 0 {
                prop_assert_eq!(prints[at - 1], last);
            }
        }
    }
}
