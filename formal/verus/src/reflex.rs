//! The reflex kernel (ADR `a-code-search-asks-the-index`): how a reflex on
//! one tool call ends, and how much text it may add.
//!
//! Each function mirrors `littleguy-core/src/reflex.rs`. The bodies between
//! the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

/// How a reflex on one call ended.
pub enum End {
    Failed,
    Plain,
    Again,
    Late,
    Unknown,
    Added,
}

// mirror: crates/littleguy-core/src/reflex.rs end
pub fn end(ran: bool, names: usize, asked: usize, answered: usize, known: usize) -> (r: End)
    ensures
        // Text joins a result exactly when the call succeeded, the reflex
        // asked, and the source knows something.
        r is Added <==> ran && names > 0 && asked > 0 && known > 0,
        // A failed call always stays as it is.
        !ran ==> r is Failed,
        // Late means that an answer is missing, so a later call may ask.
        r is Late ==> answered < asked,
        // Unknown means that the source answered about each name.
        r is Unknown ==> answered >= asked && known == 0,
{
    // mirror-begin end
    if !ran {
        End::Failed
    } else if names == 0 {
        End::Plain
    } else if asked == 0 {
        End::Again
    } else if known > 0 {
        End::Added
    } else if answered < asked {
        End::Late
    } else {
        End::Unknown
    }
    // mirror-end end
}

// mirror: crates/littleguy-core/src/reflex.rs fits
pub fn fits(used: usize, next: usize, limit: usize) -> (r: bool)
    ensures
        // The sum never overflows and never passes the limit.
        r <==> used + next <= limit,
{
    // mirror-begin fits
    used <= limit && next <= limit - used
    // mirror-end fits
}

} // verus!
