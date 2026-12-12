//! The iCalendar kernel (ADR `the-owner-adds-ahead-to-a-calendar`): where
//! a folded line breaks.
//!
//! Each function mirrors `littleguy-core/src/ics.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

/// Whether `b` goes on a UTF-8 sequence.
pub open spec fn continues(b: u8) -> bool {
    b & 0xC0u8 == 0x80u8
}

// mirror: crates/littleguy-core/src/ics.rs cut
pub fn cut(p: &[u8], start: usize, limit: usize) -> (r: usize)
    requires
        start < p@.len(),
        limit >= 1,
    ensures
        // Each part holds one octet at least, so a fold always ends.
        start < r,
        // It stays in the line.
        r <= p@.len(),
        // It holds no more than the limit.
        r - start <= limit,
        // It ends at the end of the line, or where no sequence goes on,
        // or one byte on when nothing else is left.
        r == p@.len() || r == start + 1 || !continues(p@[r as int]),
        // A line that fits stays whole.
        p@.len() - start <= limit ==> r == p@.len(),
{
    // mirror-begin cut
    if p.len() - start <= limit {
        p.len()
    } else {
        back(p, start, start + limit)
    }
    // mirror-end cut
}

// mirror: crates/littleguy-core/src/ics.rs back
fn back(p: &[u8], floor: usize, end: usize) -> (r: usize)
    requires
        floor < end,
        end < p@.len(),
    ensures
        // The walk stays between the floor and the end.
        floor < r,
        r <= end,
        // It stops where no sequence goes on, or one byte past the floor.
        r == floor + 1 || !continues(p@[r as int]),
        // Every byte that it passed goes on a sequence.
        forall|i: int| r < i <= end ==> continues(#[trigger] p@[i]),
    decreases end - floor,
{
    // mirror-begin back
    if end <= floor + 1 || p[end] & 0xC0 != 0x80 {
        end
    } else {
        back(p, floor, end - 1)
    }
    // mirror-end back
}

} // verus!
