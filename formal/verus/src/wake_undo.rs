//! The undo kernel of a booked wake (ADR
//! `a-booked-wake-takes-back-its-own-write`): what one undo of a `wake`
//! call does, from what the store holds.
//!
//! Each function mirrors `littleguy-core/src/wake_undo.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

/// What the store holds of the wake of one call.
#[derive(PartialEq, Eq, Clone, Copy)]
pub enum Held {
    Pending,
    Cancelled,
    Done,
    Gone,
}

/// What one undo of a `wake` call does.
#[derive(PartialEq, Eq, Clone, Copy)]
pub enum Step {
    AlreadyRestored,
    Apply,
    Conflict,
}

// mirror: crates/littleguy-core/src/wake_undo.rs take_back
pub fn take_back(held: Held) -> (r: Step)
    ensures
        // The undo cancels exactly a wake that waits.
        (r == Step::Apply) <==> (held == Held::Pending),
        // A wake that ran is never reported as taken back.
        (r == Step::Conflict) <==> (held == Held::Done),
{
    // mirror-begin take_back
    match held {
        Held::Pending => Step::Apply,
        Held::Cancelled | Held::Gone => Step::AlreadyRestored,
        Held::Done => Step::Conflict,
    }
    // mirror-end take_back
}

// mirror: crates/littleguy-core/src/wake_undo.rs room
pub fn room(pending: i64, max_pending: i64, in_chain: bool, chained: i64, max_chain: i64) -> (r: bool)
    ensures
        r <==> (pending < max_pending && (in_chain ==> chained < max_chain)),
{
    // mirror-begin room
    pending < max_pending && (!in_chain || chained < max_chain)
    // mirror-end room
}

// mirror: crates/littleguy-core/src/wake_undo.rs put_back
pub fn put_back(held: Held, mine: bool, room: bool) -> (r: Step)
    ensures
        // The undo books again exactly a wake that this call cancelled,
        // and only with room for it.
        (r == Step::Apply) <==> (held == Held::Cancelled && mine && room),
        // It reports a wake as back without a write only when it waits.
        (r == Step::AlreadyRestored) <==> (held == Held::Pending),
{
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

/// An undo of a cancel never passes a bound of the wakes. When it writes,
/// one more wake waits, and one more counts in the chain if it was in it.
/// Both counts stay at or below their bounds.
pub proof fn lemma_an_undo_stays_inside_the_bounds(
    pending: int,
    max_pending: int,
    in_chain: bool,
    chained: int,
    max_chain: int,
    held: Held,
    mine: bool,
    has_room: bool,
    s: Step,
)
    requires
        chained <= max_chain,
        has_room <==> (pending < max_pending && (in_chain ==> chained < max_chain)),
        (s == Step::Apply) <==> (held == Held::Cancelled && mine && has_room),
    ensures
        s == Step::Apply ==> pending + 1 <= max_pending,
        s == Step::Apply ==> chained + (if in_chain { 1int } else { 0int }) <= max_chain,
{
}

} // verus!
