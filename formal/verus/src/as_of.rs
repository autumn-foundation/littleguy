//! The as-of kernel of `recall`: whether the memory held a fact at a time.
//!
//! `held` mirrors `littleguy-core/src/as_of.rs`. The body between the
//! mirror markers must match the Rust source token for token.
//!
//! The model: a fact has an add time and, when an edit removed it, an end
//! time. A fact that the move from `memory.db` wrote is undated: its add
//! time is not known.

use vstd::prelude::*;

verus! {

/// The rule: the fact started by `then`, and it did not end by `then`.
pub open spec fn holds(then: i64, added_ms: i64, undated: bool, ended_ms: Option<i64>) -> bool {
    (undated || added_ms <= then) && (ended_ms.is_none() || then < ended_ms.unwrap())
}

// mirror: crates/littleguy-core/src/as_of.rs held
pub fn held(then: i64, added_ms: i64, undated: bool, ended_ms: Option<i64>) -> (r: bool)
    ensures
        r == holds(then, added_ms, undated, ended_ms),
        // No fact is held at or after its end.
        ended_ms.is_some() && ended_ms.unwrap() <= then ==> !r,
        // A dated fact is held from its add time until its end.
        !undated ==> (r <==> added_ms <= then
            && (ended_ms.is_none() || then < ended_ms.unwrap())),
        // An undated fact is held at each time before its end.
        undated ==> (r <==> (ended_ms.is_none() || then < ended_ms.unwrap())),
{
    // mirror-begin held
    let started = undated || added_ms <= then;
    let open = match ended_ms {
        Some(end) => end > then,
        None => true,
    };
    started && open
    // mirror-end held
}

/// If the memory held an undated fact at `then`, it held it at each
/// earlier time. So an as-of before the move does not lose a moved fact.
pub proof fn lemma_an_undated_fact_reaches_back(
    then: i64,
    earlier: i64,
    added_ms: i64,
    ended_ms: Option<i64>,
)
    requires
        earlier <= then,
        holds(then, added_ms, true, ended_ms),
    ensures
        holds(earlier, added_ms, true, ended_ms),
{
}

/// If the memory held a fact at two times, it held it at each time between
/// them.
pub proof fn lemma_a_fact_is_held_without_gaps(
    first: i64,
    between: i64,
    last: i64,
    added_ms: i64,
    undated: bool,
    ended_ms: Option<i64>,
)
    requires
        first <= between,
        between <= last,
        holds(first, added_ms, undated, ended_ms),
        holds(last, added_ms, undated, ended_ms),
    ensures
        holds(between, added_ms, undated, ended_ms),
{
}

/// The mark only reaches back. At or after the add time, a dated fact and
/// an undated fact with the same times are held alike.
pub proof fn lemma_the_mark_changes_only_the_past(
    then: i64,
    added_ms: i64,
    ended_ms: Option<i64>,
)
    requires
        added_ms <= then,
    ensures
        holds(then, added_ms, true, ended_ms) == holds(then, added_ms, false, ended_ms),
{
}

/// The mark never hides a fact. If the memory held a dated fact at
/// `then`, it held the same fact with the mark.
pub proof fn lemma_the_mark_never_hides_a_fact(
    then: i64,
    added_ms: i64,
    ended_ms: Option<i64>,
)
    requires
        holds(then, added_ms, false, ended_ms),
    ensures
        holds(then, added_ms, true, ended_ms),
{
}

} // verus!
