//! The goal check kernel (ADR 0020, issue #140): when the next check of a
//! goal is due.
//!
//! Each function mirrors `littleguy-stores/src/plans.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

/// The longest time between two checks of a goal, in seconds: one year.
pub const MAX_CHECK_EVERY_SECS: i64 = 365 * 24 * 60 * 60;

/// The value `x`, held between the bounds of an `i64`.
pub open spec fn held(x: int) -> int {
    if x > i64::MAX as int {
        i64::MAX as int
    } else if x < i64::MIN as int {
        i64::MIN as int
    } else {
        x
    }
}

// mirror: crates/littleguy-stores/src/plans.rs next_check_ms
pub fn next_check_ms(now_ms: i64, every_secs: i64) -> (r: i64)
    ensures
        // The result is the exact sum, held in the bounds of an `i64`. So
        // the sum never overflows, and the store never holds a REAL.
        r as int == held(now_ms as int + every_secs as int * 1000),
        // A check is never due before now.
        every_secs >= 0 ==> r >= now_ms,
        // An interval in bounds from a time in bounds is exact.
        0 <= every_secs <= MAX_CHECK_EVERY_SECS && now_ms <= i64::MAX - MAX_CHECK_EVERY_SECS * 1000
            ==> r as int == now_ms as int + every_secs as int * 1000,
{
    // mirror-begin next_check_ms
    let due = now_ms as i128 + every_secs as i128 * 1_000;
    if due > i64::MAX as i128 {
        i64::MAX
    } else if due < i64::MIN as i128 {
        i64::MIN
    } else {
        due as i64
    }
    // mirror-end next_check_ms
}

} // verus!
