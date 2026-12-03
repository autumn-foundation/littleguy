//! The unread kernel of the web chat: where the owner stopped reading, and
//! how many turns of news came after.
//!
//! A turn has no time. So the owner's seen mark is the count of turns that
//! the page showed, and the prints of the last few. A print is a hash of
//! the speaker and the text of a turn.
//!
//! The window drops turns only from the front, and a new conversation
//! clears all of them. So the seen turn can only move to an earlier index,
//! or go. [`resume_at`] finds the last point, at or before the seen count,
//! where the turns before it end with the seen prints. A short reply can
//! repeat, so one print alone is too weak. A point near the front of the
//! window compares only the turns that are still there. When no point
//! matches, every turn that stays came after the mark. [`count_from`] then
//! counts the news turns after that point.
//!
//! The engine keeps the transcript to its window, and each model request
//! sends the whole window. So a thread is short, and the recursion of each
//! kernel stays shallow. Each call is in tail position.
//!
//! `formal/verus/src/unread.rs` proves both. Each body between the mirror
//! markers matches the proof. `verus_mirror` fails when they drift.

/// The most prints that a seen mark keeps.
pub const TAIL: usize = 3;

/// Whether the turn `k` places before point `j` has the print that `k`
/// places from the end of `tail` has, for each `k` from `k` on that both
/// reach.
const fn tail_at(prints: &[u64], j: usize, tail: &[u64], k: usize) -> bool {
    // mirror-begin tail_at
    k >= tail.len()
        || k >= j
        || (prints[j - 1 - k] == tail[tail.len() - 1 - k] && tail_at(prints, j, tail, k + 1))
    // mirror-end tail_at
}

/// The last point up to `i` whose turns end with `tail`, or 0.
const fn resume_from(prints: &[u64], i: usize, tail: &[u64]) -> usize {
    // mirror-begin resume_from
    if i == 0 || i > prints.len() {
        0
    } else if tail_at(prints, i, tail, 0) {
        i
    } else {
        resume_from(prints, i - 1, tail)
    }
    // mirror-end resume_from
}

/// The index of the first turn after the seen mark (`seen` turns, the last
/// of them with the prints `tail`, oldest first), for a thread with
/// `prints`.
#[must_use]
pub const fn resume_at(prints: &[u64], seen: usize, tail: &[u64]) -> usize {
    // mirror-begin resume_at
    let n = prints.len();
    resume_from(prints, if seen < n { seen } else { n }, tail)
    // mirror-end resume_at
}

/// `acc` plus the number of `true` flags from index `i` to the end.
const fn count_on(flags: &[bool], i: usize, acc: usize) -> usize {
    // mirror-begin count_on
    if i >= flags.len() {
        acc
    } else if flags[i] {
        count_on(flags, i + 1, acc + 1)
    } else {
        count_on(flags, i + 1, acc)
    }
    // mirror-end count_on
}

/// The number of `true` flags from index `i` to the end.
#[must_use]
pub const fn count_from(flags: &[bool], i: usize) -> usize {
    // mirror-begin count_from
    count_on(flags, i, 0)
    // mirror-end count_from
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn a_mark_of_the_whole_thread_resumes_at_its_end() {
        let prints = [1, 2, 3];
        assert_eq!(resume_at(&prints, 3, &[1, 2, 3]), 3);
    }

    #[test]
    fn a_thread_that_grew_resumes_after_the_seen_turn() {
        let prints = [1, 2, 3, 4, 5];
        assert_eq!(resume_at(&prints, 3, &[1, 2, 3]), 3);
    }

    #[test]
    fn a_window_drop_moves_the_seen_turn_to_an_earlier_index() {
        // Turns 1 and 2 left the window. The seen turn 3 is now first, and
        // only it is left to compare.
        let prints = [3, 4, 5];
        assert_eq!(resume_at(&prints, 3, &[1, 2, 3]), 1);
    }

    #[test]
    fn a_gone_seen_turn_makes_every_turn_new() {
        // A new conversation cleared the thread, then two turns came.
        assert_eq!(resume_at(&[7, 8], 10, &[1, 2, 3]), 0);
        assert_eq!(resume_at(&[], 10, &[1, 2, 3]), 0);
    }

    #[test]
    fn an_empty_mark_resumes_at_the_start() {
        assert_eq!(resume_at(&[1, 2], 0, &[]), 0);
    }

    #[test]
    fn a_later_copy_of_the_last_print_is_not_the_seen_turn() {
        // The window dropped two turns. Then the same short reply 9 came
        // again, with news 7 before it. One print alone would stop at the
        // copy and hide the news.
        let prints = [5, 9, 7, 6, 9];
        assert_eq!(resume_at(&prints, 4, &[4, 5, 9]), 2);
        // The copy after the seen count never counts.
        assert_eq!(resume_at(&[1, 9, 2, 9], 2, &[1, 9]), 2);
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
            let start = old.len().saturating_sub(TAIL);
            let tail: Vec<u64> = old[start..].iter().map(|turn| turn.0).collect();
            let at = resume_at(&prints, old.len(), &tail);
            prop_assert_eq!(at, old.len());
            let expected = new.iter().filter(|turn| turn.1).count();
            prop_assert_eq!(count_from(&flags, at), expected);
        }

        /// The point is never past the thread or the seen count, and the
        /// turns before it end with the tail as far as both reach.
        #[test]
        fn the_point_stays_in_bounds(
            prints in proptest::collection::vec(0u64..4, 0..20),
            seen in 0usize..30,
            tail in proptest::collection::vec(0u64..4, 0..4),
        ) {
            let at = resume_at(&prints, seen, &tail);
            prop_assert!(at <= prints.len() && at <= seen);
            if at > 0 {
                for k in 0..tail.len().min(at) {
                    prop_assert_eq!(prints[at - 1 - k], tail[tail.len() - 1 - k]);
                }
            }
        }
    }
}
