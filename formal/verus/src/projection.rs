//! The integer rules of a copy (ADR `explore-through-a-copy`): the cap of
//! a copy, and the chunks of its writes.
//!
//! Each function mirrors `littleguy-core/src/projection.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

// mirror: crates/littleguy-core/src/projection.rs admit
pub fn admit(len: usize, cap: usize) -> (r: bool)
    ensures
        // A copy is admitted exactly when it fits its cap. There is no
        // third answer, so a copy past the cap is refused, never cut short.
        r <==> len <= cap,
{
    // mirror-begin admit
    len <= cap
    // mirror-end admit
}

// mirror: crates/littleguy-core/src/projection.rs next_end
pub fn next_end(start: usize, len: usize, size: usize) -> (r: usize)
    requires
        start < len,
        size > 0,
    ensures
        // A chunk holds one row or more, and stays in the rows.
        start < r <= len,
        // A chunk holds at most `size` rows.
        r - start <= size,
        // Only the last chunk is short.
        r == len || r - start == size,
{
    // mirror-begin next_end
    if len - start > size {
        start + size
    } else {
        len
    }
    // mirror-end next_end
}

/// Chunks that start at 0 and each start at the end of the one before
/// cover `0..len` exactly once: the walk reaches `len`, and in at most
/// `len` steps.
pub proof fn lemma_chunks_reach_the_end(start: int, len: int, size: int)
    requires
        0 <= start <= len,
        size > 0,
    ensures
        chunk_walk(start, len, size) == len,
    decreases len - start,
{
    if start < len {
        lemma_chunks_reach_the_end(next(start, len, size), len, size);
    }
}

/// The end of the chunk at `start`, as `next_end` computes it.
pub open spec fn next(start: int, len: int, size: int) -> int {
    if len - start > size { start + size } else { len }
}

/// Where a walk of chunks from `start` stops.
pub open spec fn chunk_walk(start: int, len: int, size: int) -> int
    decreases len - start, when size > 0
{
    if start >= len || size <= 0 { start } else { chunk_walk(next(start, len, size), len, size) }
}

} // verus!
