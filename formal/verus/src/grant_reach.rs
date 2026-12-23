//! The reach of a provider call (ADR `calls-through-a-grant`): whether a
//! tool call may write through the San Mateo grant of the owner.
//!
//! The function mirrors `littleguy-core/src/grant_reach.rs`. The body
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

// mirror: crates/littleguy-core/src/grant_reach.rs may_write
pub fn may_write(watched: bool, named: bool, asks: bool) -> (r: bool)
    ensures
        // A run that a person watches keeps the grant of the owner.
        watched ==> r,
        // With no person watching, a tool that the owner did not name
        // never writes.
        !watched && !named ==> !r,
        // With no person watching, a tool that always asks never writes,
        // named or not.
        !watched && asks ==> !r,
        // The owner's grant ahead of time holds for each other named tool.
        !watched && named && !asks ==> r,
{
    // mirror-begin may_write
    watched || (named && !asks)
    // mirror-end may_write
}

} // verus!
