//! The search of bytes for the values of the house keys (ADR
//! `a-key-scan-skips`).
//!
//! Each function mirrors `littleguy-core/src/secret_scan.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.
//!
//! The search moves a window over the bytes. The last byte of the window
//! says how far the window moves. The proof is that no move passes a value,
//! so a branch that holds a key never reads as clean.

use vstd::prelude::*;

verus! {

/// `value` stands in `bytes` at `at`.
pub open spec fn stands(bytes: Seq<u8>, value: Seq<u8>, at: int) -> bool {
    0 <= at && at + value.len() <= bytes.len()
        && forall|j: int| 0 <= j < value.len() ==> #[trigger] bytes[at + j] == value[j]
}

/// A value of `values` stands in `bytes` at `at`.
pub open spec fn one_at(bytes: Seq<u8>, values: Seq<Vec<u8>>, at: int) -> bool {
    exists|v: int| 0 <= v < values.len() && stands(bytes, #[trigger] values[v]@, at)
}

/// `width` is above zero, and no value is shorter.
pub open spec fn fits(values: Seq<Vec<u8>>, width: int) -> bool {
    width > 0 && forall|v: int| 0 <= v < values.len() ==> width <= (#[trigger] values[v])@.len()
}

/// No entry of `skip` for a byte of the first `width` bytes of `value`,
/// before `upto`, passes the way from that byte to the end of the window.
pub open spec fn holds_back(skip: Seq<usize>, value: Seq<u8>, width: int, upto: int) -> bool {
    forall|i: int| 0 <= i < upto ==> skip[#[trigger] value[i] as int] <= width - 1 - i
}

/// `skip` never passes a value.
pub open spec fn sound(skip: Seq<usize>, values: Seq<Vec<u8>>, width: int) -> bool {
    skip.len() == 256
        && (forall|b: int| 0 <= b < 256 ==> #[trigger] skip[b] <= width)
        && forall|v: int| 0 <= v < values.len()
            ==> holds_back(skip, (#[trigger] values[v])@, width, width)
}

// mirror: crates/littleguy-core/src/secret_scan.rs width_of
fn width_of(values: &[Vec<u8>]) -> (width: usize)
    requires
        forall|v: int| 0 <= v < values@.len() ==> (#[trigger] values@[v])@.len() > 0,
    ensures
        values@.len() > 0 ==> fits(values@, width as int),
        values@.len() == 0 ==> width == usize::MAX,
{
    // mirror-begin width_start
    let mut width = usize::MAX;
    let mut v = 0;
    // mirror-end width_start
    while v < values.len()
        invariant
            v <= values@.len(),
            width > 0,
            v == 0 ==> width == usize::MAX,
            forall|w: int| 0 <= w < values@.len() ==> (#[trigger] values@[w])@.len() > 0,
            forall|w: int| 0 <= w < v ==> width <= (#[trigger] values@[w])@.len(),
        decreases values@.len() - v,
    {
        // mirror-begin width_step
        if values[v].len() < width {
            width = values[v].len();
        }
        v += 1;
        // mirror-end width_step
    }
    width
}

// mirror: crates/littleguy-core/src/secret_scan.rs skips
fn skips(values: &[Vec<u8>], width: usize) -> (skip: [usize; 256])
    requires
        fits(values@, width as int),
    ensures
        sound(skip@, values@, width as int),
{
    // mirror-begin skips_start
    let mut skip = [width; 256];
    let mut v = 0;
    // mirror-end skips_start
    while v < values.len()
        invariant
            v <= values@.len(),
            fits(values@, width as int),
            sound(skip@, values@.take(v as int), width as int),
        decreases values@.len() - v,
    {
        let mut i = 0;
        while i < width
            invariant
                v < values@.len(),
                i <= width,
                fits(values@, width as int),
                sound(skip@, values@.take(v as int), width as int),
                holds_back(skip@, values@[v as int]@, width as int, i as int),
            decreases width - i,
        {
            let ghost old_skip = skip@;
            // mirror-begin skips_step
            let byte = values[v][i] as usize;
            if width - 1 - i < skip[byte] {
                skip[byte] = width - 1 - i;
            }
            i += 1;
            // mirror-end skips_step
            proof {
                assert forall|b: int| 0 <= b < 256 implies #[trigger] skip@[b] <= old_skip[b] by {}
                assert forall|w: int| 0 <= w < v implies
                    holds_back(skip@, (#[trigger] values@.take(v as int)[w])@, width as int, width as int) by {
                    let value = values@.take(v as int)[w]@;
                    assert(holds_back(old_skip, value, width as int, width as int));
                    assert forall|k: int| 0 <= k < width implies skip@[#[trigger] value[k] as int] <= width - 1 - k by {
                        assert(old_skip[value[k] as int] <= width - 1 - k);
                    }
                }
                assert forall|k: int| 0 <= k < i implies skip@[#[trigger] values@[v as int]@[k] as int] <= width - 1 - k by {
                    if k < i - 1 {
                        assert(old_skip[values@[v as int]@[k] as int] <= width - 1 - k);
                    }
                }
            }
        }
        v += 1;
        proof {
            assert forall|w: int| 0 <= w < v implies
                holds_back(skip@, (#[trigger] values@.take(v as int)[w])@, width as int, width as int) by {
                if w < v - 1 {
                    assert(values@.take(v as int)[w] == values@.take(v - 1)[w]);
                }
            }
        }
    }
    proof {
        assert(values@.take(v as int) =~= values@);
    }
    skip
}

// mirror: crates/littleguy-core/src/secret_scan.rs stands_at
fn stands_at(bytes: &[u8], value: &[u8], at: usize) -> (r: bool)
    requires
        at <= bytes@.len(),
    ensures
        r == stands(bytes@, value@, at as int),
{
    // mirror-begin stands_start
    if bytes.len() - at < value.len() {
        return false;
    }
    let mut j = 0;
    // mirror-end stands_start
    while j < value.len()
        invariant
            j <= value@.len(),
            at + value@.len() <= bytes@.len() <= usize::MAX,
            forall|k: int| 0 <= k < j ==> #[trigger] bytes@[at + k] == value@[k],
        decreases value@.len() - j,
    {
        // mirror-begin stands_step
        if bytes[at + j] != value[j] {
            return false;
        }
        j += 1;
        // mirror-end stands_step
    }
    true
}

// mirror: crates/littleguy-core/src/secret_scan.rs any_at
fn any_at(bytes: &[u8], values: &[Vec<u8>], at: usize) -> (r: bool)
    requires
        at <= bytes@.len(),
    ensures
        r == one_at(bytes@, values@, at as int),
{
    let mut v = 0;
    while v < values.len()
        invariant
            v <= values@.len(),
            at <= bytes@.len(),
            forall|w: int| 0 <= w < v ==> !stands(bytes@, (#[trigger] values@[w])@, at as int),
        decreases values@.len() - v,
    {
        // mirror-begin any_step
        if stands_at(bytes, &values[v], at) {
            return true;
        }
        v += 1;
        // mirror-end any_step
    }
    false
}

/// A skip passes no value.
proof fn lemma_skip_passes_none(bytes: Seq<u8>, values: Seq<Vec<u8>>, skip: Seq<usize>, width: int, at: int, p: int)
    requires
        fits(values, width),
        sound(skip, values, width),
        0 <= at,
        at + width <= bytes.len(),
        at <= p < at + skip[bytes[at + width - 1] as int],
    ensures
        !one_at(bytes, values, p),
{
    if one_at(bytes, values, p) {
        let v = choose|v: int| 0 <= v < values.len() && stands(bytes, #[trigger] values[v]@, p);
        let value = values[v]@;
        let i = at + width - 1 - p;
        assert(holds_back(skip, value, width, width));
        assert(bytes[p + i] == value[i]);
        assert(skip[value[i] as int] <= width - 1 - i);
    }
}

// mirror: crates/littleguy-core/src/secret_scan.rs find
pub fn find(bytes: &[u8], values: &[Vec<u8>], skip: &[usize; 256], width: usize) -> (r: bool)
    requires
        fits(values@, width as int),
        sound(skip@, values@, width as int),
    ensures
        r == exists|p: int| one_at(bytes@, values@, p),
{
    let mut at = 0;
    while at < bytes.len() && width <= bytes.len() - at
        invariant
            at <= bytes@.len(),
            fits(values@, width as int),
            sound(skip@, values@, width as int),
            forall|p: int| p < at ==> !one_at(bytes@, values@, p),
        decreases bytes@.len() - at,
    {
        proof {
            let step = skip@[bytes@[at + width - 1] as int];
            assert forall|p: int| p < at + step implies !one_at(bytes@, values@, p) by {
                if p >= at {
                    lemma_skip_passes_none(bytes@, values@, skip@, width as int, at as int, p);
                }
            }
        }
        // mirror-begin find_step
        let step = skip[bytes[at + (width - 1)] as usize];
        if step == 0 {
            if any_at(bytes, values, at) {
                return true;
            }
            at += 1;
        } else {
            at += step;
        }
        // mirror-end find_step
    }
    proof {
        assert forall|p: int| !one_at(bytes@, values@, p) by {
            if p >= at && one_at(bytes@, values@, p) {
                let v = choose|v: int| 0 <= v < values@.len() && stands(bytes@, #[trigger] values@[v]@, p);
                assert(width <= values@[v]@.len());
            }
        }
    }
    false
}

} // verus!
