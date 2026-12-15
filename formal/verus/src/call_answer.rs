//! The call kernel of a tool result: which call of its round it answers
//! (ADR `a-result-answers-a-call-of-its-round`).
//!
//! `answered_by` mirrors `littleguy-core/src/call_answer.rs`. The body
//! between the mirror markers must match the Rust source token for token.
//!
//! A call is open for a result when it has the id of the result and no
//! result yet. The kernel gives the first open call, or none. A call that
//! it gives is open, so once the caller marks it, no later result gets it.

use vstd::prelude::*;

verus! {

/// Call `i` has the id of the result and no result yet.
pub open spec fn open_at(same: Seq<bool>, taken: Seq<bool>, i: int) -> bool {
    0 <= i < same.len() && i < taken.len() && same[i] && !taken[i]
}

/// No call from `from` to `to` is open.
pub open spec fn none_open(same: Seq<bool>, taken: Seq<bool>, from: int, to: int) -> bool {
    forall|i: int| from <= i < to ==> !#[trigger] open_at(same, taken, i)
}

/// `r` is the first open call at or after `from`.
pub open spec fn first_open(same: Seq<bool>, taken: Seq<bool>, from: int, r: int) -> bool {
    from <= r && open_at(same, taken, r) && none_open(same, taken, from, r)
}

// mirror: crates/littleguy-core/src/call_answer.rs answered_by
pub fn answered_by(same: &[bool], taken: &[bool], from: usize) -> (r: usize)
    ensures
        // The answer is a call of the round, or none.
        r <= same@.len(),
        // A call that the kernel gives is the first open call.
        r < same@.len() ==> first_open(same@, taken@, from as int, r as int),
        // With no answer, no call of the round is open.
        r == same@.len() && same@.len() <= taken@.len()
            ==> none_open(same@, taken@, from as int, same@.len() as int),
    decreases same@.len() - from,
{
    // mirror-begin answered_by
    if from >= same.len() || from >= taken.len() {
        same.len()
    } else if same[from] && !taken[from] {
        from
    } else {
        answered_by(same, taken, from + 1)
    }
    // mirror-end answered_by
}

/// The first open call is one call: a result never answers two calls.
pub proof fn lemma_one_first(same: Seq<bool>, taken: Seq<bool>, from: int, r: int, s: int)
    requires
        first_open(same, taken, from, r),
        first_open(same, taken, from, s),
    ensures
        r == s,
{
    if r < s {
        assert(open_at(same, taken, r));
        assert(!open_at(same, taken, r));
    } else if s < r {
        assert(open_at(same, taken, s));
        assert(!open_at(same, taken, s));
    }
}

/// A call that has its result is never open again: a call never gets two
/// results.
pub proof fn lemma_taken_once(same: Seq<bool>, taken: Seq<bool>, r: int, from: int, s: int)
    requires
        open_at(same, taken, r),
        first_open(same, taken.update(r, true), from, s),
    ensures
        s != r,
{
    assert(taken.update(r, true)[r]);
}

} // verus!
