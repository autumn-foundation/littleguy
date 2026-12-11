//! The catalog kernel (ADR `tools-behind-a-catalog`): which tools the lens
//! hides, and which calls it unwraps. The skill lens keeps only core skills
//! in the skill listing (ADR `skills-behind-a-catalog`).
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
pub fn unwraps(lens_on: bool, offered: bool, hidden: bool, exact: bool) -> (r: bool)
    ensures
        // An unwrap never reaches a tool that the run does not offer. So
        // the lens never widens a run.
        r ==> offered,
        // An unwrap reaches only a tool that the lens hides. `hides`
        // proves that such a tool is not a meta tool, so a call cannot
        // loop.
        r ==> hidden,
        // An unwrap needs the exact form `{name, arguments: {..}}`. So the
        // history can show the call again as the model sent it.
        r ==> exact,
        // With the lens off, the engine sees each call as it is.
        !lens_on ==> !r,
{
    // mirror-begin unwraps
    lens_on && offered && hidden && exact
    // mirror-end unwraps
}

// mirror: crates/littleguy-core/src/catalog.rs lists_skill
pub fn lists_skill(lens_on: bool, kept: bool) -> (r: bool)
    ensures
        // With the lens on, only a core skill stays in the listing. So a
        // new skill that is not core leaves the system prompt as it was,
        // and the prompt cache holds (ADR `skills-behind-a-catalog`).
        lens_on ==> (r <==> kept),
        // With the lens off, the listing shows each skill.
        !lens_on ==> r,
        // A core skill always stays in the listing.
        kept ==> r,
{
    // mirror-begin lists_skill
    !lens_on || kept
    // mirror-end lists_skill
}

// An unwrap that uses the verdict of `hides` never reaches a core tool or
// a meta tool.
pub proof fn an_unwrap_reaches_only_a_catalog_tool(
    lens_on: bool,
    offered: bool,
    in_catalog: bool,
    kept: bool,
    meta: bool,
    exact: bool,
)
    ensures
        (lens_on && offered && (lens_on && in_catalog && !kept && !meta) && exact)
            ==> in_catalog && !kept && !meta,
{
}

} // verus!
