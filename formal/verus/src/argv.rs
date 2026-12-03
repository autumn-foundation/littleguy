//! The escape kernel of the argv text (ADR 0046, issue 117): how one code
//! point of a script argument shows in the run log.
//!
//! Each function mirrors `littleguy-core/src/argv.rs`. The bodies between
//! the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

/// `c` draws nothing: a `Default_Ignorable_Code_Point` of Unicode, or
/// the Braille blank `U+2800`.
pub open spec fn ignorable(c: u32) -> bool {
    c == 0xAD || c == 0x34F || c == 0x61C
        || (0x115F <= c <= 0x1160) || (0x17B4 <= c <= 0x17B5) || (0x180B <= c <= 0x180F)
        || (0x200B <= c <= 0x200F) || (0x202A <= c <= 0x202E) || (0x2060 <= c <= 0x206F)
        || c == 0x2800 || c == 0x3164 || (0xFE00 <= c <= 0xFE0F) || c == 0xFEFF || c == 0xFFA0
        || (0xFFF0 <= c <= 0xFFF8) || (0x1_BCA0 <= c <= 0x1_BCA3)
        || (0x1_D173 <= c <= 0x1_D17A) || (0xE_0000 <= c <= 0xE_0FFF)
}

/// `c` shows as itself: it is not a control, a quote or a backslash, it
/// draws something, and the standard library reports it as visible.
pub open spec fn plain(c: u32, shows: bool) -> bool {
    32 <= c && c != 34 && c != 92 && c != 127 && !ignorable(c) && shows
}

// mirror: crates/littleguy-core/src/argv.rs is_hidden
pub fn is_hidden(c: u32) -> (r: bool)
    ensures
        r <==> ignorable(c),
{
    // mirror-begin is_hidden
    c == 0xAD
        || c == 0x34F
        || c == 0x61C
        || (0x115F <= c && c <= 0x1160)
        || (0x17B4 <= c && c <= 0x17B5)
        || (0x180B <= c && c <= 0x180F)
        || (0x200B <= c && c <= 0x200F)
        || (0x202A <= c && c <= 0x202E)
        || (0x2060 <= c && c <= 0x206F)
        || c == 0x2800
        || c == 0x3164
        || (0xFE00 <= c && c <= 0xFE0F)
        || c == 0xFEFF
        || c == 0xFFA0
        || (0xFFF0 <= c && c <= 0xFFF8)
        || (0x1_BCA0 <= c && c <= 0x1_BCA3)
        || (0x1_D173 <= c && c <= 0x1_D17A)
        || (0xE_0000 <= c && c <= 0xE_0FFF)
    // mirror-end is_hidden
}

// mirror: crates/littleguy-core/src/argv.rs escape
pub fn escape(c: u32, shows: bool) -> (r: u8)
    ensures
        // A code point shows as itself only when it is plain.
        r == 0 <==> plain(c, shows),
        // So the text never holds a bare quote, a bare backslash, an
        // ASCII control character or a character that draws nothing.
        r == 0 ==> c >= 32 && c != 34 && c != 92 && c != 127 && !ignorable(c),
        // Each character that draws nothing is a `\u` escape.
        ignorable(c) ==> r == 117,
        // Each short escape stands for one code point only.
        r == 34 <==> c == 34,
        r == 92 <==> c == 92,
        r == 110 <==> c == 10,
        r == 116 <==> c == 9,
        r == 114 <==> c == 13,
        // Every other code point is a `\u` escape.
        r == 0 || r == 34 || r == 92 || r == 110 || r == 116 || r == 114 || r == 117,
{
    // mirror-begin escape
    if c == 34 {
        34
    } else if c == 92 {
        92
    } else if c == 10 {
        110
    } else if c == 9 {
        116
    } else if c == 13 {
        114
    } else if c < 32 || c == 127 || is_hidden(c) || !shows {
        117
    } else {
        0
    }
    // mirror-end escape
}

// mirror: crates/littleguy-core/src/argv.rs surrogates
pub fn surrogates(c: u32) -> (r: (u32, u32))
    requires
        0x1_0000 <= c <= 0x10_FFFF,
    ensures
        // The first unit is a high surrogate and the second a low one,
        0xD800 <= r.0 <= 0xDBFF,
        0xDC00 <= r.1 <= 0xDFFF,
        // and the pair decodes back to `c`.
        (r.0 - 0xD800) * 0x400 + (r.1 - 0xDC00) + 0x1_0000 == c,
{
    proof {
        let v = (c - 0x1_0000) as int;
        vstd::arithmetic::div_mod::lemma_fundamental_div_mod(v, 0x400);
        assert(0 <= v / 0x400 <= 0x3FF) by (nonlinear_arith)
            requires 0 <= v <= 0xF_FFFF;
        assert(0 <= v % 0x400 < 0x400) by (nonlinear_arith)
            requires 0 <= v;
    }
    // mirror-begin surrogates
    (
        0xD800 + (c - 0x1_0000) / 0x400,
        0xDC00 + (c - 0x1_0000) % 0x400,
    )
    // mirror-end surrogates
}

} // verus!
