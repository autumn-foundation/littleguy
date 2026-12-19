//! The latency kernel of the memory health (ADR `memory-health`).
//!
//! A [`Histogram`] counts calls in buckets of powers of two microseconds.
//! Bucket 0 holds calls under one microsecond. Bucket `i` above 0 holds
//! calls of `2^(i-1)` up to `2^i - 1` microseconds. The last bucket holds
//! every longer call. So the counters stay fixed in size, and a record is
//! one atomic add.
//!
//! A percentile is the first bucket where the running count reaches its
//! share of the calls. [`rank`] finds it, and [`upper_micros`] gives the
//! bound of that bucket. So a reported p95 is never below the true p95,
//! and at most twice it.
//!
//! `formal/verus/src/latency.rs` proves [`reach`] and [`rank`]. Each body
//! between the mirror markers matches the proof. `verus_mirror` fails when
//! they drift.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// The number of buckets. The last one starts at about 18 minutes.
pub const BUCKETS: usize = 32;

/// The bucket of a call that took `micros` microseconds.
#[must_use]
pub const fn bucket(micros: u64) -> usize {
    let bits = micros.bit_width() as usize;
    if bits < BUCKETS { bits } else { BUCKETS - 1 }
}

/// The longest call in bucket `index`, in microseconds. The last bucket
/// has no bound, so it reports [`u64::MAX`].
#[must_use]
pub const fn upper_micros(index: usize) -> u64 {
    if index >= BUCKETS - 1 {
        u64::MAX
    } else {
        (1_u64 << index) - 1
    }
}

/// The first bucket from `i` on at which `acc` plus the counts reach
/// `need`, or `counts.len()` when they never do.
const fn reach(counts: &[u64], i: usize, need: u128, acc: u128) -> usize {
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

/// The sum of the counts from `i` on, plus `acc`.
const fn sum_from(counts: &[u64], i: usize, acc: u128) -> u128 {
    // mirror-begin sum_from
    if i >= counts.len() {
        acc
    } else {
        sum_from(counts, i + 1, acc + (counts[i] as u128))
    }
    // mirror-end sum_from
}

/// The bucket of the percentile `permille` of `counts`.
///
/// `permille` is 500 for the median and 950 for p95. The answer is `None`
/// when no call was counted, or when `counts` holds more than [`BUCKETS`]
/// buckets: then the sum could overflow. A `permille` above 1000 counts
/// as 1000.
#[must_use]
#[expect(
    clippy::manual_div_ceil,
    reason = "Verus has no spec for u128::div_ceil, and the proof mirrors this body"
)]
pub const fn rank(counts: &[u64], permille: u64) -> Option<usize> {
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

/// Counts the calls of one kind in [`BUCKETS`] buckets.
#[derive(Debug)]
pub struct Histogram {
    counts: [AtomicU64; BUCKETS],
}

impl Default for Histogram {
    fn default() -> Self {
        Self {
            counts: std::array::from_fn(|_| AtomicU64::new(0)),
        }
    }
}

impl Histogram {
    /// Counts one call that took `took`.
    pub fn record(&self, took: Duration) {
        let micros = u64::try_from(took.as_micros()).unwrap_or(u64::MAX);
        self.counts[bucket(micros)].fetch_add(1, Ordering::Relaxed);
    }

    /// The counts now, one per bucket.
    #[must_use]
    pub fn counts(&self) -> [u64; BUCKETS] {
        std::array::from_fn(|i| self.counts[i].load(Ordering::Relaxed))
    }
}

/// The calls of one kind, as the health page shows them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Summary {
    /// The calls counted.
    pub calls: u64,
    /// The bound of the median, in microseconds.
    pub p50_micros: u64,
    /// The bound of the 95th percentile, in microseconds.
    pub p95_micros: u64,
    /// The bound of the 99th percentile, in microseconds.
    pub p99_micros: u64,
    /// The bound of the slowest call, in microseconds.
    pub max_micros: u64,
}

/// The summary of `counts`.
#[must_use]
pub fn summary(counts: &[u64]) -> Summary {
    let calls = counts
        .iter()
        .fold(0_u64, |sum, count| sum.saturating_add(*count));
    let at = |permille| rank(counts, permille).map_or(0, upper_micros);
    let max = counts
        .iter()
        .rposition(|count| *count > 0)
        .map_or(0, upper_micros);
    Summary {
        calls,
        p50_micros: at(500),
        p95_micros: at(950),
        p99_micros: at(990),
        max_micros: max,
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn each_bucket_holds_its_power_of_two() {
        assert_eq!(bucket(0), 0);
        assert_eq!(bucket(1), 1);
        assert_eq!(bucket(2), 2);
        assert_eq!(bucket(3), 2);
        assert_eq!(bucket(4), 3);
        assert_eq!(bucket(1_000), 10);
        assert_eq!(bucket(u64::MAX), BUCKETS - 1);
        assert_eq!(upper_micros(0), 0);
        assert_eq!(upper_micros(2), 3);
        assert_eq!(upper_micros(10), 1_023);
        assert_eq!(upper_micros(BUCKETS - 1), u64::MAX);
        assert_eq!(upper_micros(BUCKETS), u64::MAX);
        assert_eq!(upper_micros(usize::MAX), u64::MAX);
    }

    #[test]
    fn no_call_has_no_percentile() {
        assert_eq!(rank(&[0; BUCKETS], 500), None);
        assert_eq!(rank(&[], 990), None);
        assert_eq!(summary(&[0; 4]), Summary::default());
    }

    #[test]
    fn the_median_of_one_slow_call_in_ten_is_the_fast_bucket() {
        let mut counts = [0_u64; BUCKETS];
        counts[3] = 9;
        counts[12] = 1;
        assert_eq!(rank(&counts, 500), Some(3));
        assert_eq!(rank(&counts, 900), Some(3));
        // The 95th call of a hundred is the tenth of ten: the slow one.
        assert_eq!(rank(&counts, 950), Some(12));
        let summary = summary(&counts);
        assert_eq!(summary.calls, 10);
        assert_eq!(summary.p50_micros, 7);
        assert_eq!(summary.p99_micros, 4_095);
        assert_eq!(summary.max_micros, 4_095);
    }

    #[test]
    fn a_share_above_the_whole_counts_as_the_whole() {
        let counts = [1, 0, 1];
        assert_eq!(rank(&counts, 5_000), Some(2));
        assert_eq!(rank(&counts, 0), Some(0));
    }

    #[test]
    fn too_many_buckets_have_no_percentile() {
        assert_eq!(rank(&[1; BUCKETS + 1], 500), None);
    }

    #[test]
    fn huge_counts_do_not_overflow() {
        let counts = [u64::MAX; BUCKETS];
        assert_eq!(rank(&counts, 1_000), Some(BUCKETS - 1));
        assert_eq!(summary(&counts).calls, u64::MAX);
    }

    #[test]
    fn the_histogram_counts_each_call_in_its_bucket() {
        let histogram = Histogram::default();
        histogram.record(Duration::from_micros(5));
        histogram.record(Duration::from_millis(2));
        histogram.record(Duration::from_secs(u64::MAX));
        let counts = histogram.counts();
        assert_eq!(counts[3], 1);
        assert_eq!(counts[11], 1);
        assert_eq!(counts[BUCKETS - 1], 1);
    }

    /// The running count of `counts` up to and including `index`.
    fn running(counts: &[u64], index: usize) -> u128 {
        counts[..=index].iter().map(|c| u128::from(*c)).sum()
    }

    proptest! {
        #[test]
        fn the_rank_is_the_first_bucket_that_reaches_the_share(
            counts in proptest::collection::vec(0_u64..50, 1..BUCKETS),
            permille in 0_u64..=1_000,
        ) {
            let total: u128 = counts.iter().map(|c| u128::from(*c)).sum();
            match rank(&counts, permille) {
                None => prop_assert_eq!(total, 0),
                Some(index) => {
                    prop_assert!(index < counts.len());
                    let need = (total * u128::from(permille)).div_ceil(1000).max(1);
                    prop_assert!(running(&counts, index) >= need);
                    if index > 0 {
                        prop_assert!(running(&counts, index - 1) < need);
                    }
                }
            }
        }

        #[test]
        fn a_bucket_bound_covers_each_call_in_it(micros in any::<u64>()) {
            prop_assert!(micros <= upper_micros(bucket(micros)));
            let index = bucket(micros);
            if index > 0 && index + 1 < BUCKETS {
                prop_assert!(micros > upper_micros(index - 1));
            }
        }
    }
}
