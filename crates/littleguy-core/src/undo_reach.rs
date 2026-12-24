//! How far back an undo reaches (ADR `the-owner-undoes-a-step`).
//!
//! Under `enforce`, the engine splits an op into units of work. A call that
//! nobody can take back is a pivot: it ends its unit. The engine then
//! refuses the undo of each call before it with `unit_committed`. So the
//! approval card offers only the calls after the last pivot. This kernel
//! finds where they start.

/// The index of the first call that an undo still reaches, among the first
/// `end` calls of an op. `pivots` holds whether each call is a pivot,
/// oldest first. The answer is `end` when the last call is a pivot.
#[must_use]
pub const fn reach(pivots: &[bool], end: usize) -> usize {
    // mirror-begin reach
    if end == 0 {
        0
    } else if pivots[end - 1] {
        end
    } else {
        reach(pivots, end - 1)
    }
    // mirror-end reach
}

/// Whether the card offers the undo of one call.
///
/// `reached` is whether no pivot came at or after the call. `open` is
/// whether its undo did not run yet. `now_ms` is before `until_ms`, the end
/// of its undo window. A call with no window never compensates, so it
/// never shows. `asked` is whether an undo that covers it is on its way.
#[must_use]
pub const fn offers(
    reached: bool,
    open: bool,
    until_ms: Option<i64>,
    now_ms: i64,
    asked: bool,
) -> bool {
    // mirror-begin offers
    let in_window = match until_ms {
        Some(until) => now_ms < until,
        None => false,
    };
    reached && open && in_window && !asked
    // mirror-end offers
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_undo_reaches_back_to_the_last_pivot() {
        assert_eq!(reach(&[], 0), 0);
        assert_eq!(reach(&[false, false], 2), 0);
        assert_eq!(reach(&[false, true, false], 3), 2);
        assert_eq!(reach(&[true, false, true], 3), 3);
        // A pivot past the end does not count.
        assert_eq!(reach(&[false, true], 1), 0);
    }

    #[test]
    fn a_card_offers_only_an_open_step_in_its_window() {
        assert!(offers(true, true, Some(10), 9, false));
        assert!(!offers(true, true, Some(10), 10, false), "the window ended");
        assert!(!offers(true, true, None, 0, false), "no window");
        assert!(!offers(false, true, Some(10), 0, false), "a pivot came");
        assert!(!offers(true, false, Some(10), 0, false), "it ran already");
        assert!(!offers(true, true, Some(10), 0, true), "it is asked");
    }
}
