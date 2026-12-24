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
pub fn verdict(asked: Option<i64>, live: Option<i64>, open_start: bool, joined: bool) -> (r: Load)
    ensures
        // A thread with a message in the live conversation always reopens,
        // whatever its id names.
        joined ==> r == Load::Attach,
        // Without one, a thread that names no conversation is unknown,
        // whatever goes on.
        (r == Load::Unknown) <==> (asked.is_none() && !joined),
        // With the start of the live conversation kept, a thread reopens
        // exactly when it names that conversation or has a message in it. So
        // it never reopens onto one that it was no part of.
        !open_start ==> ((r == Load::Attach) <==> (joined || (asked.is_some() && live.is_some()
            && asked.unwrap() == live.unwrap()))),
        // A thread of the live conversation always reopens.
        (asked.is_some() && live.is_some() && asked.unwrap() == live.unwrap())
            ==> r == Load::Attach,
        // Once a purge took the start, a thread reopens only with an id at
        // or before the oldest kept turn: a purge only moves the id on. A
        // newer id never reopens without a message there.
        (r == Load::Attach && live.is_some() && !joined) ==> asked.unwrap() <= live.unwrap(),
        // Each other thread that names a conversation ends.
        (r == Load::Ended) <==> (asked.is_some() && r != Load::Attach),
{
    // mirror-begin verdict
    if joined {
        Load::Attach
    } else {
        match asked {
            None => Load::Unknown,
            Some(asked) => match live {
                Some(live) => {
                    if live == asked || (open_start && asked < live) {
                        Load::Attach
                    } else {
                        Load::Ended
                    }
                }
                None => {
                    if open_start {
                        Load::Attach
                    } else {
                        Load::Ended
                    }
                }
            },
        }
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
