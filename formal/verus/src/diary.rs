//! The diary kernel (ADR `the-owner-reads-the-diary`): what each day of
//! the owner cost, beside what the assistant did on its own that day.
//!
//! Each function mirrors `littleguy-core/src/diary.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

// mirror: crates/littleguy-core/src/diary.rs in_day
pub fn in_day(at_ms: i64, start_ms: i64, end_ms: i64) -> (r: bool)
    ensures
        r <==> (start_ms <= at_ms && at_ms < end_ms),
        // A day that ends where it starts holds no moment.
        end_ms <= start_ms ==> !r,
{
    // mirror-begin in_day
    start_ms <= at_ms && at_ms < end_ms
    // mirror-end in_day
}

/// Two days that meet hold no moment in common: a slot or a tick counts
/// on one day at most.
pub proof fn days_that_meet_share_no_moment(at_ms: i64, a: i64, b: i64, c: i64)
    requires
        a <= b,
        b <= c,
    ensures
        !((a <= at_ms && at_ms < b) && (b <= at_ms && at_ms < c)),
{
}

// mirror: crates/littleguy-core/src/diary.rs add
pub fn add(total: u64, more: u64) -> (r: u64)
    ensures
        // The sum never goes down and never loses a call below the top.
        r >= total,
        r >= more,
        total as int + more as int <= u64::MAX ==> r as int == total as int + more as int,
        total as int + more as int > u64::MAX ==> r == u64::MAX,
{
    // mirror-begin add
    if more <= u64::MAX - total {
        total + more
    } else {
        u64::MAX
    }
    // mirror-end add
}

/// The share of a day below the busiest one is between 1 and 100.
pub proof fn share_bounds(part: u64, whole: u64)
    requires
        0 < part,
        part < whole,
    ensures
        1 <= (part as int * 100 + whole as int - 1) / (whole as int),
        (part as int * 100 + whole as int - 1) / (whole as int) <= 100,
{
    let n = part as int * 100 + whole as int - 1;
    let w = whole as int;
    vstd::arithmetic::div_mod::lemma_fundamental_div_mod(n, w);
    vstd::arithmetic::div_mod::lemma_mod_pos_bound(n, w);
    let q = n / w;
    let r = n % w;
    assert(1 <= q && q <= 100) by (nonlinear_arith)
        requires
            n == w * q + r,
            0 <= r < w,
            n >= w,
            n < 101 * w,
            w > 0,
    {
    }
}

// mirror: crates/littleguy-core/src/diary.rs share
pub fn share(part: u64, whole: u64) -> (r: u64)
    ensures
        r <= 100,
        // Nothing spent, or nothing to measure against, shows no bar.
        whole == 0 || part == 0 ==> r == 0,
        // A day that spent anything shows.
        whole > 0 && part > 0 ==> r >= 1,
        // The busiest day fills the bar.
        whole > 0 && part >= whole ==> r == 100,
{
    if 0 < part && part < whole {
        proof {
            share_bounds(part, whole);
        }
    }
    // mirror-begin share
    if whole == 0 || part == 0 {
        0
    } else if part >= whole {
        100
    } else {
        ((part as u128 * 100 + whole as u128 - 1) / whole as u128) as u64
    }
    // mirror-end share
}

} // verus!
