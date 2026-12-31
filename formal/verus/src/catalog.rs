//! The catalog kernel (ADR `tools-behind-a-catalog`): which tools the lens
//! hides, and which calls it unwraps. The skill lens keeps only core skills
//! in the skill listing (ADR `skills-behind-a-catalog`). A discover call
//! pages its matches with no gap and no repeat. A discover call joins the
//! words and the meaning, and the fused score keeps each match and puts
//! each named item first (ADR `catalogs-search-by-meaning`).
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

// mirror: crates/littleguy-core/src/catalog.rs peels
pub fn peels(
    exact: bool,
    inner_exact: bool,
    wrapper: bool,
    same: bool,
    closed: bool,
) -> (r: bool)
    ensures
        // A peel needs the exact form of both layers. So the history can
        // show the call again as the model sent it.
        r ==> exact && inner_exact,
        // A peel never changes the tool. The outer name is `execute_tool`,
        // which names no catalog tool, or the two names are the same.
        r ==> wrapper || same,
        // A peel never takes a real input from a tool that can read
        // `arguments`.
        r && !wrapper ==> closed,
{
    // mirror-begin peels
    exact && inner_exact && (wrapper || (same && closed))
    // mirror-end peels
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

// mirror: crates/littleguy-core/src/catalog.rs page
pub fn page(total: usize, offset: usize, limit: usize) -> (r: (usize, usize))
    ensures
        // The window lies inside the matches.
        r.0 <= r.1 <= total,
        // A page holds at most `limit` matches.
        r.1 - r.0 <= limit,
        // A page starts at its offset, or at the end past the last match.
        r.0 == if offset < total { offset } else { total },
        // A page that ends before the last match is full. So the next page
        // starts at `r.1`, and no match falls between two pages.
        r.1 < total ==> r.1 - r.0 == limit,
        // A page with room moves forward. So pages that follow `r.1`
        // reach `total`.
        (limit > 0 && offset < total) ==> r.1 > offset,
{
    // mirror-begin page
    let start = if offset < total { offset } else { total };
    let end = if limit < total - start {
        start + limit
    } else {
        total
    };
    (start, end)
    // mirror-end page
}

// mirror: crates/littleguy-core/src/catalog.rs fused
pub fn fused(
    total: u64,
    in_words: bool,
    word_at: u64,
    in_meaning: bool,
    meaning_at: u64,
    named: bool,
) -> (r: u64)
    requires
        // `fuse` caps the count at `MAX_FUSED`, so no sum overflows.
        total <= 0xFFFF_FFFF,
    ensures
        // A match of the words or the meaning, or a named item, scores
        // above zero, and so stays in the discover result. Any other item
        // scores zero.
        r > 0 <==> (in_words || in_meaning || named),
        // A named item scores above each item that is not named. So a
        // model that asks for a tool by its name gets it first.
        named ==> r > 2 * total + 2,
        !named ==> r <= 2 * total + 2,
        // Inside the items, each list gives one less to each later place,
        // so an item in both lists beats an item in one list at the same
        // place.
        (in_words && in_meaning && !named && word_at < total && meaning_at < total)
            ==> r == 2 * total + 2 - word_at - meaning_at,
        (in_words && !in_meaning && !named && word_at < total) ==> r == total + 1 - word_at,
{
    // mirror-begin fused
    let words = if in_words {
        if word_at < total {
            total - word_at + 1
        } else {
            1
        }
    } else {
        0
    };
    let meaning = if in_meaning {
        if meaning_at < total {
            total - meaning_at + 1
        } else {
            1
        }
    } else {
        0
    };
    if named {
        words + meaning + 2 * total + 3
    } else {
        words + meaning
    }
    // mirror-end fused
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
