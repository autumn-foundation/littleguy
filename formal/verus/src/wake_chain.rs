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
        // A reload never takes back a message of a person.
        r >= held,
        // The result is the held mark, or the stored mark, or the start.
        r == held || (stored is Some && r == stored->0) || (stored is None && r == start_ms),
        // A restart holds 0 or less, so a stored mark is the chain: a
        // restart starts no new chain.
        stored is Some && held <= stored->0 ==> r == stored->0,
        // With no stored mark and nothing held, the chain starts now.
        stored is None && held <= start_ms ==> r == start_ms,
{
    // mirror-begin chain_start
    let mark = match stored {
        Some(mark) => mark,
        None => start_ms,
    };
    if held > mark { held } else { mark }
    // mirror-end chain_start
}

} // verus!
