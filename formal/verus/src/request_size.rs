//! The request size kernel (issue #305).
//!
//! Each function mirrors `littleguy-core/src/request_size.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

/// The largest request line, in bytes, with its newline.
pub const MAX_REQUEST_BYTES: usize = 64 * 1024;

/// The largest `editor_answer` line of the owner, in bytes, with its
/// newline.
pub const MAX_ANSWER_BYTES: usize = 8 * 1024 * 1024;

/// The read limit, as the kernel computes it.
pub open spec fn limit(owner: bool) -> int {
    if owner {
        MAX_ANSWER_BYTES as int
    } else {
        MAX_REQUEST_BYTES as int
    }
}

// mirror: crates/littleguy-core/src/request_size.rs read_limit
pub fn read_limit(owner: bool) -> (r: usize)
    ensures
        r as int == limit(owner),
        // The limit never falls below the small limit.
        r >= MAX_REQUEST_BYTES,
        // Only the owner gets more than the small limit.
        !owner ==> r == MAX_REQUEST_BYTES,
{
    // mirror-begin read_limit
    if owner {
        MAX_ANSWER_BYTES
    } else {
        MAX_REQUEST_BYTES
    }
    // mirror-end read_limit
}

// mirror: crates/littleguy-core/src/request_size.rs admits
pub fn admits(len: usize, owner: bool, answer: bool) -> (r: bool)
    ensures
        // A line within the small limit always passes.
        len <= MAX_REQUEST_BYTES ==> r,
        // Above it, only an answer of the owner passes.
        r && len > MAX_REQUEST_BYTES ==> owner && answer,
        // No line passes above the answer limit.
        r ==> len <= MAX_ANSWER_BYTES,
        // A line that passes fits what the daemon reads.
        r ==> len as int <= limit(owner),
        // An answer of the owner up to the answer limit passes.
        owner && answer && len <= MAX_ANSWER_BYTES ==> r,
{
    // mirror-begin admits
    len <= MAX_REQUEST_BYTES || (owner && answer && len <= MAX_ANSWER_BYTES)
    // mirror-end admits
}

} // verus!
