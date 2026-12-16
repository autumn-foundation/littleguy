//! The size of a rebuilt memory block (issue 239, ADR
//! `a-scope-that-does-not-decode`).
//!
//! Each function mirrors `littleguy-core/src/scope_rebuild.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

// mirror: crates/littleguy-core/src/scope_rebuild.rs limit
pub fn limit(size: usize, used: usize) -> (r: usize)
    ensures
        // A rebuilt block holds its entries.
        r >= used,
        // A rebuilt block never shrinks below its configured size.
        r >= size,
        // The size grows only as far as the entries need.
        r == size || r == used,
{
    // mirror-begin limit
    if used > size { used } else { size }
    // mirror-end limit
}

} // verus!
