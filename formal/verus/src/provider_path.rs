//! The path kernel of a provider call: a path that stays has no dot segment.
//!
//! Each function mirrors `littleguy-core/src/provider_path.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

/// A segment ends before `/`, `\`, `?` and `#`.
spec fn end_byte(b: u8) -> bool {
    b == 47 || b == 92 || b == 63 || b == 35
}

/// A segment ends at `i`.
spec fn ends(p: Seq<u8>, i: int) -> bool {
    i == p.len() || (0 <= i < p.len() && end_byte(p[i]))
}

/// A segment starts at `i`.
spec fn starts(p: Seq<u8>, i: int) -> bool {
    i == 0 || (0 < i <= p.len() && (p[i - 1] == 47 || p[i - 1] == 92))
}

/// A `.` is at `i`.
spec fn plain_dot(p: Seq<u8>, i: int) -> bool {
    0 <= i < p.len() && p[i] == 46
}

/// A `%2e` is at `i`, in any case.
spec fn escaped_dot(p: Seq<u8>, i: int) -> bool {
    0 <= i && i + 2 < p.len() && p[i] == 37 && p[i + 1] == 50 && (p[i + 2] == 69 || p[i + 2] == 101)
}

/// Where the dot at `i` ends, or `i` when no dot is there.
spec fn after_dot(p: Seq<u8>, i: int) -> int {
    if plain_dot(p, i) {
        i + 1
    } else if escaped_dot(p, i) {
        i + 3
    } else {
        i
    }
}

/// The segment at `i` is one dot or two dots.
spec fn dot_segment(p: Seq<u8>, i: int) -> bool {
    let one = after_dot(p, i);
    let two = after_dot(p, one);
    one > i && (ends(p, one) || (two > one && ends(p, two)))
}

/// No `?` and no `#` comes before `i`, so `i` is in the path.
spec fn in_path(p: Seq<u8>, i: int) -> bool {
    forall|j: int| 0 <= j < i ==> #[trigger] p[j] != 63 && p[j] != 35
}

/// The byte at `i` keeps the path under its base: it is no control byte and
/// no space, and no dot segment starts there.
spec fn keeps(p: Seq<u8>, i: int) -> bool {
    p[i] > 32 && !(starts(p, i) && dot_segment(p, i))
}

// mirror: crates/littleguy-core/src/provider_path.rs is_end_byte
fn is_end_byte(b: u8) -> (r: bool)
    ensures
        r == end_byte(b),
{
    // mirror-begin is_end_byte
    b == 47 || b == 92 || b == 63 || b == 35
    // mirror-end is_end_byte
}

// mirror: crates/littleguy-core/src/provider_path.rs ends_at
fn ends_at(p: &[u8], i: usize) -> (r: bool)
    ensures
        r == ends(p@, i as int),
{
    // mirror-begin ends_at
    i == p.len() || (i < p.len() && is_end_byte(p[i]))
    // mirror-end ends_at
}

// mirror: crates/littleguy-core/src/provider_path.rs starts_at
fn starts_at(p: &[u8], i: usize) -> (r: bool)
    ensures
        r == starts(p@, i as int),
{
    // mirror-begin starts_at
    i == 0 || (i <= p.len() && (p[i - 1] == 47 || p[i - 1] == 92))
    // mirror-end starts_at
}

// mirror: crates/littleguy-core/src/provider_path.rs dot_len
fn dot_len(p: &[u8], i: usize) -> (r: usize)
    ensures
        i + r == after_dot(p@, i as int),
        r > 0 ==> i + r <= p@.len() <= usize::MAX,
{
    // mirror-begin dot_len
    if i >= p.len() {
        0
    } else if p[i] == 46 {
        1
    } else if p.len() - i >= 3
        && p[i] == 37
        && p[i + 1] == 50
        && (p[i + 2] == 69 || p[i + 2] == 101)
    {
        3
    } else {
        0
    }
    // mirror-end dot_len
}

// mirror: crates/littleguy-core/src/provider_path.rs is_dot_segment
fn is_dot_segment(p: &[u8], i: usize) -> (r: bool)
    ensures
        r == dot_segment(p@, i as int),
{
    // mirror-begin is_dot_segment
    let one = dot_len(p, i);
    if one == 0 {
        return false;
    }
    let two = dot_len(p, i + one);
    ends_at(p, i + one) || (two > 0 && ends_at(p, i + one + two))
    // mirror-end is_dot_segment
}

// mirror: crates/littleguy-core/src/provider_path.rs stays_bytes
fn stays_bytes(p: &[u8]) -> (r: bool)
    ensures
        r <==> forall|i: int|
            0 <= i < p@.len() && in_path(p@, i + 1) ==> #[trigger] keeps(p@, i),
{
    let mut i = 0;
    while i < p.len()
        invariant
            i <= p@.len(),
            in_path(p@, i as int),
            forall|j: int| 0 <= j < i ==> #[trigger] keeps(p@, j),
        decreases p@.len() - i,
    {
        proof {
            assert(p@[i as int] != 63 && p@[i as int] != 35 ==> in_path(p@, i + 1));
            assert(p@[i as int] == 63 || p@[i as int] == 35 ==> forall|k: int|
                i < k <= p@.len() ==> !in_path(p@, k));
            // The byte at `i` decides both ways out of the scan.
            assert(keeps(p@, i as int) == (p@[i as int] > 32 && !(starts(p@, i as int)
                && dot_segment(p@, i as int))));
        }
        // mirror-begin scan
        let b = p[i];
        if b == 63 || b == 35 {
            return true;
        }
        if b <= 32 || (starts_at(p, i) && is_dot_segment(p, i)) {
            return false;
        }
        i += 1;
        // mirror-end scan
    }
    true
}

} // verus!
