//! The integer rules of the `explore` views (ADR `explore-the-memory`): the
//! range of an asked value, the split of `typical`, the pairs of
//! `duplicates`, the flags of `audit`, the rows of `related` and the
//! buckets of `drift`.
//!
//! Each function mirrors `littleguy-core/src/explore.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::arithmetic::div_mod::{lemma_div_by_multiple, lemma_div_is_ordered, lemma_div_pos_is_pos};
use vstd::prelude::*;

verus! {

// mirror: crates/littleguy-core/src/explore.rs bound
pub fn bound(value: u64, low: u64, high: u64) -> (r: u64)
    requires
        low <= high,
    ensures
        // The value is in its range.
        low <= r <= high,
        // A value in the range stays as it is.
        low <= value <= high ==> r == value,
        // A value below the range is the low end, and above it the high end.
        value < low ==> r == low,
        value > high ==> r == high,
{
    // mirror-begin bound
    if value < low {
        low
    } else if value > high {
        high
    } else {
        value
    }
    // mirror-end bound
}

pub const MIN_SHAPE: usize = 4;

pub const MIN_GAP: u16 = 10;

// mirror: crates/littleguy-core/src/explore.rs far
pub fn far(distance: u16, median: u16) -> (r: bool)
    ensures
        // Far is one and a half times the median, and the least gap past it.
        r == (distance * 2 >= median * 3 && distance >= median + MIN_GAP),
        // The median row itself is never far.
        r ==> distance > median,
{
    // mirror-begin far
    distance as u32 * 2 >= median as u32 * 3 && distance as u32 >= median as u32 + MIN_GAP as u32
    // mirror-end far
}

/// A row farther out than a far row is far too, so the far rows are the end
/// of the ranked pool.
pub proof fn lemma_far_is_monotone(distance: u16, farther: u16, median: u16)
    requires
        distance <= farther,
        distance * 2 >= median * 3 && distance >= median + MIN_GAP,
    ensures
        farther * 2 >= median * 3 && farther >= median + MIN_GAP,
{
}

// mirror: crates/littleguy-core/src/explore.rs split
pub fn split(len: usize, apart: usize, limit: usize) -> (r: (usize, usize))
    requires
        apart <= len,
    ensures
        // No row is both core and outlier, and the outliers stay in the pool.
        r.0 <= r.1,
        r.1 <= len,
        // Each side holds at most its limit.
        r.0 <= limit,
        len - r.1 <= limit,
        // Only a row that stands apart is an outlier, and none is core.
        len - r.1 <= apart,
        len >= MIN_SHAPE ==> r.0 <= len - apart,
        // A pool too small for a shape has no outliers.
        len < MIN_SHAPE ==> r.1 == len,
        // A side is short of its limit only when it holds each of its rows.
        len >= MIN_SHAPE && r.0 < limit ==> r.0 == len - apart,
        len >= MIN_SHAPE && len - r.1 < limit ==> len - r.1 == apart,
{
    // mirror-begin split
    let tail = if len < MIN_SHAPE { 0 } else { apart };
    let core = if limit < len - tail { limit } else { len - tail };
    let outliers = if limit < tail { limit } else { tail };
    (core, len - outliers)
    // mirror-end split
}

// mirror: crates/littleguy-core/src/explore.rs pair_key
pub fn pair_key(a: u64, b: u64) -> (r: (u64, u64))
    ensures
        // The smaller id comes first.
        r.0 <= r.1,
        // The key holds exactly the two ids.
        (r.0 == a && r.1 == b) || (r.0 == b && r.1 == a),
{
    // mirror-begin pair_key
    if a <= b { (a, b) } else { (b, a) }
    // mirror-end pair_key
}

/// The pair of `a` and `b` and the pair of `b` and `a` have one key, so a
/// pair shows once.
pub proof fn lemma_pair_key_is_symmetric(a: u64, b: u64)
    ensures
        (if a <= b { (a, b) } else { (b, a) }) == (if b <= a { (b, a) } else { (a, b) }),
{
}

// mirror: crates/littleguy-core/src/explore.rs kept
pub fn kept(a: u64, b: u64, score: u16, threshold: u16) -> (r: bool)
    ensures
        // A pair holds two nodes, at or above the threshold, and every such
        // pair is kept.
        r <==> (a != b && score >= threshold),
        // A node is never its own pair.
        a == b ==> !r,
{
    // mirror-begin kept
    a != b && score >= threshold
    // mirror-end kept
}

// mirror: crates/littleguy-core/src/explore.rs audit_flag
pub fn audit_flag(score: u16, threshold: u16) -> (r: bool)
    ensures
        // An edge is flagged exactly below its threshold.
        r <==> score < threshold,
        // The threshold itself is never flagged.
        score >= threshold ==> !r,
        // A threshold of zero flags nothing.
        threshold == 0 ==> !r,
{
    // mirror-begin audit_flag
    score < threshold
    // mirror-end audit_flag
}

// mirror: crates/littleguy-core/src/explore.rs hub
pub fn hub(degree: u64, max_degree: u64) -> (r: bool)
    ensures
        // A hub has more links than the cap, never as many.
        r <==> degree > max_degree,
        degree <= max_degree ==> !r,
{
    // mirror-begin hub
    degree > max_degree
    // mirror-end hub
}

// mirror: crates/littleguy-core/src/explore.rs related_shown
pub fn related_shown(
    target: u64,
    candidate: u64,
    linked: bool,
    degree: u64,
    max_degree: u64,
) -> (r: bool)
    ensures
        // A shown entity is never the target itself.
        r ==> candidate != target,
        // A shown entity never shares a current fact with the target.
        r ==> !linked,
        // A shown entity is never a hub.
        r ==> degree <= max_degree,
        // Each other entity is shown.
        (candidate != target && !linked && degree <= max_degree) ==> r,
{
    // mirror-begin related_shown
    candidate != target && !linked && !hub(degree, max_degree)
    // mirror-end related_shown
}

/// The step of a bucket that is not the last: `span * k / n` with `k` below
/// `n`. The product fits a `u128`, and the step is never more than the span.
pub proof fn lemma_bucket_step(span: int, k: int, n: int)
    requires
        0 < span < 0x1_0000_0000_0000_0000,
        0 < k < n,
        n < 0x1_0000_0000_0000_0000,
    ensures
        0 <= span * k < 0x1_0000_0000_0000_0000_0000_0000_0000_0000,
        0 <= (span * k) / n <= span,
{
    assert(span * k <= span * n) by (nonlinear_arith)
        requires
            0 < span,
            k < n,
    ;
    assert(0 <= span * k < 0x1_0000_0000_0000_0000_0000_0000_0000_0000) by (nonlinear_arith)
        requires
            0 < span < 0x1_0000_0000_0000_0000,
            0 < k < 0x1_0000_0000_0000_0000,
    ;
    lemma_div_is_ordered(span * k, span * n, n);
    lemma_div_by_multiple(span, n);
    lemma_div_pos_is_pos(span * k, n);
}

/// The ends of two buckets that are not the last rise with their index:
/// the step of a later bucket is never smaller. With
/// `lemma_bucket_step`, which holds each step within the span, the last
/// end, the end of the span, comes after them all.
pub proof fn lemma_bucket_ends_rise(span: int, a: int, b: int, n: int)
    requires
        0 <= span,
        0 < a <= b,
        0 < n,
    ensures
        (span * a) / n <= (span * b) / n,
{
    assert(span * a <= span * b) by (nonlinear_arith)
        requires
            0 <= span,
            a <= b,
    ;
    lemma_div_is_ordered(span * a, span * b, n);
}

// mirror: crates/littleguy-core/src/explore.rs bucket_end
pub fn bucket_end(from: i64, to: i64, n: u64, i: u64) -> (r: i64)
    requires
        i < u64::MAX,
    ensures
        // A bucket ends inside the span.
        from <= to && n > 0 && i < n ==> from <= r && r <= to,
        // The last bucket ends at the end of the span.
        from <= to && i + 1 == n ==> r == to,
{
    proof {
        if n > 0 && i + 1 < n && to > from {
            lemma_bucket_step(to - from, i + 1, n as int);
        }
    }
    // mirror-begin bucket_end
    if n == 0 || i + 1 >= n || to <= from {
        return if to > from { to } else { from };
    }
    let span = ((to as i128) - (from as i128)) as u128;
    let step = span * ((i + 1) as u128) / (n as u128);
    ((from as i128) + (step as i128)) as i64
    // mirror-end bucket_end
}

/// A higher cap never hides an entity that a lower cap shows.
pub proof fn lemma_a_higher_cap_shows_more(degree: u64, lower: u64, higher: u64)
    requires
        lower <= higher,
        degree <= lower,
    ensures
        degree <= higher,
{
}

/// A flagged edge stays flagged at any lower score, and a clean edge stays
/// clean at any higher score. So a higher threshold flags a superset.
pub proof fn lemma_audit_flag_is_monotone(score: u16, lower: u16, threshold: u16, higher: u16)
    requires
        lower <= score,
        threshold <= higher,
    ensures
        score < threshold ==> lower < threshold,
        score < threshold ==> score < higher,
{
}

} // verus!
