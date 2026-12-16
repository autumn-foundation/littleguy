//! The byte cut kernel (issue #391).
//!
//! Each function mirrors `littleguy-core/src/byte_cut.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

/// Whether `b` is a continuation byte of UTF-8: `10xxxxxx`.
pub open spec fn continuation(b: u8) -> bool {
    b & 0xC0 == 0x80
}

// mirror: crates/littleguy-core/src/byte_cut.rs floor
pub fn floor(bytes: &[u8], max: usize) -> (r: usize)
    ensures
        // The cut fits the limit and the text.
        r <= max,
        r <= bytes@.len(),
        // A text that fits stays whole.
        max >= bytes@.len() ==> r == bytes@.len(),
        // The cut falls at the end, the start, or the start of a character.
        r < bytes@.len() ==> r == 0 || !continuation(bytes@[r as int]),
        // It is the last such cut: each byte that it skips continues a
        // character.
        forall|j: int| r < j <= max && j < bytes@.len() ==> continuation(#[trigger] bytes@[j]),
    decreases max,
{
    // mirror-begin floor
    if max >= bytes.len() {
        bytes.len()
    } else if max == 0 || bytes[max] & 0xC0 != 0x80 {
        max
    } else {
        floor(bytes, max - 1)
    }
    // mirror-end floor
}

} // verus!
