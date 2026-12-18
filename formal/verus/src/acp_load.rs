//! The load kernel of `lg acp` (ADR `an-editor-thread-outlives-a-restart`):
//! whether a thread of the editor reopens, and which turns it shows again.
//!
//! Each function mirrors `littleguy-acp/src/load.rs`. The bodies between
//! the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

/// What a load of a session does.
#[derive(PartialEq, Eq)]
pub enum Load {
    Attach,
    Ended,
    Unknown,
}

// mirror: crates/littleguy-acp/src/load.rs verdict
pub fn verdict(asked: Option<i64>, live: Option<i64>) -> (r: Load)
    ensures
        // A thread reopens exactly when it names the conversation that
        // goes on now. So a thread never reopens onto another conversation.
        (r == Load::Attach) <==> (asked.is_some() && live.is_some()
            && asked.unwrap() == live.unwrap()),
        // A thread that names no conversation is unknown, whatever goes on.
        (r == Load::Unknown) <==> asked.is_none(),
        // A thread that names a conversation that no longer goes on ends.
        (r == Load::Ended) <==> (asked.is_some() && (live.is_none()
            || asked.unwrap() != live.unwrap())),
{
    // mirror-begin verdict
    match asked {
        None => Load::Unknown,
        Some(asked) => match live {
            Some(live) => {
                if live == asked {
                    Load::Attach
                } else {
                    Load::Ended
                }
            }
            None => Load::Ended,
        },
    }
    // mirror-end verdict
}

// mirror: crates/littleguy-acp/src/load.rs replay_from
pub fn replay_from(turns: usize, max: usize) -> (r: usize)
    ensures
        // The replay starts inside the thread.
        r <= turns,
        // It shows at most `max` turns.
        turns - r <= max,
        // It always ends at the last turn and shows as many as it may: a
        // thread that fits shows whole.
        turns - r == if turns <= max { turns } else { max },
        turns <= max ==> r == 0,
{
    // mirror-begin replay_from
    if turns > max { turns - max } else { 0 }
    // mirror-end replay_from
}

} // verus!
