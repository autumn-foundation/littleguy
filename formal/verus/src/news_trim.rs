//! The trim kernel of the kept news (ADR `news-outlives-the-window`): when
//! one settle must trim the rows to the cap.
//!
//! Each function mirrors `littleguy-stores/src/seen.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

// mirror: crates/littleguy-stores/src/seen.rs must_trim
pub fn must_trim(held: u64, added: u64, cap: u64) -> (r: bool)
    ensures
        // A settle trims exactly when the rows that it held and the rows
        // that it adds pass the cap. The sum never overflows.
        r == (held as int + added as int > cap as int),
{
    // mirror-begin must_trim
    added > cap || held > cap - added
    // mirror-end must_trim
}

/// A settle that skips the trim keeps the store at or under the cap. It
/// drops some of the rows that it held, and adds its new rows.
pub proof fn lemma_a_skipped_trim_keeps_the_cap(held: u64, dropped: u64, added: u64, cap: u64)
    requires
        dropped <= held,
        !(held as int + added as int > cap as int),
    ensures
        held as int - dropped as int + added as int <= cap as int,
{
}

/// A settle that adds no row never trims a store at or under the cap. So
/// a store that holds the cap reads no trim at each op with no news.
pub proof fn lemma_no_news_trims_nothing(held: u64, cap: u64)
    requires
        held <= cap,
    ensures
        !(held as int + 0 > cap as int),
{
}

} // verus!
