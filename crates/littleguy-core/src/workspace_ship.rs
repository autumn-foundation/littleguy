//! The workspace backup kernel (ADR `the-workspace-ships-to-the-replica`):
//! when a snapshot of the workspace leaves the replica.
//!
//! The runtime in the replica names one snapshot, its head. The replica must
//! hold that snapshot, or a newer one that an op resumes with. So a snapshot
//! leaves only when the disk dropped it, the replica holds each one that the
//! disk had, and the runtime shipped to its end after that.
//!
//! `formal/verus/src/workspace_ship.rs` proves that a snapshot on the disk
//! and a snapshot of a newer host never leave. The body between the mirror
//! markers matches the proof. `verus_mirror` fails when they drift.

/// Whether a snapshot leaves the replica.
///
/// - `on_disk`: the disk held it when the pass started.
/// - `settled`: the replica holds each snapshot that the disk held then, and
///   the runtime shipped to its end after that.
/// - `generation`: the generation of the snapshot.
/// - `newest`: the highest generation of its scope on the disk.
#[must_use]
pub const fn may_prune(on_disk: bool, settled: bool, generation: u64, newest: Option<u64>) -> bool {
    // mirror-begin may_prune
    if on_disk || !settled {
        false
    } else {
        match newest {
            Some(newest) => generation <= newest,
            None => false,
        }
    }
    // mirror-end may_prune
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_old_snapshot_that_the_disk_dropped_leaves() {
        assert!(may_prune(false, true, 4, Some(5)));
        assert!(may_prune(false, true, 5, Some(5)));
        assert!(!may_prune(true, true, 4, Some(5)), "the disk holds it");
        assert!(
            !may_prune(false, false, 4, Some(5)),
            "the runtime is behind"
        );
        assert!(!may_prune(false, true, 6, Some(5)), "a newer host made it");
        assert!(!may_prune(false, true, 4, None), "the disk holds nothing");
    }
}
