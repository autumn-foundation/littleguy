//! The recount kernel (issue #228, ADR `the-memory-recounts-after-a-replay`):
//! whether the version counters of the memory store agree, and what the
//! open does next.
//!
//! Each function mirrors `littleguy-core/src/recount.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

/// What the open does after it reads the counters.
pub enum Step {
    Keep,
    Recount,
    Warn,
}

// mirror: crates/littleguy-core/src/recount.rs counts_agree
pub fn counts_agree(anchors: u64, deltas: u64, total: u64) -> (r: bool)
    ensures
        // The counters agree exactly when anchors and deltas add up to the
        // versions, as exact integers with no overflow.
        r <==> anchors as int + deltas as int == total as int,
{
    // mirror-begin counts_agree
    deltas <= total && anchors == total - deltas
    // mirror-end counts_agree
}

// mirror: crates/littleguy-core/src/recount.rs after_open
pub fn after_open(agree: bool, recounted: bool) -> (r: Step)
    ensures
        // Counters that agree keep the store as it is.
        agree <==> r is Keep,
        // An open that recounted never recounts again.
        recounted ==> !(r is Recount),
        // Counters that disagree on the first open always recount.
        !agree && !recounted ==> r is Recount,
        // Counters that still disagree after a recount warn.
        !agree && recounted ==> r is Warn,
{
    // mirror-begin after_open
    if agree {
        Step::Keep
    } else if recounted {
        Step::Warn
    } else {
        Step::Recount
    }
    // mirror-end after_open
}

} // verus!
