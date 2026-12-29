//! The memory backup kernel (ADR `an-idle-memory-takes-no-backup`): when a
//! ship of the memory takes the kept backup and not a new one.
//!
//! The memory writes each change to a log. The position of the log is the
//! number of the next entry, and it only grows. A backup holds each entry
//! before the position that the log had when the backup started.
//!
//! `formal/verus/src/memory_ship.rs` proves that a reused backup holds each
//! entry of the log. The body between the mirror markers matches the proof.
//! `verus_mirror` fails when they drift.

/// Whether a ship takes the kept backup.
///
/// - `position`: the position of the log now.
/// - `kept`: the position of the log when the kept backup started. `None`
///   when no backup is there.
#[must_use]
pub const fn reuses(position: u64, kept: Option<u64>) -> bool {
    // mirror-begin reuses
    match kept {
        Some(kept) => position == kept,
        None => false,
    }
    // mirror-end reuses
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_backup_of_this_position_ships_again() {
        assert!(reuses(7, Some(7)));
        assert!(!reuses(8, Some(7)), "a write came after the backup");
        assert!(!reuses(6, Some(7)), "the log is not the one of the backup");
        assert!(!reuses(7, None), "no backup is there");
        assert!(!reuses(0, None));
    }
}
