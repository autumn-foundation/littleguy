//! The memory backup kernel (ADR `an-idle-memory-takes-no-backup`): when a
//! ship of the memory takes the kept backup and not a new one.
//!
//! The function mirrors `littleguy-core/src/memory_ship.rs`. The body
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

/// Whether the entry number `entry` is in a log, or in a backup, whose
/// position is `position`. The position is the number of the next entry.
pub open spec fn holds(position: u64, entry: u64) -> bool {
    entry < position
}

// mirror: crates/littleguy-core/src/memory_ship.rs reuses
pub fn reuses(position: u64, kept: Option<u64>) -> (r: bool)
    ensures
        // A reused backup holds exactly the entries of the log.
        r ==> kept.is_some() && forall|entry: u64|
            #[trigger] holds(position, entry) <==> holds(kept.unwrap(), entry),
        // With no backup, the ship takes a new one.
        kept.is_none() ==> !r,
        // A log that did not move never costs a second backup.
        kept == Some(position) ==> r,
{
    // mirror-begin reuses
    match kept {
        Some(kept) => position == kept,
        None => false,
    }
    // mirror-end reuses
}

/// An entry that came after the backup started always brings a new backup.
proof fn lemma_a_new_entry_brings_a_backup(position: u64, kept: u64, entry: u64)
    requires
        holds(position, entry),
        !holds(kept, entry),
    ensures
        position != kept,
{
}

} // verus!
