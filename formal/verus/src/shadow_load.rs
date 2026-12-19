//! The shadow load kernel (ADR `write-reversibility-in-shadow`): the share
//! of the calls that `Enforce` would stop, in parts per thousand.
//!
//! Each function mirrors `littleguy-core/src/reversibility.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

// mirror: crates/littleguy-core/src/reversibility.rs per_mille
pub fn per_mille(part: u64, whole: u64) -> (r: u64)
    ensures
        // A share is 0 to 1000.
        r <= 1000,
        // With no call, no call would stop.
        whole == 0 ==> r == 0,
        // A part that holds each call or more is the whole share. The
        // counts saturate, so a part can pass the whole.
        (whole > 0 && part >= whole) ==> r == 1000,
        // Each other share is the exact quotient, rounded down, with no
        // overflow.
        (whole > 0 && part < whole) ==> r as int == (part as int * 1000) / (whole as int),
        // No call stopped reads as no share, and some call stopped never
        // reads as the whole share.
        part == 0 ==> r == 0,
        (part < whole) ==> r < 1000,
{
    proof {
        if whole > 0 && part < whole {
            assert((part as int * 1000) / (whole as int) < 1000) by (nonlinear_arith)
                requires part < whole, whole > 0;
            assert(0 <= (part as int * 1000) / (whole as int)) by (nonlinear_arith)
                requires whole > 0;
        }
    }
    // mirror-begin per_mille
    if whole == 0 {
        0
    } else if part >= whole {
        1000
    } else {
        ((part as u128) * 1000 / (whole as u128)) as u64
    }
    // mirror-end per_mille
}

} // verus!
