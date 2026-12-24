//! The undo kernel of a booked wake (ADR
//! `a-booked-wake-takes-back-its-own-write`).
//!
//! `wake` books a wake or cancels one. The undo of a booking cancels the
//! wake, and the undo of a cancel makes it wait again. Each reads what the
//! store holds and writes in one transaction, so nothing changes between.
//! [`take_back`] and [`put_back`] pick what the undo does. [`room`] keeps
//! the two bounds of the wakes: no undo passes them.

/// What the store holds of the wake of one call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Held {
    /// It waits. It may be due, but no tick ran after it yet.
    Pending,
    /// It is cancelled, so it never runs.
    Cancelled,
    /// A tick ran after it.
    Done,
    /// The store has no such wake.
    Gone,
}

/// What one undo of a `wake` call does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// The wake is as it was before the call. The undo writes nothing.
    AlreadyRestored,
    /// The undo writes: it cancels the wake, or makes it wait again.
    Apply,
    /// The wake ran, another call cancelled it, or it has no room. The
    /// undo writes nothing.
    Conflict,
}

/// The step of the undo of a booking. A wake that ran cannot be taken
/// back.
#[must_use]
pub const fn take_back(held: Held) -> Step {
    // mirror-begin take_back
    match held {
        Held::Pending => Step::Apply,
        Held::Cancelled | Held::Gone => Step::AlreadyRestored,
        Held::Done => Step::Conflict,
    }
    // mirror-end take_back
}

/// Whether one more wake may wait. `pending` wakes wait now. `in_chain` is
/// whether the wake counts in the chain since the owner last wrote, which
/// holds `chained` wakes.
#[must_use]
pub const fn room(
    pending: i64,
    max_pending: i64,
    in_chain: bool,
    chained: i64,
    max_chain: i64,
) -> bool {
    // mirror-begin room
    pending < max_pending && (!in_chain || chained < max_chain)
    // mirror-end room
}

/// The step of the undo of a cancel. `mine` is whether the call of the undo
/// cancelled the wake, and `room` is the answer of [`room`].
#[must_use]
pub const fn put_back(held: Held, mine: bool, room: bool) -> Step {
    // mirror-begin put_back
    match held {
        Held::Pending => Step::AlreadyRestored,
        Held::Cancelled => {
            if mine && room {
                Step::Apply
            } else {
                Step::Conflict
            }
        }
        Held::Done | Held::Gone => Step::Conflict,
    }
    // mirror-end put_back
}

#[cfg(test)]
mod tests {
    use super::*;

    const HELD: [Held; 4] = [Held::Pending, Held::Cancelled, Held::Done, Held::Gone];

    #[test]
    fn a_booking_goes_only_while_its_wake_waits() {
        let steps = HELD.map(take_back);
        assert_eq!(
            steps,
            [
                Step::Apply,
                Step::AlreadyRestored,
                Step::Conflict,
                Step::AlreadyRestored
            ]
        );
    }

    #[test]
    fn a_cancel_goes_back_only_for_its_own_call_and_with_room() {
        for held in HELD {
            for mine in [false, true] {
                for room in [false, true] {
                    let applies = held == Held::Cancelled && mine && room;
                    assert_eq!(put_back(held, mine, room) == Step::Apply, applies);
                }
            }
        }
        assert_eq!(
            put_back(Held::Pending, false, false),
            Step::AlreadyRestored,
            "it waits already"
        );
    }

    proptest::proptest! {
        #[test]
        fn one_more_wake_stays_inside_both_bounds(
            pending in 0_i64..30,
            in_chain: bool,
            chained in 0_i64..30,
        ) {
            if room(pending, 20, in_chain, chained, 10) {
                proptest::prop_assert!(pending < 20);
                proptest::prop_assert!(chained + i64::from(in_chain) <= 10 || !in_chain);
            }
        }
    }
}
