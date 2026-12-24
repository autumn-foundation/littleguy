//! The goal of a provider call (ADR `a-provider-call-says-why`): where the
//! goal of a run comes from.
//!
//! The function mirrors `littleguy-core/src/call_purpose.rs`. The body
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

/// Where the goal of a run comes from.
pub enum Source {
    /// The message that started the run.
    Ask,
    /// The name of the timer that started the run.
    Timer,
    /// lg does not know what started the run.
    Unknown,
}

// mirror: crates/littleguy-core/src/call_purpose.rs source
pub const fn source(unattended: bool, ours: bool) -> (r: Source)
    ensures
        // A run that no person watches never takes the ask of a person.
        unattended ==> r is Timer,
        // Only the run of a message takes its text.
        r is Ask <==> !unattended && ours,
        // A run of another start says that lg does not know it.
        !unattended && !ours ==> r is Unknown,
{
    // mirror-begin source
    if unattended {
        Source::Timer
    } else if ours {
        Source::Ask
    } else {
        Source::Unknown
    }
    // mirror-end source
}

} // verus!
