//! The awake-limit kernel: what is left of the limit of a call.
//!
//! Each function mirrors `littleguy-core/src/awake_limit.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

/// How long the caller waits before it charges the limit.
pub const SLICE_MS: u64 = 1_000;

/// The most that one slice takes off the limit.
pub const MOST_MS: u64 = 2_000;

// mirror: crates/littleguy-core/src/awake_limit.rs slice
pub fn slice(left_ms: u64) -> (r: u64)
    ensures
        // A wait never passes what is left.
        r <= left_ms,
        r <= SLICE_MS,
        // A call with some limit left always waits.
        left_ms > 0 ==> r > 0,
{
    // mirror-begin slice
    if left_ms < SLICE_MS {
        left_ms
    } else {
        SLICE_MS
    }
    // mirror-end slice
}

// mirror: crates/littleguy-core/src/awake_limit.rs awake_left
pub fn awake_left(left_ms: u64, gap_ms: u64) -> (r: u64)
    ensures
        // The limit never grows.
        r <= left_ms,
        // A slice, with any pause in it, costs `MOST_MS` at most.
        left_ms - r <= MOST_MS,
        // A slice of an awake machine costs exactly its time.
        gap_ms <= MOST_MS && gap_ms <= left_ms ==> r == left_ms - gap_ms,
        // Each slice brings the end nearer, so a call that hangs ends.
        gap_ms > 0 && left_ms > 0 ==> r < left_ms,
{
    // mirror-begin awake_left
    let cost = if gap_ms < MOST_MS { gap_ms } else { MOST_MS };
    left_ms.saturating_sub(cost)
    // mirror-end awake_left
}

} // verus!
