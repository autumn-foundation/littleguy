//! The look-ahead kernel (ADR `the-owner-looks-ahead`): what wakes the
//! assistant next, and whether a heartbeat will spend a model call.
//!
//! Each function mirrors `littleguy-core/src/ahead.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

/// The whole minutes of a gap of `gap` milliseconds, rounded up.
pub open spec fn ceil_minutes(gap: int) -> int {
    if gap <= 0 {
        0
    } else {
        (gap + 59_999) / 60_000
    }
}

// mirror: crates/littleguy-core/src/ahead.rs minutes_until
pub fn minutes_until(at_ms: i64, now_ms: i64) -> (r: u64)
    ensures
        r as int == ceil_minutes(at_ms as int - now_ms as int),
        // A time that has come is 0.
        at_ms <= now_ms ==> r == 0,
        // A time to come is at least one minute away, and the minutes
        // cover the whole gap.
        at_ms > now_ms ==> r >= 1 && r as int * 60_000 >= at_ms as int - now_ms as int,
        // The rounding adds less than one minute.
        at_ms > now_ms ==> (r as int - 1) * 60_000 < at_ms as int - now_ms as int,
{
    // mirror-begin minutes_until
    let gap = at_ms as i128 - now_ms as i128;
    if gap <= 0 {
        0
    } else {
        ((gap + 59_999) / 60_000) as u64
    }
    // mirror-end minutes_until
}

// mirror: crates/littleguy-core/src/ahead.rs in_window
pub fn in_window(at_ms: i64, now_ms: i64, horizon_ms: i64) -> (r: bool)
    ensures
        r <==> (horizon_ms >= 0 && at_ms as int <= now_ms as int + horizon_ms as int),
        // A time that has come is in each window that is not negative.
        horizon_ms >= 0 && at_ms <= now_ms ==> r,
{
    // mirror-begin in_window
    horizon_ms >= 0 && (at_ms as i128) <= now_ms as i128 + horizon_ms as i128
    // mirror-end in_window
}

/// The precheck of the heartbeat runs the tick when a goal check is due
/// or, with research on, when an idea waits.
pub open spec fn worth_it(beat: int, first_check: Option<i64>, ideas: bool, research: bool) -> bool {
    (first_check is Some && first_check->0 as int <= beat) || (research && ideas)
}

// mirror: crates/littleguy-core/src/ahead.rs beat_spends
pub fn beat_spends(beat_ms: i64, first_check_ms: Option<i64>, ideas: bool, research: bool) -> (r:
    bool)
    ensures
        r <==> worth_it(beat_ms as int, first_check_ms, ideas, research),
        // With no goal and no research, a heartbeat never spends a call.
        first_check_ms is None && !research ==> !r,
{
    // mirror-begin beat_spends
    let due = match first_check_ms {
        Some(check) => check <= beat_ms,
        None => false,
    };
    due || (research && ideas)
    // mirror-end beat_spends
}

} // verus!
