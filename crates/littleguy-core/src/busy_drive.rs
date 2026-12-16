//! The busy-drive kernel (ADR `a-busy-runtime-drives-again`): whether a
//! drive of the engine that met a busy runtime file runs again, and after
//! what pause.
//!
//! The engine waits 5 s for the write lock of its file, then fails with
//! `SQLITE_BUSY`. On a Sprite the replicator can hold that lock longer: its
//! checkpoint copies the WAL into the main file and syncs it, and one sync
//! there has taken 1.5 s. A drive that fails loses the answer of the op,
//! though the op itself is safe. The engine rolls the failed write back,
//! and a new drive replays the run from its last commit. So lg drives
//! again after a short pause.
//!
//! - `busy`: the drive failed because the file was busy.
//! - `drives`: the drives so far, the failed one included.
//!
//! A drive runs [`MAX_DRIVES`] times at most. The pauses between them grow
//! from 0.5 s to 2 s, and add up to 3.5 s at most.
//!
//! `formal/verus/src/busy_drive.rs` proves these bounds. The bodies between
//! the mirror markers match the proof. `cargo xtask mirror` fails when they
//! drift.

/// The most drives of one call, the first one included.
pub const MAX_DRIVES: u32 = 4;

/// Whether the drive runs again: see the module comment.
#[must_use]
pub const fn drive_again(busy: bool, drives: u32) -> bool {
    // mirror-begin drive_again
    busy && drives >= 1 && drives < MAX_DRIVES
    // mirror-end drive_again
}

/// The pause in milliseconds before the drive after drive `drives`.
#[must_use]
pub const fn busy_pause_ms(drives: u32) -> u64 {
    // mirror-begin busy_pause_ms
    if drives <= 1 {
        500
    } else if drives == 2 {
        1_000
    } else {
        2_000
    }
    // mirror-end busy_pause_ms
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn a_busy_first_drive_runs_again_after_half_a_second() {
        assert!(drive_again(true, 1));
        assert_eq!(busy_pause_ms(1), 500);
    }

    #[test]
    fn a_drive_that_failed_for_another_reason_ends() {
        assert!(!drive_again(false, 1));
    }

    #[test]
    fn the_last_drive_ends_even_when_busy() {
        assert!(drive_again(true, MAX_DRIVES - 1));
        assert!(!drive_again(true, MAX_DRIVES));
        assert!(!drive_again(true, u32::MAX));
    }

    #[test]
    fn no_drive_yet_is_no_retry() {
        assert!(!drive_again(true, 0));
    }

    #[test]
    fn the_pauses_add_up_to_three_and_a_half_seconds() {
        let total: u64 = (1..MAX_DRIVES).map(busy_pause_ms).sum();
        assert_eq!(total, 3_500);
    }

    proptest! {
        #[test]
        fn a_retry_comes_only_from_a_busy_file_and_inside_the_cap(
            busy in any::<bool>(),
            drives in any::<u32>(),
        ) {
            if drive_again(busy, drives) {
                prop_assert!(busy);
                prop_assert!((1..MAX_DRIVES).contains(&drives));
            }
        }

        #[test]
        fn a_pause_never_shrinks_and_stays_in_its_bounds(a in any::<u32>(), b in any::<u32>()) {
            let (low, high) = if a <= b { (a, b) } else { (b, a) };
            prop_assert!(busy_pause_ms(low) <= busy_pause_ms(high));
            prop_assert!((500..=2_000).contains(&busy_pause_ms(a)));
        }
    }
}
