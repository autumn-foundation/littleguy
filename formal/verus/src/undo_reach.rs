//! The undo reach kernel (ADR `the-owner-undoes-a-step`): which earlier
//! calls of an op the approval card offers to undo.
//!
//! Each function mirrors `littleguy-core/src/undo_reach.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

// mirror: crates/littleguy-core/src/undo_reach.rs reach
pub fn reach(pivots: &[bool], end: usize) -> (r: usize)
    requires
        end <= pivots@.len(),
    ensures
        r <= end,
        // No pivot came at or after the first call that the undo reaches.
        // So the engine never answers `unit_committed` for a call that the
        // card offers.
        forall|i: int| r <= i < end ==> !#[trigger] pivots@[i],
        // The reach stops only at the start or right after a pivot. So the
        // card hides no call that the engine would undo.
        r == 0 || pivots@[r - 1],
    decreases end,
{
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

// mirror: crates/littleguy-core/src/undo_reach.rs offers
pub fn offers(
    reached: bool,
    open: bool,
    until_ms: Option<i64>,
    now_ms: i64,
    asked: bool,
) -> (r: bool)
    ensures
        // The card offers a call exactly when no pivot came after it, its
        // undo did not run and is not on its way, and its window is open.
        r <==> (reached && open && !asked && until_ms.is_some() && now_ms < until_ms.unwrap()),
{
    // mirror-begin offers
    let in_window = match until_ms {
        Some(until) => now_ms < until,
        None => false,
    };
    reached && open && in_window && !asked
    // mirror-end offers
}

} // verus!
