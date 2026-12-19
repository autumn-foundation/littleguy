//! The Sprite hold kernel: when `lg serve` holds a Sprite task.
//!
//! Each function mirrors `littleguy-core/src/sprite_hold.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

/// What the keeper does with the task.
pub enum HoldStep {
    Put,
    Keep,
    Delete,
    Idle,
}

// mirror: crates/littleguy-core/src/sprite_hold.rs hold_step
pub fn hold_step(busy: u64, held: bool) -> (r: HoldStep)
    ensures
        // The keeper holds the task exactly while some work runs.
        (r is Put || r is Keep) <==> busy > 0,
        // The keeper puts the task only when it holds none.
        r is Put ==> !held,
        // The keeper refreshes only a task that it holds.
        r is Keep ==> held,
        // The keeper deletes only a task that it holds, with no work left.
        r is Delete ==> held && busy == 0,
        // A held task with no work left is always deleted.
        held && busy == 0 ==> r is Delete,
{
    // mirror-begin hold_step
    if busy > 0 {
        if held {
            HoldStep::Keep
        } else {
            HoldStep::Put
        }
    } else if held {
        HoldStep::Delete
    } else {
        HoldStep::Idle
    }
    // mirror-end hold_step
}

// mirror: crates/littleguy-core/src/sprite_hold.rs lapse_holds
pub fn lapse_holds(lapsed_ms: u64) -> (r: bool)
    ensures
        // A lapse holds the Sprite for two minutes at most.
        r <==> lapsed_ms < 120_000,
{
    // mirror-begin lapse_holds
    lapsed_ms < 120_000
    // mirror-end lapse_holds
}

} // verus!
