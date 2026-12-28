//! The awake-limit kernel (ADR `a-pause-is-not-a-slow-call`): how much of
//! the limit of a call is left after a stretch of waiting.
//!
//! A Sprite pauses when nothing calls it, and its clock runs on. A call
//! that a pause freezes then looks minutes old at the wake, though it ran
//! for milliseconds. A plain timeout fails it. So the caller waits in
//! slices of [`SLICE_MS`], and charges each slice for what the clock says,
//! up to [`MOST_MS`]. A pause falls into one slice, so it costs at most
//! [`MOST_MS`].
//!
//! `formal/verus/src/awake_limit.rs` proves these bounds. The bodies
//! between the mirror markers match the proof. `cargo xtask mirror` fails
//! when they drift.

/// How long the caller waits before it charges the limit, in milliseconds.
pub const SLICE_MS: u64 = 1_000;

/// The most that one slice takes off the limit, in milliseconds. It is over
/// [`SLICE_MS`], so a busy machine that wakes late still pays its time.
pub const MOST_MS: u64 = 2_000;

/// The next wait of a call with `left_ms` of its limit left.
#[must_use]
pub const fn slice(left_ms: u64) -> u64 {
    // mirror-begin slice
    if left_ms < SLICE_MS {
        left_ms
    } else {
        SLICE_MS
    }
    // mirror-end slice
}

/// What is left of `left_ms` after a slice in which the clock moved by
/// `gap_ms`: see the module comment.
#[must_use]
pub const fn awake_left(left_ms: u64, gap_ms: u64) -> u64 {
    // mirror-begin awake_left
    let cost = if gap_ms < MOST_MS { gap_ms } else { MOST_MS };
    left_ms.saturating_sub(cost)
    // mirror-end awake_left
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn a_pause_costs_at_most_one_slice() {
        assert_eq!(awake_left(120_000, 600_000), 118_000);
        assert_eq!(awake_left(120_000, u64::MAX), 118_000);
    }

    #[test]
    fn an_awake_slice_costs_its_time() {
        assert_eq!(awake_left(120_000, 1_003), 118_997);
        assert_eq!(awake_left(500, 501), 0);
    }

    #[test]
    fn the_last_slice_is_what_is_left() {
        assert_eq!(slice(120_000), SLICE_MS);
        assert_eq!(slice(400), 400);
        assert_eq!(slice(0), 0);
    }

    proptest! {
        #[test]
        fn an_awake_call_ends_at_its_limit(limit in 0_u64..600_000) {
            let (mut left, mut waited) = (limit, 0);
            while left > 0 {
                let wait = slice(left);
                waited += wait;
                left = awake_left(left, wait);
            }
            prop_assert_eq!(waited, limit);
        }

        #[test]
        fn a_slice_never_takes_more_than_the_most(left in any::<u64>(), gap in any::<u64>()) {
            let after = awake_left(left, gap);
            prop_assert!(after <= left);
            prop_assert!(left - after <= MOST_MS);
        }
    }
}
