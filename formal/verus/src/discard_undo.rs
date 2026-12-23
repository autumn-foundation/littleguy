//! The undo kernel of a remote write that a delete takes back (ADR
//! `a-draft-and-an-event-take-back-their-own-write`): how an answer of
//! Google reads, and when an undo deletes the draft or the event.
//!
//! Each function mirrors `littleguy-core/src/discard_undo.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

/// What one answer of Google says about the target.
#[derive(PartialEq, Eq, Clone, Copy)]
pub enum Answer {
    Found,
    Gone,
    Unauthorized,
    Failed,
}

/// What one undo does after its read found the target.
#[derive(PartialEq, Eq, Clone, Copy)]
pub enum Step {
    AlreadyRestored,
    Delete,
    Conflict,
}

// mirror: crates/littleguy-core/src/discard_undo.rs read
pub fn read(status: u16) -> (r: Answer)
    ensures
        // Exactly a 2xx finds the target. So a delete that Google refused
        // never reads as a restore.
        (r == Answer::Found) <==> (200 <= status && status < 300),
        // Exactly a 404 or a 410 reads as gone.
        (r == Answer::Gone) <==> (status == 404 || status == 410),
        // Exactly a 401 asks the owner to connect again.
        (r == Answer::Unauthorized) <==> (status == 401),
{
    // mirror-begin read
    if status >= 200 && status < 300 {
        Answer::Found
    } else if status == 404 || status == 410 {
        Answer::Gone
    } else if status == 401 {
        Answer::Unauthorized
    } else {
        Answer::Failed
    }
    // mirror-end read
}

// mirror: crates/littleguy-core/src/discard_undo.rs step
pub fn step(live: bool, same: bool) -> (r: Step)
    ensures
        // The undo deletes exactly a live target at the version that the
        // write left. A change of the owner is never deleted.
        (r == Step::Delete) <==> (live && same),
        (r == Step::Conflict) <==> (live && !same),
        (r == Step::AlreadyRestored) <==> !live,
{
    // mirror-begin step
    if !live {
        Step::AlreadyRestored
    } else if same {
        Step::Delete
    } else {
        Step::Conflict
    }
    // mirror-end step
}

} // verus!
