//! Where a chain of booked wakes starts (ADR 0023, ADR
//! `the-wake-chain-survives-a-restart`).
//!
//! The function mirrors `littleguy-core/src/wake_chain.rs`. The body
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

// mirror: crates/littleguy-core/src/wake_chain.rs chain_start
pub fn chain_start(stored: Option<i64>, held: i64, start_ms: i64) -> (r: i64)
    ensures
        // A reload never moves the chain back past a message of a person.
        r >= held,
        // The result is the held mark, the stored mark or the start.
        r == held || r == start_ms || (stored is Some && r == stored->0),
        // After a restart the daemon holds 0, so the stored mark wins. A
        // restart starts no new chain.
        stored is Some && held <= stored->0 && stored->0 <= start_ms ==> r == stored->0,
        // With no stored mark, the chain starts now.
        stored is None && held <= start_ms ==> r == start_ms,
        // A mark from a wrong clock never starts the chain after now.
        held <= start_ms ==> r <= start_ms,
{
    // mirror-begin chain_start
    let mark = match stored {
        Some(mark) => mark,
        None => start_ms,
    };
    let mark = if mark > start_ms { start_ms } else { mark };
    if held > mark { held } else { mark }
    // mirror-end chain_start
}

} // verus!
