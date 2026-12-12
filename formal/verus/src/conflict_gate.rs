//! The conflict gate of a memory fact (ADR
//! `a-fact-ends-what-it-makes-false`).
//!
//! Each function mirrors `littleguy-core/src/conflict.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

// mirror: crates/littleguy-core/src/conflict.rs needs_call
pub fn needs_call(over_floor: u64) -> (r: bool)
    ensures
        // No model call without a candidate over the floor.
        r <==> over_floor > 0,
{
    // mirror-begin needs_call
    over_floor > 0
    // mirror-end needs_call
}

// mirror: crates/littleguy-core/src/conflict.rs may_end
pub fn may_end(new_tagged: bool, old_tagged: bool) -> (r: bool)
    ensures
        // A fact with the outside tag never ends a clean entry.
        new_tagged && !old_tagged ==> !r,
        // A clean fact may end any entry.
        !new_tagged ==> r,
{
    // mirror-begin may_end
    !new_tagged || old_tagged
    // mirror-end may_end
}

// mirror: crates/littleguy-core/src/conflict.rs batch
pub fn batch(backlog: u64, checks: u64) -> (r: u64)
    ensures
        // At most `conflict_checks` checks each pass.
        r <= checks,
        r <= backlog,
        // Each pass with a backlog and a bound checks one fact or more.
        backlog > 0 && checks > 0 ==> r >= 1,
{
    // mirror-begin batch
    if backlog < checks { backlog } else { checks }
    // mirror-end batch
}

// mirror: crates/littleguy-core/src/conflict.rs retires
pub fn retires(errors: u32) -> (r: bool)
    ensures
        r <==> errors >= 3,
{
    // mirror-begin retires
    errors >= 3
    // mirror-end retires
}

/// The passes that a backlog of `backlog` facts needs when each pass
/// checks `checks` and no check fails: one more than the full batches.
pub open spec fn passes(backlog: nat, checks: nat) -> nat
    recommends checks > 0,
{
    if checks == 0 { 0 } else { backlog / checks + 1 }
}

/// Each fact in the backlog is checked or logged within a bounded number
/// of passes. A pass takes the oldest facts first, so the fact at place
/// `place` is in batch `place / checks`. A model error keeps it at the
/// head for at most `MAX_ERRORS` passes, then it leaves.
pub proof fn each_fact_leaves_in_bounded_passes(place: nat, checks: nat)
    requires
        checks > 0,
    ensures
        place / checks < passes(place + 1, checks),
        passes(place + 1, checks) + 3 <= (place + 1) / checks + 4,
{
    assert((place / checks) <= ((place + 1) / checks)) by (nonlinear_arith)
        requires checks > 0;
}

} // verus!
