//! The build sweep kernel: which Rust build folders a sweep removes.
//!
//! Each function mirrors `littleguy-core/src/build_sweep.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::arithmetic::div_mod::{lemma_fundamental_div_mod, lemma_mod_pos_bound};
use vstd::arithmetic::mul::{
    lemma_mul_by_zero_is_zero, lemma_mul_inequality, lemma_mul_is_commutative,
};
use vstd::prelude::*;

verus! {

/// What a sweep does with one folder.
pub enum Pick {
    Keep,
    Stale,
    Short,
    Asked,
}

/// `percent` of a disk of `total` bytes.
pub open spec fn share_spec(total: u64, percent: u64) -> int {
    if percent >= 100 {
        total as int
    } else {
        (total as int / 100) * percent as int
    }
}

/// A share never passes the disk.
proof fn lemma_share_fits(total: u64, percent: u64)
    ensures
        0 <= share_spec(total, percent) <= total,
        percent == 0 ==> share_spec(total, percent) == 0,
{
    lemma_mul_by_zero_is_zero(total as int / 100);
    lemma_fundamental_div_mod(total as int, 100);
    lemma_mod_pos_bound(total as int, 100);
    if percent < 100 {
        lemma_mul_inequality(percent as int, 100, total as int / 100);
        lemma_mul_inequality(0, percent as int, total as int / 100);
        lemma_mul_is_commutative(percent as int, total as int / 100);
        lemma_mul_is_commutative(100, total as int / 100);
    }
}

/// A larger percent is a larger share.
proof fn lemma_share_grows(total: u64, low: u64, goal: u64)
    requires
        low <= goal,
    ensures
        share_spec(total, low) <= share_spec(total, goal),
{
    lemma_share_fits(total, low);
    if goal < 100 {
        lemma_mul_inequality(low as int, goal as int, total as int / 100);
        lemma_mul_is_commutative(low as int, total as int / 100);
        lemma_mul_is_commutative(goal as int, total as int / 100);
    }
}

// mirror: crates/littleguy-core/src/build_sweep.rs share
pub fn share(total: u64, percent: u64) -> (r: u64)
    ensures
        r as int == share_spec(total, percent),
        // A share never passes the disk.
        r <= total,
        // No percent is no share.
        percent == 0 ==> r == 0,
{
    proof {
        lemma_share_fits(total, percent);
    }
    // mirror-begin share
    if percent >= 100 {
        total
    } else {
        total / 100 * percent
    }
    // mirror-end share
}

// mirror: crates/littleguy-core/src/build_sweep.rs short_of
pub fn short_of(total: u64, free: u64, low: u64, goal: u64) -> (r: u64)
    ensures
        // A disk at or above its floor lacks nothing.
        (free as int) >= share_spec(total, low) ==> r == 0,
        // What a disk lacks brings it exactly to its goal.
        r > 0 ==> free as int + r as int == share_spec(total, goal),
        // A disk below its floor, with a goal at or above the floor,
        // always lacks some bytes.
        (free as int) < share_spec(total, low) && low <= goal ==> r > 0,
{
    proof {
        if low <= goal {
            lemma_share_grows(total, low, goal);
        }
    }
    // mirror-begin short_of
    let floor = share(total, low);
    let target = share(total, goal);
    if free >= floor {
        0
    } else if target > free {
        target - free
    } else {
        0
    }
    // mirror-end short_of
}

// mirror: crates/littleguy-core/src/build_sweep.rs pick
pub fn pick(busy: bool, idle_ms: u64, stale_ms: u64, short: u64, asked: bool) -> (r: Pick)
    ensures
        // A sweep never removes a folder that a build holds.
        busy ==> r is Keep,
        // A folder that nobody used for the stale time always goes.
        !busy && idle_ms >= stale_ms ==> r is Stale,
        // A fresh folder goes only when the disk is short or the owner asked.
        !(r is Keep) && idle_ms < stale_ms ==> short > 0 || asked,
        // A fresh folder on a disk with room stays, unless the owner asked.
        idle_ms < stale_ms && short == 0 && !asked ==> r is Keep,
        // The reason names the rule that removes the folder.
        r is Short ==> short > 0 && idle_ms < stale_ms,
        r is Asked ==> asked && short == 0 && idle_ms < stale_ms,
{
    // mirror-begin pick
    if busy {
        Pick::Keep
    } else if idle_ms >= stale_ms {
        Pick::Stale
    } else if short > 0 {
        Pick::Short
    } else if asked {
        Pick::Asked
    } else {
        Pick::Keep
    }
    // mirror-end pick
}

} // verus!
