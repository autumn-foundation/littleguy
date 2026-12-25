//! The undo of a memory edit (ADR `a-memory-edit-takes-back-its-own-write`).
//!
//! The engine holds the rules: `apply_tracked_op` tells what an edit
//! changed, and `undo_op` takes that change back. This module holds what
//! both stores share around them: the rule of an edit, the outcome that a
//! store keeps with an edit key, and the check for a clear.
//!
//! A store keeps no generation of a scope. A clear deletes each edit key of
//! the scope. So an edit whose key is gone is from before a clear, and its
//! undo brings no text back. The oldest keys go too, after
//! [`MAX_EDIT_KEYS`](crate::MAX_EDIT_KEYS) edits. An undo then refuses in
//! the same way.

use std::collections::BTreeSet;

use autumn_harvest_agent::AgentError;
use autumn_harvest_agent::memory::{
    self, EditKey, MemoryBlock, MemoryChange, MemoryOp, MemoryUndo, MemoryUndone,
};

use crate::whole_entry;

/// The generation of each edit whose key the scope still holds.
const HELD: u64 = 0;
/// The generation of a scope that no longer holds the key of the edit.
const CLEARED: u64 = 1;

/// The rule that applies an edit to the blocks of a scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rule {
    /// The rule of the engine.
    Engine,
    /// The rule of the engine, which also tells what the edit changed. The
    /// entry that it writes carries the key of the edit.
    Tracked,
    /// The end of the one entry that is equal to a text.
    WholeEntry,
}

impl Rule {
    /// Applies `op` under `key` to `blocks`. Returns the block after the
    /// edit, and what a tracked edit changed.
    ///
    /// # Errors
    ///
    /// Returns the refusal of the rule.
    pub fn apply(
        self,
        blocks: &mut [MemoryBlock],
        op: &MemoryOp,
        labels: &BTreeSet<String>,
        key: &EditKey,
    ) -> Result<(MemoryBlock, Option<MemoryChange>), AgentError> {
        match self {
            Self::Engine => memory::apply_to(blocks, op, labels).map(|block| (block, None)),
            Self::Tracked => memory::tracked_to(blocks, op, labels, key)
                .map(|(block, change)| (block, Some(change))),
            Self::WholeEntry => whole_entry::remove(blocks, op).map(|block| (block, None)),
        }
    }
}

/// The undo of `change` to the block of `op`.
pub fn undo_of(op: &MemoryOp, change: MemoryChange) -> MemoryUndo {
    MemoryUndo::new(op.block(), Some(HELD), change)
}

/// The outcome that a store keeps with the key of a tracked edit. Only an
/// add has one: the old entry of another edit is in its token alone.
pub fn outcome_of(change: &MemoryChange) -> Option<&'static str> {
    memory::appended(change).map(|appended| if appended { "appended" } else { "unchanged" })
}

/// The undo of the edit `op` that ran before and kept `outcome`. `None` for
/// an outcome that tells no change, so the call keeps no token.
pub fn rerun(op: &MemoryOp, outcome: Option<&str>) -> Option<MemoryUndo> {
    let appended = match outcome {
        Some("appended") => Some(true),
        Some("unchanged") => Some(false),
        _ => None,
    };
    memory::rerun_change(op, appended).map(|change| undo_of(op, change))
}

/// The outcome that a store keeps with the key of an undo.
pub const fn word(undone: MemoryUndone) -> &'static str {
    match undone {
        MemoryUndone::Restored => "restored",
        MemoryUndone::AlreadyRestored => "already_restored",
        // The type can grow. A result that this build does not know moved
        // nothing that it can tell, so it reads as a conflict.
        _ => "conflict",
    }
}

/// The result of an undo that ran before and kept `outcome`.
pub fn undone_of(outcome: Option<&str>) -> Option<MemoryUndone> {
    match outcome? {
        "restored" => Some(MemoryUndone::Restored),
        "already_restored" => Some(MemoryUndone::AlreadyRestored),
        "conflict" => Some(MemoryUndone::Conflict),
        _ => None,
    }
}

/// Takes the edit `undo` of the call `writer` back on `blocks`.
/// `writer_held` says whether the scope still holds the key of that call.
pub fn run(
    blocks: &mut [MemoryBlock],
    undo: &MemoryUndo,
    writer: &EditKey,
    writer_held: bool,
) -> MemoryUndone {
    let generation = if writer_held { HELD } else { CLEARED };
    memory::undo_op(blocks, undo, writer, Some(generation))
}

/// The key of the edit that wrote the entry that `undo` puts back.
#[cfg(feature = "aletheia")]
pub fn old_writer(undo: &MemoryUndo) -> Option<&str> {
    match &undo.change {
        MemoryChange::Replaced { old } | MemoryChange::Removed { old } => old.writer.as_deref(),
        _ => None,
    }
}
