//! The path kernel of a patch (ADR 0042): which repository paths a patch
//! of the assistant may write.
//!
//! Each function mirrors `littleguy-core/src/patch_path.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

/// Whether `b` may not appear in a path: a control byte, DEL or `\`.
pub open spec fn bad_byte(b: u8) -> bool {
    b < 32 || b == 127 || b == 92
}

/// `b` in ASCII lower case.
pub open spec fn low(b: u8) -> u8 {
    if 65 <= b && b <= 90 { (b + 32) as u8 } else { b }
}

/// A segment ends at `i`: the end of the path or a `/`.
pub open spec fn ends(p: Seq<u8>, i: int) -> bool {
    i == p.len() || (0 <= i < p.len() && p[i] == 47)
}

/// A segment starts at `i`.
pub open spec fn starts(p: Seq<u8>, i: int) -> bool {
    i == 0 || (1 <= i <= p.len() && p[i - 1] == 47)
}

/// The segment at `i` is `.` or `..`.
pub open spec fn dot_segment(p: Seq<u8>, i: int) -> bool {
    0 <= i < p.len() && p[i] == 46
        && (ends(p, i + 1) || (i + 1 < p.len() && p[i + 1] == 46 && ends(p, i + 2)))
}

/// `git` is at `i`, in any case.
pub open spec fn git_at(p: Seq<u8>, i: int) -> bool {
    0 <= i && i + 2 < p.len() && low(p[i]) == 103 && low(p[i + 1]) == 105 && low(p[i + 2]) == 116
}

/// `hub` is at `i`, in any case.
pub open spec fn hub_at(p: Seq<u8>, i: int) -> bool {
    0 <= i && i + 2 < p.len() && low(p[i]) == 104 && low(p[i + 1]) == 117 && low(p[i + 2]) == 98
}

/// Each byte from `i` up to `j` is a dot or a space, and at `j` the segment
/// ends or a `:` starts a stream.
pub open spec fn padded_to(p: Seq<u8>, i: int, j: int) -> bool {
    i <= j <= p.len() && (ends(p, j) || (j < p.len() && p[j] == 58))
        && (forall|k: int| i <= k < j ==> (#[trigger] p[k] == 46 || p[k] == 32))
}

/// Windows ends the name of a segment at `i`: it drops the dots and the
/// spaces at the end, and a stream is not a part of the name.
pub open spec fn name_ends(p: Seq<u8>, i: int) -> bool {
    exists|j: int| #[trigger] padded_to(p, i, j)
}

/// The tail of an 8.3 short name is at `i`: `~`, a digit from 1 to 9 and the
/// end of the name.
pub open spec fn short_tail(p: Seq<u8>, i: int) -> bool {
    0 <= i && i + 1 < p.len() && p[i] == 126 && 49 <= p[i + 1] <= 57 && name_ends(p, i + 2)
}

/// The segment at `i` is `.git` in any case.
pub open spec fn git_segment(p: Seq<u8>, i: int) -> bool {
    0 <= i && i + 3 < p.len() && p[i] == 46 && low(p[i + 1]) == 103 && low(p[i + 2]) == 105
        && low(p[i + 3]) == 116 && ends(p, i + 4)
}

/// The segment at `i` is `.git` in any case, or Windows reads it so.
pub open spec fn windows_git(p: Seq<u8>, i: int) -> bool {
    0 <= i < p.len() && ((p[i] == 46 && git_at(p, i + 1) && name_ends(p, i + 4)) || (git_at(p, i)
        && short_tail(p, i + 3)))
}

/// The `/` at `i` makes an empty segment.
pub open spec fn empty_segment(p: Seq<u8>, i: int) -> bool {
    0 <= i < p.len() && p[i] == 47 && (i == 0 || i + 1 == p.len() || p[i + 1] == 47)
}

/// The byte at `i` keeps the path valid.
pub open spec fn local_ok(p: Seq<u8>, i: int) -> bool {
    !bad_byte(p[i]) && !empty_segment(p, i) && !(starts(p, i) && (dot_segment(p, i)
        || git_segment(p, i)))
}

/// The first segment is `.github` in any case.
pub open spec fn plain_github(p: Seq<u8>) -> bool {
    p.len() >= 7 && p[0] == 46 && git_at(p, 1) && hub_at(p, 4) && ends(p, 7)
}

/// The first segment is `.github` in any case, or Windows reads it so.
pub open spec fn github_first(p: Seq<u8>) -> bool {
    p.len() >= 1 && ((p[0] == 46 && git_at(p, 1) && hub_at(p, 4) && name_ends(p, 7)) || (git_at(
        p,
        0,
    ) && hub_at(p, 3) && short_tail(p, 6)))
}

/// What a patch path is, read plainly.
pub open spec fn patch_path(p: Seq<u8>) -> bool {
    p.len() >= 1 && !github_first(p) && (forall|i: int| 0 <= i < p.len() ==> #[trigger] local_ok(p, i))
        && (forall|i: int| 0 <= i < p.len() && #[trigger] starts(p, i) ==> !windows_git(p, i))
}

// mirror: crates/littleguy-core/src/patch_path.rs is_bad_byte
fn is_bad_byte(b: u8) -> (r: bool)
    ensures
        r <==> bad_byte(b),
{
    // mirror-begin is_bad_byte
    b < 32 || b == 127 || b == 92
    // mirror-end is_bad_byte
}

// mirror: crates/littleguy-core/src/patch_path.rs lower
fn lower(b: u8) -> (r: u8)
    ensures
        r == low(b),
{
    // mirror-begin lower
    if 65 <= b && b <= 90 { b + 32 } else { b }
    // mirror-end lower
}

// mirror: crates/littleguy-core/src/patch_path.rs ends_at
fn ends_at(p: &[u8], i: usize) -> (r: bool)
    ensures
        r <==> ends(p@, i as int),
{
    // mirror-begin ends_at
    i == p.len() || (i < p.len() && p[i] == 47)
    // mirror-end ends_at
}

// mirror: crates/littleguy-core/src/patch_path.rs starts_at
fn starts_at(p: &[u8], i: usize) -> (r: bool)
    ensures
        r <==> starts(p@, i as int),
{
    // mirror-begin starts_at
    i == 0 || (i <= p.len() && p[i - 1] == 47)
    // mirror-end starts_at
}

// mirror: crates/littleguy-core/src/patch_path.rs is_dot_segment
fn is_dot_segment(p: &[u8], i: usize) -> (r: bool)
    requires
        p@.len() < usize::MAX,
    ensures
        r <==> dot_segment(p@, i as int),
{
    // mirror-begin is_dot_segment
    i < p.len()
        && p[i] == 46
        && (ends_at(p, i + 1) || (i + 1 < p.len() && p[i + 1] == 46 && ends_at(p, i + 2)))
    // mirror-end is_dot_segment
}

/// One step of [`name_ends`]: the name ends here, or this byte is a dot or a
/// space and the name ends at the next one.
proof fn name_ends_step(p: Seq<u8>, i: int)
    requires
        0 <= i <= p.len(),
    ensures
        name_ends(p, i) <==> (ends(p, i) || (i < p.len() && (p[i] == 58 || ((p[i] == 46 || p[i]
            == 32) && name_ends(p, i + 1))))),
{
    if ends(p, i) || (i < p.len() && p[i] == 58) {
        assert(padded_to(p, i, i));
    } else {
        if name_ends(p, i) {
            let j = choose|j: int| #[trigger] padded_to(p, i, j);
            assert(i < j);
            assert(p[i] == 46 || p[i] == 32);
            assert(padded_to(p, i + 1, j));
        }
        if (p[i] == 46 || p[i] == 32) && name_ends(p, i + 1) {
            let j = choose|j: int| #[trigger] padded_to(p, i + 1, j);
            assert(padded_to(p, i, j));
        }
    }
}

/// The Windows reading holds at least the plain `.github`.
proof fn a_plain_github_is_refused(p: Seq<u8>)
    ensures
        plain_github(p) ==> github_first(p),
{
    if plain_github(p) {
        assert(padded_to(p, 7, 7));
    }
}

// mirror: crates/littleguy-core/src/patch_path.rs spells_git
fn spells_git(p: &[u8], i: usize) -> (r: bool)
    requires
        p@.len() < usize::MAX - 4,
        i <= p@.len(),
    ensures
        r <==> git_at(p@, i as int),
{
    // mirror-begin spells_git
    i + 2 < p.len() && lower(p[i]) == 103 && lower(p[i + 1]) == 105 && lower(p[i + 2]) == 116
    // mirror-end spells_git
}

// mirror: crates/littleguy-core/src/patch_path.rs spells_hub
fn spells_hub(p: &[u8], i: usize) -> (r: bool)
    requires
        p@.len() < usize::MAX - 4,
        i <= p@.len(),
    ensures
        r <==> hub_at(p@, i as int),
{
    // mirror-begin spells_hub
    i + 2 < p.len() && lower(p[i]) == 104 && lower(p[i + 1]) == 117 && lower(p[i + 2]) == 98
    // mirror-end spells_hub
}

// mirror: crates/littleguy-core/src/patch_path.rs name_ends_at
fn name_ends_at(p: &[u8], i: usize) -> (r: bool)
    requires
        p@.len() < usize::MAX - 4,
        i <= p@.len(),
    ensures
        r <==> name_ends(p@, i as int),
    decreases p@.len() - i,
{
    proof {
        name_ends_step(p@, i as int);
    }
    // mirror-begin name_ends_at
    ends_at(p, i)
        || (i < p.len() && (p[i] == 58 || ((p[i] == 46 || p[i] == 32) && name_ends_at(p, i + 1))))
    // mirror-end name_ends_at
}

// mirror: crates/littleguy-core/src/patch_path.rs is_short_tail
fn is_short_tail(p: &[u8], i: usize) -> (r: bool)
    requires
        p@.len() < usize::MAX - 4,
        i <= p@.len(),
    ensures
        r <==> short_tail(p@, i as int),
{
    // mirror-begin is_short_tail
    i + 1 < p.len() && p[i] == 126 && 49 <= p[i + 1] && p[i + 1] <= 57 && name_ends_at(p, i + 2)
    // mirror-end is_short_tail
}

// mirror: crates/littleguy-core/src/patch_path.rs is_git_segment
fn is_git_segment(p: &[u8], i: usize) -> (r: bool)
    requires
        p@.len() < usize::MAX - 4,
        i < p@.len(),
    ensures
        r <==> git_segment(p@, i as int),
{
    // mirror-begin is_git_segment
    i + 3 < p.len()
        && p[i] == 46
        && lower(p[i + 1]) == 103
        && lower(p[i + 2]) == 105
        && lower(p[i + 3]) == 116
        && ends_at(p, i + 4)
    // mirror-end is_git_segment
}

// mirror: crates/littleguy-core/src/patch_path.rs is_windows_git
fn is_windows_git(p: &[u8], i: usize) -> (r: bool)
    requires
        p@.len() < usize::MAX - 4,
        i < p@.len(),
    ensures
        r <==> windows_git(p@, i as int),
{
    // mirror-begin is_windows_git
    (p[i] == 46 && spells_git(p, i + 1) && name_ends_at(p, i + 4))
        || (spells_git(p, i) && is_short_tail(p, i + 3))
    // mirror-end is_windows_git
}

// mirror: crates/littleguy-core/src/patch_path.rs no_windows_git
fn no_windows_git(p: &[u8], i: usize) -> (r: bool)
    requires
        p@.len() < usize::MAX - 4,
    ensures
        r <==> (forall|j: int| i <= j < p@.len() && #[trigger] starts(p@, j) ==> !windows_git(p@, j)),
    decreases p@.len() - i,
{
    // mirror-begin no_windows_git
    i >= p.len() || (!(starts_at(p, i) && is_windows_git(p, i)) && no_windows_git(p, i + 1))
    // mirror-end no_windows_git
}

// mirror: crates/littleguy-core/src/patch_path.rs is_empty_segment
fn is_empty_segment(p: &[u8], i: usize) -> (r: bool)
    requires
        p@.len() < usize::MAX,
    ensures
        r <==> empty_segment(p@, i as int),
{
    // mirror-begin is_empty_segment
    i < p.len() && p[i] == 47 && (i == 0 || i + 1 == p.len() || p[i + 1] == 47)
    // mirror-end is_empty_segment
}

// mirror: crates/littleguy-core/src/patch_path.rs byte_ok
fn byte_ok(p: &[u8], i: usize) -> (r: bool)
    requires
        p@.len() < usize::MAX - 4,
        i < p@.len(),
    ensures
        r <==> local_ok(p@, i as int),
{
    // mirror-begin byte_ok
    !is_bad_byte(p[i])
        && !is_empty_segment(p, i)
        && !(starts_at(p, i) && (is_dot_segment(p, i) || is_git_segment(p, i)))
    // mirror-end byte_ok
}

// mirror: crates/littleguy-core/src/patch_path.rs all_ok
fn all_ok(p: &[u8], i: usize) -> (r: bool)
    requires
        p@.len() < usize::MAX - 4,
    ensures
        r <==> (forall|j: int| i <= j < p@.len() ==> #[trigger] local_ok(p@, j)),
    decreases p@.len() - i,
{
    // mirror-begin all_ok
    i >= p.len() || (byte_ok(p, i) && all_ok(p, i + 1))
    // mirror-end all_ok
}

// mirror: crates/littleguy-core/src/patch_path.rs is_github_first
fn is_github_first(p: &[u8]) -> (r: bool)
    requires
        p@.len() < usize::MAX - 4,
    ensures
        r <==> github_first(p@),
{
    // mirror-begin is_github_first
    p.len() >= 7
        && ((p[0] == 46 && spells_git(p, 1) && spells_hub(p, 4) && name_ends_at(p, 7))
            || (spells_git(p, 0) && spells_hub(p, 3) && is_short_tail(p, 6)))
    // mirror-end is_github_first
}

// mirror: crates/littleguy-core/src/patch_path.rs is_patch_path_bytes
pub fn is_patch_path_bytes(p: &[u8]) -> (r: bool)
    requires
        p@.len() < usize::MAX - 4,
    ensures
        // The kernel is exactly the plain reading of a patch path.
        r <==> patch_path(p@),
        // So an accepted path is relative,
        r ==> p@[0] != 47,
        // never writes under .github, or a name that Windows reads so,
        r ==> !github_first(p@) && !plain_github(p@),
        // never names .git, or a name that Windows reads so,
        r ==> (forall|i: int| 0 <= i < p@.len() && #[trigger] starts(p@, i) ==> !windows_git(p@, i)),
        // and never names a `..` segment, which would leave the tree.
        r ==> (forall|i: int| 0 <= i < p@.len() && #[trigger] starts(p@, i) ==> !dot_segment(p@, i)),
{
    let r =
    // mirror-begin is_patch_path_bytes
    !p.is_empty() && !is_github_first(p) && all_ok(p, 0) && no_windows_git(p, 0)
    // mirror-end is_patch_path_bytes
    ;
    proof {
        a_plain_github_is_refused(p@);
        if r {
            assert(local_ok(p@, 0));
            assert forall|i: int| 0 <= i < p@.len() && #[trigger] starts(p@, i) implies !dot_segment(p@, i) by {
                assert(local_ok(p@, i));
            }
        }
    }
    r
}

/// What a path inside a folder is, read plainly: a patch path that may
/// start with `.github` and may hold a name that only Windows reads as
/// `.git`.
pub open spec fn tree_path(p: Seq<u8>) -> bool {
    p.len() >= 1 && (forall|i: int| 0 <= i < p.len() ==> #[trigger] local_ok(p, i))
}

// mirror: crates/littleguy-core/src/patch_path.rs is_tree_path_bytes
pub fn is_tree_path_bytes(p: &[u8]) -> (r: bool)
    requires
        p@.len() < usize::MAX - 4,
    ensures
        // The kernel is exactly the plain reading of a path in a folder.
        r <==> tree_path(p@),
        // So an accepted path is relative,
        r ==> p@[0] != 47,
        // never names the .git folder,
        r ==> (forall|i: int| 0 <= i < p@.len() && #[trigger] starts(p@, i) ==> !git_segment(p@, i)),
        // and never names a `..` segment, which would leave the folder.
        r ==> (forall|i: int| 0 <= i < p@.len() && #[trigger] starts(p@, i) ==> !dot_segment(p@, i)),
        // A patch path is a path in a folder.
        patch_path(p@) ==> r,
{
    let r =
    // mirror-begin is_tree_path_bytes
    !p.is_empty() && all_ok(p, 0)
    // mirror-end is_tree_path_bytes
    ;
    proof {
        if r {
            assert(local_ok(p@, 0));
            assert forall|i: int| 0 <= i < p@.len() && #[trigger] starts(p@, i) implies !dot_segment(p@, i) by {
                assert(local_ok(p@, i));
            }
            assert forall|i: int| 0 <= i < p@.len() && #[trigger] starts(p@, i) implies !git_segment(p@, i) by {
                assert(local_ok(p@, i));
            }
        }
    }
    r
}

} // verus!
