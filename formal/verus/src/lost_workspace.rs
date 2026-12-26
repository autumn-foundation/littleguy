//! The lost workspace kernel (ADR `a-lost-workspace-starts-empty`): whether
//! a start clears a workspace whose head is not in the store.
//!
//! The function mirrors `littleguy-core/src/lost_workspace.rs`. The body
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

// mirror: crates/littleguy-core/src/lost_workspace.rs lost
pub fn lost(present: bool, head: u64, newest: Option<u64>) -> (r: bool)
    ensures
        // A workspace that has its head is never cleared.
        present ==> !r,
        // A newer snapshot is never cleared: an op may resume with it.
        newest.is_some() && newest.unwrap() > head ==> !r,
        // Every other missing head is a loss, so no agent stays stuck.
        !present && (newest.is_none() || newest.unwrap() <= head) ==> r,
{
    // mirror-begin lost
    if present {
        false
    } else {
        match newest {
            Some(newest) => newest <= head,
            None => true,
        }
    }
    // mirror-end lost
}

} // verus!
