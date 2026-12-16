//! The list marker kernel of a memory entry (issue #241).
//!
//! Each function mirrors `littleguy-core/src/list_marker.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.
//!
//! The engine shows each entry after `- `. A model that writes `- x` makes
//! the prompt show `- - x`. The kernel finds the end of the list markers at
//! the start of a text, so the store keeps `x`.

use vstd::prelude::*;

verus! {

/// `b` is a blank: a space or a tab.
pub open spec fn blank(b: u8) -> bool {
    b == 32 || b == 9
}

/// `b` can be a byte of a marker: `-`, `*`, `+` or a byte of `•`.
pub open spec fn marker_byte(b: u8) -> bool {
    b == 45 || b == 42 || b == 43 || b == 226 || b == 128 || b == 162
}

/// The length of the marker at `i` with the blank after it, or 0. A marker
/// is `-`, `*` or `+` (one byte), or `•` (U+2022, three bytes).
pub open spec fn marker(t: Seq<u8>, i: int) -> int {
    if 0 <= i && 2 <= t.len() - i && (t[i] == 45 || t[i] == 42 || t[i] == 43) && blank(t[i + 1]) {
        2
    } else if 0 <= i && 4 <= t.len() - i && t[i] == 226 && t[i + 1] == 128 && t[i + 2] == 162
        && blank(t[i + 3]) {
        4
    } else {
        0
    }
}

// mirror: crates/littleguy-core/src/list_marker.rs is_blank
fn is_blank(b: u8) -> (r: bool)
    ensures
        r == blank(b),
{
    // mirror-begin is_blank
    b == 32 || b == 9
    // mirror-end is_blank
}

// mirror: crates/littleguy-core/src/list_marker.rs marker_at
fn marker_at(t: &[u8], i: usize) -> (r: usize)
    requires
        i < t@.len(),
    ensures
        r == marker(t@, i as int),
{
    // mirror-begin marker_at
    if t.len() - i >= 2 && (t[i] == 45 || t[i] == 42 || t[i] == 43) && is_blank(t[i + 1]) {
        2
    } else if t.len() - i >= 4 && t[i] == 226 && t[i + 1] == 128 && t[i + 2] == 162
        && is_blank(t[i + 3])
    {
        4
    } else {
        0
    }
    // mirror-end marker_at
}

// mirror: crates/littleguy-core/src/list_marker.rs in_lead
fn in_lead(t: &[u8], i: usize) -> (r: bool)
    requires
        i < t@.len(),
    ensures
        r == (blank(t@[i as int]) || marker(t@, i as int) > 0),
{
    // mirror-begin in_lead
    is_blank(t[i]) || marker_at(t, i) > 0
    // mirror-end in_lead
}

// mirror: crates/littleguy-core/src/list_marker.rs lead_end
pub fn lead_end(t: &[u8]) -> (r: usize)
    ensures
        // The cut stays in the text.
        r <= t@.len(),
        // It falls at the start or after a blank, so it never splits a
        // character.
        r == 0 || blank(t@[r - 1]),
        // A cut ends after a whole marker and its blank. So 0 means that
        // no marker starts the text.
        r == 0 || marker(t@, r - 2) == 2 || marker(t@, r - 4) == 4,
        // It removes only blanks and the bytes of markers. No word goes.
        forall|k: int| 0 <= k < r ==> blank(#[trigger] t@[k]) || marker_byte(t@[k]),
        // It removes every marker at the start: after the cut, blanks
        // alone never lead to a marker.
        forall|j: int|
            r <= j < t@.len() && (forall|k: int| r <= k < j ==> blank(#[trigger] t@[k]))
                ==> marker(t@, j) == 0,
{
    // mirror-begin lead_start
    let mut i = 0;
    let mut end = 0;
    // mirror-end lead_start
    while i < t.len() && in_lead(t, i)
        invariant
            i <= t@.len(),
            end <= i,
            end == 0 || blank(t@[end - 1]),
            end == 0 || marker(t@, end - 2) == 2 || marker(t@, end - 4) == 4,
            forall|k: int| 0 <= k < i ==> blank(#[trigger] t@[k]) || marker_byte(t@[k]),
            forall|k: int| end <= k < i ==> blank(#[trigger] t@[k]),
        decreases t@.len() - i,
    {
        let ghost before = i;
        // mirror-begin lead_step
        if is_blank(t[i]) {
            i += 1;
        } else {
            i += marker_at(t, i);
            end = i;
        }
        // mirror-end lead_step
        proof {
            assert forall|k: int| 0 <= k < i implies blank(#[trigger] t@[k]) || marker_byte(
                t@[k],
            ) by {
                if k >= before {
                    if k == before {
                        assert(blank(t@[k]) || marker_byte(t@[k]));
                    }
                }
            }
        }
    }
    proof {
        assert forall|j: int|
            end <= j < t@.len() && (forall|k: int| end <= k < j ==> blank(#[trigger] t@[k]))
                implies marker(t@, j) == 0 by {
            if marker(t@, j) != 0 {
                assert(!blank(t@[j]));
                if j > i {
                    assert(blank(t@[i as int]));
                }
            }
        }
    }
    // mirror-begin lead_tail
    end
    // mirror-end lead_tail
}

} // verus!
