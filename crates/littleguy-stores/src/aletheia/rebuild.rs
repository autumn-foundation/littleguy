//! The rebuild of a scope whose stored blocks do not decode (issue 239).
//!
//! AletheiaDB 0.4.0 can give back another string for a stored property
//! (AletheiaDB#4021). Then the `blocks` of a `MemoryScope` node do not
//! decode, and each edit of that scope fails. The live `Fact` nodes of the
//! scope hold the same entries, one node for each entry. So a read gets
//! the blocks again from them, and the next write stores the result.
//!
//! The rebuild puts the entries of a block in fact order. A replace adds
//! its new fact last, so a replaced entry can move to the end of its block.
//!
//! Remove this module when the engine keeps each stored string.

use std::collections::{BTreeMap, BTreeSet};

use autumn_harvest_agent::memory::MemoryBlock;
use autumn_plugin_aletheiadb::{AletheiaDbError, NodeView};
use littleguy_core::{byte_cut, scope_rebuild};

use super::graph::{FACT, Reads, SCOPE, find_all, find_one, text};

/// The most bytes of a bad value that a log shows.
const HEAD_BYTES: usize = 16;

/// The blocks of a scope as a read finds them.
#[derive(Debug)]
pub(super) enum Read {
    /// The stored blocks decode.
    Stored(Vec<MemoryBlock>),
    /// The stored blocks do not decode. The live facts gave them again.
    Rebuilt(Vec<MemoryBlock>),
    /// Neither the stored blocks nor the live facts decode.
    Broken(String),
}

/// The start of a bad value, for a log. The cut never splits a character.
pub(super) fn head(stored: &str) -> &str {
    &stored[..byte_cut::fit(stored, HEAD_BYTES)]
}

/// The blocks of `scope`, or `None` when it has no stored blocks.
/// `template` gives the label, the description and the size of each block.
pub(super) fn read_blocks(
    tx: &impl Reads,
    scope: &str,
    template: &[MemoryBlock],
) -> Result<Option<Read>, AletheiaDbError> {
    let Some(node) = find_one(tx, SCOPE, "scope", scope)? else {
        return Ok(None);
    };
    let Some(stored) = text(&node, "blocks") else {
        return Ok(None);
    };
    decode(tx, &node, &stored, template).map(Some)
}

/// The blocks that `stored` holds. When they do not decode, the live facts
/// of the scope of `node` give them again.
pub(super) fn decode(
    tx: &impl Reads,
    node: &NodeView,
    stored: &str,
    template: &[MemoryBlock],
) -> Result<Read, AletheiaDbError> {
    let error = match serde_json::from_str(stored) {
        Ok(blocks) => return Ok(Read::Stored(blocks)),
        Err(error) => error,
    };
    let scope = text(node, "scope").unwrap_or_default();
    let read = rebuild(tx, &scope, template)?;
    let result = match &read {
        Read::Broken(why) => why.as_str(),
        _ => "rebuilt from the live facts",
    };
    tracing::warn!(
        scope,
        node = node.id,
        head = head(stored),
        %error,
        result,
        "the stored blocks of a scope do not decode"
    );
    Ok(read)
}

/// The blocks of `scope` from its live facts, oldest fact first.
fn rebuild(
    tx: &impl Reads,
    scope: &str,
    template: &[MemoryBlock],
) -> Result<Read, AletheiaDbError> {
    let mut blocks: Vec<MemoryBlock> = template
        .iter()
        .map(|block| MemoryBlock {
            entries: Vec::new(),
            labels: BTreeMap::new(),
            ..block.clone()
        })
        .collect();
    let mut facts = find_all(tx, FACT, "scope", scope)?;
    facts.sort_by_key(|fact| fact.id);
    for fact in facts.iter().filter(|fact| is_live(fact)) {
        let (Some(label), Some(entry)) = (text(fact, "block"), text(fact, "text")) else {
            return Ok(Read::Broken(format!(
                "fact {} has no block or text",
                fact.id
            )));
        };
        // A flow label marks outside text. A rebuild that drops one could
        // let that text pass as clean, so labels that do not decode stop it.
        let stored = text(fact, "labels").unwrap_or_else(|| String::from("[]"));
        let labels: BTreeSet<String> = match serde_json::from_str(&stored) {
            Ok(labels) => labels,
            Err(error) => {
                return Ok(Read::Broken(format!(
                    "the labels of fact {} do not decode: {error}",
                    fact.id
                )));
            }
        };
        let at = blocks
            .iter()
            .position(|block| block.label == label)
            .unwrap_or_else(|| {
                blocks.push(MemoryBlock::new(label, "", 0));
                blocks.len() - 1
            });
        let block = &mut blocks[at];
        if !labels.is_empty() {
            block
                .labels
                .entry(entry.clone())
                .or_default()
                .extend(labels);
        }
        block.entries.push(entry);
    }
    for block in &mut blocks {
        block.limit_chars = scope_rebuild::limit(block.limit_chars, block.used_chars());
    }
    Ok(Read::Rebuilt(blocks))
}

/// True when `fact` is an entry of its block: no remove ended it.
fn is_live(fact: &NodeView) -> bool {
    fact.properties
        .get("live")
        .is_some_and(serde_json::Value::is_string)
}
