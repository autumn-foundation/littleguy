//! The life of a message that waits for a turn of a side thread (ADR
//! `a-side-thread-keeps-an-unanswered-message`).
//!
//! Each function mirrors `littleguy-core/src/thread_message.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

#[derive(PartialEq, Eq, Structural, Clone, Copy)]
pub enum Stand {
    Waits,
    Done,
    Failed,
    Stopped,
    Resent,
    Dismissed,
}

#[derive(PartialEq, Eq, Structural, Clone, Copy)]
pub enum Happens {
    Take,
    Fail,
    Stop,
    Resend,
    Dismiss,
}

pub open spec fn step_spec(stand: Stand, event: Happens) -> Option<Stand> {
    match (stand, event) {
        (Stand::Waits, Happens::Take) => Some(Stand::Done),
        (Stand::Waits, Happens::Fail) => Some(Stand::Failed),
        (Stand::Waits, Happens::Stop) => Some(Stand::Stopped),
        (Stand::Done, Happens::Fail) => Some(Stand::Failed),
        (Stand::Failed, Happens::Resend) => Some(Stand::Resent),
        (Stand::Failed, Happens::Dismiss) => Some(Stand::Dismissed),
        _ => None,
    }
}

// mirror: crates/littleguy-core/src/thread_message.rs step
pub fn step(stand: Stand, event: Happens) -> (r: Option<Stand>)
    ensures
        r == step_spec(stand, event),
        // No row waits again, so one row never runs two turns.
        r != Some(Stand::Waits),
        // Only a message with no answer goes out again.
        r == Some(Stand::Resent) ==> stand == Stand::Failed,
        // A message that had its answer stays as it is, unless its turn fails.
        stand == Stand::Done && r is Some ==> event == Happens::Fail,
{
    // mirror-begin step
    match stand {
        Stand::Waits => match event {
            Happens::Take => Some(Stand::Done),
            Happens::Fail => Some(Stand::Failed),
            Happens::Stop => Some(Stand::Stopped),
            Happens::Resend | Happens::Dismiss => None,
        },
        Stand::Done => match event {
            Happens::Fail => Some(Stand::Failed),
            Happens::Take | Happens::Stop | Happens::Resend | Happens::Dismiss => None,
        },
        Stand::Failed => match event {
            Happens::Resend => Some(Stand::Resent),
            Happens::Dismiss => Some(Stand::Dismissed),
            Happens::Take | Happens::Fail | Happens::Stop => None,
        },
        Stand::Stopped | Stand::Resent | Stand::Dismissed => None,
    }
    // mirror-end step
}

/// After a resend, no event moves the message, so a second press sends
/// nothing.
proof fn lemma_a_message_goes_out_again_once(stand: Stand, next: Happens)
    requires
        step_spec(stand, Happens::Resend) is Some,
    ensures
        step_spec(step_spec(stand, Happens::Resend)->0, next) is None,
{
}

// mirror: crates/littleguy-core/src/thread_message.rs repeats
pub fn repeats(stand: Stand, attended: bool) -> (r: bool)
    ensures
        // With no person, a message that failed is still a loop.
        !attended && stand != Stand::Stopped ==> r,
        // A message that waits or had its turn is always a loop.
        stand == Stand::Waits || stand == Stand::Done ==> r,
        // A person may send a message again that got no answer.
        attended && stand == Stand::Failed ==> !r,
{
    // mirror-begin repeats
    match stand {
        Stand::Waits | Stand::Done => true,
        Stand::Failed | Stand::Resent | Stand::Dismissed => !attended,
        Stand::Stopped => false,
    }
    // mirror-end repeats
}

} // verus!
