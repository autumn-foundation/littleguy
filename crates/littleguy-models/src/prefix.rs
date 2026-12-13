//! The frozen prefix of a system prompt, for the prompt cache of a provider.
//!
//! The engine builds one system prompt: the system text, the skill listing,
//! then the memory snapshot. Everything before the snapshot is Tier 0, and it
//! changes only at a reload. A provider that caches only at a breakpoint
//! needs one after Tier 0, or each memory edit misses the cache for all of it
//! (ADR `a-frozen-prefix-for-the-cache`). The Claude adapter and the
//! OpenRouter route to such a provider both use [`split_snapshot`]. The
//! Claude adapter moves the snapshot to a message when the model takes one
//! (ADR `the-memory-snapshot-follows-the-message`).

use autumn_harvest_agent::{ChatRequest, ChatRole};
use serde_json::{Value, json};

/// The start of the memory snapshot that the engine appends to the system
/// prompt. Each snapshot head of the engine starts so, whether the run may
/// edit its memory or only read it.
pub const MEMORY_HEAD: &str = "## Memory\nYour own notes";

/// How long the provider keeps the frozen prefix in its cache after the
/// last request that read or wrote it.
///
/// A one-hour entry costs twice the input price to write, and a
/// five-minute entry costs 1.25 times. A read costs 0.05 times the input
/// price on Opus 5.5, and a tenth or less on the other models.
/// An agent that waits more than five minutes between calls, as an owner
/// who reads before they answer does, misses a five-minute entry and
/// writes Tier 0 again. So a one-hour entry pays for itself at the second
/// call that comes after five minutes and within the hour (ADR
/// `a-frozen-prefix-for-the-cache`).
///
/// The hit rate is measured: each model span records
/// `gen_ai.usage.cache_read.input_tokens`,
/// `gen_ai.usage.cache_creation.input_tokens` and `lg.cache.miss_reason`,
/// and the metric `lg.model.cache.tokens` sums the reads and writes (ADR
/// `the-cache-is-measured-and-priced`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CacheTtl {
    /// The provider default of five minutes.
    FiveMinutes,
    /// One hour.
    #[default]
    OneHour,
}

impl CacheTtl {
    /// The `cache_control` mark of a block that lives this long. The
    /// five-minute mark carries no `ttl`, because that is the default of
    /// every provider that reads the mark.
    #[must_use]
    pub fn mark(self) -> Value {
        match self {
            Self::FiveMinutes => json!({"type": "ephemeral"}),
            Self::OneHour => json!({"type": "ephemeral", "ttl": "1h"}),
        }
    }
}

/// Whether a later message can extend the conversation of `request`: it
/// offers tools or holds an answer.
///
/// A request with no tool and no answer asks one question and gets one
/// reply, as the reviewer, the consolidation pass and the refine proposer
/// ask. No later request starts with its messages. So a mark on them
/// writes the cache at 1.25 times the input price or more, and nothing
/// reads it (ADR `the-conversation-is-cached-across-messages`).
#[must_use]
pub fn converses(request: &ChatRequest) -> bool {
    !request.tools.is_empty()
        || request
            .messages
            .iter()
            .any(|message| message.role == ChatRole::Assistant)
}

/// Whether another request can read the cache of the messages of
/// `request`.
///
/// A later message can extend them ([`converses`]), or the request is a
/// draw. The sibling draws of a council ask the same messages within
/// seconds, so they read the write of the first draw.
///
/// A request that is not extendable is one-shot. It carries the Tier 0
/// mark alone, because Tier 0 is shared with the other requests of the
/// agent.
#[must_use]
pub fn extendable(request: &ChatRequest) -> bool {
    converses(request) || request.draw.is_some()
}

/// The system text `text` split into Tier 0 and the memory snapshot.
///
/// The engine builds one system prompt: the system text, the skill listing,
/// then the memory snapshot. The last [`MEMORY_HEAD`] at the start of the
/// text or after a blank line starts the snapshot, because the engine always
/// appends it last. A head quoted earlier stays in Tier 0. Tier 0 loses the
/// blank line before the snapshot. A text with no snapshot is all Tier 0.
///
/// [`system_blocks`] and the Claude adapter both split here, so the split
/// is defined once (ADR `the-memory-snapshot-follows-the-message`).
#[must_use]
pub fn split_snapshot(text: &str) -> (&str, &str) {
    let split = if text.starts_with(MEMORY_HEAD) {
        Some(0)
    } else {
        text.rfind(&format!("\n\n{MEMORY_HEAD}"))
            .map(|index| index + "\n\n".len())
    };
    let Some(index) = split else {
        return (text, "");
    };
    let (frozen, snapshot) = text.split_at(index);
    // The join put a blank line before the snapshot. Two parts need none.
    (frozen.strip_suffix("\n\n").unwrap_or(frozen), snapshot)
}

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
/// [`split_snapshot`] makes the split. A prompt with no snapshot is one
/// block with the breakpoint. A prompt that is all snapshot is one block
/// with none. The breakpoint keeps Tier 0 for `ttl`.
#[must_use]
pub fn system_blocks(system: &[&str], ttl: CacheTtl) -> Option<Value> {
    let text = system.join("\n\n");
    let (frozen, snapshot) = split_snapshot(&text);
    prefix_blocks(frozen, snapshot, ttl)
}

/// The blocks of a system prompt with the Tier 0 text `frozen` and the
/// memory snapshot `snapshot`, or `None` when both are empty.
///
/// Tier 0 carries the breakpoint that keeps it for `ttl`. The snapshot
/// carries none. An empty part has no block. The Claude adapter passes an
/// empty snapshot when the snapshot goes in a message instead.
#[must_use]
pub fn prefix_blocks(frozen: &str, snapshot: &str, ttl: CacheTtl) -> Option<Value> {
    let mut blocks = Vec::with_capacity(2);
    if !frozen.is_empty() {
        blocks.push(json!({
            "type": "text",
            "text": frozen,
            "cache_control": ttl.mark(),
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
        system_blocks(system, CacheTtl::OneHour)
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
        assert!(system_blocks(&[], CacheTtl::OneHour).is_none());
        assert!(system_blocks(&[""], CacheTtl::OneHour).is_none());
    }

    #[test]
    fn the_breakpoint_keeps_tier_0_for_its_ttl() {
        use autumn_harvest_agent::memory::SnapshotAccess;
        let memory = snapshot(SnapshotAccess::Edit, "x");
        let prompt = format!("Be brief.\n\n{memory}");
        let long = system_blocks(&[&prompt], CacheTtl::OneHour).unwrap();
        assert_eq!(
            long[0]["cache_control"],
            serde_json::json!({"type": "ephemeral", "ttl": "1h"})
        );
        assert!(long[1].get("cache_control").is_none());
        let short = system_blocks(&[&prompt], CacheTtl::FiveMinutes).unwrap();
        assert_eq!(
            short[0]["cache_control"],
            serde_json::json!({"type": "ephemeral"}),
            "the five-minute mark is the one before the ttl existed"
        );
        assert_eq!(long[0]["text"], short[0]["text"]);
        assert_eq!(CacheTtl::default(), CacheTtl::OneHour);
    }

    #[test]
    fn a_memory_head_quoted_in_the_prompt_does_not_move_the_split() {
        use autumn_harvest_agent::memory::SnapshotAccess;
        let quoted = format!("Your notes start with {MEMORY_HEAD:?}.\n\n{MEMORY_HEAD} here too.");
        let memory = snapshot(SnapshotAccess::Edit, "x");
        let got = blocks(&[&format!("{quoted}\n\n{memory}")]);
        assert_eq!(got, vec![(quoted, true), (memory, false)]);
    }

    #[test]
    fn the_split_gives_tier_0_and_the_snapshot_that_the_blocks_hold() {
        use autumn_harvest_agent::memory::SnapshotAccess;
        let memory = snapshot(SnapshotAccess::Edit, "x");
        let prompt = format!("Be brief.\n\n{memory}");
        assert_eq!(split_snapshot(&prompt), ("Be brief.", memory.as_str()));
        assert_eq!(split_snapshot("Be brief."), ("Be brief.", ""));
        assert_eq!(split_snapshot(&memory), ("", memory.as_str()));
        assert_eq!(split_snapshot(""), ("", ""));
        // The quoted head stays in Tier 0, as in the blocks.
        let quoted = format!("Say {MEMORY_HEAD:?}.\n\n{MEMORY_HEAD} here too.");
        let prompt = format!("{quoted}\n\n{memory}");
        assert_eq!(split_snapshot(&prompt), (quoted.as_str(), memory.as_str()));
        // Tier 0 alone is one marked block, even when it quotes the head.
        let tier_0 = prefix_blocks(&quoted, "", CacheTtl::OneHour).unwrap();
        assert_eq!(tier_0.as_array().unwrap().len(), 1);
        assert_eq!(tier_0[0]["text"], quoted.as_str());
        assert!(prefix_blocks("", "", CacheTtl::OneHour).is_none());
    }

    #[test]
    fn a_request_with_tools_an_answer_or_a_draw_can_grow() {
        use autumn_harvest_agent::{ChatMessage, ChatRequest, ChatRole, DrawId, ToolDefinition};
        let one_shot = ChatRequest {
            messages: vec![
                ChatMessage::text(ChatRole::System, "Review this."),
                ChatMessage::text(ChatRole::User, "The plan."),
            ],
            tools: Vec::new(),
            max_tokens: None,
            temperature: None,
            draw: None,
        };
        assert!(!extendable(&one_shot));
        assert!(!converses(&one_shot));
        let mut tools = one_shot.clone();
        tools.tools.push(ToolDefinition {
            name: "x".into(),
            description: "Do x.".into(),
            input_schema: serde_json::json!({"type": "object"}),
        });
        assert!(extendable(&tools));
        assert!(converses(&tools));
        let mut answered = one_shot.clone();
        answered
            .messages
            .push(ChatMessage::text(ChatRole::Assistant, "Fine."));
        answered
            .messages
            .push(ChatMessage::text(ChatRole::User, "And now?"));
        assert!(extendable(&answered));
        assert!(converses(&answered));
        // A draw shares its prefix with its sibling draws, not with a
        // later message.
        let drawn = ChatRequest {
            draw: Some(DrawId::new(2)),
            ..one_shot
        };
        assert!(extendable(&drawn));
        assert!(!converses(&drawn));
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
            match system_blocks(&parts, CacheTtl::OneHour) {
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
                    // The blocks are the split, so the split is defined once.
                    let (frozen, memory) = split_snapshot(&text);
                    proptest::prop_assert_eq!(prefix_blocks(frozen, memory, CacheTtl::OneHour), Some(Value::Array(got)));
                }
                Some(other) => proptest::prop_assert!(false, "not an array: {other}"),
            }
        }
    }
}
