//! The recovery kernel of a move of the memory to new embeddings (ADR
//! memory-moves-to-new-embeddings).
//!
//! A move builds a copy of the memory directory beside it (`next`), takes
//! the old vector off every node of the copy, checks the copy, then
//! switches: the old directory becomes the backup and the copy takes its
//! name. A journal file records the phase. A crash can stop the move at
//! any point, so each start reads the journal and the three directories,
//! and [`step`] names the one action that comes next.
//!
//! The rule that matters: no action removes the only complete copy of the
//! memory. Before the check passes, the old directory is the only complete
//! copy, and only `next` goes away. After the check passes, the move only
//! goes forward, and every action renames a directory instead of removing
//! one. `formal/verus/src/reembed.rs` proves both for every input.
//!
//! The bodies between the mirror markers match that proof token for
//! token. `cargo xtask mirror` fails when they drift.

/// The phase that the journal records.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// The copy is being made. A copy in this phase can be partial.
    Copying,
    /// The copy is whole, and its old vectors are coming off. The name
    /// stays, because journals on disk carry it.
    Embedding,
    /// The copy passed its check. The switch can start.
    Ready,
    /// The switch is done. The journal stays for the status only.
    Done,
}

/// What a start sees on disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each flag is one fact on disk, as the proof models it"
)]
pub struct Seen {
    /// The phase of the journal.
    pub phase: Phase,
    /// The memory directory exists.
    pub main: bool,
    /// The copy exists.
    pub next: bool,
    /// The backup that the journal names exists.
    pub backup: bool,
    /// The config still asks for the model that the journal moves to.
    pub wanted: bool,
}

/// The one action that comes next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Remove the copy, then the journal: the owner rolled the move back.
    Discard,
    /// Remove the journal. Nothing else is on disk.
    Forget,
    /// Remove a partial copy when there is one, and copy the memory again.
    Copy,
    /// Embed the nodes of the copy that still wait.
    Embed,
    /// Rename the memory directory to the backup.
    Retire,
    /// Rename the copy to the memory directory.
    Promote,
    /// Record the phase [`Phase::Done`].
    Finish,
    /// Open the memory directory. The move has nothing left to do.
    Open,
    /// Touch nothing and fail the start. The disk is in a state that no
    /// move leaves, so a person reads it first.
    Stuck,
}

/// The next action for what a start sees.
#[must_use]
pub const fn step(seen: Seen) -> Step {
    let Seen {
        phase,
        main,
        next,
        backup,
        wanted,
    } = seen;
    // mirror-begin step
    match phase {
        Phase::Done => Step::Open,
        Phase::Copying => {
            if !main {
                Step::Stuck
            } else if !wanted {
                if next { Step::Discard } else { Step::Forget }
            } else {
                Step::Copy
            }
        }
        Phase::Embedding => {
            if !main {
                Step::Stuck
            } else if !wanted {
                if next { Step::Discard } else { Step::Forget }
            } else if next {
                Step::Embed
            } else {
                Step::Copy
            }
        }
        Phase::Ready => {
            if main && next && !backup {
                Step::Retire
            } else if !main && next && backup {
                Step::Promote
            } else if main && !next && backup {
                Step::Finish
            } else {
                Step::Stuck
            }
        }
    }
    // mirror-end step
}

/// True when the copy may become the memory.
///
/// Each label of the copy must have as many nodes as the source, with the
/// same digest, and no vector of the copy may have the old length. Each
/// pair is the count and the digest of one label, in the same label order
/// on both sides.
#[must_use]
pub fn may_switch(source: &[(u64, u64)], copy: &[(u64, u64)], stale_vectors: u64) -> bool {
    // mirror-begin may_switch
    stale_vectors == 0 && source.len() == copy.len() && same_from(source, copy, 0)
    // mirror-end may_switch
}

/// True when the pairs from `i` on are equal. Both slices have one length.
fn same_from(source: &[(u64, u64)], copy: &[(u64, u64)], i: usize) -> bool {
    // mirror-begin same_from
    i >= source.len()
        || (source[i].0 == copy[i].0 && source[i].1 == copy[i].1 && same_from(source, copy, i + 1))
    // mirror-end same_from
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn phase() -> impl Strategy<Value = Phase> {
        prop_oneof![
            Just(Phase::Copying),
            Just(Phase::Embedding),
            Just(Phase::Ready),
            Just(Phase::Done),
        ]
    }

    fn seen() -> impl Strategy<Value = Seen> {
        (phase(), any::<[bool; 4]>()).prop_map(|(phase, [main, next, backup, wanted])| Seen {
            phase,
            main,
            next,
            backup,
            wanted,
        })
    }

    /// The disk after `step` runs on `seen`, with the phase it records.
    fn after(seen: Seen, step: Step) -> Seen {
        let mut out = seen;
        match step {
            Step::Discard | Step::Forget => {
                out.next = false;
                out.phase = Phase::Done;
            }
            Step::Copy => {
                out.next = true;
                out.phase = Phase::Embedding;
            }
            Step::Embed => out.phase = Phase::Ready,
            Step::Retire => {
                out.main = false;
                out.backup = true;
            }
            Step::Promote => {
                out.next = false;
                out.main = true;
            }
            Step::Finish => out.phase = Phase::Done,
            Step::Open | Step::Stuck => {}
        }
        out
    }

    /// A whole copy of the memory exists: the memory directory, or a
    /// checked copy, or the backup of a checked move.
    fn whole(seen: Seen) -> bool {
        seen.main || (seen.phase == Phase::Ready && (seen.next || seen.backup))
    }

    #[test]
    fn a_move_with_no_crash_ends_in_the_open_of_the_new_directory() {
        let mut seen = Seen {
            phase: Phase::Copying,
            main: true,
            next: false,
            backup: false,
            wanted: true,
        };
        let mut steps = Vec::new();
        loop {
            let next = step(seen);
            steps.push(next);
            if matches!(next, Step::Open | Step::Stuck) {
                break;
            }
            seen = after(seen, next);
        }
        assert_eq!(
            steps,
            [
                Step::Copy,
                Step::Embed,
                Step::Retire,
                Step::Promote,
                Step::Finish,
                Step::Open
            ]
        );
        assert!(seen.main && seen.backup && !seen.next);
    }

    #[test]
    fn a_rolled_back_move_drops_the_copy_and_keeps_the_memory() {
        let seen = Seen {
            phase: Phase::Embedding,
            main: true,
            next: true,
            backup: false,
            wanted: false,
        };
        assert_eq!(step(seen), Step::Discard);
        assert_eq!(
            step(Seen {
                next: false,
                ..seen
            }),
            Step::Forget
        );
    }

    #[test]
    fn a_checked_copy_goes_forward_even_when_the_config_changed() {
        let seen = Seen {
            phase: Phase::Ready,
            main: true,
            next: true,
            backup: false,
            wanted: false,
        };
        assert_eq!(step(seen), Step::Retire);
    }

    #[test]
    fn a_missing_memory_before_the_check_is_stuck() {
        let seen = Seen {
            phase: Phase::Embedding,
            main: false,
            next: true,
            backup: false,
            wanted: true,
        };
        assert_eq!(step(seen), Step::Stuck);
    }

    proptest! {
        #[test]
        fn no_step_loses_the_last_whole_copy(seen in seen()) {
            let next = step(seen);
            if whole(seen) && next != Step::Stuck {
                prop_assert!(whole(after(seen, next)), "{seen:?} {next:?}");
            }
        }

        #[test]
        fn a_step_before_the_check_never_touches_the_memory(seen in seen()) {
            prop_assume!(matches!(seen.phase, Phase::Copying | Phase::Embedding));
            let next = step(seen);
            prop_assert!(!matches!(next, Step::Retire | Step::Promote));
        }

        #[test]
        fn the_switch_ends_in_three_steps(main in any::<bool>(), next in any::<bool>(), backup in any::<bool>()) {
            let mut seen = Seen { phase: Phase::Ready, main, next, backup, wanted: true };
            for _ in 0..4 {
                match step(seen) {
                    Step::Open | Step::Stuck => break,
                    other => seen = after(seen, other),
                }
            }
            prop_assert!(matches!(step(seen), Step::Open | Step::Stuck));
        }

        #[test]
        fn a_switch_needs_equal_counts_and_digests(
            source in proptest::collection::vec((0_u64..4, 0_u64..4), 0..4),
            copy in proptest::collection::vec((0_u64..4, 0_u64..4), 0..4),
            stale in 0_u64..2,
        ) {
            prop_assert_eq!(may_switch(&source, &copy, stale), stale == 0 && source == copy);
        }
    }
}
