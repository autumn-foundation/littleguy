//! The brief-wait kernel (ADR `the-brief-meets-the-owner`): how long the
//! morning brief waits for the owner, and the time that would have it
//! ready just before them.
//!
//! Each function mirrors `littleguy-core/src/brief_wait.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

pub const LEAD_MINUTES: u32 = 15;

pub const STEP_MINUTES: u32 = 5;

// mirror: crates/littleguy-core/src/brief_wait.rs wait
pub fn wait(brief: u32, first: u32) -> (r: Option<u32>)
    ensures
        // The owner wrote after the brief: the wait is the gap.
        first >= brief ==> r == Some((first - brief) as u32),
        // The owner wrote first: the brief waited for no one.
        first < brief ==> r is None,
        // A wait never runs past the first turn.
        r matches Some(w) ==> w <= first,
{
    // mirror-begin wait
    if first >= brief {
        Some(first - brief)
    } else {
        None
    }
    // mirror-end wait
}

// mirror: crates/littleguy-core/src/brief_wait.rs slot_before
pub fn slot_before(minute: u32) -> (r: u32)
    ensures
        // The slot never comes after the first turn.
        r <= minute,
        // The slot lands on a round five minutes.
        r % STEP_MINUTES == 0,
        // The slot leads by a quarter hour, and by less than one step more.
        minute >= LEAD_MINUTES ==> minute - r >= LEAD_MINUTES,
        minute >= LEAD_MINUTES ==> minute - r < LEAD_MINUTES + STEP_MINUTES,
        // Too early to lead: midnight.
        minute < LEAD_MINUTES ==> r == 0,
{
    proof {
        if minute >= LEAD_MINUTES {
            let d = (minute - LEAD_MINUTES) as int;
            vstd::arithmetic::div_mod::lemma_fundamental_div_mod(d, STEP_MINUTES as int);
            vstd::arithmetic::div_mod::lemma_mod_multiples_basic(d / (STEP_MINUTES as int), STEP_MINUTES as int);
            assert(0 <= d % 5 < 5);
            assert(d / 5 * 5 <= d);
        }
    }
    // mirror-begin slot_before
    if minute >= LEAD_MINUTES {
        (minute - LEAD_MINUTES) / STEP_MINUTES * STEP_MINUTES
    } else {
        0
    }
    // mirror-end slot_before
}

} // verus!
