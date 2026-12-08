//! The recall window kernel (ADR 0047, amended 2026-12-08): which nodes a
//! search keeps by time.
//!
//! The memory keeps each version of each fact, note, idea, goal, skill and
//! script. A version that an edit replaced or removed gets `ended_ms`.
//!
//! - `recall` with no `as_of` searches every time. It finds the ended
//!   versions too, and each hit says if it is current (issue 128).
//! - `recall` with `as_of` keeps the versions that the memory held then,
//!   by the rule of [`crate::as_of::held`].
//! - `connect` searches now. It keeps only the current versions.
//!
//! `formal/verus/src/recall_window.rs` proves each rule. The body between
//! the mirror markers matches the proof. `verus_mirror` fails when they
//! drift.

use crate::as_of::held;

/// The time that a search looks at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Window {
    /// Every time: the current nodes and the ended nodes.
    Ever,
    /// Now: only the current nodes.
    Now,
    /// One past time, in epoch milliseconds.
    Then(i64),
}

impl Window {
    /// The window of a recall: `Then` for an `as_of` time, else `Ever`.
    #[must_use]
    pub const fn of(as_of_ms: Option<i64>) -> Self {
        match as_of_ms {
            Some(then) => Self::Then(then),
            None => Self::Ever,
        }
    }
}

/// Whether a search in `window` keeps a node that was added at `at_ms` and
/// ended at `ended_ms`. A current node has no `ended_ms`. An `undated` node
/// came from `memory.db`, so its add time is not known.
#[must_use]
pub const fn fits(window: Window, at_ms: i64, undated: bool, ended_ms: Option<i64>) -> bool {
    // mirror-begin fits
    match window {
        Window::Ever => true,
        Window::Now => ended_ms.is_none(),
        Window::Then(then) => held(then, at_ms, undated, ended_ms),
    }
    // mirror-end fits
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn a_search_with_no_time_keeps_an_ended_node() {
        assert!(fits(Window::Ever, 10, false, Some(20)));
        assert!(fits(Window::Ever, 10, false, None));
        assert!(fits(Window::Ever, 10, true, Some(20)));
    }

    #[test]
    fn a_search_of_now_keeps_only_a_current_node() {
        assert!(fits(Window::Now, 10, false, None));
        assert!(!fits(Window::Now, 10, false, Some(20)));
        assert!(!fits(Window::Now, 10, true, Some(20)));
    }

    #[test]
    fn a_search_of_a_past_time_keeps_the_nodes_held_then() {
        assert!(fits(Window::Then(15), 10, false, Some(20)), "held at 15");
        assert!(fits(Window::Then(10), 10, false, None), "added at 10");
        assert!(!fits(Window::Then(9), 10, false, None), "not added yet");
        assert!(!fits(Window::Then(20), 10, false, Some(20)), "ended at 20");
        assert!(!fits(Window::Then(25), 10, false, Some(20)), "ended before");
        assert!(fits(Window::Then(9), 10, true, None), "an undated node");
    }

    #[test]
    fn a_window_reads_as_of_ms() {
        assert_eq!(Window::of(None), Window::Ever);
        assert_eq!(Window::of(Some(5)), Window::Then(5));
    }

    proptest! {
        #[test]
        fn no_time_keeps_what_any_window_keeps(
            then in any::<i64>(),
            at in any::<i64>(),
            undated in any::<bool>(),
            ended in any::<Option<i64>>(),
        ) {
            for window in [Window::Now, Window::Then(then)] {
                prop_assert!(
                    !fits(window, at, undated, ended) || fits(Window::Ever, at, undated, ended)
                );
            }
            prop_assert_eq!(fits(Window::Then(then), at, undated, ended), held(then, at, undated, ended));
        }
    }
}
