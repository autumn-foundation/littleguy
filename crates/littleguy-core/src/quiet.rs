//! The quiet tick kernel (ADR `a-quiet-tick-replays-nothing`): whether an
//! idle tick may answer with the outcome of its last drive.
//!
//! An idle tick drives the assistant until it blocks. A drive replays the
//! whole history of the run, and a blocked run that nothing changed blocks
//! again in the same place. The outcome of a drive follows from the
//! database, the clock and the code that the runtime registered. So the
//! tick keeps the outcome of a drive with the commit count of the database
//! as it stood. The next idle tick reuses that outcome only when the run is
//! the same, the outcome was a wait, no wake fell due since that drive,
//! and no connection committed since.
//!
//! The commit count is the `data_version` of SQLite, read over a connection
//! of its own. A commit of any other connection changes it.
//!
//! The idle check lists the running runs. Only a commit starts or ends a
//! run, so the check keeps its list with the commit count that it read
//! before the list. The next check lists again unless the count is known
//! and has not moved.
//!
//! The wake read of the runtime gives the earliest time at which a drive
//! has due work. The tick reads it to learn whether a wake fell due, and
//! the view of the loop shows it. With no commit, the database is the same,
//! and a later read only drops a backoff that ended. So a wake that has not
//! fallen due stays the wake until a commit. The tick keeps each wake read
//! with the commit count before it and the time after it, and reads again
//! only after a commit, at or past the kept wake, or when the clock went
//! back (ADR `a-quiet-tick-reads-its-wake-once`).
//!
//! `formal/verus/src/quiet.rs` proves that a commit, a due wake, another run
//! or an outcome that is not a wait always leads to a drive. It also proves
//! that the tick keeps no outcome of a drive that saw a commit, and that a
//! kept wake answers only before it falls due and with no commit. Each body
//! between the mirror markers matches the proof. `verus_mirror` fails when
//! they drift.

/// Whether the tick keeps the outcome of a drive for the next tick.
///
/// - `waiting`: the drive ended in a wait on a signal or a timer.
/// - `before`: the commit count before the drive.
/// - `after`: the commit count after the drive.
///
/// A drive that committed, or that ran beside a commit, has a count that
/// moved. The tick keeps no such outcome, so the next tick drives again.
#[must_use]
pub const fn keeps(waiting: bool, before: i64, after: i64) -> bool {
    // mirror-begin keeps
    waiting && before == after
    // mirror-end keeps
}

/// Whether an idle tick may reuse the outcome that it kept.
///
/// - `same_run`: the run to drive is the run of the kept outcome.
/// - `kept`: the commit count that the tick kept with the outcome.
/// - `now`: the commit count now.
/// - `wake_due`: a wake fell due since the kept drive started.
#[must_use]
pub const fn reuses(same_run: bool, kept: i64, now: i64, wake_due: bool) -> bool {
    // mirror-begin reuses
    same_run && !wake_due && kept == now
    // mirror-end reuses
}

/// Whether the idle check lists the runs again.
///
/// - `kept`: the commit count read before the kept list, if the check
///   kept one and the count was known.
/// - `now`: the commit count now, if the read worked.
///
/// A commit since the kept list, a count that failed or no kept list
/// always leads to a new list.
#[must_use]
pub const fn relists(kept: Option<i64>, now: Option<i64>) -> bool {
    // mirror-begin relists
    match kept {
        Some(kept) => match now {
            Some(now) => kept != now,
            None => true,
        },
        None => true,
    }
    // mirror-end relists
}

/// Whether the tick reads the wake again, or answers with the kept one.
///
/// - `kept`: the commit count read before the kept wake read, if the tick
///   kept one and the count was known.
/// - `now`: the commit count now, if the read worked.
/// - `read`: the time after the kept read, in epoch milliseconds.
/// - `wake`: the kept wake, in epoch milliseconds, or `None` for no wake.
/// - `at`: the time now, in epoch milliseconds.
///
/// A commit since the kept read, a count that failed, no kept read, a
/// kept wake at or before `at`, or a clock before `read` always leads to a
/// new read. A kept answer is never a due wake.
#[must_use]
pub const fn rereads(
    kept: Option<i64>,
    now: Option<i64>,
    read: i64,
    wake: Option<i64>,
    at: i64,
) -> bool {
    // mirror-begin rereads
    match kept {
        Some(kept) => match now {
            Some(now) => {
                kept != now
                    || at < read
                    || match wake {
                        Some(wake) => wake <= at,
                        None => false,
                    }
            }
            None => true,
        },
        None => true,
    }
    // mirror-end rereads
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn a_quiet_wait_is_kept_and_reused() {
        assert!(keeps(true, 7, 7));
        assert!(reuses(true, 7, 7, false));
    }

    #[test]
    fn a_drive_that_committed_is_not_kept() {
        assert!(!keeps(true, 7, 8));
    }

    #[test]
    fn an_outcome_that_is_not_a_wait_is_not_kept() {
        assert!(!keeps(false, 7, 7));
    }

    #[test]
    fn a_commit_a_due_wake_or_another_run_drives() {
        assert!(!reuses(true, 7, 8, false));
        assert!(!reuses(true, 7, 7, true));
        assert!(!reuses(false, 7, 7, false));
    }

    #[test]
    fn a_quiet_check_keeps_its_list() {
        assert!(!relists(Some(7), Some(7)));
    }

    #[test]
    fn a_commit_or_an_unknown_count_lists_again() {
        assert!(relists(Some(7), Some(8)));
        assert!(relists(None, Some(7)));
        assert!(relists(Some(7), None));
        assert!(relists(None, None));
    }

    #[test]
    fn a_quiet_wake_that_is_not_due_is_kept() {
        assert!(!rereads(Some(7), Some(7), 1_000, Some(5_000), 1_000));
        assert!(!rereads(Some(7), Some(7), 1_000, Some(5_000), 4_999));
        assert!(!rereads(Some(7), Some(7), 1_000, None, 9_000));
    }

    #[test]
    fn a_due_wake_a_commit_or_a_clock_that_went_back_reads_again() {
        assert!(rereads(Some(7), Some(7), 1_000, Some(5_000), 5_000));
        assert!(rereads(Some(7), Some(8), 1_000, Some(5_000), 2_000));
        assert!(rereads(Some(7), Some(7), 1_000, Some(5_000), 999));
        assert!(rereads(None, Some(7), 1_000, None, 2_000));
        assert!(rereads(Some(7), None, 1_000, None, 2_000));
    }

    proptest! {
        #[test]
        fn a_kept_wake_is_never_due(
            kept in any::<Option<i64>>(),
            now in any::<Option<i64>>(),
            read in any::<i64>(),
            wake in any::<Option<i64>>(),
            at in any::<i64>(),
        ) {
            if !rereads(kept, now, read, wake, at) {
                prop_assert!(kept.is_some() && kept == now);
                prop_assert!(read <= at);
                prop_assert!(wake.is_none_or(|wake| at < wake));
            }
        }

        #[test]
        fn any_commit_reads_the_wake_again(
            kept in any::<i64>(),
            now in any::<i64>(),
            read in any::<i64>(),
            wake in any::<Option<i64>>(),
            at in any::<i64>(),
        ) {
            prop_assume!(kept != now);
            prop_assert!(rereads(Some(kept), Some(now), read, wake, at));
        }

        #[test]
        fn any_commit_lists_again(kept in any::<i64>(), now in any::<i64>()) {
            prop_assume!(kept != now);
            prop_assert!(relists(Some(kept), Some(now)));
        }

        #[test]
        fn any_commit_drives(kept in any::<i64>(), now in any::<i64>(), same in any::<bool>(), due in any::<bool>()) {
            prop_assume!(kept != now);
            prop_assert!(!reuses(same, kept, now, due));
        }

        #[test]
        fn a_kept_count_is_the_count_on_both_sides(before in any::<i64>(), after in any::<i64>()) {
            if keeps(true, before, after) {
                prop_assert_eq!(before, after);
            }
        }
    }
}
