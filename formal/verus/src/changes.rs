//! The changes kernel (ADR `changes-between-two-times`): what became of an
//! entry of the memory between two times.
//!
//! `fate` mirrors `littleguy-core/src/changes.rs`. The body between the
//! mirror markers must match the Rust source token for token.

use vstd::prelude::*;

use crate::as_of::{held, holds};

verus! {

/// What became of an entry between two times.
#[derive(Clone, Copy)]
pub enum Fate {
    /// Held at neither time, nor at a time between them.
    Absent,
    /// It came after the first time and ended by the second.
    Passed,
    /// Held at both times.
    Stayed,
    /// Held at the second time only.
    Came,
    /// Held at the first time only.
    Went,
}

// mirror: crates/littleguy-core/src/changes.rs fate
pub fn fate(since: i64, until: i64, added_ms: i64, undated: bool, ended_ms: Option<i64>) -> (r:
    Fate)
    requires
        since <= until,
    ensures
        // The fate says exactly at which of the two times the memory held
        // the entry.
        r is Stayed <==> holds(since, added_ms, undated, ended_ms) && holds(
            until,
            added_ms,
            undated,
            ended_ms,
        ),
        r is Went <==> holds(since, added_ms, undated, ended_ms) && !holds(
            until,
            added_ms,
            undated,
            ended_ms,
        ),
        r is Came <==> !holds(since, added_ms, undated, ended_ms) && holds(
            until,
            added_ms,
            undated,
            ended_ms,
        ),
        // An entry that passed was added after the first time and ended by
        // the second.
        r is Passed ==> since < added_ms && ended_ms is Some && ended_ms->0 <= until,
        // An undated entry never came: nothing tells when it was added.
        undated ==> !(r is Came) && !(r is Passed),
        // No time between the two held an absent entry.
        r is Absent ==> forall|then: i64|
            since <= then <= until ==> !holds(then, added_ms, undated, ended_ms),
{
    // mirror-begin fate
    let then = held(since, added_ms, undated, ended_ms);
    let later = held(until, added_ms, undated, ended_ms);
    if then && later {
        Fate::Stayed
    } else if then {
        Fate::Went
    } else if later {
        Fate::Came
    } else if !undated && since < added_ms && added_ms <= until {
        Fate::Passed
    } else {
        Fate::Absent
    }
    // mirror-end fate
}

/// The memory held an entry that stayed at each time between the two, so
/// the view hides no gap in it.
pub proof fn lemma_a_stayed_entry_has_no_gap(
    since: i64,
    then: i64,
    until: i64,
    added_ms: i64,
    undated: bool,
    ended_ms: Option<i64>,
)
    requires
        since <= then <= until,
        holds(since, added_ms, undated, ended_ms),
        holds(until, added_ms, undated, ended_ms),
    ensures
        holds(then, added_ms, undated, ended_ms),
{
}

/// The lifetime of one entry.
pub struct Life {
    pub added_ms: i64,
    pub undated: bool,
    pub ended_ms: Option<i64>,
}

/// Whether the memory held `life` at `then`.
pub open spec fn at(life: Life, then: i64) -> bool {
    holds(then, life.added_ms, life.undated, life.ended_ms)
}

/// How many of `lives` the memory held at `a` and, when `both` is false,
/// not at `b`. When `both` is true, `b` does not count.
pub open spec fn count(lives: Seq<Life>, a: i64, b: i64, both: bool) -> int
    decreases lives.len(),
{
    if lives.len() == 0 {
        0
    } else {
        let last = lives.last();
        count(lives.drop_last(), a, b, both) + (if at(last, a) && (both || !at(last, b)) {
            1int
        } else {
            0int
        })
    }
}

/// The counts add up: what the memory held at `until` is what it held at
/// `since`, plus what came, less what went.
pub proof fn lemma_the_counts_add_up(lives: Seq<Life>, since: i64, until: i64)
    ensures
        count(lives, until, since, true) == count(lives, since, until, true) + count(
            lives,
            until,
            since,
            false,
        ) - count(lives, since, until, false),
    decreases lives.len(),
{
    if lives.len() > 0 {
        lemma_the_counts_add_up(lives.drop_last(), since, until);
    }
}

} // verus!
