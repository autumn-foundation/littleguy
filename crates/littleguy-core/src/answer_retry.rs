//! The retry kernel of a kept answer (issue #191, ADR
//! `a-lost-answer-goes-out-again`).
//!
//! The daemon keeps the answer of an approval until a send works. Before
//! each send, this kernel gives the time of the next try. The first wait is
//! [`FIRST_WAIT_MS`]. Each wait is two times the previous wait, but not more
//! than [`MAX_WAIT_MS`]. After [`MAX_FAILED`] sends, the tries stop.
//!
//! The notice of a side thread has the same waits (ADR
//! `a-side-thread-asks-in-the-chat`). One drive of a thread can send more
//! than once, so [`failed_after`] says which failures count.
//!
//! `formal/verus/src/answer_retry.rs` proves the bounds. The bodies between
//! the mirror markers match the proof.

/// The first wait, in milliseconds.
pub const FIRST_WAIT_MS: i64 = 5_000;

/// The longest wait, in milliseconds.
pub const MAX_WAIT_MS: i64 = 600_000;

/// The sends after which the tries stop.
pub const MAX_FAILED: u32 = 16;

/// The wait after `failed` sends that failed, in milliseconds.
#[must_use]
pub const fn wait_ms(failed: u32) -> i64 {
    // mirror-begin wait_ms
    match failed {
        0 | 1 => 5_000,
        2 => 10_000,
        3 => 20_000,
        4 => 40_000,
        5 => 80_000,
        6 => 160_000,
        7 => 320_000,
        _ => 600_000,
    }
    // mirror-end wait_ms
}

/// The time of the next try after `failed` sends that failed, at `now_ms`.
/// `None`: the tries stop.
#[must_use]
pub const fn next_try_ms(now_ms: i64, failed: u32) -> Option<i64> {
    // mirror-begin next_try_ms
    if failed >= MAX_FAILED {
        return None;
    }
    let wait = wait_ms(failed);
    if now_ms > i64::MAX - wait {
        Some(i64::MAX)
    } else {
        Some(now_ms + wait)
    }
    // mirror-end next_try_ms
}

/// The failed sends that count after one more failure at `now_ms`. The next
/// try was due at `due_ms`, or `None` before the first send. A failure
/// before that time does not count.
#[must_use]
pub const fn failed_after(failed: u32, due_ms: Option<i64>, now_ms: i64) -> u32 {
    // mirror-begin failed_after
    match due_ms {
        Some(due) if now_ms < due => failed,
        _ => {
            if failed >= MAX_FAILED {
                failed
            } else {
                failed + 1
            }
        }
    }
    // mirror-end failed_after
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn the_first_retry_waits_five_seconds() {
        assert_eq!(next_try_ms(1_000, 1), Some(6_000));
    }

    #[test]
    fn each_wait_doubles_to_the_maximum() {
        let waits: Vec<i64> = (1..=9).map(wait_ms).collect();
        assert_eq!(
            waits,
            [
                5_000, 10_000, 20_000, 40_000, 80_000, 160_000, 320_000, 600_000, 600_000
            ]
        );
    }

    #[test]
    fn the_retries_stop_after_the_last_failed_send() {
        assert!(next_try_ms(0, MAX_FAILED - 1).is_some());
        assert_eq!(next_try_ms(0, MAX_FAILED), None);
        assert_eq!(next_try_ms(0, u32::MAX), None);
    }

    #[test]
    fn a_time_at_the_end_of_the_clock_does_not_overflow() {
        assert_eq!(next_try_ms(i64::MAX - 1, 1), Some(i64::MAX));
    }

    #[test]
    fn the_retries_end_in_about_ninety_minutes() {
        let total: i64 = (1..MAX_FAILED).map(wait_ms).sum();
        assert_eq!(total, 5_435_000);
    }

    #[test]
    fn a_send_before_its_time_does_not_count() {
        assert_eq!(failed_after(0, None, 100), 1);
        assert_eq!(failed_after(1, Some(5_100), 101), 1);
        assert_eq!(failed_after(1, Some(5_100), 5_100), 2);
        assert_eq!(failed_after(MAX_FAILED, Some(0), 1), MAX_FAILED);
    }

    proptest! {
        #[test]
        fn a_wait_is_in_its_bounds_and_never_shorter(failed in 0..64_u32) {
            let wait = wait_ms(failed);
            prop_assert!((FIRST_WAIT_MS..=MAX_WAIT_MS).contains(&wait));
            prop_assert!(wait_ms(failed + 1) >= wait);
        }

        #[test]
        fn a_try_is_never_before_now(now in any::<i64>(), failed in any::<u32>()) {
            if let Some(next) = next_try_ms(now, failed) {
                prop_assert!(next >= now);
                prop_assert!(failed < MAX_FAILED);
            } else {
                prop_assert!(failed >= MAX_FAILED);
            }
        }
    }
}
