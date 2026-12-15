//! The topic kernel of a branch (issue 214): which topics make a branch
//! `lg/<agent>/<topic>` that git takes.
//!
//! Each function mirrors `littleguy-core/src/branch_topic.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

/// The longest topic, in bytes.
pub const MAX_TOPIC: usize = 64;

/// `b` is a mark: `.` or `/`.
pub open spec fn mark(b: u8) -> bool {
    b == 46 || b == 47
}

/// `b` may appear in a topic: an ASCII letter, a digit, `-`, `_` or a mark.
pub open spec fn topic_byte(b: u8) -> bool {
    (48 <= b && b <= 57) || (65 <= b && b <= 90) || (97 <= b && b <= 122) || b == 45 || b == 95
        || mark(b)
}

/// `b` in ASCII lower case.
pub open spec fn low(b: u8) -> u8 {
    if 65 <= b && b <= 90 { (b + 32) as u8 } else { b }
}

/// A part ends at `i` with `.lock` in any case.
pub open spec fn lock_end(p: Seq<u8>, i: int) -> bool {
    4 <= i < p.len() && p[i - 4] == 46 && low(p[i - 3]) == 108 && low(p[i - 2]) == 111
        && low(p[i - 1]) == 99 && low(p[i]) == 107 && (i + 1 == p.len() || p[i + 1] == 47)
}

/// The byte at `i` keeps the topic valid.
pub open spec fn local_ok(p: Seq<u8>, i: int) -> bool {
    topic_byte(p[i]) && !(mark(p[i]) && (i == 0 || i + 1 == p.len() || mark(p[i + 1])))
        && !lock_end(p, i)
}

/// What a topic is, read plainly.
pub open spec fn topic(p: Seq<u8>) -> bool {
    1 <= p.len() <= MAX_TOPIC && (forall|i: int| 0 <= i < p.len() ==> #[trigger] local_ok(p, i))
}

// mirror: crates/littleguy-core/src/branch_topic.rs is_mark
fn is_mark(b: u8) -> (r: bool)
    ensures
        r <==> mark(b),
{
    // mirror-begin is_mark
    b == 46 || b == 47
    // mirror-end is_mark
}

// mirror: crates/littleguy-core/src/branch_topic.rs is_topic_byte
fn is_topic_byte(b: u8) -> (r: bool)
    ensures
        r <==> topic_byte(b),
{
    // mirror-begin is_topic_byte
    (48 <= b && b <= 57) || (65 <= b && b <= 90) || (97 <= b && b <= 122) || b == 45 || b == 95 || is_mark(b)
    // mirror-end is_topic_byte
}

// mirror: crates/littleguy-core/src/branch_topic.rs lower
fn lower(b: u8) -> (r: u8)
    ensures
        r == low(b),
{
    // mirror-begin lower
    if 65 <= b && b <= 90 { b + 32 } else { b }
    // mirror-end lower
}

// mirror: crates/littleguy-core/src/branch_topic.rs is_lock_end
fn is_lock_end(p: &[u8], i: usize) -> (r: bool)
    requires
        p@.len() < usize::MAX,
    ensures
        r <==> lock_end(p@, i as int),
{
    // mirror-begin is_lock_end
    4 <= i
        && i < p.len()
        && p[i - 4] == 46
        && lower(p[i - 3]) == 108
        && lower(p[i - 2]) == 111
        && lower(p[i - 1]) == 99
        && lower(p[i]) == 107
        && (i + 1 == p.len() || p[i + 1] == 47)
    // mirror-end is_lock_end
}

// mirror: crates/littleguy-core/src/branch_topic.rs byte_ok
fn byte_ok(p: &[u8], i: usize) -> (r: bool)
    requires
        p@.len() < usize::MAX,
        i < p@.len(),
    ensures
        r <==> local_ok(p@, i as int),
{
    // mirror-begin byte_ok
    is_topic_byte(p[i])
        && !(is_mark(p[i]) && (i == 0 || i + 1 == p.len() || is_mark(p[i + 1])))
        && !is_lock_end(p, i)
    // mirror-end byte_ok
}

// mirror: crates/littleguy-core/src/branch_topic.rs all_ok
fn all_ok(p: &[u8], i: usize) -> (r: bool)
    requires
        p@.len() < usize::MAX,
    ensures
        r <==> (forall|j: int| i <= j < p@.len() ==> #[trigger] local_ok(p@, j)),
    decreases p@.len() - i,
{
    // mirror-begin all_ok
    i >= p.len() || (byte_ok(p, i) && all_ok(p, i + 1))
    // mirror-end all_ok
}

// mirror: crates/littleguy-core/src/branch_topic.rs is_topic_bytes
pub fn is_topic_bytes(p: &[u8]) -> (r: bool)
    ensures
        // The kernel is exactly the plain reading of a topic.
        r <==> topic(p@),
        // So a topic holds only letters, digits, `-`, `_`, `.` and `/`,
        r ==> (forall|i: int| 0 <= i < p@.len() ==> topic_byte(#[trigger] p@[i])),
        // starts and ends with no `.` and no `/`,
        r ==> !mark(p@[0]) && !mark(p@[p@.len() - 1]),
        // has no empty part and no part that starts with `.`,
        r ==> (forall|i: int| 0 <= i < p@.len() - 1 && #[trigger] p@[i] == 47 ==> !mark(p@[i + 1])),
        // no part that ends with `.`,
        r ==> (forall|i: int| 0 <= i < p@.len() - 1 && #[trigger] p@[i + 1] == 47 ==> p@[i] != 46),
        // no `..`,
        r ==> (forall|i: int| 0 <= i < p@.len() - 1 && #[trigger] p@[i] == 46 ==> p@[i + 1] != 46),
        // and no part that ends with `.lock`.
        r ==> (forall|i: int| 0 <= i < p@.len() ==> !#[trigger] lock_end(p@, i)),
{
    let r =
    // mirror-begin is_topic_bytes
    !p.is_empty() && p.len() <= MAX_TOPIC && all_ok(p, 0)
    // mirror-end is_topic_bytes
    ;
    proof {
        if r {
            assert(local_ok(p@, 0));
            assert(local_ok(p@, p@.len() - 1));
            assert forall|i: int| 0 <= i < p@.len() implies topic_byte(#[trigger] p@[i]) by {
                assert(local_ok(p@, i));
            }
            assert forall|i: int| 0 <= i < p@.len() - 1 && #[trigger] p@[i] == 47 implies !mark(
                p@[i + 1],
            ) by {
                assert(local_ok(p@, i));
            }
            assert forall|i: int| 0 <= i < p@.len() - 1 && #[trigger] p@[i + 1] == 47 implies p@[i]
                != 46 by {
                assert(local_ok(p@, i));
            }
            assert forall|i: int| 0 <= i < p@.len() - 1 && #[trigger] p@[i] == 46 implies p@[i + 1]
                != 46 by {
                assert(local_ok(p@, i));
            }
            assert forall|i: int| 0 <= i < p@.len() implies !#[trigger] lock_end(p@, i) by {
                assert(local_ok(p@, i));
            }
        }
    }
    r
}

} // verus!
