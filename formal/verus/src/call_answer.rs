//! The call answer kernel finds the call of one round that a tool result
//! answers (ADR `research-keys-hold-what-they-keep`).
//!
//! Each function mirrors `littleguy-core/src/call_answer.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

/// The number of items equal to `id` in the first `end` items of `s`.
pub open spec fn occ(s: Seq<u64>, id: u64, end: int) -> nat
    decreases end,
{
    if end <= 0 {
        0
    } else {
        occ(s, id, end - 1) + if s[end - 1] == id { 1nat } else { 0nat }
    }
}

/// The count does not decrease when `end` increases.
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

/// An item equal to `id` at `a` makes the count at each later end larger.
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
        // A hit is the (n+1)-th item equal to `id`, from `from`.
        r.is_some() ==> from <= r.unwrap() && r.unwrap() < ids@.len()
            && ids@[r.unwrap() as int] == id
            && occ(ids@, id, r.unwrap() as int) == occ(ids@, id, from as int) + n,
        // A miss means that `n` or fewer items from `from` equal `id`.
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

/// The call `k` has the id of the result `at`, and the count of that id
/// before `k` equals the count of that id before `at`.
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

/// One result answers at most one call.
pub proof fn lemma_one_call_per_result(calls: Seq<u64>, results: Seq<u64>, at: int, k1: int, k2: int)
    requires
        answers(calls, results, at, k1),
        answers(calls, results, at, k2),
    ensures
        k1 == k2,
{
    if k1 < k2 {
        lemma_occ_passes(calls, results[at], k1, k2);
    } else if k2 < k1 {
        lemma_occ_passes(calls, results[at], k2, k1);
    }
}

/// When `answered` gives `None`, no call answers the result. So a result
/// with a call that waits for it always gets that call.
pub proof fn lemma_a_miss_has_no_call(calls: Seq<u64>, results: Seq<u64>, at: int, k: int)
    requires
        0 <= at < results.len(),
        occ(calls, results[at], calls.len() as int) <= occ(results, results[at], at),
    ensures
        !answers(calls, results, at, k),
{
    if answers(calls, results, at, k) {
        lemma_occ_passes(calls, results[at], k, calls.len() as int);
    }
}

/// Each count below the total occurs at an item equal to `id`.
pub proof fn lemma_occ_reaches(s: Seq<u64>, id: u64, m: nat, end: int)
    requires
        0 <= end <= s.len(),
        m < occ(s, id, end),
    ensures
        exists|a: int| 0 <= a < end && s[a] == id && occ(s, id, a) == m,
    decreases end,
{
    if m < occ(s, id, end - 1) {
        lemma_occ_reaches(s, id, m, end - 1);
        let a = choose|a: int| 0 <= a < end - 1 && s[a] == id && occ(s, id, a) == m;
        assert(0 <= a < end && s[a] == id && occ(s, id, a) == m);
    } else {
        assert(s[end - 1] == id && occ(s, id, end - 1) == m);
    }
}

/// The calls answer in order: when the result `at` answers the call `k`,
/// each earlier call with the same id has an earlier result.
pub proof fn lemma_earlier_calls_answer_first(
    calls: Seq<u64>,
    results: Seq<u64>,
    at: int,
    k: int,
    j: int,
)
    requires
        0 <= at < results.len(),
        answers(calls, results, at, k),
        0 <= j < k,
        calls[j] == results[at],
    ensures
        exists|a: int| 0 <= a < at && answers(calls, results, a, j),
{
    let id = results[at];
    lemma_occ_passes(calls, id, j, k);
    lemma_occ_reaches(results, id, occ(calls, id, j), at);
    let a = choose|a: int| 0 <= a < at && results[a] == id && occ(results, id, a) == occ(calls, id, j);
    assert(answers(calls, results, a, j));
}

} // verus!
