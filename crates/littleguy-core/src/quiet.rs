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
//! `formal/verus/src/quiet.rs` proves that a commit, a due wake, another run
//! or an outcome that is not a wait always leads to a drive. It also proves
//! that the tick keeps no outcome of a drive that saw a commit. Each body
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

    proptest! {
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
