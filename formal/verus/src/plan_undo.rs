//! The undo kernel of `plan` (ADR `a-plan-write-takes-back-itself`): what
//! one undo of a `plan` call does, from what the store holds.
//!
//! Each function mirrors `littleguy-core/src/plan_undo.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

use crate::wake_undo::Step;

verus! {

/// What the store holds of the item that one call filed.
#[derive(PartialEq, Eq, Clone, Copy)]
pub enum Filed {
    Waiting,
    Withdrawn,
    Decided,
}

// mirror: crates/littleguy-core/src/plan_undo.rs withdraw
pub fn withdraw(filed: Filed, built_on: bool) -> (r: Step)
    ensures
        // The undo writes exactly for an item that waits and that no later
        // work names. So it never takes back a decision of the owner.
        (r == Step::Apply) <==> (filed == Filed::Waiting && !built_on),
        // It reports an item as gone without a write only when it is gone.
        (r == Step::AlreadyRestored) <==> (filed == Filed::Withdrawn),
{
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

// mirror: crates/littleguy-core/src/plan_undo.rs ended_by
pub fn ended_by(ended: bool, note: i64, newest: i64) -> (r: bool)
    ensures
        r <==> (ended && note == newest),
{
    // mirror-begin ended_by
    ended && note == newest
    // mirror-end ended_by
}

// mirror: crates/littleguy-core/src/plan_undo.rs take_note
pub fn take_note(held: bool, ended: bool, live: i64, max: i64) -> (r: Step)
    ensures
        (r == Step::AlreadyRestored) <==> !held,
        // A note stays only when its item has no room to come back.
        (r == Step::Conflict) <==> (held && ended && live >= max),
        // An item that comes back stays inside the bound.
        r == Step::Apply && ended ==> live + 1 <= max,
{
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

/// At most one note ended an item, so the undo of any other note leaves
/// the item as it stands.
pub proof fn lemma_one_note_ends_an_item(ended: bool, a: int, b: int, newest: int)
    requires
        ended && a == newest,
        ended && b == newest,
    ensures
        a == b,
{
}

} // verus!
