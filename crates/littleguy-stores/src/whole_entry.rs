//! The end of one whole entry of a block.
//!
//! The engine removes the one entry that contains a text. So it refuses the
//! text of an entry that a longer entry also contains. The owner names a
//! whole entry (ADR `the-elder-brain`), and equality finds that one.

use std::collections::BTreeSet;

use autumn_harvest_agent::AgentError;
use autumn_harvest_agent::memory::{MemoryBlock, MemoryOp};

/// The rule that applies an edit to the blocks of a scope: the rule of the
/// engine (`memory::apply_to`), or [`remove`].
pub type Rule =
    fn(&mut [MemoryBlock], &MemoryOp, &BTreeSet<String>) -> Result<MemoryBlock, AgentError>;

/// Removes the entry that is equal to `old`, with its labels and its
/// writer. Of equal entries it removes the first one, as the engine does.
///
/// # Errors
///
/// Returns a refusal when `op` is not a remove, or no entry is equal to
/// `old`.
pub fn remove(
    blocks: &mut [MemoryBlock],
    op: &MemoryOp,
    _labels: &BTreeSet<String>,
) -> Result<MemoryBlock, AgentError> {
    let MemoryOp::Remove { block: label, old } = op else {
        return Err(AgentError::refused("only a remove names a whole entry"));
    };
    let Some((block, at)) = blocks
        .iter_mut()
        .find(|block| block.label == *label)
        .and_then(|block| {
            let at = block.entries.iter().position(|entry| entry == old)?;
            Some((block, at))
        })
    else {
        return Err(AgentError::refused(format!(
            "no entry in {label:?} is {old:?}"
        )));
    };
    block.entries.remove(at);
    if !block.entries.contains(old) {
        block.labels.remove(old);
        block.writers.remove(old);
    }
    Ok(block.clone())
}
