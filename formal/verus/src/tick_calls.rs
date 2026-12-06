//! The tick call kernel (ADR `a-tick-calls-named-tools`): whether a tick
//! may make one call.
//!
//! Each function mirrors `littleguy-core/src/tick_calls.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

/// What the verdict is, read plainly.
pub open spec fn passes(plain: bool, listed: bool, used: u32, cap: u32) -> bool {
    plain || (listed && cap <= 1000 && used < cap)
}

// mirror: crates/littleguy-core/src/tick_calls.rs tick_verdict
pub fn tick_verdict(plain: bool, listed: bool, used: u32, cap: u32) -> (r: bool)
    ensures
        // The kernel is exactly the plain reading.
        r <==> passes(plain, listed, used, cap),
        // A call that the plain rule refuses, of a tool that the owner did
        // not name, never passes.
        !plain && !listed ==> !r,
        // A listed call that passes leaves room under the cap for itself,
        // and the cap is one that the owner may give.
        r && !plain ==> used + 1 <= cap && cap <= 1000,
{
    // mirror-begin tick_verdict
    plain || (listed && cap <= 1000 && used < cap)
    // mirror-end tick_verdict
}

/// The count of a day after `n` tries of a listed call, from `used`. Each
/// try adds one when the verdict passes.
pub open spec fn after(used: u32, cap: u32, n: nat) -> u32
    decreases n,
{
    if n == 0 {
        used
    } else {
        let u = after(used, cap, (n - 1) as nat);
        if passes(false, true, u, cap) {
            (u + 1) as u32
        } else {
            u
        }
    }
}

/// From a count at or under the cap, any number of tries keeps the count
/// at or under the cap. So the calls that pass never take a day past it.
pub proof fn the_count_never_passes_the_cap(used: u32, cap: u32, n: nat)
    requires
        used <= cap,
    ensures
        after(used, cap, n) <= cap,
    decreases n,
{
    if n > 0 {
        the_count_never_passes_the_cap(used, cap, (n - 1) as nat);
    }
}

} // verus!
