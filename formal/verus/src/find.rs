//! The find kernel of the history (ADR `the-owner-finds-a-past-conversation`):
//! the snippet around a hit.
//!
//! Each function mirrors `littleguy-core/src/find.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

/// The larger of two counts.
pub open spec fn larger(a: int, b: int) -> int {
    if a >= b {
        a
    } else {
        b
    }
}

// mirror: crates/littleguy-core/src/find.rs window
pub fn window(len: usize, at: usize, hit: usize, width: usize) -> (r: (usize, usize))
    requires
        at + hit <= len,
    ensures
        // The snippet holds the whole hit.
        r.0 <= at,
        at + hit <= r.1,
        // It stays in the text.
        r.1 <= len,
        // It is never longer than the width, or than the hit alone.
        r.1 - r.0 <= larger(width as int, hit as int),
        // A text that fits shows whole.
        len <= width ==> r.0 == 0 && r.1 == len,
        // A hit that fits gets the full width.
        len > width && hit < width ==> r.1 - r.0 == width,
{
    // mirror-begin window
    if len <= width {
        (0, len)
    } else if hit >= width {
        (at, at + hit)
    } else {
        let before = (width - hit) / 2;
        let back = if at < before {
            at
        } else {
            before
        };
        let start = if at - back < len - width {
            at - back
        } else {
            len - width
        };
        (start, start + width)
    }
    // mirror-end window
}

} // verus!
