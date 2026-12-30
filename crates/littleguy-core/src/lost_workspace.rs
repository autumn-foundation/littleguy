//! The lost workspace kernel (ADR `a-lost-workspace-starts-empty`): what a
//! start does when the state of the assistant names a workspace snapshot.
//!
//! The engine keeps the files of the workspace as snapshots on disk, and
//! the state names the newest one, its head. An op that changed the files
//! deletes the older snapshots before it commits its state. A stop in that
//! gap leaves a state that names a deleted snapshot, beside a newer one
//! that the op brings in when it resumes. So a missing head alone does not
//! prove a loss. Only a missing head with no newer snapshot does.
//!
//! `formal/verus/src/lost_workspace.rs` proves that a start never clears a
//! workspace that has its head or a newer snapshot. The body between the
//! mirror markers matches the proof. `verus_mirror` fails when they drift.

/// Whether the workspace is lost, so the start clears it.
///
/// - `present`: the head is in the store.
/// - `head`: the generation of the head.
/// - `newest`: the highest generation of a snapshot in the store that this
///   assistant saved. One of another database proves nothing (issue #678).
#[must_use]
pub const fn lost(present: bool, head: u64, newest: Option<u64>) -> bool {
    // mirror-begin lost
    if present {
        false
    } else {
        match newest {
            Some(newest) => newest <= head,
            None => true,
        }
    }
    // mirror-end lost
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_missing_head_with_nothing_newer_is_lost() {
        assert!(lost(false, 5, None));
        assert!(lost(false, 5, Some(4)));
        assert!(lost(false, 5, Some(5)));
        assert!(!lost(false, 5, Some(6)), "an op resumes with it");
        for newest in [None, Some(4), Some(5), Some(6)] {
            assert!(!lost(true, 5, newest));
        }
    }
}
