//! The integer rules of the `explore` views (ADR `explore-the-memory`).
//!
//! The views of `explore` read the memory through engines of AletheiaDB.
//! This kernel holds the parts that decide what an answer may show:
//!
//! - [`bound`] keeps an asked value in its range.
//! - [`far`] says which rows of `typical` stand apart, and [`split`] cuts the
//!   core and the outliers from one ranked pool, so no row is in both.
//! - [`pair_key`] and [`kept`] decide the pairs of `duplicates`, so each
//!   pair shows once and never pairs a node with itself.
//!
//! A score reaches the kernel in thousandths, from 0 to 1 000.
//!
//! `formal/verus/src/explore.rs` proves each function. Its body between
//! the mirror markers matches the proof. `verus_mirror` fails when they
//! drift.

/// The score of a full match, in thousandths.
pub const FULL: u16 = 1_000;

/// `value` held in `low..=high`. The caller keeps `low <= high`.
#[must_use]
pub const fn bound(value: u64, low: u64, high: u64) -> u64 {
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

/// The fewest rows of a pool that has a shape. A smaller one has no
/// outliers.
pub const MIN_SHAPE: usize = 4;

/// The least distance past the median, in thousandths, that sets a row
/// apart. A pool of near copies has a tiny median, so a ratio alone would
/// call one of them far.
pub const MIN_GAP: u16 = 10;

/// Whether a row stands apart from its pool: its `distance` from the centre
/// is at least one and a half times the `median` distance of the pool, and
/// at least [`MIN_GAP`] past it. Both are in thousandths.
///
/// The ratio needs no scale, so it holds for an embedder that puts each
/// text close to each other one. The median row itself is never far, so at
/// most half of a pool is.
#[must_use]
pub const fn far(distance: u16, median: u16) -> bool {
    // mirror-begin far
    distance as u32 * 2 >= median as u32 * 3 && distance as u32 >= median as u32 + MIN_GAP as u32
    // mirror-end far
}

/// The core and the outliers of a pool of `len` rows, ranked from the
/// most typical to the least: the core is the rows before the first
/// number, and the outliers are the rows from the second number on.
///
/// The last `apart` rows are [`far`] from the centre, and only they are
/// outliers. The core takes only the others. So no row is in both. Each side
/// holds at most `limit` rows. A pool under [`MIN_SHAPE`] rows has no
/// outliers. The caller keeps `apart <= len`.
#[must_use]
pub const fn split(len: usize, apart: usize, limit: usize) -> (usize, usize) {
    // mirror-begin split
    let tail = if len < MIN_SHAPE { 0 } else { apart };
    let core = if limit < len - tail {
        limit
    } else {
        len - tail
    };
    let outliers = if limit < tail { limit } else { tail };
    (core, len - outliers)
    // mirror-end split
}

/// The key of the pair of `a` and `b`: the smaller id first. So the pair
/// of `a` and `b` and the pair of `b` and `a` have one key.
#[must_use]
pub const fn pair_key(a: u64, b: u64) -> (u64, u64) {
    // mirror-begin pair_key
    if a <= b { (a, b) } else { (b, a) }
    // mirror-end pair_key
}

/// Whether `a` and `b` are a pair of `duplicates`: two nodes, with a
/// `score` at or above the `threshold`, both in thousandths.
#[must_use]
pub const fn kept(a: u64, b: u64, score: u16, threshold: u16) -> bool {
    // mirror-begin kept
    a != b && score >= threshold
    // mirror-end kept
}

/// Whether an edge of `audit` is flagged: its two ends share less meaning
/// than its rule asks. The `score` and the `threshold` are in thousandths,
/// and the threshold itself is never flagged.
#[must_use]
pub const fn audit_flag(score: u16, threshold: u16) -> bool {
    // mirror-begin audit_flag
    score < threshold
    // mirror-end audit_flag
}

/// Whether an entity of `related` is a hub: it shares a fact with more
/// than `max_degree` other entities. A hub links almost everything, so a
/// pair that shares only a hub is not related.
#[must_use]
pub const fn hub(degree: u64, max_degree: u64) -> bool {
    // mirror-begin hub
    degree > max_degree
    // mirror-end hub
}

/// Whether `related` shows `candidate` for `target`: another entity, that
/// no current fact links to the target, and no hub.
#[must_use]
pub const fn related_shown(
    target: u64,
    candidate: u64,
    linked: bool,
    degree: u64,
    max_degree: u64,
) -> bool {
    // mirror-begin related_shown
    candidate != target && !linked && !hub(degree, max_degree)
    // mirror-end related_shown
}

/// The end of bucket `i` of `n` equal buckets from `from` to `to`, in
/// milliseconds. The last bucket ends at `to`. A bucket ends inside the
/// span, and no bucket ends before the one before it.
#[must_use]
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    reason = "the span is positive and below 2^64, and the end lies between from and to"
)]
pub const fn bucket_end(from: i64, to: i64, n: u64, i: u64) -> i64 {
    // mirror-begin bucket_end
    if n == 0 || i + 1 >= n || to <= from {
        return if to > from { to } else { from };
    }
    let span = ((to as i128) - (from as i128)) as u128;
    let step = span * ((i + 1) as u128) / (n as u128);
    ((from as i128) + (step as i128)) as i64
    // mirror-end bucket_end
}

/// A score of zero or more in thousandths, so two scores that differ in
/// their last bits sort as one. A score that is not a number, or below
/// zero, is 0. A score past the range is [`u32::MAX`].
#[must_use]
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the clamp keeps the value from 0 to u32::MAX, and NaN maps to 0"
)]
pub fn thousandths(score: f64) -> u32 {
    if score.is_nan() {
        return 0;
    }
    (score * 1000.0).round().clamp(0.0, f64::from(u32::MAX)) as u32
}

/// `score` in thousandths, from 0 to [`FULL`]. A score that is not a
/// number is 0.
#[must_use]
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the clamp keeps the value from 0 to 1000, and NaN maps to 0"
)]
pub fn permille(score: f32) -> u16 {
    if score.is_nan() {
        return 0;
    }
    (score.clamp(0.0, 1.0) * f32::from(FULL)).round() as u16
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn a_value_stays_in_its_range() {
        assert_eq!(bound(0, 1, 20), 1);
        assert_eq!(bound(7, 1, 20), 7);
        assert_eq!(bound(99, 1, 20), 20);
        assert_eq!(bound(u64::MAX, 300, 950), 950);
    }

    #[test]
    fn only_a_row_that_stands_apart_is_an_outlier() {
        assert_eq!(split(0, 0, 3), (0, 0));
        // A pool under four rows has no shape.
        assert_eq!(split(2, 1, 3), (2, 2));
        assert_eq!(split(3, 1, 3), (3, 3));
        assert_eq!(split(5, 0, 3), (3, 5));
        assert_eq!(split(5, 1, 3), (3, 4));
        assert_eq!(split(5, 1, 10), (4, 4));
        assert_eq!(split(20, 8, 3), (3, 17));
    }

    #[test]
    fn a_row_is_far_by_ratio_and_by_gap() {
        // The rows of issue #471: 0.946 beside 0.948, and two equal rows.
        assert!(!far(54, 52));
        assert!(!far(12, 12));
        assert!(far(300, 100));
        assert!(far(150, 100));
        assert!(!far(149, 100));
        // Near copies: twice the median is still a tiny gap.
        assert!(!far(2, 1));
        assert!(!far(9, 0));
        assert!(far(10, 0));
    }

    #[test]
    fn a_pair_has_one_key_and_never_pairs_a_node_with_itself() {
        assert_eq!(pair_key(9, 4), (4, 9));
        assert_eq!(pair_key(4, 9), (4, 9));
        assert!(kept(4, 9, 920, 920));
        assert!(!kept(4, 9, 919, 920));
        assert!(!kept(4, 4, FULL, 0));
    }

    #[test]
    fn a_score_becomes_thousandths() {
        assert_eq!(permille(0.9204), 920);
        assert_eq!(permille(1.5), FULL);
        assert_eq!(permille(-0.2), 0);
        assert_eq!(permille(f32::NAN), 0);
        assert_eq!(permille(f32::INFINITY), FULL);
    }

    #[test]
    fn an_edge_is_flagged_only_below_its_threshold() {
        assert!(audit_flag(0, 500));
        assert!(audit_flag(499, 500));
        assert!(!audit_flag(500, 500));
        assert!(!audit_flag(1000, 500));
        assert!(!audit_flag(0, 0));
        // A negative or missing similarity is 0 thousandths, so it flags.
        assert!(audit_flag(permille(-0.4), 500));
        assert!(audit_flag(permille(f32::NAN), 500));
        // Rounding never flags what the engine left clean: 0.4996 rounds
        // to the threshold itself.
        assert!(!audit_flag(permille(0.4996), 500));
        assert!(audit_flag(permille(0.4994), 500));
    }

    proptest! {
        #[test]
        fn the_core_and_the_outliers_never_share_a_row(
            (len, apart) in (0usize..10_000).prop_flat_map(|len| (Just(len), 0..=len)),
            limit in 0usize..100,
        ) {
            let (core, outliers) = split(len, apart, limit);
            prop_assert!(core <= len - apart || len < MIN_SHAPE);
            prop_assert!(core <= outliers);
            prop_assert!(outliers <= len);
            prop_assert!(core <= limit);
            prop_assert!(len - outliers <= limit);
            prop_assert!(len - outliers <= apart);
        }

        #[test]
        fn a_far_row_is_past_the_median_and_farther_rows_are_far(
            distance in 0u16..=1000,
            median in 0u16..=1000,
            more in 0u16..=1000,
        ) {
            if far(distance, median) {
                prop_assert!(distance > median);
                prop_assert!(far(distance + more, median));
            }
        }

        #[test]
        fn a_pair_key_is_ordered_and_symmetric(a: u64, b: u64) {
            let key = pair_key(a, b);
            prop_assert_eq!(key, pair_key(b, a));
            prop_assert!(key.0 <= key.1);
            prop_assert!((key.0 == a && key.1 == b) || (key.0 == b && key.1 == a));
        }

        #[test]
        fn a_bound_is_in_its_range(value: u64, low in 0u64..1_000, span in 0u64..1_000) {
            let high = low + span;
            let held = bound(value, low, high);
            prop_assert!(low <= held && held <= high);
            if (low..=high).contains(&value) {
                prop_assert_eq!(held, value);
            }
        }

        #[test]
        fn the_buckets_end_inside_the_span_in_order_and_the_last_at_its_end(
            from in -1_000_000_000_000i64..1_000_000_000_000,
            span in 0i64..1_000_000_000_000,
            n in 1u64..=12,
        ) {
            let to = from + span;
            let mut last = from;
            for i in 0..n {
                let end = bucket_end(from, to, n, i);
                prop_assert!(from <= end && end <= to);
                prop_assert!(last <= end);
                if span >= i64::try_from(n).unwrap() && i > 0 {
                    prop_assert!(last < end, "the ends rise when the span holds a bucket each");
                }
                last = end;
            }
            prop_assert_eq!(bucket_end(from, to, n, n - 1), to);
        }

        #[test]
        fn a_shown_entity_is_never_the_target_a_linked_one_or_a_hub(
            target: u64,
            candidate: u64,
            linked: bool,
            degree: u64,
            max_degree: u64,
        ) {
            let shown = related_shown(target, candidate, linked, degree, max_degree);
            prop_assert_eq!(
                shown,
                candidate != target && !linked && degree <= max_degree
            );
            prop_assert_eq!(hub(degree, max_degree), degree > max_degree);
        }

        #[test]
        fn thousandths_never_go_down_as_a_score_grows(a in 0.0f64..1e9, b in 0.0f64..1e9) {
            if a <= b {
                prop_assert!(thousandths(a) <= thousandths(b));
            }
        }

        #[test]
        fn a_flag_is_monotone(score: u16, lower in 0u16..=1000, threshold: u16, higher: u16) {
            prop_assert_eq!(audit_flag(score, threshold), score < threshold);
            if audit_flag(score, threshold) && lower <= score {
                prop_assert!(audit_flag(lower, threshold));
            }
            if audit_flag(score, threshold) && threshold <= higher {
                prop_assert!(audit_flag(score, higher));
            }
        }
    }
}
