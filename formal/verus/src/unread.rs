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

// mirror: crates/littleguy-core/src/unread.rs resume_from
fn resume_from(prints: &[u64], i: usize, last: u64) -> (r: usize)
    requires
        i <= prints@.len(),
    ensures
        r <= i,
        // The point follows a turn with the print of the seen turn.
        r > 0 ==> prints@[r - 1] == last,
        // No later turn up to `i` has that print.
        forall|j: int| r < j <= i ==> #[trigger] prints@[j - 1] != last,
    decreases i,
{
    // mirror-begin resume_from
    if i == 0 || i > prints.len() {
        0
    } else if prints[i - 1] == last {
        i
    } else {
        resume_from(prints, i - 1, last)
    }
    // mirror-end resume_from
}

// mirror: crates/littleguy-core/src/unread.rs resume_at
pub fn resume_at(prints: &[u64], seen: usize, last: u64) -> (r: usize)
    ensures
        // The point is inside the thread, and never after the seen count.
        r <= prints@.len(),
        r <= seen,
        r > 0 ==> prints@[r - 1] == last,
        // It is the last match: the window only drops turns from the
        // front, so the seen turn can only move to an earlier index.
        forall|j: int| r < j <= low(seen as int, prints@.len() as int) ==> #[trigger] prints@[j
            - 1] != last,
        // A mark of the whole thread, or of a thread that grew after it,
        // resumes exactly after the seen turn. So nothing seen is news.
        (0 < seen <= prints@.len() && prints@[seen - 1] == last) ==> r == seen,
        // A seen turn that is gone (a new conversation, or a window that
        // dropped it) makes every turn that stays new.
        (forall|j: int| 0 < j <= low(seen as int, prints@.len() as int) ==> #[trigger] prints@[j
            - 1] != last) ==> r == 0,
{
    // mirror-begin resume_at
    resume_from(prints, if seen < prints.len() { seen } else { prints.len() }, last)
    // mirror-end resume_at
}

// mirror: crates/littleguy-core/src/unread.rs count_from
pub fn count_from(flags: &[bool], i: usize) -> (r: usize)
    ensures
        r as int == news(flags@, i as int),
        // The count never exceeds the turns after `i`, so it never
        // overflows.
        i < flags@.len() ==> r <= flags@.len() - i,
        i >= flags@.len() ==> r == 0,
    decreases flags@.len() - i,
{
    // mirror-begin count_from
    if i >= flags.len() {
        0
    } else if flags[i] {
        1 + count_from(flags, i + 1)
    } else {
        count_from(flags, i + 1)
    }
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
