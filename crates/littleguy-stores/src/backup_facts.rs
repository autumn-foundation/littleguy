//! The live facts of a memory backup (ADR `the-elder-brain`).
//!
//! The replica of an agent holds a backup of its memory directory. This
//! module restores such a backup into a throwaway database and reads its
//! live facts. So a reader never opens the memory of a running agent, which
//! takes one handle only.
//!
//! It reads the `Fact` nodes and nothing else. No episode, note, page or
//! embedding leaves the restored copy.

use std::path::Path;

use autumn_plugin_aletheiadb::aletheiadb::{AletheiaDB, PropertyValue};

use crate::aletheia::graph::FACT;

/// One live fact of a backup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupFact {
    /// The label of its block, such as `memory` or `user`.
    pub block: String,
    /// The whole entry, with its date, tag and episode list.
    pub text: String,
    /// When the agent wrote it, in epoch milliseconds, if the node says.
    pub added_ms: Option<i64>,
}

/// Why a backup gave no facts.
#[derive(Debug, thiserror::Error)]
#[error("the memory backup did not restore: {0}")]
pub struct BackupError(String);

/// The live facts of the backup at `path`, by block and text.
///
/// It blocks, and it holds the restored memory in RAM and in the temporary
/// directory until it returns. So run one at a time, on a blocking thread.
///
/// # Errors
///
/// Returns an error when the file is no backup, is damaged, or comes from a
/// newer format.
pub fn live_facts(path: &Path) -> Result<Vec<BackupFact>, BackupError> {
    let db = AletheiaDB::restore(path).map_err(|error| BackupError(error.to_string()))?;
    let mut facts: Vec<BackupFact> = db
        .get_nodes_by_label(FACT)
        .into_iter()
        .filter_map(|node| {
            let string = |key: &str| {
                node.properties
                    .get(key)
                    .and_then(PropertyValue::as_str)
                    .map(str::to_owned)
            };
            // An ended fact keeps its node, and loses its `live` key.
            string("live")?;
            Some(BackupFact {
                block: string("block")?,
                text: string("text")?,
                added_ms: match node.properties.get("added_ms") {
                    Some(PropertyValue::Int(ms)) => Some(*ms),
                    _ => None,
                },
            })
        })
        .collect();
    facts.sort_by(|a, b| (&a.block, &a.text).cmp(&(&b.block, &b.text)));
    Ok(facts)
}

#[cfg(test)]
mod tests;
