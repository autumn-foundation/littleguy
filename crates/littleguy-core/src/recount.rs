//! The recount kernel (issue #228, ADR `the-memory-recounts-after-a-replay`):
//! whether the version counters of the memory store agree, and what the
//! open does next.
//!
//! AletheiaDB 0.4.0 keeps a count of anchors and of deltas next to its map
//! of versions. A full replay of the WAL sometimes counts one version two
//! times. Then `stats()` panics in a debug build, and gives an incorrect
//! count in a release build. A restore from the persisted indexes counts
//! each version one time. So the open persists the indexes and opens
//! again, one time.
//!
//! `formal/verus/src/recount.rs` proves that the counters agree exactly
//! when anchors and deltas add up to the versions. It also proves that an
//! open that recounted never recounts again.

/// What the open does after it reads the counters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// The counters agree: keep the store.
    Keep,
    /// The counters disagree: persist the indexes and open again.
    Recount,
    /// The counters disagree after a recount: log a warning and keep the
    /// store.
    Warn,
}

/// True when `anchors` and `deltas` add up to `total`, with no overflow.
#[must_use]
pub const fn counts_agree(anchors: u64, deltas: u64, total: u64) -> bool {
    // mirror-begin counts_agree
    deltas <= total && anchors == total - deltas
    // mirror-end counts_agree
}

/// The next step of the open. `recounted` is true after one recount.
#[must_use]
pub const fn after_open(agree: bool, recounted: bool) -> Step {
    // mirror-begin after_open
    if agree {
        Step::Keep
    } else if recounted {
        Step::Warn
    } else {
        Step::Recount
    }
    // mirror-end after_open
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn counters_that_add_up_agree() {
        assert!(counts_agree(15, 8, 23));
        assert!(counts_agree(0, 0, 0));
    }

    #[test]
    fn a_version_counted_two_times_disagrees() {
        // The counts of issue #228: 15 + 8 = 23, but the map holds 22.
        assert!(!counts_agree(15, 8, 22));
    }

    #[test]
    fn counters_at_the_top_of_a_u64_do_not_overflow() {
        assert!(!counts_agree(u64::MAX, 1, 0));
        assert!(counts_agree(u64::MAX, 0, u64::MAX));
        assert!(!counts_agree(u64::MAX, u64::MAX, u64::MAX));
    }

    #[test]
    fn the_open_recounts_one_time_then_warns() {
        assert_eq!(after_open(true, false), Step::Keep);
        assert_eq!(after_open(false, false), Step::Recount);
        assert_eq!(after_open(false, true), Step::Warn);
        assert_eq!(after_open(true, true), Step::Keep);
    }

    proptest! {
        #[test]
        fn agree_is_the_exact_sum(anchors in any::<u64>(), deltas in any::<u64>(), total in any::<u64>()) {
            let exact = u128::from(anchors) + u128::from(deltas) == u128::from(total);
            prop_assert_eq!(counts_agree(anchors, deltas, total), exact);
        }

        #[test]
        fn a_sum_that_fits_agrees(anchors in any::<u32>(), deltas in any::<u32>()) {
            let (anchors, deltas) = (u64::from(anchors), u64::from(deltas));
            prop_assert!(counts_agree(anchors, deltas, anchors + deltas));
            prop_assert!(!counts_agree(anchors, deltas, anchors + deltas + 1));
        }

        #[test]
        fn the_open_never_recounts_two_times(agree in any::<bool>()) {
            prop_assert_ne!(after_open(agree, true), Step::Recount);
        }
    }
}
