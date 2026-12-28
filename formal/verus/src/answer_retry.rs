//! The retry kernel of a kept answer: when the next send of a lost answer
//! goes.
//!
//! Each function mirrors `littleguy-core/src/answer_retry.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

/// The sends after which the tries stop.
pub const MAX_FAILED: u32 = 16;

/// The wait of `wait_ms`, as a spec function.
pub open spec fn spec_wait(failed: u32) -> int {
    if failed <= 1 {
        5_000
    } else if failed == 2 {
        10_000
    } else if failed == 3 {
        20_000
    } else if failed == 4 {
        40_000
    } else if failed == 5 {
        80_000
    } else if failed == 6 {
        160_000
    } else if failed == 7 {
        320_000
    } else {
        600_000
    }
}

// mirror: crates/littleguy-core/src/answer_retry.rs wait_ms
pub fn wait_ms(failed: u32) -> (r: i64)
    ensures
        r == spec_wait(failed),
        // A wait is 5 seconds to 10 minutes.
        5_000 <= r <= 600_000,
        // The first wait is 5 seconds.
        failed <= 1 ==> r == 5_000,
        // From the eighth failed send, each wait is the maximum.
        failed >= 8 ==> r == 600_000,
{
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

/// A wait never gets shorter after one more failed send.
proof fn lemma_a_wait_never_gets_shorter(failed: u32)
    requires
        failed < u32::MAX,
    ensures
        spec_wait(failed) <= spec_wait((failed + 1) as u32),
{
}

// mirror: crates/littleguy-core/src/answer_retry.rs next_try_ms
pub fn next_try_ms(now_ms: i64, failed: u32) -> (r: Option<i64>)
    ensures
        // The tries stop exactly at the last send.
        r.is_none() <==> failed >= MAX_FAILED,
        // A try is never before now, and never more than 10 minutes after.
        r.is_some() ==> now_ms <= r.unwrap() && r.unwrap() as int <= now_ms as int + 600_000,
        // A try is at least 5 seconds after now, unless the clock ends.
        r.is_some() && r.unwrap() < i64::MAX ==> r.unwrap() as int >= now_ms as int + 5_000,
{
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

// mirror: crates/littleguy-core/src/answer_retry.rs failed_after
pub fn failed_after(failed: u32, due_ms: Option<i64>, now_ms: i64) -> (r: u32)
    ensures
        // The count never goes down, and one failure adds one at most.
        failed <= r <= failed + 1,
        // A failure before the next try is due does not count.
        due_ms.is_some() && now_ms < due_ms.unwrap() ==> r == failed,
        // Each other failure counts, until the tries stop.
        (due_ms.is_none() || now_ms >= due_ms.unwrap()) && failed < MAX_FAILED ==> r == failed + 1,
        // The count never passes the last send.
        failed <= MAX_FAILED ==> r <= MAX_FAILED,
{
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

} // verus!
