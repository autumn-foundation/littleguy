//! The busy-drive kernel (ADR `a-busy-runtime-drives-again`): whether a
//! drive of the engine that met a busy runtime file runs again, and after
//! what pause.
//!
//! Each function mirrors `littleguy-core/src/busy_drive.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

/// The most drives of one call, the first one included.
pub const MAX_DRIVES: u32 = 4;

// mirror: crates/littleguy-core/src/busy_drive.rs drive_again
pub fn drive_again(busy: bool, drives: u32) -> (r: bool)
    ensures
        // Only a busy file brings another drive.
        r ==> busy,
        // A drive runs `MAX_DRIVES` times at most.
        r ==> drives < MAX_DRIVES,
        // A failure before any drive brings none.
        r ==> drives >= 1,
        // A busy drive inside the cap always runs again.
        busy && 1 <= drives && drives < MAX_DRIVES ==> r,
{
    // mirror-begin drive_again
    busy && drives >= 1 && drives < MAX_DRIVES
    // mirror-end drive_again
}

/// The pause after drive `drives`, as the kernel computes it.
pub open spec fn pause(drives: u32) -> int {
    if drives <= 1 {
        500
    } else if drives == 2 {
        1000
    } else {
        2000
    }
}

// mirror: crates/littleguy-core/src/busy_drive.rs busy_pause_ms
pub fn busy_pause_ms(drives: u32) -> (r: u64)
    ensures
        r as int == pause(drives),
        // A pause is half a second at least and two seconds at most.
        500 <= r && r <= 2000,
{
    // mirror-begin busy_pause_ms
    if drives <= 1 {
        500
    } else if drives == 2 {
        1_000
    } else {
        2_000
    }
    // mirror-end busy_pause_ms
}

/// A later drive never pauses less.
pub proof fn lemma_pause_grows(a: u32, b: u32)
    requires
        a <= b,
    ensures
        pause(a) <= pause(b),
{
}

/// Every pause of one call adds up to 3.5 s at most: the drives that may
/// run again are 1, 2 and 3.
pub proof fn lemma_pauses_are_bounded()
    ensures
        pause(1) + pause(2) + pause(3) == 3500,
        forall|d: u32| 1 <= d && d < MAX_DRIVES ==> pause(d) <= 2000,
{
}

} // verus!
