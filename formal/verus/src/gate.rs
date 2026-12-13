//! The context gate kernel (ADR `a-gate-picks-the-context`): which pieces
//! of context a pick keeps, and how a closed kind or group damps a score.
//!
//! Each function mirrors `littleguy-core/src/gate.rs`. The bodies between
//! the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

// mirror: crates/littleguy-core/src/gate.rs damped
pub fn damped(p: u16, open: bool, threshold: u16) -> (r: u16)
    ensures
        // An open kind and group leave the score as it is.
        open ==> r == p,
        // A closed kind or group keeps each piece under the threshold, so
        // past the floor it names nothing (coarse to fine).
        !open && threshold > 0 ==> r < threshold,
        // A damped score never rises.
        r <= p,
        // A score that is under the threshold already keeps its order.
        p < threshold ==> r == p,
{
    // mirror-begin damped
    if open || p < threshold {
        p
    } else if threshold > 0 {
        threshold - 1
    } else {
        0
    }
    // mirror-end damped
}

// mirror: crates/littleguy-core/src/gate.rs takes
pub fn takes(rank: usize, p: u16, threshold: u16, max: usize, at_least: usize) -> (r: bool)
    ensures
        // A pick never names more than `max` pieces of a kind. The ranks
        // count from 0, so a kept rank is below `max`.
        r ==> rank < max,
        // A piece past the floor passes only on its probability. So the
        // line never names a piece under the threshold, unless the owner
        // asked for a floor.
        r && rank >= at_least ==> p >= threshold,
        // Each piece that reaches the threshold inside `max` passes. The
        // gate never drops a piece that the model wants.
        rank < max && p >= threshold ==> r,
        // The floor names the best pieces even when none passes.
        rank < max && rank < at_least ==> r,
        // A zero `max` names nothing.
        max == 0 ==> !r,
{
    // mirror-begin takes
    rank < max && (p >= threshold || rank < at_least)
    // mirror-end takes
}

} // verus!
