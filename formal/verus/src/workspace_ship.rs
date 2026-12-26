//! The workspace backup kernel (ADR `the-workspace-ships-to-the-replica`):
//! when a snapshot of the workspace leaves the replica.
//!
//! The function mirrors `littleguy-core/src/workspace_ship.rs`. The body
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

// mirror: crates/littleguy-core/src/workspace_ship.rs may_prune
pub fn may_prune(on_disk: bool, settled: bool, generation: u64, newest: Option<u64>) -> (r: bool)
    ensures
        // A snapshot on the disk stays in the replica.
        on_disk ==> !r,
        // Nothing leaves while the runtime or a snapshot is behind.
        !settled ==> !r,
        // An empty disk removes nothing.
        newest.is_none() ==> !r,
        // A snapshot of a newer host stays.
        newest.is_some() && generation > newest.unwrap() ==> !r,
        // Each other one leaves, so the replica does not grow for ever.
        !on_disk && settled && newest.is_some() && generation <= newest.unwrap() ==> r,
{
    // mirror-begin may_prune
    if on_disk || !settled {
        false
    } else {
        match newest {
            Some(newest) => generation <= newest,
            None => false,
        }
    }
    // mirror-end may_prune
}

} // verus!
