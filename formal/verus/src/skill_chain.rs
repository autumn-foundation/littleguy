//! The chain check kernel (ADR `a-skill-is-vetted-for-its-use`, step 4):
//! which kept items feed each other into a risky path.
//!
//! Each function mirrors `littleguy-core/src/skill_chain.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

/// A node that starts a chain: it reads a secret or downloads.
pub open spec fn source(secret: bool, sends: bool) -> bool {
    secret || sends
}

/// A node that ends a chain: it sends data out or runs code.
pub open spec fn sink(sends: bool, runs: bool) -> bool {
    sends || runs
}

// mirror: crates/littleguy-core/src/skill_chain.rs feeds
pub fn feeds(from_secret: bool, from_sends: bool, to_sends: bool, to_runs: bool) -> (r: bool)
    ensures
        // A link always starts at a source and ends at a sink.
        r ==> source(from_secret, from_sends),
        r ==> sink(to_sends, to_runs),
        // A secret read feeds every sink.
        from_secret && sink(to_sends, to_runs) ==> r,
        // A download feeds a run.
        from_sends && to_runs ==> r,
        // A download alone never feeds a send out: two network calls are
        // no chain.
        !from_secret && !to_runs ==> !r,
{
    // mirror-begin feeds
    (from_secret && (to_sends || to_runs)) || (from_sends && to_runs)
    // mirror-end feeds
}

// mirror: crates/littleguy-core/src/skill_chain.rs chain_of_three
pub fn chain_of_three(a: usize, b: usize, c: usize, feeds_ab: bool, feeds_bc: bool) -> (r: bool)
    ensures
        // A path of three visits three different items, and each step
        // feeds the next.
        r <==> (a != b && b != c && a != c && feeds_ab && feeds_bc),
        r ==> a != c,
{
    // mirror-begin chain_of_three
    a != b && b != c && a != c && feeds_ab && feeds_bc
    // mirror-end chain_of_three
}

} // verus!
