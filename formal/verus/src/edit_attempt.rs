//! The attempt kernel of an owner edit (issue 315): the edit key of a held
//! keep and of an end restore.
//!
//! Each function mirrors `littleguy-core/src/edit_attempt.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

/// How an apply ends.
#[derive(PartialEq, Eq)]
pub enum Outcome {
    Applied,
    Refused,
    Broke,
}

/// The key state of an attempt, as math.
pub open spec fn spec_key_state(saved: Option<u64>, now: u64) -> u64 {
    match saved {
        Some(state) => state,
        None => now,
    }
}

/// The state that a row keeps after an attempt, as math.
pub open spec fn spec_kept_state(state: u64, outcome: Outcome) -> Option<u64> {
    match outcome {
        Outcome::Refused => None,
        Outcome::Applied | Outcome::Broke => Some(state),
    }
}

// mirror: crates/littleguy-core/src/edit_attempt.rs key_state
pub fn key_state(saved: Option<u64>, now: u64) -> (r: u64)
    ensures
        r == spec_key_state(saved, now),
        // A retry uses the saved state, whatever the block shows now.
        saved.is_some() ==> r == saved.unwrap(),
        // A first attempt uses the state of the block now.
        saved.is_none() ==> r == now,
{
    // mirror-begin key_state
    match saved {
        Some(state) => state,
        None => now,
    }
    // mirror-end key_state
}

// mirror: crates/littleguy-core/src/edit_attempt.rs kept_state
pub fn kept_state(state: u64, outcome: Outcome) -> (r: Option<u64>)
    ensures
        r == spec_kept_state(state, outcome),
        // Only a refusal clears the state.
        (outcome == Outcome::Refused) <==> r.is_none(),
        // Each other outcome keeps the state of the attempt.
        r.is_some() ==> r.unwrap() == state,
{
    // mirror-begin kept_state
    match outcome {
        Outcome::Refused => None,
        Outcome::Applied | Outcome::Broke => Some(state),
    }
    // mirror-end kept_state
}

/// A retry after an apply or a break names the key of the first attempt,
/// whatever the block holds now.
proof fn lemma_a_retry_replays_the_key(first: u64, after: u64, outcome: Outcome)
    requires
        outcome != Outcome::Refused,
    ensures
        ({
            let state = spec_key_state(None, first);
            spec_key_state(spec_kept_state(state, outcome), after) == state
        }),
{
}

/// After a refusal, a retry names the block as it is now. A changed block
/// gives a new key, so the edit runs again.
proof fn lemma_a_refusal_runs_again(first: u64, after: u64)
    ensures
        ({
            let state = spec_key_state(None, first);
            let key = spec_key_state(spec_kept_state(state, Outcome::Refused), after);
            key == after && (after != first ==> key != state)
        }),
{
}

} // verus!
