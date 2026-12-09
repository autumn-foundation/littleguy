//! The look-back kernel (ADR `the-owner-looks-back`): what the assistant
//! did on its own lately, from the tick log.
//!
//! Each function mirrors `littleguy-core/src/lately.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

/// The whole minutes of a gap of `gap` milliseconds, rounded down.
pub open spec fn floor_minutes(gap: int) -> int {
    if gap <= 0 {
        0
    } else {
        gap / 60_000
    }
}

// mirror: crates/littleguy-core/src/lately.rs minutes_after
pub fn minutes_after(due_ms: i64, seen_ms: i64) -> (r: u64)
    ensures
        r as int == floor_minutes(seen_ms as int - due_ms as int),
        // A tick that ended by its due time took no minute.
        seen_ms <= due_ms ==> r == 0,
        // The minutes never pass the gap, and miss less than one minute.
        seen_ms > due_ms ==> r as int * 60_000 <= seen_ms as int - due_ms as int,
        seen_ms > due_ms ==> (seen_ms as int - due_ms as int) < (r as int + 1) * 60_000,
{
    // mirror-begin minutes_after
    let gap = seen_ms as i128 - due_ms as i128;
    if gap <= 0 {
        0
    } else {
        (gap / 60_000) as u64
    }
    // mirror-end minutes_after
}

// mirror: crates/littleguy-core/src/lately.rs in_window
pub fn in_window(seen_ms: i64, now_ms: i64, horizon_ms: i64) -> (r: bool)
    ensures
        r <==> (horizon_ms >= 0 && seen_ms as int + horizon_ms as int >= now_ms as int),
        // A tick that ended now or later is in each window that is not
        // negative.
        horizon_ms >= 0 && seen_ms >= now_ms ==> r,
{
    // mirror-begin in_window
    horizon_ms >= 0 && seen_ms as i128 + horizon_ms as i128 >= now_ms as i128
    // mirror-end in_window
}

// mirror: crates/littleguy-core/src/lately.rs count
pub fn count(ran: u64, quiet: u64, skipped: bool) -> (r: (u64, u64))
    requires
        quiet <= ran,
    ensures
        // A tally never holds more quiet ticks than ticks.
        r.1 <= r.0,
        // The counts never go down.
        r.0 >= ran && r.1 >= quiet,
        // Below the cap, each tick counts once, and a skipped tick once
        // more as quiet.
        ran < u64::MAX ==> r.0 == ran + 1,
        ran < u64::MAX ==> r.1 == quiet + if skipped { 1int } else { 0int },
{
    // mirror-begin count
    let ran = if ran < u64::MAX { ran + 1 } else { ran };
    let quiet = if skipped && quiet < ran { quiet + 1 } else { quiet };
    (ran, quiet)
    // mirror-end count
}

} // verus!
