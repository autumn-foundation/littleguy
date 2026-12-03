//! The unread kernel of the web chat: where the owner stopped reading, and
//! how many turns of news came after.
//!
//! Each function mirrors `littleguy-core/src/unread.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

/// The smaller of `seen` and `n`.
pub open spec fn low(seen: int, n: int) -> int {
    if seen < n {
        seen
    } else {
        n
    }
}

/// The number of `true` flags from `i` to the end.
pub open spec fn news(f: Seq<bool>, i: int) -> int
    decreases f.len() - i,
{
    if i < 0 || i >= f.len() {
        0
    } else if f[i] {
        1 + news(f, i + 1)
    } else {
        news(f, i + 1)
    }
}

/// The turn `k` places before point `j` has the print `k` places from the
/// end of the tail.
pub open spec fn same(p: Seq<u64>, j: int, t: Seq<u64>, k: int) -> bool {
    p[j - 1 - k] == t[t.len() - 1 - k]
}

/// The turns before point `j` end with the tail, as far as both reach.
pub open spec fn ends_with(p: Seq<u64>, j: int, t: Seq<u64>) -> bool {
    forall|k: int| 0 <= k < t.len() && k < j ==> #[trigger] same(p, j, t, k)
}

// mirror: crates/littleguy-core/src/unread.rs tail_at
fn tail_at(prints: &[u64], j: usize, tail: &[u64], k: usize) -> (r: bool)
    requires
        j <= prints@.len(),
    ensures
        r <==> (forall|m: int| k <= m < tail@.len() && m < j ==> #[trigger] same(
            prints@,
            j as int,
            tail@,
            m,
        )),
    decreases tail@.len() - k,
{
    proof {
        // The witness when the turn at `k` differs.
        if k < tail@.len() && k < j {
            assert(same(prints@, j as int, tail@, k as int) == (prints@[j - 1 - k]
                == tail@[tail@.len() - 1 - k]));
        }
    }
    // mirror-begin tail_at
    k >= tail.len()
        || k >= j
        || (prints[j - 1 - k] == tail[tail.len() - 1 - k] && tail_at(prints, j, tail, k + 1))
    // mirror-end tail_at
}

// mirror: crates/littleguy-core/src/unread.rs resume_from
//
// The caller clamps `i`, so the branch `i > prints.len()` never runs here.
// The Rust source keeps it, so a slice index never panics.
fn resume_from(prints: &[u64], i: usize, tail: &[u64]) -> (r: usize)
    requires
        i <= prints@.len(),
    ensures
        r <= i,
        // The turns before the point end with the seen prints.
        r > 0 ==> ends_with(prints@, r as int, tail@),
        // No later point up to `i` does.
        forall|j: int| r < j <= i ==> !#[trigger] ends_with(prints@, j, tail@),
    decreases i,
{
    // mirror-begin resume_from
    if i == 0 || i > prints.len() {
        0
    } else if tail_at(prints, i, tail, 0) {
        i
    } else {
        resume_from(prints, i - 1, tail)
    }
    // mirror-end resume_from
}

// mirror: crates/littleguy-core/src/unread.rs resume_at
pub fn resume_at(prints: &[u64], seen: usize, tail: &[u64]) -> (r: usize)
    ensures
        // The point is inside the thread, and never after the seen count.
        r <= prints@.len(),
        r <= seen,
        r > 0 ==> ends_with(prints@, r as int, tail@),
        // It is the last match: the window only drops turns from the
        // front, so the seen turn can only move to an earlier index.
        forall|j: int| r < j <= low(seen as int, prints@.len() as int) ==> !#[trigger] ends_with(
            prints@,
            j,
            tail@,
        ),
        // A mark of the whole thread, or of a thread that grew after it,
        // resumes exactly after the seen turn. So nothing seen is news.
        (0 < seen <= prints@.len() && ends_with(prints@, seen as int, tail@)) ==> r == seen,
        // A seen turn that is gone (a new conversation, or a window that
        // dropped it) makes every turn that stays new.
        (forall|j: int| 0 < j <= low(seen as int, prints@.len() as int) ==> !#[trigger] ends_with(
            prints@,
            j,
            tail@,
        )) ==> r == 0,
{
    // mirror-begin resume_at
    let n = prints.len();
    resume_from(prints, if seen < n { seen } else { n }, tail)
    // mirror-end resume_at
}

/// The turns from `i` to the end, or 0 past the end.
pub open spec fn rest(n: int, i: int) -> int {
    if i < n {
        n - i
    } else {
        0
    }
}

// mirror: crates/littleguy-core/src/unread.rs count_on
fn count_on(flags: &[bool], i: usize, acc: usize) -> (r: usize)
    requires
        // The sum fits, so `acc + 1` never overflows.
        acc + rest(flags@.len() as int, i as int) <= usize::MAX,
    ensures
        r as int == acc + news(flags@, i as int),
        r <= acc + rest(flags@.len() as int, i as int),
    decreases flags@.len() - i,
{
    // mirror-begin count_on
    if i >= flags.len() {
        acc
    } else if flags[i] {
        count_on(flags, i + 1, acc + 1)
    } else {
        count_on(flags, i + 1, acc)
    }
    // mirror-end count_on
}

// mirror: crates/littleguy-core/src/unread.rs count_from
pub fn count_from(flags: &[bool], i: usize) -> (r: usize)
    ensures
        r as int == news(flags@, i as int),
        // The count never exceeds the turns after `i`, so it never
        // overflows.
        r <= rest(flags@.len() as int, i as int),
{
    // The length is a usize, so the turns after `i` fit one.
    let len = flags.len();
    assert(rest(flags@.len() as int, i as int) <= len);
    // mirror-begin count_from
    count_on(flags, i, 0)
    // mirror-end count_from
}

/// A news turn after a mark of the whole thread raises the count by one.
proof fn lemma_one_more(f: Seq<bool>)
    ensures
        news(f.push(true), f.len() as int) == 1,
        news(f.push(false), f.len() as int) == 0,
{
    assert(news(f.push(true), f.len() as int + 1) == 0);
    assert(news(f.push(false), f.len() as int + 1) == 0);
}

} // verus!
