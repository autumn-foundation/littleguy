//! The catalog kernel (ADR `tools-behind-a-catalog`): which tools the lens
//! hides, and which calls it unwraps.
//!
//! Each function mirrors `littleguy-core/src/catalog.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

// mirror: crates/littleguy-core/src/catalog.rs hides
pub fn hides(lens_on: bool, in_catalog: bool, kept: bool, meta: bool) -> (r: bool)
    ensures
        // A hidden tool is always a catalog tool. So `discover_tools` can
        // find each tool that the lens hides.
        r ==> in_catalog,
        // The lens never hides a core tool or a meta tool.
        r ==> !kept && !meta,
        // With the lens off, the provider sees each tool.
        !lens_on ==> !r,
{
    // mirror-begin hides
    lens_on && in_catalog && !kept && !meta
    // mirror-end hides
}

// mirror: crates/littleguy-core/src/catalog.rs unwraps
pub fn unwraps(lens_on: bool, offered: bool, meta: bool, object: bool) -> (r: bool)
    ensures
        // An unwrap never reaches a tool that the run does not offer. So
        // the lens never widens a run.
        r ==> offered,
        // An unwrap never targets a meta tool. So a call cannot loop.
        r ==> !meta,
        // An unwrap always passes an object to the inner tool.
        r ==> object,
        // With the lens off, the engine sees each call as it is.
        !lens_on ==> !r,
{
    // mirror-begin unwraps
    lens_on && offered && !meta && object
    // mirror-end unwraps
}

} // verus!
