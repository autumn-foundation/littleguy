//! The call answer kernel (ADR `research-keys-hold-what-they-keep`): which
//! call of one round a tool result answers.
//!
//! Each function mirrors `littleguy-core/src/call_answer.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

/// How many of the first `end` ids of `s` are `id`.
pub open spec fn occ(s: Seq<u64>, id: u64, end: int) -> nat
    decreases end,
{
    if end <= 0 {
        0
    } else {
        occ(s, id, end - 1) + if s[end - 1] == id { 1nat } else { 0nat }
    }
}

/// The count never falls as the end moves on.
pub proof fn lemma_occ_grows(s: Seq<u64>, id: u64, a: int, b: int)
    requires
        0 <= a <= b,
    ensures
        occ(s, id, a) <= occ(s, id, b),
    decreases b - a,
{
    if a < b {
        lemma_occ_grows(s, id, a, b - 1);
    }
}

/// An id at `a` makes the count before each later end larger.
pub proof fn lemma_occ_passes(s: Seq<u64>, id: u64, a: int, b: int)
    requires
        0 <= a < b,
        a < s.len(),
        s[a] == id,
    ensures
        occ(s, id, a) < occ(s, id, b),
{
    lemma_occ_grows(s, id, a + 1, b);
}

// mirror: crates/littleguy-core/src/call_answer.rs count_before
pub fn count_before(ids: &[u64], id: u64, end: usize) -> (r: usize)
    requires
        end <= ids@.len(),
    ensures
        r == occ(ids@, id, end as int),
        r <= end,
    decreases end,
{
    // mirror-begin count_before
    if end == 0 {
        0
    } else if ids[end - 1] == id {
        count_before(ids, id, end - 1) + 1
    } else {
        count_before(ids, id, end - 1)
    }
    // mirror-end count_before
}

// mirror: crates/littleguy-core/src/call_answer.rs nth_from
pub fn nth_from(ids: &[u64], id: u64, n: usize, from: usize) -> (r: Option<usize>)
    requires
        from <= ids@.len(),
    ensures
        // A hit is the id that comes `n` places after `from`.
        r.is_some() ==> from <= r.unwrap() && r.unwrap() < ids@.len()
            && ids@[r.unwrap() as int] == id
            && occ(ids@, id, r.unwrap() as int) == occ(ids@, id, from as int) + n,
        // A miss means the id comes `n` times or fewer after `from`.
        r.is_none() ==> occ(ids@, id, ids@.len() as int) <= occ(ids@, id, from as int) + n,
    decreases ids@.len() - from,
{
    // mirror-begin nth_from
    if from >= ids.len() {
        None
    } else if ids[from] == id {
        if n == 0 {
            Some(from)
        } else {
            nth_from(ids, id, n - 1, from + 1)
        }
    } else {
        nth_from(ids, id, n, from + 1)
    }
    // mirror-end nth_from
}

/// What `answered` gives, read plainly: the call with the id of the result
/// `at` whose count before it equals the count of that id before `at`.
pub open spec fn answers(calls: Seq<u64>, results: Seq<u64>, at: int, k: int) -> bool {
    0 <= k < calls.len() && calls[k] == results[at]
        && occ(calls, results[at], k) == occ(results, results[at], at)
}

// mirror: crates/littleguy-core/src/call_answer.rs answered
pub fn answered(calls: &[u64], results: &[u64], at: usize) -> (r: Option<usize>)
    requires
        at < results@.len(),
    ensures
        // A result answers only a call of its own id.
        r.is_some() ==> answers(calls@, results@, at as int, r.unwrap() as int),
        // A result answers nothing only when each call of its id has an
        // earlier result.
        r.is_none() ==> occ(calls@, results@[at as int], calls@.len() as int)
            <= occ(results@, results@[at as int], at as int),
{
    // mirror-begin answered
    let id = results[at];
    nth_from(calls, id, count_before(results, id, at), 0)
    // mirror-end answered
}

/// Two results never answer the same call. So no call of a round has two
/// results, and no result is kept twice.
pub proof fn lemma_one_result_per_call(
    calls: Seq<u64>,
    results: Seq<u64>,
    a: int,
    b: int,
    k: int,
)
    requires
        0 <= a < b < results.len(),
        answers(calls, results, a, k),
    ensures
        !answers(calls, results, b, k),
{
    if results[b] == results[a] {
        lemma_occ_passes(results, results[a], a, b);
    }
}

} // verus!
