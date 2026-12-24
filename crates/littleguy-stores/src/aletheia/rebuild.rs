//! The rebuild of a scope whose stored blocks do not decode (ADR
//! `a-scope-that-does-not-decode`).
//!
//! AletheiaDB 0.4.0 could give back another string for a stored property
//! (AletheiaDB#4021). Then the `blocks` of a `MemoryScope` node do not
//! decode, and each edit of that scope fails. The live `Fact` nodes of the
//! scope hold the same entries, one node for each entry. So a read makes
//! the blocks again from them, and the next write stores the result.
//!
//! The rebuild puts the entries of a block in fact order. A replace, or a
//! new label on an entry, ends the old fact and adds a new fact last. So
//! such an entry can move to the end of its block.
//!
//! AletheiaDB 0.5.0 keeps each string. But it opens a directory that 0.4.0
//! wrote, and that directory can hold a changed string already. So this
//! module stays until each memory started once on 0.5.0 or later: that
//! start writes the repair.

use std::collections::{BTreeMap, BTreeSet};

use autumn_harvest_agent::memory::MemoryBlock;
use autumn_plugin_aletheiadb::{AletheiaDbError, NodeView};
use littleguy_core::{byte_cut, scope_rebuild};
use serde_json::Value;

use super::graph::{FACT, Reads, SCOPE, find_all, find_one, join, text};

/// The most bytes of a bad value that a log shows.
const HEAD_BYTES: usize = 16;

/// The blocks of a scope as a read finds them.
#[derive(Debug)]
pub(super) enum Read {
    /// The stored blocks decode.
    Stored(Vec<MemoryBlock>),
    /// The stored blocks do not decode. The rebuild made them again from
    /// the live facts.
    Rebuilt(Vec<MemoryBlock>),
    /// The stored blocks do not decode, and the rebuild cannot make them.
    /// The text tells why.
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
    find_one(tx, SCOPE, "scope", scope)?.map_or(Ok(None), |node| decode(tx, &node, template))
}

/// The blocks of the scope node `node`, or `None` when it has no stored
/// blocks. When they do not decode, the rebuild makes them from the live
/// facts of the scope.
pub(super) fn decode(
    tx: &impl Reads,
    node: &NodeView,
    template: &[MemoryBlock],
) -> Result<Option<Read>, AletheiaDbError> {
    let (head, error) = match node.properties.get("blocks") {
        None => return Ok(None),
        Some(Value::String(stored)) => match serde_json::from_str(stored) {
            Ok(blocks) => return Ok(Some(Read::Stored(blocks))),
            Err(error) => (head(stored).to_owned(), error.to_string()),
        },
        // Each write stores a string. Any other value is a bad value too.
        Some(other) => (String::new(), format!("a {} is not a string", kind(other))),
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
        head,
        error,
        result,
        "the stored blocks of a scope do not decode"
    );
    Ok(Some(read))
}

/// The kind of a JSON value, for a log.
const fn kind(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "bool",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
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
    for fact in &facts {
        // A remove sets `live` to null. So a fact with no string is ended.
        let Some(live) = text(fact, "live") else {
            continue;
        };
        let (label, entry, labels) = match parts(fact, scope, &live) {
            Ok(parts) => parts,
            Err(why) => return Ok(Read::Broken(format!("fact {}: {why}", fact.id))),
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

/// The block, the text and the flow labels of the live fact `fact`.
///
/// The engine can change these strings too. So the block and the text must
/// give the `live` key of the fact again. A flow label marks outside text.
/// A rebuild that drops a label can let that text pass as clean. So labels
/// that are missing or do not decode stop the rebuild.
fn parts(
    fact: &NodeView,
    scope: &str,
    live: &str,
) -> Result<(String, String, BTreeSet<String>), String> {
    let (Some(label), Some(entry)) = (text(fact, "block"), text(fact, "text")) else {
        return Err(String::from("no block or text"));
    };
    if join(&[scope, &label, &entry]) != live {
        return Err(String::from(
            "the block and the text do not match the live key",
        ));
    }
    let stored = text(fact, "labels").ok_or("no labels")?;
    let labels = serde_json::from_str(&stored)
        .map_err(|error| format!("the labels do not decode: {error}"))?;
    Ok((label, entry, labels))
}
