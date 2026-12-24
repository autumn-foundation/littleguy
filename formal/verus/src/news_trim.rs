//! The kernels of the kept news (ADR `news-outlives-the-window`): when one
//! settle must trim the rows to the cap, and when two versions of the news
//! hold the same rows.
//!
//! The table gives each new row the id after the last id that it ever gave
//! (`AUTOINCREMENT`), and no write changes a row. A keyed settle of the
//! kept news skips its read when the version did not move. The store also
//! serves the rows of its last read while their count and their largest id
//! stay. The version proof says that the rows then did not move either.
//!
//! Each function mirrors `littleguy-stores/src/seen.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

// mirror: crates/littleguy-stores/src/seen.rs must_trim
pub fn must_trim(held: u64, added: u64, cap: u64) -> (r: bool)
    ensures
        // A settle trims exactly when the rows that it held and the rows
        // that it adds pass the cap. The sum never overflows.
        r == (held as int + added as int > cap as int),
{
    // mirror-begin must_trim
    added > cap || held > cap - added
    // mirror-end must_trim
}

/// A settle that skips the trim keeps the store at or under the cap. It
/// drops some of the rows that it held, and adds its new rows.
pub proof fn lemma_a_skipped_trim_keeps_the_cap(held: u64, dropped: u64, added: u64, cap: u64)
    requires
        dropped <= held,
        !(held as int + added as int > cap as int),
    ensures
        held as int - dropped as int + added as int <= cap as int,
{
}

/// A settle that adds no row never trims a store at or under the cap. So
/// a store that holds the cap reads no trim at each op with no news.
pub proof fn lemma_no_news_trims_nothing(held: u64, cap: u64)
    requires
        held <= cap,
    ensures
        !(held as int + 0 > cap as int),
{
}


// mirror: crates/littleguy-stores/src/seen.rs same_rows
pub fn same_rows(rows: u64, newest: u64, then_rows: u64, then_newest: u64) -> (r: bool)
    ensures
        r == (rows == then_rows && newest == then_newest),
{
    // mirror-begin same_rows
    rows == then_rows && newest == then_newest
    // mirror-end same_rows
}

/// The kept news of one file: the ids of its rows, and the last id that
/// the table gave (`sqlite_sequence`).
pub struct Table {
    pub ids: Set<nat>,
    pub seq: nat,
}

/// One write to the table: a new row, or the drop of the row `id`.
pub enum Step {
    Insert,
    Delete(nat),
}

/// A table that a write can reach: no id passes the last id that it gave.
pub open spec fn valid(t: Table) -> bool {
    forall|i: nat| #[trigger] t.ids.contains(i) ==> i <= t.seq
}

/// The table after the write `s`. A new row takes the id after the last
/// one, and the table keeps that id as its last.
pub open spec fn step(t: Table, s: Step) -> Table {
    match s {
        Step::Insert => Table { ids: t.ids.insert(t.seq + 1), seq: t.seq + 1 },
        Step::Delete(id) => Table { ids: t.ids.remove(id), seq: t.seq },
    }
}

/// The table after the writes `steps`, in order.
pub open spec fn run(t: Table, steps: Seq<Step>) -> Table
    decreases steps.len(),
{
    if steps.len() == 0 {
        t
    } else {
        run(step(t, steps[0]), steps.drop_first())
    }
}

/// Whether `m` is the largest id of `ids`, or 0 with no id. The store reads
/// it as `coalesce(max(id), 0)`.
pub open spec fn is_newest(ids: Set<nat>, m: nat) -> bool {
    ||| (ids.len() == 0 && m == 0)
    ||| (ids.contains(m) && forall|i: nat| #[trigger] ids.contains(i) ==> i <= m)
}

/// A write keeps the table valid, never lowers the last id, and never
/// brings back an id up to the old last id.
pub proof fn lemma_step(t: Table, s: Step)
    requires
        valid(t),
    ensures
        valid(step(t, s)),
        step(t, s).seq >= t.seq,
        forall|i: nat| #[trigger] step(t, s).ids.contains(i) && i <= t.seq ==> t.ids.contains(i),
{
}

/// Writes keep the table valid, never lower the last id, and never bring
/// back an id up to the old last id.
pub proof fn lemma_run(t: Table, steps: Seq<Step>)
    requires
        valid(t),
    ensures
        valid(run(t, steps)),
        run(t, steps).seq >= t.seq,
        forall|i: nat| #[trigger] run(t, steps).ids.contains(i) && i <= t.seq ==> t.ids.contains(i),
    decreases steps.len(),
{
    if steps.len() > 0 {
        let next = step(t, steps[0]);
        lemma_step(t, steps[0]);
        lemma_run(next, steps.drop_first());
    }
}

/// A later state with the same count of rows and the same largest id holds
/// the same rows. Each of its ids is at most the largest id, which the
/// earlier state gave already. So the earlier state held each one, and the
/// same count leaves no row out.
pub proof fn lemma_same_version_same_rows(t: Table, steps: Seq<Step>, m: nat)
    requires
        valid(t),
        is_newest(t.ids, m),
        is_newest(run(t, steps).ids, m),
        run(t, steps).ids.len() == t.ids.len(),
    ensures
        run(t, steps).ids == t.ids,
{
    let u = run(t, steps);
    lemma_run(t, steps);
    if t.ids.len() != 0 {
        assert(t.ids.contains(m));
    }
    assert(m <= t.seq);
    assert(u.ids.subset_of(t.ids)) by {
        assert forall|i: nat| #[trigger] u.ids.contains(i) implies t.ids.contains(i) by {
            if u.ids.len() == 0 {
                assert(!u.ids.contains(i));
            }
            assert(i <= m);
        }
    }
    assert forall|i: nat| #[trigger] t.ids.contains(i) implies u.ids.contains(i) by {
        if !u.ids.contains(i) {
            let less = t.ids.remove(i);
            assert(u.ids.subset_of(less));
            vstd::set_lib::lemma_len_subset(u.ids, less);
            assert(less.len() == t.ids.len() - 1);
        }
    }
    assert(u.ids =~= t.ids);
}

} // verus!
