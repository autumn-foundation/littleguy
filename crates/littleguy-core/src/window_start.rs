//! The window start kernel (ADR `a-smaller-window-binds-the-next-call`):
//! where the history of a request starts, so that it fits the `window`.
//!
//! `formal/verus/src/window_start.rs` proves the rule. The body between the
//! mirror markers matches the proof. `verus_mirror` fails when they drift.

/// The index of the first message to keep of a history of `len` messages.
///
/// `places` holds the indexes where the history may start, in rising
/// order, and each is less than `len`. A history of at most `window`
/// messages keeps each message. A longer one starts at the first place that
/// leaves at most `window` messages. When no place does, it starts at the
/// last place, so it keeps the whole last exchange. With no place, it keeps
/// each message.
#[must_use]
pub fn first_kept(places: &[usize], len: usize, window: usize) -> usize {
    // mirror-begin first_kept
    if len <= window || places.is_empty() {
        0
    } else {
        first_from(places, 0, len - window)
    }
    // mirror-end first_kept
}

/// The first of `places` from `i` on that is at least `earliest`, or the
/// last of `places`. The caller gives an `i` inside `places`.
fn first_from(places: &[usize], i: usize, earliest: usize) -> usize {
    // mirror-begin first_from
    if places[i] >= earliest || i + 1 >= places.len() {
        places[i]
    } else {
        first_from(places, i + 1, earliest)
    }
    // mirror-end first_from
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn a_history_that_fits_keeps_each_message() {
        assert_eq!(first_kept(&[2, 4], 6, 6), 0);
        assert_eq!(first_kept(&[], 0, 1), 0);
    }

    #[test]
    fn a_long_history_starts_at_the_first_place_that_fits() {
        assert_eq!(first_kept(&[0, 2, 4, 6], 8, 4), 4);
        assert_eq!(first_kept(&[0, 2, 4, 6], 8, 5), 4);
    }

    #[test]
    fn a_long_last_exchange_stays_whole() {
        assert_eq!(first_kept(&[0, 2], 12, 4), 2);
    }

    #[test]
    fn a_history_with_no_place_stays_whole() {
        assert_eq!(first_kept(&[], 12, 4), 0);
    }

    proptest! {
        #[test]
        fn the_start_is_the_longest_history_that_fits(
            marks in proptest::collection::vec(any::<bool>(), 0..40),
            window in 0..45_usize,
        ) {
            let len = marks.len();
            let places: Vec<usize> = (0..len).filter(|at| marks[*at]).collect();
            let start = first_kept(&places, len, window);
            let fitting = places.iter().copied().find(|at| len - at <= window);
            let want = if len <= window {
                0
            } else {
                fitting.or_else(|| places.last().copied()).unwrap_or(0)
            };
            prop_assert_eq!(start, want);
        }
    }
}
