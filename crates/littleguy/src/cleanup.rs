//! A full memory block makes room (ADR `memory-makes-room`).
//!
//! - [`due`] names each block that needs room: a pass refused a fact for
//!   it, it is 90% full, or it takes too much of the context.
//! - [`section`] tells the assistant how to make room.
//! - [`Recorded`] records each entry that leaves a block before the edit
//!   applies, so no fact leaves without a record.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::sync::Arc;

use autumn_harvest_agent::AgentError;
use autumn_harvest_agent::memory::{EditKey, MemoryBlock, MemoryOp, MemoryScope, MemoryStore};
use autumn_harvest_agent::model::BoxFuture;
use littleguy_core::memory_room;
use littleguy_stores::SqliteStores;
use littleguy_stores::memory_left::Left;

/// The prefix of the key of one clean-up in `sent_reports`.
pub const KEY: &str = "cleanup:";

/// Why a block needs room.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// A pass refused a fact, because the block is full.
    Refused,
    /// The block holds 90% of its size or more.
    Full,
    /// The block holds more than a tenth of the context of the model.
    Context,
}

/// One block that needs room.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Due {
    /// The label of the block.
    pub label: String,
    /// The characters that its entries use.
    pub used: u64,
    /// Its size, in characters.
    pub limit: u64,
    /// Why it needs room.
    pub why: Why,
    /// The most characters that it holds after a clean-up.
    pub target: u64,
}

/// The label of the block that a refusal names, such as `memory` in
/// `memory block "memory" is full: ...`.
fn refused_block(reason: &str) -> Option<&str> {
    let (_, rest) = reason.split_once("memory block \"")?;
    let (label, rest) = rest.split_once('"')?;
    rest.starts_with(" is full").then_some(label)
}

/// Each block of `blocks` that needs room. `refusals` are the reasons of
/// the facts that passes refused. `context` is the context of the model in
/// characters, or 0 when it is not known.
#[must_use]
pub fn due(blocks: &[MemoryBlock], refusals: &[String], context: u64) -> Vec<Due> {
    let refused: BTreeSet<&str> = refusals
        .iter()
        .filter_map(|reason| refused_block(reason))
        .collect();
    blocks
        .iter()
        .filter_map(|block| {
            let used = block.used_chars() as u64;
            let limit = block.limit_chars as u64;
            // A block that holds nothing cannot make room.
            let why = if used == 0 {
                return None;
            } else if refused.contains(block.label.as_str()) {
                Why::Refused
            } else if memory_room::needs_room(used, limit, 0) {
                Why::Full
            } else if memory_room::needs_room(used, limit, context) {
                Why::Context
            } else {
                return None;
            };
            Some(Due {
                label: block.label.clone(),
                used,
                limit,
                why,
                target: memory_room::room_target(limit, context),
            })
        })
        .collect()
}

/// The key of one clean-up of `due` in `blocks`, after the passes
/// `refused_by` refused a fact. The same state gives the same key.
#[must_use]
pub fn key(due: &[Due], blocks: &[MemoryBlock], refused_by: &[String]) -> String {
    let mut state = String::new();
    for block in blocks
        .iter()
        .filter(|block| due.iter().any(|due| due.label == block.label))
    {
        let _ = writeln!(state, "{:?}", (&block.label, &block.entries));
    }
    for pass in refused_by {
        let _ = writeln!(state, "{pass:?}");
    }
    format!("{KEY}{:016x}", littleguy_core::fnv::fnv1a(&state))
}

/// Whether an entry of `blocks` has flow labels. A run reads every block,
/// so it takes these labels, and a note that it writes would lose them.
#[must_use]
pub fn labelled(blocks: &[MemoryBlock]) -> bool {
    blocks.iter().any(|block| !block.labels.is_empty())
}

/// What the assistant does to make room in `due`. `notes` says whether it
/// has the `note` tool, and `labelled` whether an entry has flow labels (see
/// [`labelled`]). With `alone`, the section ends with the reply line of a
/// tick.
#[must_use]
pub fn section(due: &[Due], notes: bool, labelled: bool, alone: bool) -> String {
    let mut text = String::from(
        "Your memory needs room. A full block refuses each new fact, and the pass then \
         keeps its episodes waiting.\n",
    );
    for block in due {
        let percent = u128::from(block.used) * 100 / u128::from(block.limit.max(1));
        let why = match block.why {
            Why::Refused => "A pass refused a fact because the block is full.",
            Why::Full => "It is nearly full.",
            Why::Context => "It takes too much of the context of the model.",
        };
        let _ = writeln!(
            text,
            "- Block \"{}\" holds {} of {} characters ({percent}%). {why} Bring it to {} \
             characters or less.",
            block.label, block.used, block.limit, block.target,
        );
    }
    text.push_str(
        "Make room with the memory tool:\n\
         1. Merge entries that say the same thing. Replace one entry with the merged text, \
         then remove the others.\n\
         2. Shorten each long entry to one line.\n",
    );
    if labelled {
        text.push_str(
            "An entry of this memory has flow labels. A note keeps no flow labels, so move \
             no detail into a note. Merge and shorten only.\n",
        );
    } else if notes {
        text.push_str(
            "3. Move detail that you do not need in each message into a note with the \
             note tool. Keep one line in the block that names the note.\n",
        );
    }
    text.push_str(
        "Do not remove a fact that you cannot merge, shorten or move. The owner sees each \
         entry that leaves a block.",
    );
    if alone {
        text.push_str(
            "\nReply with exactly HEARTBEAT_OK unless the owner should know something now.",
        );
    }
    text
}

/// A memory store that records each entry that leaves a block, before the
/// edit applies. The record goes into `memory_left` of `log`.
#[derive(Debug)]
pub struct Recorded {
    inner: Arc<dyn MemoryStore>,
    log: Arc<SqliteStores>,
}

impl Recorded {
    /// The store `inner`, recorded into `log`.
    #[must_use]
    pub fn new(inner: Arc<dyn MemoryStore>, log: Arc<SqliteStores>) -> Self {
        Self { inner, log }
    }

    /// The entry that `op` would take out of its block, from the blocks as
    /// they are now. `None` for an add or an edit that fails.
    async fn leaving(
        &self,
        scope: &MemoryScope,
        op: &MemoryOp,
        key: &EditKey,
        labels: &BTreeSet<String>,
    ) -> Result<Option<Left>, AgentError> {
        let replaced_by = match op {
            MemoryOp::Add { .. } => return Ok(None),
            MemoryOp::Replace { text, .. } => Some(text.trim().to_owned()),
            MemoryOp::Remove { .. } => None,
        };
        let blocks = self.inner.load(scope).await?;
        let mut after = blocks.clone();
        // The engine rules give the block after the edit. An edit that they
        // refuse takes nothing out.
        let Ok(after) = autumn_harvest_agent::memory::apply_to(&mut after, op, labels) else {
            return Ok(None);
        };
        let Some(before) = blocks.iter().find(|block| block.label == op.block()) else {
            return Ok(None);
        };
        let Some(entry) = before
            .entries
            .iter()
            .find(|entry| !after.entries.contains(entry))
        else {
            return Ok(None);
        };
        Ok(Some(Left {
            scope: scope.as_str().to_owned(),
            block: before.label.clone(),
            entry: entry.clone(),
            labels: before
                .labels
                .get(entry)
                .map(|labels| labels.iter().cloned().collect())
                .unwrap_or_default(),
            replaced_by,
            key: key.as_str().to_owned(),
            at_ms: jiff::Timestamp::now().as_millisecond(),
        }))
    }

    /// Whether the block of `left` holds its entry now.
    async fn holds(&self, scope: &MemoryScope, left: &Left) -> Result<bool, AgentError> {
        Ok(self
            .inner
            .load(scope)
            .await?
            .iter()
            .any(|block| block.label == left.block && block.entries.contains(&left.entry)))
    }

    /// Records the entry that `op` takes out, applies `op`, and forgets a
    /// record that is not true.
    async fn apply_recorded(
        &self,
        scope: &MemoryScope,
        op: MemoryOp,
        key: &EditKey,
        labels: &BTreeSet<String>,
    ) -> Result<MemoryBlock, AgentError> {
        let left = self.leaving(scope, &op, key, labels).await?;
        // The record comes first. A crash after it leaves a record of an
        // entry that is still in the block, never an entry with no record.
        let fresh = match &left {
            Some(left) => self.log.record_left(left)?,
            None => false,
        };
        let applied = self.inner.apply_labelled(scope, op, key, labels).await;
        // A failed edit takes nothing out, so its record goes, also the
        // record of an earlier attempt. A new record of an entry that is
        // still in the block goes too: a replay took nothing out.
        let false_record = match (&applied, &left) {
            (Err(_), _) => true,
            (Ok(_), Some(left)) if fresh => self.holds(scope, left).await?,
            (Ok(_), _) => false,
        };
        if false_record {
            self.log.forget_left(scope.as_str(), key.as_str())?;
        }
        applied
    }
}

impl MemoryStore for Recorded {
    fn load<'a>(
        &'a self,
        scope: &'a MemoryScope,
    ) -> BoxFuture<'a, Result<Vec<MemoryBlock>, AgentError>> {
        self.inner.load(scope)
    }

    fn apply<'a>(
        &'a self,
        scope: &'a MemoryScope,
        op: MemoryOp,
        key: &'a EditKey,
    ) -> BoxFuture<'a, Result<MemoryBlock, AgentError>> {
        Box::pin(async move { self.apply_recorded(scope, op, key, &BTreeSet::new()).await })
    }

    fn apply_labelled<'a>(
        &'a self,
        scope: &'a MemoryScope,
        op: MemoryOp,
        key: &'a EditKey,
        labels: &'a BTreeSet<String>,
    ) -> BoxFuture<'a, Result<MemoryBlock, AgentError>> {
        Box::pin(self.apply_recorded(scope, op, key, labels))
    }

    fn clear<'a>(&'a self, scope: &'a MemoryScope) -> BoxFuture<'a, Result<(), AgentError>> {
        self.inner.clear(scope)
    }

    fn ensure_block<'a>(
        &'a self,
        scope: &'a MemoryScope,
        block: MemoryBlock,
    ) -> BoxFuture<'a, Result<(), AgentError>> {
        self.inner.ensure_block(scope, block)
    }
}

/// The context of the model in characters, for `config`: the request cap,
/// or less when the window of the model is known. `window` is the window
/// that the daemon found at start. Without one, `[model] name` may name a
/// model of the table.
#[must_use]
pub fn context_of(config: &littleguy_core::Config, window: Option<crate::window::Window>) -> u64 {
    let window = window.map(|window| window.tokens).or_else(|| {
        config
            .model
            .name
            .as_deref()
            .and_then(memory_room::window_tokens)
    });
    let cap = config
        .request_cap(window)
        .unwrap_or(littleguy_core::compaction::DEFAULT_REQUEST_CAP);
    memory_room::context_chars(window.unwrap_or(0), cap)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use autumn_harvest_agent::memory::InMemoryMemoryStore;

    use super::*;

    fn block(label: &str, limit: usize, entries: &[&str]) -> MemoryBlock {
        let mut block = MemoryBlock::new(label, "notes", limit);
        block.entries = entries.iter().map(|entry| (*entry).to_owned()).collect();
        block
    }

    fn refusal(label: &str) -> String {
        format!(
            "memory block {label:?} is full: this edit needs 2300 of 2200 characters. Remove or \
             merge entries first."
        )
    }

    #[test]
    fn a_block_at_ninety_percent_is_due() {
        let blocks = [
            block("memory", 100, &["x".repeat(90).as_str()]),
            block("user", 100, &["y"]),
        ];
        assert_eq!(
            due(&blocks, &[], 0),
            vec![Due {
                label: String::from("memory"),
                used: 90,
                limit: 100,
                why: Why::Full,
                target: 70,
            }]
        );
    }

    #[test]
    fn a_refused_fact_makes_its_block_due_below_ninety_percent() {
        let blocks = [block("memory", 100, &["short"]), block("user", 100, &["y"])];
        let found = due(&blocks, &[refusal("memory")], 0);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].label, "memory");
        assert_eq!(found[0].why, Why::Refused);
    }

    #[test]
    fn a_refusal_of_an_empty_block_makes_no_clean_up() {
        // No clean-up can make room in a block that holds nothing.
        let blocks = [block("memory", 10, &[])];
        assert_eq!(due(&blocks, &[refusal("memory")], 0), Vec::new());
    }

    #[test]
    fn a_block_past_a_tenth_of_the_context_is_due() {
        let blocks = [block("memory", 1_000, &["x".repeat(101).as_str()])];
        let found = due(&blocks, &[], 1_000);
        assert_eq!(found[0].why, Why::Context);
        // A clean-up aims under a tenth of the context, not 70% of the size.
        assert_eq!(found[0].target, 70);
        assert!(!memory_room::needs_room(found[0].target, 1_000, 1_000));
        assert_eq!(due(&blocks, &[], 0), Vec::new(), "no context known");
    }

    #[test]
    fn a_labelled_entry_in_any_block_counts() {
        let memory = block("memory", 10, &["123456789"]);
        let mut user = block("user", 100, &["mark"]);
        assert!(!labelled(&[memory.clone(), user.clone()]));
        user.labels = BTreeMap::from([(
            String::from("mark"),
            BTreeSet::from([String::from("private")]),
        )]);
        assert!(labelled(&[memory, user]));
    }

    #[test]
    fn the_key_changes_with_the_entries_and_the_refusing_passes() {
        let blocks = [block("memory", 10, &["123456789"])];
        let found = due(&blocks, &[], 0);
        let first = key(&found, &blocks, &[]);
        assert!(first.starts_with(KEY));
        assert_eq!(first, key(&found, &blocks, &[]), "the same state");
        let other = [block("memory", 10, &["987654321"])];
        assert_ne!(first, key(&found, &other, &[]));
        assert_ne!(first, key(&found, &blocks, &[String::from("pass-2")]));
    }

    #[test]
    fn the_section_names_each_block_and_the_steps() {
        let found = [Due {
            label: String::from("memory"),
            used: 2_090,
            limit: 2_200,
            why: Why::Refused,
            target: 1_540,
        }];
        let text = section(&found, true, false, true);
        assert!(
            text.contains(
                "- Block \"memory\" holds 2090 of 2200 characters (95%). A pass refused a fact \
                 because the block is full. Bring it to 1540 characters or less.\n"
            ),
            "{text}"
        );
        assert!(text.contains("Merge entries that say the same thing."));
        assert!(text.contains("Shorten each long entry to one line."));
        assert!(text.contains("note tool"));
        assert!(text.contains("The owner sees each entry that leaves a block."));
        assert!(text.ends_with("unless the owner should know something now."));
        let inside = section(&found, true, false, false);
        assert!(
            !inside.contains("HEARTBEAT_OK"),
            "the reflection has its own reply line"
        );
    }

    #[test]
    fn a_labelled_block_or_no_note_tool_moves_no_detail() {
        let found = [Due {
            label: String::from("memory"),
            used: 95,
            limit: 100,
            why: Why::Full,
            target: 70,
        }];
        let text = section(&found, true, true, true);
        assert!(!text.contains("note tool"), "{text}");
        assert!(text.contains("A note keeps no flow labels"));
        assert!(!section(&found, false, false, true).contains("note tool"));
    }

    fn recorded() -> (Recorded, Arc<SqliteStores>) {
        let log = Arc::new(SqliteStores::open_in_memory().unwrap());
        let inner = Arc::new(InMemoryMemoryStore::new());
        (Recorded::new(inner, Arc::clone(&log)), log)
    }

    fn add(text: &str) -> MemoryOp {
        MemoryOp::Add {
            block: String::from("memory"),
            text: text.to_owned(),
        }
    }

    fn remove(old: &str) -> MemoryOp {
        MemoryOp::Remove {
            block: String::from("memory"),
            old: old.to_owned(),
        }
    }

    fn private() -> BTreeSet<String> {
        BTreeSet::from([String::from("private")])
    }

    #[tokio::test]
    async fn a_remove_and_a_replace_record_the_entry_with_its_labels() {
        let (store, log) = recorded();
        let scope = MemoryScope::new("agent:assistant/mark");
        store
            .apply_labelled(
                &scope,
                add("mark likes tea"),
                &EditKey::new("k1"),
                &private(),
            )
            .await
            .unwrap();
        store
            .apply(&scope, add("mark lives in Ohio"), &EditKey::new("k2"))
            .await
            .unwrap();
        assert_eq!(
            log.memory_left(10).unwrap(),
            Vec::new(),
            "an add takes nothing out"
        );
        let replace = MemoryOp::Replace {
            block: String::from("memory"),
            old: String::from("tea"),
            text: String::from("mark likes green tea"),
        };
        store
            .apply(&scope, replace, &EditKey::new("k3"))
            .await
            .unwrap();
        store
            .apply(&scope, remove("Ohio"), &EditKey::new("k4"))
            .await
            .unwrap();
        let kept = log.memory_left(10).unwrap();
        assert_eq!(kept.len(), 2);
        assert_eq!(kept[1].entry, "mark likes tea");
        assert_eq!(kept[1].labels, vec![String::from("private")]);
        assert_eq!(kept[1].replaced_by.as_deref(), Some("mark likes green tea"));
        assert_eq!(kept[1].key, "k3");
        assert_eq!(kept[1].scope, scope.as_str());
        assert_eq!(kept[0].entry, "mark lives in Ohio");
        assert_eq!(kept[0].replaced_by, None);
        // The merged entry keeps the labels of the entry that it replaced.
        let blocks = store.load(&scope).await.unwrap();
        assert_eq!(
            blocks[0].labels.get("mark likes green tea"),
            Some(&private())
        );
    }

    #[tokio::test]
    async fn a_failed_edit_leaves_no_record() {
        let (store, log) = recorded();
        let scope = MemoryScope::new("s");
        store
            .apply(&scope, add("tea a"), &EditKey::new("k1"))
            .await
            .unwrap();
        store
            .apply(&scope, add("tea b"), &EditKey::new("k2"))
            .await
            .unwrap();
        // Two entries match, so the store refuses the remove.
        assert!(
            store
                .apply(&scope, remove("tea"), &EditKey::new("k3"))
                .await
                .is_err()
        );
        assert!(
            store
                .apply(&scope, remove("milk"), &EditKey::new("k4"))
                .await
                .is_err()
        );
        assert_eq!(log.memory_left(10).unwrap(), Vec::new());
    }

    #[tokio::test]
    async fn a_retried_edit_records_once() {
        let (store, log) = recorded();
        let scope = MemoryScope::new("s");
        store
            .apply(&scope, add("tea a"), &EditKey::new("k1"))
            .await
            .unwrap();
        store
            .apply(&scope, add("tea b"), &EditKey::new("k2"))
            .await
            .unwrap();
        store
            .apply(&scope, remove("tea a"), &EditKey::new("k3"))
            .await
            .unwrap();
        // The retry changes nothing in the store, and the record holds.
        store
            .apply(&scope, remove("tea"), &EditKey::new("k3"))
            .await
            .unwrap();
        let kept = log.memory_left(10).unwrap();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].entry, "tea a");
        let blocks = store.load(&scope).await.unwrap();
        assert_eq!(blocks[0].entries, vec![String::from("tea b")]);
    }

    #[tokio::test]
    async fn a_failed_retry_forgets_the_record_of_its_first_attempt() {
        let (store, log) = recorded();
        let scope = MemoryScope::new("s");
        for (key, text) in [("k1", "tea a"), ("k2", "tea b")] {
            store
                .apply(&scope, add(text), &EditKey::new(key))
                .await
                .unwrap();
        }
        // The first attempt recorded, then stopped before its edit.
        let first = Left {
            scope: String::from("s"),
            block: String::from("memory"),
            entry: String::from("tea a"),
            labels: Vec::new(),
            replaced_by: None,
            key: String::from("k3"),
            at_ms: 1,
        };
        assert!(log.record_left(&first).unwrap());
        // The retry matches two entries now, and fails.
        assert!(
            store
                .apply(&scope, remove("tea"), &EditKey::new("k3"))
                .await
                .is_err()
        );
        assert_eq!(log.memory_left(10).unwrap(), Vec::new());
    }

    #[tokio::test]
    async fn a_replay_that_takes_nothing_out_keeps_no_record() {
        let (store, log) = recorded();
        let scope = MemoryScope::new("s");
        let same = MemoryOp::Replace {
            block: String::from("memory"),
            old: String::from("tea"),
            text: String::from("mark likes tea"),
        };
        store
            .apply(&scope, add("mark likes tea"), &EditKey::new("k1"))
            .await
            .unwrap();
        store
            .apply(&scope, same.clone(), &EditKey::new("k2"))
            .await
            .unwrap();
        let green = MemoryOp::Replace {
            block: String::from("memory"),
            old: String::from("tea"),
            text: String::from("mark likes green tea"),
        };
        store
            .apply(&scope, green, &EditKey::new("k3"))
            .await
            .unwrap();
        // A replay of k2 matches the new entry. The store answers from its
        // first run and changes nothing, so no record is made.
        store
            .apply(&scope, same, &EditKey::new("k2"))
            .await
            .unwrap();
        let left: Vec<String> = log
            .memory_left(10)
            .unwrap()
            .into_iter()
            .map(|left| left.entry)
            .collect();
        assert_eq!(left, vec![String::from("mark likes tea")]);
        assert_eq!(
            store.load(&scope).await.unwrap()[0].entries,
            vec![String::from("mark likes green tea")]
        );
    }

    #[tokio::test]
    async fn the_record_holds_each_entry_that_left_the_block() {
        // A property in small: after any edits, each entry that was once in
        // the block is still there or has a record.
        let (store, log) = recorded();
        let scope = MemoryScope::new("s");
        let ops = [
            add("a1"),
            add("b2"),
            add("c3"),
            remove("b2"),
            MemoryOp::Replace {
                block: String::from("memory"),
                old: String::from("a1"),
                text: String::from("a1 and c3"),
            },
            remove("c3"),
        ];
        let mut seen = BTreeSet::new();
        for (n, op) in ops.into_iter().enumerate() {
            if let MemoryOp::Add { text, .. } | MemoryOp::Replace { text, .. } = &op {
                seen.insert(text.clone());
            }
            let _ = store
                .apply(&scope, op, &EditKey::new(format!("k{n}")))
                .await;
        }
        let now = store.load(&scope).await.unwrap()[0].entries.clone();
        let left: Vec<String> = log
            .memory_left(10)
            .unwrap()
            .into_iter()
            .map(|left| left.entry)
            .collect();
        for entry in seen {
            assert!(
                now.contains(&entry) || left.contains(&entry),
                "{entry} left with no record"
            );
        }
    }

    #[test]
    fn the_context_follows_the_cap_and_the_model() {
        let mut config = littleguy_core::Config::parse("owner = \"mark\"").unwrap();
        assert_eq!(
            context_of(&config, None),
            littleguy_core::compaction::DEFAULT_REQUEST_CAP
        );
        config.model.name = Some(String::from("claude-sonnet-4-5"));
        // The cap follows the window at three bytes a token, under the four
        // characters a token of the window.
        assert_eq!(context_of(&config, None), 600_000);
        config.max_request_bytes = Some(500_000);
        assert_eq!(context_of(&config, None), 500_000);
        config.max_request_bytes = None;
        let found = crate::window::Window {
            tokens: 64_000,
            source: crate::window::Source::OpenRouter,
        };
        assert_eq!(
            context_of(&config, Some(found)),
            192_000,
            "the found window wins"
        );
    }
}
