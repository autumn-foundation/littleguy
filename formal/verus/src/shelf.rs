//! The shelf kernel (ADR `the-owner-sees-which-skills-earn-their-place`):
//! the standing of each kept skill in a window.
//!
//! Each function mirrors `littleguy-core/src/shelf.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

/// How a skill stood in the window.
#[derive(PartialEq, Eq)]
pub enum Standing {
    Idle,
    Fresh,
    Used,
}

// mirror: crates/littleguy-core/src/shelf.rs standing
pub fn standing(loaded: u64, changed_ms: i64, since_ms: i64) -> (r: Standing)
    ensures
        // A skill is used exactly when an op loaded it.
        (r == Standing::Used) <==> loaded > 0,
        // A skill is idle exactly when no op loaded it and its file is
        // no newer than the start of the window. So a skill that changed
        // inside the window is never idle.
        (r == Standing::Idle) <==> (loaded == 0 && changed_ms <= since_ms),
        // Each other skill is fresh.
        (r == Standing::Fresh) <==> (loaded == 0 && changed_ms > since_ms),
{
    // mirror-begin standing
    if loaded > 0 {
        Standing::Used
    } else if changed_ms > since_ms {
        Standing::Fresh
    } else {
        Standing::Idle
    }
    // mirror-end standing
}

} // verus!
