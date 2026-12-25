//! The undo kernel of `plan` (ADR `a-plan-write-takes-back-itself`).
//!
//! Each call of `plan` files an item, an idea or a goal, or it writes one
//! note. A note can also end its item: it concludes the idea or finishes
//! the goal. The undo reads what the store holds and writes in one
//! transaction, so nothing changes between. [`withdraw`] picks the step
//! for an item, and [`take_note`] for a note. [`ended_by`] says whether a
//! note ended its item.

use crate::wake_undo::Step;

/// What the store holds of the item that one call filed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Filed {
    /// An open idea, or a goal that waits for the owner.
    Waiting,
    /// A dropped idea, a declined goal, or no such item.
    Withdrawn,
    /// An idea that is answered or promoted, or a goal that the owner
    /// accepted.
    Decided,
}

/// The step of the undo of a call that filed an item. `built_on` is
/// whether later work names the item: a note, or a goal that waits.
#[must_use]
pub const fn withdraw(filed: Filed, built_on: bool) -> Step {
    // mirror-begin withdraw
    match filed {
        Filed::Waiting => {
            if built_on {
                Step::Conflict
            } else {
                Step::Apply
            }
        }
        Filed::Withdrawn => Step::AlreadyRestored,
        Filed::Decided => Step::Conflict,
    }
    // mirror-end withdraw
}

/// Whether the note `note` ended its item. `ended` is whether the item is
/// answered or done now, and `newest` is its newest note. An ended item
/// takes no note, so its newest note is the one that ended it.
#[must_use]
pub const fn ended_by(ended: bool, note: i64, newest: i64) -> bool {
    // mirror-begin ended_by
    ended && note == newest
    // mirror-end ended_by
}

/// The step of the undo of a call that wrote a note.
///
/// `held` is whether the store holds the note. `ended` is the answer of [`ended_by`]: the item
/// then goes back to the open or active ones, of which there are `live`,
/// at most `max`.
#[must_use]
pub const fn take_note(held: bool, ended: bool, live: i64, max: i64) -> Step {
    // mirror-begin take_note
    if !held {
        Step::AlreadyRestored
    } else if ended && live >= max {
        Step::Conflict
    } else {
        Step::Apply
    }
    // mirror-end take_note
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_item_goes_only_while_it_waits_and_nothing_names_it() {
        for built_on in [false, true] {
            assert_eq!(withdraw(Filed::Withdrawn, built_on), Step::AlreadyRestored);
            assert_eq!(withdraw(Filed::Decided, built_on), Step::Conflict);
        }
        assert_eq!(withdraw(Filed::Waiting, false), Step::Apply);
        assert_eq!(withdraw(Filed::Waiting, true), Step::Conflict);
    }

    #[test]
    fn only_the_newest_note_of_an_ended_item_ended_it() {
        assert!(ended_by(true, 7, 7));
        assert!(!ended_by(true, 6, 7), "a later note ended it");
        assert!(!ended_by(false, 7, 7), "the item is live");
    }

    #[test]
    fn a_note_needs_room_only_when_its_item_comes_back() {
        assert_eq!(take_note(false, false, 0, 5), Step::AlreadyRestored);
        assert_eq!(take_note(true, false, 5, 5), Step::Apply);
        assert_eq!(take_note(true, true, 4, 5), Step::Apply);
        assert_eq!(take_note(true, true, 5, 5), Step::Conflict);
    }
}
