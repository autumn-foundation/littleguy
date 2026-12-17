//! The attempt kernel of an owner edit (issue 315): the edit key of a held
//! keep and of an end restore.
//!
//! A keep or a restore applies one memory edit, then records the decision.
//! The edit key names the state of the block. So a refused edit runs again
//! when the block changes. A crash can come after the apply and before the
//! record. The block then holds the edit. A key from the new state is a new
//! key, so the store applies the edit again, and a replace or a remove
//! fails.
//!
//! So the caller saves the attempt state on the row before the apply. Each
//! retry uses that state again. A refusal changes nothing, so only a
//! refusal clears the saved state.
//!
//! The store keeps the answers of the last 4,096 edit keys of a scope. A
//! retry after more edits than that applies the edit again.
//!
//! `formal/verus/src/edit_attempt.rs` proves the kernel. Each body between
//! the mirror markers matches the proof. `verus_mirror` fails when they
//! drift.

/// How an apply ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// The edit is in the block.
    Applied,
    /// The store refuses the edit by its rules and changes nothing.
    Refused,
    /// The apply fails in another way. The block can hold the edit.
    Broke,
}

/// The block state that names the key of the next attempt: the saved
/// state, else the state of the block now.
#[must_use]
pub const fn key_state(saved: Option<u64>, now: u64) -> u64 {
    // mirror-begin key_state
    match saved {
        Some(state) => state,
        None => now,
    }
    // mirror-end key_state
}

/// The state that the row keeps after an attempt with `state` ends in
/// `outcome`.
#[must_use]
pub const fn kept_state(state: u64, outcome: Outcome) -> Option<u64> {
    // mirror-begin kept_state
    match outcome {
        Outcome::Refused => None,
        Outcome::Applied | Outcome::Broke => Some(state),
    }
    // mirror-end kept_state
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn a_first_attempt_names_the_block_now() {
        assert_eq!(key_state(None, 7), 7);
    }

    #[test]
    fn a_retry_names_the_saved_state() {
        assert_eq!(key_state(Some(3), 7), 3);
    }

    #[test]
    fn only_a_refusal_clears_the_state() {
        assert_eq!(kept_state(3, Outcome::Refused), None);
        assert_eq!(kept_state(3, Outcome::Broke), Some(3));
        assert_eq!(kept_state(3, Outcome::Applied), Some(3));
    }

    proptest! {
        #[test]
        fn a_crash_after_the_apply_replays_its_key(first in any::<u64>(), after in any::<u64>()) {
            // The attempt saves its state before the apply.
            let state = key_state(None, first);
            let saved = Some(state);
            // The apply changes the block, then the process stops.
            prop_assert_eq!(key_state(saved, after), state);
        }

        #[test]
        fn a_refusal_runs_again_on_a_changed_block(first in any::<u64>(), after in any::<u64>()) {
            prop_assume!(after != first);
            let state = key_state(None, first);
            let saved = kept_state(state, Outcome::Refused);
            prop_assert_eq!(key_state(saved, after), after);
            prop_assert_ne!(key_state(saved, after), state, "a changed block gives a new key");
        }
    }
}
