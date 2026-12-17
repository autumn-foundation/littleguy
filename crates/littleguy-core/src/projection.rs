//! The integer rules of a copy (ADR `explore-through-a-copy`).
//!
//! Some views of `explore` run an engine of AletheiaDB on a throwaway copy
//! that holds only the nodes of the caller. This kernel holds the two rules
//! of a copy that an answer depends on:
//!
//! - [`admit`] decides whether a copy may hold `len` nodes. A copy past
//!   its cap is refused whole. It is never cut short, so an answer never
//!   reads part of a scope as if it were all of it.
//! - [`next_end`] gives the end of the next chunk of writes. One commit of
//!   the engine holds at most about 1 000 entries, so the copy writes in
//!   chunks of at most [`CHUNK`]. Chunks from 0 meet end to end and stop at
//!   `len`, so each row goes in exactly once.
//!
//! `formal/verus/src/projection.rs` proves each function. Its body between
//! the mirror markers matches the proof. `verus_mirror` fails when they
//! drift.

/// The most writes of one commit to a copy. The engine fails a commit of
/// more than about 1 024 entries, so a chunk stays below it.
pub const CHUNK: usize = 1_000;

/// Whether a copy of `len` nodes fits its cap `cap`.
#[must_use]
pub const fn admit(len: usize, cap: usize) -> bool {
    // mirror-begin admit
    len <= cap
    // mirror-end admit
}

/// The end of the chunk that starts at `start`, of `len` rows in chunks of
/// at most `size`. The caller keeps `start < len` and `size > 0`.
#[must_use]
pub const fn next_end(start: usize, len: usize, size: usize) -> usize {
    // mirror-begin next_end
    if len - start > size {
        start + size
    } else {
        len
    }
    // mirror-end next_end
}

/// The chunks of `len` rows in chunks of at most `size`, as `start..end`
/// ranges in order. `size` of 0 counts as 1.
#[must_use]
pub fn chunks(len: usize, size: usize) -> Vec<std::ops::Range<usize>> {
    let size = size.max(1);
    let mut ranges = Vec::with_capacity(len.div_ceil(size));
    let mut start = 0;
    while start < len {
        let end = next_end(start, len, size);
        ranges.push(start..end);
        start = end;
    }
    ranges
}

#[cfg(test)]
mod tests;
