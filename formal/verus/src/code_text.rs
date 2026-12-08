//! The mark kernel of shown script code (ADR 0046, issue 119): which code
//! point of a script shows as a `<U+XXXX>` mark.
//!
//! Each function mirrors `littleguy-core/src/code_text.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

use crate::argv::{ignorable, is_hidden};

verus! {

/// `c` shows as itself in code: tab, line feed, or a code point that is
/// not a control, draws something, and that the standard library reports
/// as visible.
pub open spec fn kept(c: u32, shows: bool) -> bool {
    c == 9 || c == 10 || (32 <= c && c != 127 && !ignorable(c) && shows)
}

// mirror: crates/littleguy-core/src/code_text.rs marks
pub fn marks(c: u32, shows: bool) -> (r: bool)
    ensures
        // A code point shows as a mark exactly when it is not kept.
        r <==> !kept(c, shows),
        // Tab and line feed never show as a mark.
        c == 9 || c == 10 ==> !r,
        // Each other control shows as a mark, carriage return included.
        (c < 32 && c != 9 && c != 10) || c == 127 ==> r,
        c == 13 ==> r,
        // Each code point that draws nothing shows as a mark.
        ignorable(c) ==> r,
        // A code point that the standard library hides shows as a mark.
        !shows && c != 9 && c != 10 ==> r,
{
    // mirror-begin marks
    c != 9 && c != 10 && (c < 32 || c == 127 || is_hidden(c) || !shows)
    // mirror-end marks
}

} // verus!
