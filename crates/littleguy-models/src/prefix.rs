//! The frozen prefix of a system prompt, for the prompt cache of a provider.
//!
//! The engine builds one system prompt: the system text, the skill listing,
//! then the memory snapshot. Everything before the snapshot is Tier 0, and it
//! changes only at a reload. A provider that caches only at a breakpoint
//! needs one after Tier 0, or each memory edit misses the cache for all of it
//! (ADR `a-frozen-prefix-for-the-cache`). The Claude adapter and the
//! OpenRouter route to such a provider both use [`system_blocks`].

use serde_json::{Value, json};

/// The start of the memory snapshot that the engine appends to the system
/// prompt. Each snapshot head of the engine starts so, whether the run may
/// edit its memory or only read it.
pub const MEMORY_HEAD: &str = "## Memory\nYour own notes";

/// The system prompt of a request as text blocks, or `None` when it holds
/// no text.
///
/// The engine builds one system prompt: the system text, the skill listing,
/// then the memory snapshot. The owner profile comes before it (ADR 0066).
/// Everything before the snapshot is Tier 0. It changes only at a reload
/// or a change of the skills folder.
/// The snapshot changes after each memory edit. So the first block holds
/// Tier 0 and carries a cache breakpoint, and the snapshot follows in a
/// block of its own. A memory edit then misses the cache from the snapshot
/// on, and the tools and Tier 0 still read from it
/// (ADR `a-frozen-prefix-for-the-cache`).
///
/// The last [`MEMORY_HEAD`] starts the snapshot, because the engine always
/// appends it last. A prompt with no snapshot is one block with the
/// breakpoint. A prompt that is all snapshot is one block with none.
#[must_use]
pub fn system_blocks(system: &[&str]) -> Option<Value> {
    let text = system.join("\n\n");
    if text.is_empty() {
        return None;
    }
    let split = if text.starts_with(MEMORY_HEAD) {
        Some(0)
    } else {
        text.rfind(&format!("\n\n{MEMORY_HEAD}"))
            .map(|index| index + "\n\n".len())
    };
    let (frozen, snapshot) = split.map_or((text.as_str(), ""), |index| text.split_at(index));
    // The join put a blank line before the snapshot. Two blocks need none.
    let frozen = if snapshot.is_empty() {
        frozen
    } else {
        frozen.strip_suffix("\n\n").unwrap_or(frozen)
    };
    let mut blocks = Vec::with_capacity(2);
    if !frozen.is_empty() {
        blocks.push(json!({
            "type": "text",
            "text": frozen,
            "cache_control": {"type": "ephemeral"},
        }));
    }
    if !snapshot.is_empty() {
        blocks.push(json!({"type": "text", "text": snapshot}));
    }
    (!blocks.is_empty()).then_some(Value::Array(blocks))
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;

    /// The text of each system block, and whether it carries a breakpoint.
    fn blocks(system: &[&str]) -> Vec<(String, bool)> {
        system_blocks(system)
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .map(|block| {
                assert_eq!(block["type"], "text");
                (
                    block["text"].as_str().unwrap().to_owned(),
                    block["cache_control"]["type"] == "ephemeral",
                )
            })
            .collect()
    }

    /// A snapshot as the engine renders it, with the head of `access`.
    fn snapshot(access: autumn_harvest_agent::memory::SnapshotAccess, entry: &str) -> String {
        let mut block = autumn_harvest_agent::MemoryBlock::defaults().remove(0);
        block.entries.push(entry.to_owned());
        autumn_harvest_agent::memory::render_snapshot(&[block], access)
    }

    #[test]
    fn the_memory_snapshot_follows_the_frozen_prefix_in_a_block_of_its_own() {
        use autumn_harvest_agent::memory::SnapshotAccess;
        for access in [SnapshotAccess::Edit, SnapshotAccess::Read] {
            let memory = snapshot(access, "Mark likes tea.");
            assert!(memory.starts_with(MEMORY_HEAD), "the engine head moved");
            let engine = format!("You are littleguy.\n\n## Skills\n\n- `x`: Do x.\n\n{memory}");
            let got = blocks(&["Owner: Mark.", &engine]);
            assert_eq!(
                got,
                vec![
                    (
                        "Owner: Mark.\n\nYou are littleguy.\n\n## Skills\n\n- `x`: Do x."
                            .to_owned(),
                        true
                    ),
                    (memory.clone(), false),
                ]
            );
        }
    }

    #[test]
    fn a_memory_edit_keeps_the_frozen_block_the_same() {
        use autumn_harvest_agent::memory::SnapshotAccess;
        let before = snapshot(SnapshotAccess::Edit, "one");
        let after = snapshot(SnapshotAccess::Edit, "two");
        let first = blocks(&[&format!("Be brief.\n\n{before}")]);
        let second = blocks(&[&format!("Be brief.\n\n{after}")]);
        assert_eq!(first[0], second[0]);
        assert_ne!(first[1], second[1]);
    }

    #[test]
    fn a_prompt_with_no_snapshot_or_only_a_snapshot_is_one_block() {
        use autumn_harvest_agent::memory::SnapshotAccess;
        assert_eq!(blocks(&["Be brief."]), vec![("Be brief.".to_owned(), true)]);
        let memory = snapshot(SnapshotAccess::Read, "x");
        assert_eq!(blocks(&[&memory]), vec![(memory.clone(), false)]);
        assert!(system_blocks(&[]).is_none());
        assert!(system_blocks(&[""]).is_none());
    }

    #[test]
    fn a_memory_head_quoted_in_the_prompt_does_not_move_the_split() {
        use autumn_harvest_agent::memory::SnapshotAccess;
        let quoted = format!("Your notes start with {MEMORY_HEAD:?}.\n\n{MEMORY_HEAD} here too.");
        let memory = snapshot(SnapshotAccess::Edit, "x");
        let got = blocks(&[&format!("{quoted}\n\n{memory}")]);
        assert_eq!(got, vec![(quoted, true), (memory, false)]);
    }

    proptest::proptest! {
        /// The blocks hold the whole prompt, in order, and only the first
        /// block can carry the breakpoint.
        #[test]
        fn the_blocks_hold_the_whole_prompt(
            parts in proptest::collection::vec("(## Memory\nYour own notes|\n\n|[a-z ]{0,8}){0,6}", 0..4),
        ) {
            let parts: Vec<&str> = parts.iter().map(String::as_str).collect();
            let text = parts.join("\n\n");
            match system_blocks(&parts) {
                None => proptest::prop_assert!(text.trim().is_empty()),
                Some(Value::Array(got)) => {
                    proptest::prop_assert!(!got.is_empty() && got.len() <= 2);
                    let texts: Vec<&str> = got.iter().map(|b| b["text"].as_str().unwrap()).collect();
                    proptest::prop_assert!(texts.iter().all(|t| !t.is_empty()));
                    let marked = got.iter().filter(|b| b.get("cache_control").is_some()).count();
                    proptest::prop_assert!(marked <= 1);
                    proptest::prop_assert!(got[1..].iter().all(|b| b.get("cache_control").is_none()));
                    // Only blank lines before a snapshot can drop out.
                    let rejoined = texts.join("\n\n");
                    proptest::prop_assert_eq!(rejoined.trim(), text.trim());
                    if got.len() == 2 {
                        proptest::prop_assert!(texts[1].starts_with(MEMORY_HEAD));
                    }
                }
                Some(other) => proptest::prop_assert!(false, "not an array: {other}"),
            }
        }
    }
}
