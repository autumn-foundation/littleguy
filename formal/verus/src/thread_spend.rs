//! What each chat spent.
//!
//! `rest` mirrors `littleguy-core/src/thread_spend.rs`. The body between the
//! mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

// mirror: crates/littleguy-core/src/thread_spend.rs rest
pub fn rest(total: u64, threads: u64) -> (r: u64)
    ensures
        // The two shares add up to the total, to the micro dollar.
        threads <= total ==> r + threads == total,
        // No share is above the total.
        r <= total,
        threads > total ==> r == 0,
{
    // mirror-begin rest
    total.saturating_sub(threads)
    // mirror-end rest
}

} // verus!
