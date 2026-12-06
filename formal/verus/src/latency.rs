//! The latency kernel of the memory health: the bucket of a percentile.
//!
//! Each function mirrors `littleguy-core/src/latency.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

/// The number of buckets, as in the Rust source.
pub const BUCKETS: usize = 32;

/// The largest count of one bucket.
pub open spec fn top() -> int {
    0xffff_ffff_ffff_ffff
}

/// The sum of the first `i` counts.
pub open spec fn sum(c: Seq<u64>, i: int) -> int
    decreases i,
{
    if i <= 0 || i > c.len() {
        0
    } else {
        sum(c, i - 1) + c[i - 1]
    }
}

/// The sum of the first `i` counts is at most `i` full buckets, and it
/// grows with `i`.
proof fn lemma_sum_bounds(c: Seq<u64>, i: int)
    requires
        0 <= i <= c.len(),
    ensures
        0 <= sum(c, i) <= i * top(),
    decreases i,
{
    if i > 0 {
        lemma_sum_bounds(c, i - 1);
    }
}

/// A later running sum is never smaller.
proof fn lemma_sum_grows(c: Seq<u64>, i: int, j: int)
    requires
        0 <= i <= j <= c.len(),
    ensures
        sum(c, i) <= sum(c, j),
    decreases j - i,
{
    if i < j {
        lemma_sum_grows(c, i, j - 1);
    }
}

/// The share of `total` that a percentile needs: at least one call.
pub open spec fn need_of(total: int, share: int) -> int {
    let scaled = total * share;
    let ceil = (scaled + 999) / 1000;
    if ceil == 0 {
        1
    } else {
        ceil
    }
}

// mirror: crates/littleguy-core/src/latency.rs reach
fn reach(counts: &[u64], i: usize, need: u128, acc: u128) -> (r: usize)
    requires
        i <= counts@.len() <= BUCKETS,
        acc == sum(counts@, i as int),
        acc < need,
    ensures
        i <= r <= counts@.len(),
        // Each bucket before the answer falls short.
        forall|j: int| i <= j < r ==> #[trigger] sum(counts@, j + 1) < need,
        // The answer reaches the share.
        r < counts@.len() ==> sum(counts@, r + 1) >= need,
        // No answer means the whole sum falls short.
        r == counts@.len() ==> sum(counts@, counts@.len() as int) < need,
    decreases counts@.len() - i,
{
    proof {
        lemma_sum_bounds(counts@, i as int);
        if i < counts@.len() {
            lemma_sum_bounds(counts@, i + 1);
            assert(sum(counts@, i + 1) == sum(counts@, i as int) + counts@[i as int]);
            assert((i + 1) * top() <= BUCKETS * top()) by (nonlinear_arith)
                requires
                    i + 1 <= BUCKETS,
            ;
        }
    }
    // mirror-begin reach
    if i >= counts.len() {
        counts.len()
    } else if acc + (counts[i] as u128) >= need {
        i
    } else {
        reach(counts, i + 1, need, acc + (counts[i] as u128))
    }
    // mirror-end reach
}

// mirror: crates/littleguy-core/src/latency.rs sum_from
fn sum_from(counts: &[u64], i: usize, acc: u128) -> (r: u128)
    requires
        i <= counts@.len() <= BUCKETS,
        acc == sum(counts@, i as int),
    ensures
        r == sum(counts@, counts@.len() as int),
    decreases counts@.len() - i,
{
    proof {
        if i < counts@.len() {
            lemma_sum_bounds(counts@, i + 1);
            assert(sum(counts@, i + 1) == sum(counts@, i as int) + counts@[i as int]);
            assert((i + 1) * top() <= BUCKETS * top()) by (nonlinear_arith)
                requires
                    i + 1 <= BUCKETS,
            ;
        }
    }
    // mirror-begin sum_from
    if i >= counts.len() {
        acc
    } else {
        sum_from(counts, i + 1, acc + (counts[i] as u128))
    }
    // mirror-end sum_from
}

// mirror: crates/littleguy-core/src/latency.rs rank
//
// No call: no answer. Otherwise the answer is a bucket of `counts`, it
// reaches the share of the percentile, and the bucket before it does not.
fn rank(counts: &[u64], permille: u64) -> (r: Option<usize>)
    ensures
        counts@.len() > BUCKETS ==> r is None,
        counts@.len() <= BUCKETS && sum(counts@, counts@.len() as int) == 0 ==> r is None,
        r matches Some(k) ==> {
            let total = sum(counts@, counts@.len() as int);
            let need = need_of(total, if permille > 1000 { 1000 } else { permille as int });
            &&& k < counts@.len()
            &&& sum(counts@, k + 1) >= need
            &&& forall|j: int| 0 <= j < k ==> #[trigger] sum(counts@, j + 1) < need
        },
{
    proof {
        if counts@.len() <= BUCKETS {
            lemma_sum_bounds(counts@, counts@.len() as int);
            assert(counts@.len() * top() <= BUCKETS * top()) by (nonlinear_arith)
                requires
                    counts@.len() <= BUCKETS,
            ;
            let total = sum(counts@, counts@.len() as int);
            let share: int = if permille > 1000 { 1000 } else { permille as int };
            assert(total * share <= BUCKETS * top() * 1000) by (nonlinear_arith)
                requires
                    0 <= total <= BUCKETS * top(),
                    0 <= share <= 1000,
            ;
            assert(0 <= total * share) by (nonlinear_arith)
                requires
                    0 <= total,
                    0 <= share,
            ;
            if total >= 1 {
                lemma_need_fits(total, share);
            }
        }
    }
    // mirror-begin rank
    if counts.len() > BUCKETS {
        return None;
    }
    let total = sum_from(counts, 0, 0);
    let share = if permille > 1000 { 1000 } else { permille };
    let scaled = total * (share as u128);
    let ceil = (scaled + 999) / 1000;
    let need = if ceil == 0 { 1 } else { ceil };
    if total == 0 {
        None
    } else {
        Some(reach(counts, 0, need, 0))
    }
    // mirror-end rank
}

/// The share never asks for more than every call, so [`rank`] finds a
/// bucket whenever a call was counted.
proof fn lemma_need_fits(total: int, share: int)
    requires
        total >= 1,
        0 <= share <= 1000,
    ensures
        1 <= need_of(total, share) <= total,
{
    let scaled = total * share;
    assert(0 <= scaled <= total * 1000) by (nonlinear_arith)
        requires
            total >= 1,
            0 <= share <= 1000,
            scaled == total * share,
    ;
}

} // verus!
