//! The character kernel of a note name (ADR 0029, issue 141).
//!
//! Each function mirrors `littleguy-core/src/note_name.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

/// A `Bidi_Control` code point of Unicode.
pub open spec fn bidi_control(c: u32) -> bool {
    c == 0x61C || c == 0x200E || c == 0x200F || (0x202A <= c && c <= 0x202E) || (0x2066
        <= c && c <= 0x2069)
}

/// A `Cc` code point: what `char::is_control` reports.
pub open spec fn control(c: u32) -> bool {
    c <= 0x1F || (0x7F <= c && c <= 0x9F)
}

/// A line or paragraph separator: `U+2028` or `U+2029`.
pub open spec fn separator(c: u32) -> bool {
    c == 0x2028 || c == 0x2029
}

// mirror: crates/littleguy-core/src/note_name.rs is_bidi_control
pub fn is_bidi_control(c: u32) -> (r: bool)
    ensures
        r <==> bidi_control(c),
{
    // mirror-begin is_bidi_control
    c == 0x61C || c == 0x200E || c == 0x200F || (0x202A <= c && c <= 0x202E) || (0x2066 <= c && c <= 0x2069)
    // mirror-end is_bidi_control
}

// mirror: crates/littleguy-core/src/note_name.rs is_name_char
pub fn is_name_char(c: u32) -> (r: bool)
    ensures
        // The kernel is exactly the plain reading.
        r <==> !control(c) && !separator(c) && !bidi_control(c),
        // So a name is one line,
        r ==> c != 10 && c != 13 && c != 0x85 && c != 0x2028 && c != 0x2029,
        // and no embedding, override or isolate opens in it.
        r ==> c != 0x202A && c != 0x202B && c != 0x202D && c != 0x202E && c != 0x2066 && c
            != 0x2067 && c != 0x2068,
        // A plain letter, a right-to-left letter and an emoji joiner stay.
        c == 97 ==> r,
        c == 0x627 ==> r,
        c == 0x200D ==> r,
{
    // mirror-begin is_name_char
    !(c <= 0x1F || (0x7F <= c && c <= 0x9F)) && c != 0x2028 && c != 0x2029 && !is_bidi_control(c)
    // mirror-end is_name_char
}

} // verus!
