//! The tick model kernel (ADR `a-tick-runs-on-a-cheaper-model`): which
//! model an unattended call runs on, and whether the tick model fits the
//! requests of the live model.
//!
//! Each function mirrors `littleguy-core/src/tick_model.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

pub const LIVE: u8 = 0;
pub const BATCH: u8 = 1;
pub const TICK: u8 = 2;

// mirror: crates/littleguy-core/src/tick_model.rs pick
pub fn pick(batch: bool, tick: bool) -> (r: u8)
    ensures
        // Exactly one model takes the call.
        r == LIVE || r == BATCH || r == TICK,
        // Batches win whenever they are on.
        r == BATCH <==> batch,
        // The tick model never takes a call while batches are on, and
        // takes each other call when the owner names it.
        r == TICK <==> (!batch && tick),
        // The live model takes the call only when the owner turned
        // neither on.
        r == LIVE <==> (!batch && !tick),
{
    // mirror-begin pick
    if batch {
        BATCH
    } else if tick {
        TICK
    } else {
        LIVE
    }
    // mirror-end pick
}

/// A request of `n` tokens fits a window of `w` tokens.
pub open spec fn fits_in(n: u64, w: u64) -> bool {
    n <= w
}

// mirror: crates/littleguy-core/src/tick_model.rs fits
pub fn fits(live: u64, tick: u64) -> (r: bool)
    ensures
        // A fit means that each request that the live window allows also
        // fits the tick window.
        r <==> forall|n: u64| n <= live ==> #[trigger] fits_in(n, tick),
{
    proof {
        if !(tick >= live) {
            assert(!fits_in(live, tick));
        }
    }
    // mirror-begin fits
    tick >= live
    // mirror-end fits
}

} // verus!
