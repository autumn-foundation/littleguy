//! The no-change kernel (ADR `no-change-is-a-pass`): whether a call of
//! `no_change_needed` ends the work on its subject as a success.
//!
//! Each function mirrors `littleguy-core/src/no_change.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

/// The most handles of evidence that one call names.
pub const MAX_EVIDENCE: usize = 8;

/// What comes of a call.
pub enum Decision {
    Concluded,
    Remains,
    EvidenceCount,
    Unchecked,
}

// mirror: crates/littleguy-core/src/no_change.rs decide
pub fn decide(remaining: usize, handles: usize, checked: usize) -> (r: Decision)
    ensures
        // A call concludes only with nothing remaining, one to eight
        // handles, and at least one of them checked.
        r is Concluded ==> remaining == 0 && 1 <= handles <= MAX_EVIDENCE && 1 <= checked
            <= handles,
        // Each such call concludes.
        remaining == 0 && 1 <= handles <= MAX_EVIDENCE && 1 <= checked <= handles
            ==> r is Concluded,
        // A part that still needs a change always refuses, before any
        // other reason.
        remaining > 0 ==> r is Remains,
        // With nothing remaining, a call with no checked handle never
        // concludes.
        checked == 0 ==> !(r is Concluded),
{
    // mirror-begin decide
    if remaining > 0 {
        Decision::Remains
    } else if handles == 0 || handles > MAX_EVIDENCE {
        Decision::EvidenceCount
    } else if checked == 0 || checked > handles {
        Decision::Unchecked
    } else {
        Decision::Concluded
    }
    // mirror-end decide
}

} // verus!
