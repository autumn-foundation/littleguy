//! The quiet tick kernel (ADR `a-quiet-tick-replays-nothing`): whether an
//! idle tick may answer with the outcome of its last drive, and whether
//! its idle check may reuse the runs that it listed last.
//!
//! Each function mirrors `littleguy-core/src/quiet.rs`. The bodies between
//! the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

// mirror: crates/littleguy-core/src/quiet.rs keeps
pub fn keeps(waiting: bool, before: i64, after: i64) -> (r: bool)
    ensures
        // Only a wait is kept.
        r ==> waiting,
        // A kept outcome saw no commit: the count is the same on both
        // sides of its drive.
        r ==> before == after,
        // A quiet wait is kept.
        waiting && before == after ==> r,
{
    // mirror-begin keeps
    waiting && before == after
    // mirror-end keeps
}

// mirror: crates/littleguy-core/src/quiet.rs reuses
pub fn reuses(same_run: bool, kept: i64, now: i64, wake_due: bool) -> (r: bool)
    ensures
        // A commit since the kept drive always leads to a drive.
        kept != now ==> !r,
        // A due wake always leads to a drive.
        wake_due ==> !r,
        // Another run always leads to a drive.
        !same_run ==> !r,
        // Nothing else leads to a drive.
        same_run && !wake_due && kept == now ==> r,
{
    // mirror-begin reuses
    same_run && !wake_due && kept == now
    // mirror-end reuses
}

// mirror: crates/littleguy-core/src/quiet.rs relists
pub fn relists(kept: Option<i64>, now: Option<i64>) -> (r: bool)
    ensures
        // A commit since the kept list always leads to a new list.
        kept.is_some() && now.is_some() && kept.unwrap() != now.unwrap() ==> r,
        // With no kept list, the check lists.
        kept.is_none() ==> r,
        // A count that failed always leads to a new list.
        now.is_none() ==> r,
        // A kept list with the same count is reused.
        kept.is_some() && now.is_some() && kept.unwrap() == now.unwrap() ==> !r,
{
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

} // verus!
