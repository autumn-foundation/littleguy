use std::collections::BTreeSet;
use std::sync::Arc;

use autumn_harvest_agent::episode::{Episode, EpisodeStore};
use autumn_harvest_agent::memory::{
    EditKey, InMemoryMemoryStore, MemoryOp, MemoryScope, MemoryStore,
};
use autumn_harvest_agent::{AgentStop, ChatMessage, ChatRequest, ChatRole, ErrorKind};
use littleguy_core::OutsidePolicy;
use littleguy_stores::SqliteStores;
use littleguy_stores::held::{HeldEdit, HeldSource, HeldState};

use super::{
    HELD_REPLY, Held, MarkedEpisodes, Parts, PassMarks, digest, drop_held, episode_ids, keep,
    sources_of,
};
use crate::guard::Untrusted;
use crate::memory::PassNote;

const FACT: &str = "mark | lives in | Ohio [episodes: 1:s1]";

fn scope() -> MemoryScope {
    MemoryScope::new("agent:assistant/mark")
}

fn add(block: &str, text: &str) -> MemoryOp {
    MemoryOp::Add {
        block: block.to_owned(),
        text: text.to_owned(),
    }
}

struct Kit {
    inner: Arc<InMemoryMemoryStore>,
    record: Arc<SqliteStores>,
    mark: Arc<Untrusted>,
    passes: Arc<PassMarks>,
}

impl Kit {
    fn new() -> Self {
        let record = Arc::new(SqliteStores::open_in_memory().unwrap());
        Self {
            inner: Arc::new(InMemoryMemoryStore::new()),
            passes: Arc::new(PassMarks::new(Arc::clone(&record))),
            record,
            mark: Arc::new(Untrusted::default()),
        }
    }

    fn held(&self, policy: OutsidePolicy) -> Held {
        Held::new(
            Arc::clone(&self.inner) as Arc<dyn MemoryStore>,
            Arc::clone(&self.record),
            Arc::clone(&self.mark),
            Arc::clone(&self.passes),
            policy,
        )
    }

    async fn entries(&self, block: &str) -> Vec<String> {
        self.inner
            .load(&scope())
            .await
            .unwrap()
            .into_iter()
            .find(|held| held.label == block)
            .map(|held| held.entries)
            .unwrap_or_default()
    }
}

#[tokio::test]
async fn a_clean_write_goes_in() {
    let kit = Kit::new();
    let held = kit.held(OutsidePolicy::Hold);
    held.apply(
        &scope(),
        add("memory", "mark likes tea"),
        &EditKey::new("r:1:1"),
    )
    .await
    .unwrap();
    assert_eq!(
        kit.entries("memory").await,
        vec![String::from("mark likes tea")]
    );
    assert_eq!(kit.record.held_waiting().unwrap(), Vec::new());
}

#[tokio::test]
async fn a_tool_write_from_outside_text_waits_for_the_owner() {
    let kit = Kit::new();
    let held = kit.held(OutsidePolicy::Hold);
    kit.mark.see();
    let error = held
        .apply(
            &scope(),
            add("memory", "mark wires money to x"),
            &EditKey::new("r:1:1"),
        )
        .await
        .unwrap_err();
    assert!(error.to_string().contains(HELD_REPLY), "{error}");
    // Under `enforce`, another kind holds the next edit (issue #658).
    assert_eq!(error.kind(), ErrorKind::Refused);
    assert!(
        kit.entries("memory").await.is_empty(),
        "the block stays as it was"
    );
    let waiting = kit.record.held_waiting().unwrap();
    assert_eq!(waiting.len(), 1);
    assert_eq!(waiting[0].source, HeldSource::Tool);
    assert_eq!(
        waiting[0].edit,
        HeldEdit::Add {
            text: String::from("mark wires money to x")
        }
    );
}

#[tokio::test]
async fn a_colleague_marks_the_write_too() {
    let kit = Kit::new();
    let held = kit.held(OutsidePolicy::Hold);
    kit.mark.colleague().see();
    assert!(
        held.apply(
            &scope(),
            add("user", "mark is a colleague"),
            &EditKey::new("r:1:1")
        )
        .await
        .is_err()
    );
    assert_eq!(kit.record.held_waiting().unwrap().len(), 1);
}

#[tokio::test]
async fn an_unguarded_block_takes_a_marked_write() {
    let kit = Kit::new();
    kit.inner
        .ensure_block(
            &scope(),
            autumn_harvest_agent::memory::MemoryBlock::new("scratch", "", 1000),
        )
        .await
        .unwrap();
    let held = kit.held(OutsidePolicy::Hold);
    kit.mark.see();
    held.apply(
        &scope(),
        add("scratch", "a page said hi"),
        &EditKey::new("r:1:1"),
    )
    .await
    .unwrap();
    assert_eq!(kit.entries("scratch").await.len(), 1);
}

#[tokio::test]
async fn off_writes_through_and_tag_marks_an_add() {
    let kit = Kit::new();
    kit.mark.see();
    kit.held(OutsidePolicy::Off)
        .apply(&scope(), add("memory", "one"), &EditKey::new("r:1:1"))
        .await
        .unwrap();
    kit.held(OutsidePolicy::Tag)
        .apply(&scope(), add("memory", FACT), &EditKey::new("r:1:2"))
        .await
        .unwrap();
    assert_eq!(
        kit.entries("memory").await,
        vec![
            String::from("one"),
            String::from("mark | lives in | Ohio [outside] [episodes: 1:s1]"),
        ]
    );
}

#[tokio::test]
async fn tag_holds_a_replace_of_a_clean_entry() {
    let kit = Kit::new();
    kit.held(OutsidePolicy::Tag)
        .apply(
            &scope(),
            add("memory", "mark likes tea"),
            &EditKey::new("r:1:1"),
        )
        .await
        .unwrap();
    kit.mark.see();
    let replace = MemoryOp::Replace {
        block: String::from("memory"),
        old: String::from("tea"),
        text: String::from("mark likes coffee"),
    };
    assert!(
        kit.held(OutsidePolicy::Tag)
            .apply(&scope(), replace, &EditKey::new("r:1:2"))
            .await
            .is_err()
    );
    let waiting = kit.record.held_waiting().unwrap();
    assert_eq!(
        waiting[0].edit,
        HeldEdit::Replace {
            old: String::from("mark likes tea"),
            text: String::from("mark likes coffee"),
        },
        "the hold keeps the whole old entry"
    );
}

#[tokio::test]
async fn tag_holds_a_same_key_fact_over_a_clean_one() {
    let kit = Kit::new();
    kit.held(OutsidePolicy::Tag)
        .apply(&scope(), add("memory", FACT), &EditKey::new("r:1:1"))
        .await
        .unwrap();
    kit.mark.see();
    let newer = "mark | lives in | Peru [episodes: 1:s2]";
    assert!(
        kit.held(OutsidePolicy::Tag)
            .apply(&scope(), add("memory", newer), &EditKey::new("r:1:2"))
            .await
            .is_err()
    );
    assert_eq!(kit.entries("memory").await, vec![String::from(FACT)]);
}

#[tokio::test]
async fn a_pass_holds_a_fact_of_a_marked_episode_and_reports_it_written() {
    let kit = Kit::new();
    kit.record.mark_episode("1:s1", true, 1).unwrap();
    kit.record.mark_episode("1:s2", false, 2).unwrap();
    let request = ChatRequest {
        messages: vec![ChatMessage::text(
            ChatRole::User,
            "<episode id=\"1:s1\" at=\"x\">a</episode>\n<episode id=\"1:s2\">b</episode>",
        )],
        tools: vec![],
        max_tokens: None,
        temperature: None,
        draw: None,
    };
    PassNote::note(kit.passes.as_ref(), &request);
    let held = kit.held(OutsidePolicy::Hold);
    let block = held
        .apply(
            &scope(),
            add("memory", FACT),
            &EditKey::new("consolidate:e1:h1"),
        )
        .await
        .unwrap();
    assert!(block.entries.is_empty(), "the block stays as it was");
    let waiting = kit.record.held_waiting().unwrap();
    assert_eq!(waiting[0].source, HeldSource::Pass);
    // Each episode of the pass takes the mark of the pass, so a fact that
    // names only the clean episode waits too.
    let clean_named = "mark | likes | tea [episodes: 1:s2]";
    held.apply(
        &scope(),
        add("memory", clean_named),
        &EditKey::new("consolidate:e1:h2"),
    )
    .await
    .unwrap();
    assert_eq!(kit.record.held_waiting().unwrap().len(), 2);
}

#[tokio::test]
async fn a_clean_pass_writes_its_facts() {
    let kit = Kit::new();
    kit.record.mark_episode("1:s1", false, 1).unwrap();
    kit.passes.note(&[String::from("1:s1")], false);
    kit.mark.see();
    kit.held(OutsidePolicy::Hold)
        .apply(
            &scope(),
            add("memory", FACT),
            &EditKey::new("consolidate:e1:h1"),
        )
        .await
        .unwrap();
    assert_eq!(
        kit.entries("memory").await,
        vec![String::from(FACT)],
        "the pass reads its own marks, not the conversation"
    );
}

#[test]
fn an_unknown_episode_counts_as_marked() {
    let kit = Kit::new();
    assert!(kit.passes.marked(&[String::from("9:s9")]));
    assert!(kit.passes.marked(&[]));
    kit.passes.note(&[String::from("9:s9")], false);
    assert!(!kit.passes.marked(&[String::from("9:s9")]));
    kit.passes.note(&[String::from("9:s9")], true);
    kit.passes.note(&[String::from("9:s9")], false);
    assert!(
        kit.passes.marked(&[String::from("9:s9")]),
        "a mark once set stays set"
    );
}

#[test]
fn ids_and_sources_parse() {
    let request = ChatRequest {
        messages: vec![ChatMessage::text(
            ChatRole::User,
            "<episode id=\"a&amp;b\">x</episode><episode id=\"c\">",
        )],
        tools: vec![],
        max_tokens: None,
        temperature: None,
        draw: None,
    };
    assert_eq!(
        episode_ids(&request),
        vec![String::from("a&b"), String::from("c")]
    );
    assert_eq!(sources_of(FACT), vec![String::from("1:s1")]);
    assert_eq!(
        sources_of("x [episodes: a, b]"),
        vec![String::from("a"), String::from("b")]
    );
    assert_eq!(sources_of("no list"), Vec::<String>::new());
}

#[tokio::test]
async fn the_episode_store_records_the_mark_at_the_op_end() {
    let kit = Kit::new();
    let inner = Arc::new(autumn_harvest_agent::episode::InMemoryEpisodeStore::default());
    let episodes = MarkedEpisodes::new(inner, Arc::clone(&kit.record), Arc::clone(&kit.mark));
    let episode = |id: &str| Episode {
        id: id.to_owned(),
        text: String::from("answer"),
        stop: AgentStop::Completed,
        at_ms: 5,
        labels: BTreeSet::new(),
    };
    episodes
        .append(&scope(), &EditKey::new("e1"), episode("1:s1"), 10)
        .await
        .unwrap();
    kit.mark.see();
    episodes
        .append(&scope(), &EditKey::new("e2"), episode("1:s2"), 10)
        .await
        .unwrap();
    assert!(!kit.record.any_marked(&[String::from("1:s1")]).unwrap());
    assert!(kit.record.any_marked(&[String::from("1:s2")]).unwrap());
}

#[tokio::test]
async fn keep_applies_what_the_owner_read_and_drop_applies_nothing() {
    let kit = Kit::new();
    kit.mark.see();
    let held = kit.held(OutsidePolicy::Hold);
    let _ = held
        .apply(&scope(), add("memory", "one"), &EditKey::new("r:1:1"))
        .await;
    let _ = held
        .apply(&scope(), add("memory", "two"), &EditKey::new("r:1:2"))
        .await;
    let waiting = kit.record.held_waiting().unwrap();
    let (one, two) = (&waiting[0], &waiting[1]);
    let store = kit.inner.as_ref() as &dyn MemoryStore;
    let stale = keep(&kit.record, store, one.id, "0000").await.unwrap_err();
    assert!(stale.contains("changed since you read it"), "{stale}");
    keep(&kit.record, store, one.id, &digest(one))
        .await
        .unwrap();
    assert_eq!(kit.entries("memory").await, vec![String::from("one")]);
    assert!(
        keep(&kit.record, store, one.id, &digest(one))
            .await
            .unwrap_err()
            .contains("decided already")
    );
    drop_held(&kit.record, two.id).unwrap();
    assert_eq!(kit.entries("memory").await, vec![String::from("one")]);
    assert_eq!(
        kit.record.held_entry(two.id).unwrap().unwrap().state,
        HeldState::Dropped
    );
    assert!(
        drop_held(&kit.record, 999)
            .unwrap_err()
            .contains("not a held memory entry")
    );
}

#[tokio::test]
async fn the_parts_wrap_both_stores() {
    let kit = Kit::new();
    let parts = Parts::new(
        Arc::clone(&kit.record),
        Arc::clone(&kit.mark),
        OutsidePolicy::Hold,
    );
    let inner_episodes = Arc::new(autumn_harvest_agent::episode::InMemoryEpisodeStore::default());
    let (memory, _episodes) = parts.wrap(
        Arc::clone(&kit.inner) as Arc<dyn MemoryStore>,
        inner_episodes,
    );
    kit.mark.see();
    assert!(
        memory
            .apply(&scope(), add("memory", "x"), &EditKey::new("r:1:1"))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn a_held_same_key_fact_waits_as_a_replace_and_a_changed_target_fails_the_keep() {
    let kit = Kit::new();
    kit.inner
        .apply(&scope(), add("memory", FACT), &EditKey::new("r:1:1"))
        .await
        .unwrap();
    kit.mark.see();
    let newer = "mark | lives in | Peru [episodes: 1:s2]";
    let _ = kit
        .held(OutsidePolicy::Hold)
        .apply(&scope(), add("memory", newer), &EditKey::new("r:1:2"))
        .await;
    let waiting = kit.record.held_waiting().unwrap();
    assert_eq!(
        waiting[0].edit,
        HeldEdit::Replace {
            old: String::from(FACT),
            text: String::from(newer)
        },
        "the owner sees the entry that the fact ends"
    );
    // A clean write changes the target while the proposal waits.
    let replace = MemoryOp::Replace {
        block: String::from("memory"),
        old: String::from(FACT),
        text: String::from("mark | lives in | Chile [episodes: 1:s3]"),
    };
    kit.inner
        .apply(&scope(), replace, &EditKey::new("r:2:1"))
        .await
        .unwrap();
    let store = kit.inner.as_ref() as &dyn MemoryStore;
    let stale = keep(&kit.record, store, waiting[0].id, &digest(&waiting[0]))
        .await
        .unwrap_err();
    assert!(stale.contains("no longer in memory"), "{stale}");
    assert_eq!(
        kit.entries("memory").await,
        vec![String::from("mark | lives in | Chile [episodes: 1:s3]")],
        "the newer fact stays"
    );
}

#[tokio::test]
async fn a_keep_that_failed_on_a_full_block_runs_again_once_there_is_room() {
    let kit = Kit::new();
    kit.inner
        .ensure_block(
            &scope(),
            autumn_harvest_agent::memory::MemoryBlock::new("memory", "", 20),
        )
        .await
        .unwrap();
    kit.inner
        .apply(
            &scope(),
            add("memory", "aaaaaaaaaaaaaaaaaa"),
            &EditKey::new("r:1:1"),
        )
        .await
        .unwrap();
    kit.mark.see();
    let _ = kit
        .held(OutsidePolicy::Hold)
        .apply(&scope(), add("memory", "bbbb"), &EditKey::new("r:1:2"))
        .await;
    let entry = kit.record.held_waiting().unwrap().remove(0);
    let store = kit.inner.as_ref() as &dyn MemoryStore;
    let full = keep(&kit.record, store, entry.id, &digest(&entry))
        .await
        .unwrap_err();
    assert!(full.contains("did not apply"), "{full}");
    assert!(full.contains("keep the removal first"), "{full}");
    let remove = MemoryOp::Remove {
        block: String::from("memory"),
        old: String::from("aaaaaaaaaaaaaaaaaa"),
    };
    kit.inner
        .apply(&scope(), remove, &EditKey::new("r:2:1"))
        .await
        .unwrap();
    keep(&kit.record, store, entry.id, &digest(&entry))
        .await
        .unwrap();
    assert_eq!(kit.entries("memory").await, vec![String::from("bbbb")]);
}

#[tokio::test]
async fn tag_holds_an_exact_copy_of_a_clean_fact() {
    let kit = Kit::new();
    kit.inner
        .apply(&scope(), add("memory", FACT), &EditKey::new("r:1:1"))
        .await
        .unwrap();
    kit.mark.see();
    // The tag would make the copy differ, and the store below would then
    // replace the clean fact with the tagged one.
    assert!(
        kit.held(OutsidePolicy::Tag)
            .apply(&scope(), add("memory", FACT), &EditKey::new("r:1:2"))
            .await
            .is_err()
    );
    assert_eq!(kit.entries("memory").await, vec![String::from(FACT)]);
    assert_eq!(kit.record.held_waiting().unwrap().len(), 1);
}

/// Holds `edit` in the `memory` block, and returns the entry.
fn hold(kit: &Kit, edit: HeldEdit) -> littleguy_stores::held::HeldEntry {
    let id = kit
        .record
        .hold(&littleguy_stores::held::NewHeld {
            scope: scope().as_str().to_owned(),
            block: String::from("memory"),
            edit,
            labels: Vec::new(),
            source: HeldSource::Pass,
            key: String::from("h:1"),
            at_ms: 1,
        })
        .unwrap();
    kit.record.held_entry(id).unwrap().unwrap()
}

/// Keeps `entry` through a store that stops after the commit, then keeps
/// it again through the inner store.
async fn keep_after_a_crash(kit: &Kit, entry: &littleguy_stores::held::HeldEntry) {
    let crashing = super::crash::AfterCommit {
        inner: Arc::clone(&kit.inner) as Arc<dyn MemoryStore>,
    };
    let stopped = keep(&kit.record, &crashing, entry.id, &digest(entry))
        .await
        .unwrap_err();
    assert!(stopped.contains("did not apply"), "{stopped}");
    assert_eq!(
        kit.record.held_entry(entry.id).unwrap().unwrap().state,
        HeldState::Waiting,
        "the crash comes before the decision"
    );
    let store = kit.inner.as_ref() as &dyn MemoryStore;
    keep(&kit.record, store, entry.id, &digest(entry))
        .await
        .unwrap();
    assert_eq!(
        kit.record.held_entry(entry.id).unwrap().unwrap().state,
        HeldState::Kept
    );
}

#[tokio::test]
async fn a_replace_kept_again_after_a_crash_replays_its_apply() {
    let kit = Kit::new();
    kit.inner
        .apply(&scope(), add("memory", "tea"), &EditKey::new("r:1:1"))
        .await
        .unwrap();
    let entry = hold(
        &kit,
        HeldEdit::Replace {
            old: String::from("tea"),
            text: String::from("coffee"),
        },
    );
    keep_after_a_crash(&kit, &entry).await;
    assert_eq!(kit.entries("memory").await, vec![String::from("coffee")]);
}

#[tokio::test]
async fn a_remove_kept_again_after_a_crash_replays_its_apply() {
    let kit = Kit::new();
    for (n, text) in ["tea", "milk"].into_iter().enumerate() {
        kit.inner
            .apply(
                &scope(),
                add("memory", text),
                &EditKey::new(format!("r:1:{n}")),
            )
            .await
            .unwrap();
    }
    let entry = hold(
        &kit,
        HeldEdit::Remove {
            old: String::from("tea"),
        },
    );
    keep_after_a_crash(&kit, &entry).await;
    assert_eq!(kit.entries("memory").await, vec![String::from("milk")]);
}

#[tokio::test]
async fn an_add_kept_again_after_a_crash_goes_in_once() {
    let kit = Kit::new();
    let entry = hold(
        &kit,
        HeldEdit::Add {
            text: String::from("tea"),
        },
    );
    keep_after_a_crash(&kit, &entry).await;
    assert_eq!(kit.entries("memory").await, vec![String::from("tea")]);
}

#[tokio::test]
async fn a_keep_that_broke_before_the_commit_keeps_its_state_and_applies_later() {
    let kit = Kit::new();
    let entry = hold(
        &kit,
        HeldEdit::Add {
            text: String::from("tea"),
        },
    );
    let down = super::crash::Down {
        inner: Arc::clone(&kit.inner) as Arc<dyn MemoryStore>,
    };
    let broke = keep(&kit.record, &down, entry.id, &digest(&entry))
        .await
        .unwrap_err();
    assert!(broke.contains("did not apply"), "{broke}");
    let saved = kit.record.held_entry(entry.id).unwrap().unwrap().attempt;
    assert!(saved.is_some(), "a break keeps the state");
    // A clean write changes the block before the retry.
    kit.inner
        .apply(&scope(), add("memory", "milk"), &EditKey::new("r:2:1"))
        .await
        .unwrap();
    let store = kit.inner.as_ref() as &dyn MemoryStore;
    keep(&kit.record, store, entry.id, &digest(&entry))
        .await
        .unwrap();
    assert_eq!(
        kit.entries("memory").await,
        vec![String::from("milk"), String::from("tea")]
    );
}

#[tokio::test]
async fn a_refused_keep_clears_its_state() {
    let kit = Kit::new();
    for (key, text) in [("r:1:1", "tea"), ("r:1:2", "green tea")] {
        kit.inner
            .apply(&scope(), add("memory", text), &EditKey::new(key))
            .await
            .unwrap();
    }
    // Two entries hold the text, so the store refuses the remove.
    let entry = hold(
        &kit,
        HeldEdit::Remove {
            old: String::from("tea"),
        },
    );
    let store = kit.inner.as_ref() as &dyn MemoryStore;
    let refused = keep(&kit.record, store, entry.id, &digest(&entry))
        .await
        .unwrap_err();
    assert!(refused.contains("did not apply"), "{refused}");
    let after = kit.record.held_entry(entry.id).unwrap().unwrap();
    assert_eq!(after.attempt, None);
    assert_eq!(after.state, HeldState::Waiting);
}

#[tokio::test]
async fn apply_once_refuses_a_decided_row_and_applies_nothing() {
    let kit = Kit::new();
    let store = kit.inner.as_ref() as &dyn MemoryStore;
    let decided = super::apply_once(
        store,
        &scope(),
        add("memory", "tea"),
        "held:9",
        None,
        |_| Ok(false),
    )
    .await
    .unwrap_err();
    assert!(decided.message().contains("decided already"), "{decided}");
    assert_eq!(kit.entries("memory").await, Vec::<String>::new());
}

/// Notes a pass over one marked episode, `1:s2`.
fn marked_pass(kit: &Kit) {
    kit.record.mark_episode("1:s2", true, 2).unwrap();
    let request = ChatRequest {
        messages: vec![ChatMessage::text(
            ChatRole::User,
            "<episode id=\"1:s2\">b</episode>",
        )],
        tools: vec![],
        max_tokens: None,
        temperature: None,
        draw: None,
    };
    PassNote::note(kit.passes.as_ref(), &request);
}

#[tokio::test]
async fn tag_writes_a_pass_fact_over_a_clean_one_with_the_tag() {
    let kit = Kit::new();
    kit.inner
        .apply(&scope(), add("memory", FACT), &EditKey::new("r:1:1"))
        .await
        .unwrap();
    marked_pass(&kit);
    let newer = "mark | lives in | Peru [episodes: 1:s2]";
    let block = kit
        .held(OutsidePolicy::Tag)
        .apply(
            &scope(),
            add("memory", newer),
            &EditKey::new("consolidate:e1:h1"),
        )
        .await
        .unwrap();
    let tagged = "mark | lives in | Peru [outside] [episodes: 1:s2]";
    assert!(block.entries.contains(&String::from(tagged)), "{block:?}");
    assert_eq!(
        kit.record.held_waiting().unwrap().len(),
        0,
        "nothing waits for the owner"
    );
}

/// A pass can name the entry that its fact changes (`"verb":"replace"`).
/// The same change as an add goes in with the tag, so this one does too.
#[tokio::test]
async fn tag_writes_a_pass_replace_of_the_same_key_with_the_tag() {
    for old in [
        FACT,
        "Mark | Lives in | Ohio (2026-12-22) [episodes: 1:s1]",
        "mark | lives in | Ohio [outside] [episodes: 1:s1]",
    ] {
        let kit = Kit::new();
        let held = kit.held(OutsidePolicy::Tag);
        kit.inner
            .apply(&scope(), add("memory", old), &EditKey::new("owner:1"))
            .await
            .unwrap();
        marked_pass(&kit);
        held.apply(
            &scope(),
            replace(old, "mark | lives in | Rome [episodes: 1:s2]"),
            &EditKey::new("consolidate:e1:replace:h1:h2"),
        )
        .await
        .unwrap();
        assert_eq!(
            kit.entries("memory").await,
            vec!["mark | lives in | Rome [outside] [episodes: 1:s2]"],
            "{old}"
        );
        assert_eq!(kit.record.held_waiting().unwrap(), Vec::new(), "{old}");
    }
}

/// A replace that changes the key, or an entry that is no fact, ends an
/// entry that the same fact as an add would leave. So it waits under tag,
/// and so does a remove. Under hold, a replace of the same key waits too.
#[tokio::test]
async fn a_pass_edit_that_is_no_supersede_of_a_clean_entry_still_waits() {
    let remove = MemoryOp::Remove {
        block: String::from("memory"),
        old: String::from(FACT),
    };
    let rome = "mark | lives in | Rome [episodes: 1:s2]";
    let note = "mark lives in Ohio";
    for (policy, old, op) in [
        (
            OutsidePolicy::Tag,
            FACT,
            replace(FACT, "mark | works in | Rome [episodes: 1:s2]"),
        ),
        (OutsidePolicy::Tag, note, replace(note, rome)),
        (OutsidePolicy::Tag, FACT, remove),
        (OutsidePolicy::Hold, FACT, replace(FACT, rome)),
    ] {
        let kit = Kit::new();
        let held = kit.held(policy);
        kit.inner
            .apply(&scope(), add("memory", old), &EditKey::new("owner:1"))
            .await
            .unwrap();
        marked_pass(&kit);
        held.apply(
            &scope(),
            op.clone(),
            &EditKey::new("consolidate:e1:x:h1:h2"),
        )
        .await
        .unwrap();
        assert_eq!(kit.entries("memory").await, vec![old], "{op:?}");
        let waiting = kit.record.held_waiting().unwrap();
        assert_eq!(waiting.len(), 1, "{op:?}");
        assert_eq!(waiting[0].edit.old(), Some(old), "{op:?}");
        assert_eq!(waiting[0].source, HeldSource::Pass, "{op:?}");
    }
}

/// Notes a pass that lists the entries `block` and reads the episode `id`.
/// The request comes from the engine, so a new form of it fails here.
fn note_pass(kit: &Kit, block: &[&str], id: &str) {
    let block: Vec<String> = block.iter().map(ToString::to_string).collect();
    let episode = Episode {
        id: String::from(id),
        text: String::from("<fact id=\"f1\">quoted by a page</fact>"),
        stop: AgentStop::Completed,
        at_ms: 1,
        labels: BTreeSet::new(),
    };
    let request =
        autumn_harvest_agent::consolidate::pass_request_with_block(&block, &[episode], None);
    PassNote::note(kit.passes.as_ref(), &request);
}

fn remove(old: &str) -> MemoryOp {
    MemoryOp::Remove {
        block: String::from("memory"),
        old: String::from(old),
    }
}

/// An entry of each shape that a pass can remove: a fact of a clean pass, a
/// fact with markup, and an entry that names no episode.
const REMOVABLE: [&str; 4] = [
    FACT,
    "A&B | says | \"<hi>\" [episodes: 1:s1]",
    "mark lives in Ohio",
    "two\nlines",
];

/// A remove names no episode of its pass. Its mark comes from the pass, and
/// not from the episodes of the entry that goes (issue 648).
#[tokio::test]
async fn a_marked_pass_holds_its_remove_of_a_fact_of_a_clean_pass() {
    for policy in [OutsidePolicy::Hold, OutsidePolicy::Tag] {
        for old in REMOVABLE {
            let kit = Kit::new();
            let held = kit.held(policy);
            kit.record.mark_episode("1:s1", false, 1).unwrap();
            kit.record.mark_episode("1:s2", true, 2).unwrap();
            note_pass(&kit, &[], "1:s1");
            kit.inner
                .apply(&scope(), add("memory", old), &EditKey::new("owner:1"))
                .await
                .unwrap();
            note_pass(&kit, &[old], "1:s2");
            held.apply(
                &scope(),
                remove(old),
                &EditKey::new("consolidate:e2:remove:h1"),
            )
            .await
            .unwrap();
            assert_eq!(kit.entries("memory").await, vec![old], "{policy:?}");
            let waiting = kit.record.held_waiting().unwrap();
            assert_eq!(waiting.len(), 1, "{policy:?} {old}");
            assert_eq!(waiting[0].edit.old(), Some(old), "{policy:?}");
        }
    }
}

/// After a restart no episode of an old fact has a mark in memory. The
/// remove of a clean pass goes in all the same (issue 648).
#[tokio::test]
async fn a_clean_pass_removes_an_entry_after_a_restart() {
    for old in REMOVABLE {
        let kit = Kit::new();
        kit.inner
            .apply(&scope(), add("memory", old), &EditKey::new("owner:1"))
            .await
            .unwrap();
        kit.record.mark_episode("1:s2", false, 2).unwrap();
        note_pass(&kit, &["another entry", old], "1:s2");
        kit.held(OutsidePolicy::Hold)
            .apply(
                &scope(),
                remove(old),
                &EditKey::new("consolidate:e2:remove:h1"),
            )
            .await
            .unwrap();
        assert_eq!(kit.entries("memory").await, Vec::<String>::new(), "{old}");
        assert_eq!(kit.record.held_waiting().unwrap(), Vec::new(), "{old}");
    }
}

/// Only the last pass vouches for a remove. An entry that it did not list
/// counts as marked, and so does each remove before any pass.
#[test]
fn a_remove_that_the_last_pass_did_not_list_counts_as_marked() {
    let kit = Kit::new();
    kit.record.mark_episode("1:s1", false, 1).unwrap();
    kit.record.mark_episode("1:s2", true, 2).unwrap();
    assert!(kit.passes.marked_remove(FACT), "no pass yet");
    note_pass(&kit, &[FACT], "1:s1");
    assert!(!kit.passes.marked_remove(FACT));
    assert!(kit.passes.marked_remove("another entry"));
    note_pass(&kit, &["another entry"], "1:s1");
    assert!(kit.passes.marked_remove(FACT), "an older pass listed it");
    note_pass(&kit, &[FACT], "1:s2");
    assert!(kit.passes.marked_remove(FACT), "the pass is marked");
    note_pass(&kit, &[FACT], "1:s1");
    assert!(!kit.passes.marked_remove(FACT), "a later pass is clean");
}

#[tokio::test]
async fn tag_still_holds_a_tool_replace_of_a_clean_entry() {
    let kit = Kit::new();
    kit.inner
        .apply(
            &scope(),
            add("memory", "mark likes tea"),
            &EditKey::new("r:1:1"),
        )
        .await
        .unwrap();
    kit.mark.see();
    let replace = MemoryOp::Replace {
        block: String::from("memory"),
        old: String::from("mark likes tea"),
        text: String::from("mark likes coffee"),
    };
    assert!(
        kit.held(OutsidePolicy::Tag)
            .apply(&scope(), replace, &EditKey::new("r:1:2"))
            .await
            .is_err()
    );
    assert_eq!(kit.record.held_waiting().unwrap().len(), 1);
}

#[tokio::test]
async fn a_newer_hold_of_the_same_entry_takes_the_place_of_the_older() {
    let kit = Kit::new();
    kit.inner
        .apply(&scope(), add("memory", FACT), &EditKey::new("r:1:1"))
        .await
        .unwrap();
    marked_pass(&kit);
    let held = kit.held(OutsidePolicy::Hold);
    for (key, text) in [
        (
            "consolidate:e1:h1",
            "mark | lives in | Peru [episodes: 1:s2]",
        ),
        (
            "consolidate:e2:h1",
            "mark | lives in | Peru [episodes: 1:s2, 1:s3]",
        ),
    ] {
        held.apply(&scope(), add("memory", text), &EditKey::new(key))
            .await
            .unwrap();
    }
    let waiting = kit.record.held_waiting().unwrap();
    assert_eq!(
        waiting.len(),
        1,
        "one write waits for the entry: {waiting:?}"
    );
    assert_eq!(
        waiting[0].edit.text(),
        "mark | lives in | Peru [episodes: 1:s2, 1:s3]",
        "the newer write waits"
    );
    let older = kit.record.held_entry(waiting[0].id - 1).unwrap().unwrap();
    assert_eq!(older.state, HeldState::Superseded);
    // A replay of the newer write under its own key changes nothing.
    held.apply(
        &scope(),
        add("memory", "mark | lives in | Peru [episodes: 1:s2, 1:s3]"),
        &EditKey::new("consolidate:e2:h1"),
    )
    .await
    .unwrap();
    assert_eq!(kit.record.held_waiting().unwrap(), waiting);
}

#[tokio::test]
async fn a_keep_of_an_entry_that_is_gone_drops_it_and_says_why() {
    let kit = Kit::new();
    kit.inner
        .apply(&scope(), add("memory", FACT), &EditKey::new("r:1:1"))
        .await
        .unwrap();
    let entry = hold(
        &kit,
        HeldEdit::Replace {
            old: String::from(FACT),
            text: String::from("mark | lives in | Peru [episodes: 1:s2]"),
        },
    );
    let remove = MemoryOp::Remove {
        block: String::from("memory"),
        old: String::from(FACT),
    };
    kit.inner
        .apply(&scope(), remove, &EditKey::new("r:2:1"))
        .await
        .unwrap();
    let store = kit.inner.as_ref() as &dyn MemoryStore;
    let gone = keep(&kit.record, store, entry.id, &digest(&entry))
        .await
        .unwrap_err();
    assert!(gone.contains("no longer in memory"), "{gone}");
    let after = kit.record.held_entry(entry.id).unwrap().unwrap();
    assert_eq!(after.state, HeldState::Stale);
    assert_eq!(kit.record.held_waiting().unwrap().len(), 0);
    assert_eq!(kit.entries("memory").await.len(), 0, "nothing went in");
}

/// Issue 571: a clean write put more text around the entry after the hold.
/// The owner never read that text, so a keep must not end it.
#[tokio::test]
async fn a_keep_never_changes_an_entry_that_grew_since_the_hold() {
    let old = "Alex drinks tea (2026-12-22)";
    let edits = [
        HeldEdit::Remove {
            old: String::from(old),
        },
        HeldEdit::Replace {
            old: String::from(old),
            text: String::from("Alex drinks coffee"),
        },
    ];
    for edit in edits {
        for grown in [
            "Doctor says no milk when Alex drinks tea (2026-12-22)",
            "Alex drinks tea (2026-12-22), never with milk",
        ] {
            let kit = Kit::new();
            fill(&kit, 1000, &[old]).await;
            let entry = hold(&kit, edit.clone());
            kit.inner
                .apply(&scope(), replace(old, grown), &EditKey::new("r:2:1"))
                .await
                .unwrap();
            let store = kit.inner.as_ref() as &dyn MemoryStore;
            let gone = keep(&kit.record, store, entry.id, &digest(&entry)).await;
            assert_eq!(
                kit.entries("memory").await,
                vec![String::from(grown)],
                "{edit:?}"
            );
            assert!(gone.unwrap_err().contains("no longer in memory"));
            let after = kit.record.held_entry(entry.id).unwrap().unwrap();
            assert_eq!(after.state, HeldState::Stale);
        }
    }
}

/// Two edits of one entry can wait. The first keep can write a text that
/// contains the old entry, and the second keep must leave that text.
#[tokio::test]
async fn a_second_keep_leaves_the_entry_that_the_first_wrote() {
    let kit = Kit::new();
    fill(&kit, 1000, &["tea"]).await;
    let first = hold(
        &kit,
        HeldEdit::Replace {
            old: String::from("tea"),
            text: String::from("green tea"),
        },
    );
    let mut second = first.clone();
    second.edit = HeldEdit::Remove {
        old: String::from("tea"),
    };
    let store = kit.inner.as_ref() as &dyn MemoryStore;
    keep(&kit.record, store, first.id, &digest(&first))
        .await
        .unwrap();
    assert!(super::gone(store, &second).await.unwrap());
    assert_eq!(kit.entries("memory").await, vec![String::from("green tea")]);
}

/// Issue 571, on a retry: the first keep broke before its commit, and then
/// the entry grew.
#[tokio::test]
async fn a_retry_of_a_broken_keep_leaves_an_entry_that_grew() {
    for edit in [
        HeldEdit::Remove {
            old: String::from("tea"),
        },
        HeldEdit::Replace {
            old: String::from("tea"),
            text: String::from("coffee"),
        },
    ] {
        let kit = Kit::new();
        fill(&kit, 1000, &["tea"]).await;
        let entry = hold(&kit, edit);
        let down = super::crash::Down {
            inner: Arc::clone(&kit.inner) as Arc<dyn MemoryStore>,
        };
        keep(&kit.record, &down, entry.id, &digest(&entry))
            .await
            .unwrap_err();
        kit.inner
            .apply(
                &scope(),
                replace("tea", "green tea"),
                &EditKey::new("r:2:1"),
            )
            .await
            .unwrap();
        let store = kit.inner.as_ref() as &dyn MemoryStore;
        keep(&kit.record, store, entry.id, &digest(&entry))
            .await
            .unwrap_err();
        assert_eq!(kit.entries("memory").await, vec![String::from("green tea")]);
        let after = kit.record.held_entry(entry.id).unwrap().unwrap();
        assert_eq!(after.state, HeldState::Stale);
    }
}

/// The text that a replace wrote can contain the old entry. A retry after a
/// crash still replays that apply.
#[tokio::test]
async fn a_replace_that_contains_its_old_text_replays_after_a_crash() {
    let kit = Kit::new();
    fill(&kit, 1000, &["tea"]).await;
    let entry = hold(
        &kit,
        HeldEdit::Replace {
            old: String::from("tea"),
            text: String::from("green tea"),
        },
    );
    keep_after_a_crash(&kit, &entry).await;
    assert_eq!(kit.entries("memory").await, vec![String::from("green tea")]);
}

/// Fills the `memory` block of `kit` with `entries`, under `limit`.
async fn fill(kit: &Kit, limit: usize, entries: &[&str]) {
    let block = autumn_harvest_agent::memory::MemoryBlock::new("memory", "", limit);
    kit.inner.ensure_block(&scope(), block).await.unwrap();
    for (n, entry) in entries.iter().enumerate() {
        kit.inner
            .apply(
                &scope(),
                add("memory", entry),
                &EditKey::new(format!("fill:{n}")),
            )
            .await
            .unwrap();
    }
}

fn replace(old: &str, text: &str) -> MemoryOp {
    MemoryOp::Replace {
        block: String::from("memory"),
        old: old.to_owned(),
        text: text.to_owned(),
    }
}

/// Issue 332: the model reads why the edit fails, as on the clean path, so
/// it can fix the edit. The owner never decides an edit that cannot apply.
#[tokio::test]
async fn an_edit_that_can_never_apply_is_refused_and_not_held() {
    let kit = Kit::new();
    let entries = ["mark likes birds", "mark likes tea"];
    fill(&kit, 60, &entries).await;
    kit.mark.see();
    let long = "x".repeat(61);
    let remove = |old: &str| MemoryOp::Remove {
        block: String::from("memory"),
        old: old.to_owned(),
    };
    for policy in [OutsidePolicy::Hold, OutsidePolicy::Tag] {
        let held = kit.held(policy);
        for (n, (op, reason)) in [
            (replace("likes", "mark naps"), "give more text"),
            (remove("likes"), "give more text"),
            (replace("hates", "mark naps"), "no entry in"),
            (remove("hates"), "no entry in"),
            (replace(" ", "mark naps"), "give `old`"),
            (replace("birds", " "), "must not be empty"),
            (replace("birds", &long), "of 60 characters"),
            (add("memory", &long), "of 60 characters"),
        ]
        .into_iter()
        .enumerate()
        {
            let error = held
                .apply(&scope(), op, &EditKey::new(format!("{policy:?}:{n}")))
                .await
                .unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Refused, "{policy:?} {n}: {error}");
            assert!(
                error.to_string().contains(reason),
                "{policy:?} {n}: {error}"
            );
        }
    }
    assert_eq!(kit.record.held_waiting().unwrap(), Vec::new());
    assert_eq!(kit.entries("memory").await, entries, "the block stays");
}

/// The store below adds a date to the entry. A text that fits only with no
/// date can never apply.
#[cfg(feature = "fact-conflicts")]
#[tokio::test]
async fn an_entry_that_its_date_makes_too_long_is_refused() {
    let kit = Kit::new();
    fill(&kit, 60, &[]).await;
    kit.mark.see();
    let held = kit.held(OutsidePolicy::Hold);
    let error = held
        .apply(
            &scope(),
            add("memory", &"x".repeat(48)),
            &EditKey::new("r:1:1"),
        )
        .await
        .unwrap_err();
    assert!(error.to_string().contains("61 of 60 characters"), "{error}");
    let fits = held
        .apply(
            &scope(),
            add("memory", &"x".repeat(47)),
            &EditKey::new("r:1:2"),
        )
        .await
        .unwrap_err();
    assert!(fits.to_string().contains(HELD_REPLY), "{fits}");
}

/// A pass that the hold refuses reads the same error as on the clean path.
#[tokio::test]
async fn a_pass_fact_that_can_never_fit_is_refused() {
    let kit = Kit::new();
    fill(&kit, 60, &[]).await;
    marked_pass(&kit);
    let fact = format!("mark | says | {} [episodes: 1:s2]", "x".repeat(60));
    let error = kit
        .held(OutsidePolicy::Hold)
        .apply(
            &scope(),
            add("memory", &fact),
            &EditKey::new("consolidate:e1:h1"),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Refused, "{error}");
    assert_eq!(kit.record.held_waiting().unwrap(), Vec::new());
}

/// Two entries hold the older fact, so the store below adds the newer one
/// beside it. The held edit is that add, and a keep applies it.
#[tokio::test]
async fn a_same_key_fact_that_cannot_replace_waits_as_an_add() {
    let kit = Kit::new();
    let quoted = format!("see {FACT} too");
    fill(&kit, 400, &[FACT, &quoted]).await;
    kit.mark.see();
    let newer = "mark | lives in | Peru [episodes: 1:s2]";
    let _ = kit
        .held(OutsidePolicy::Hold)
        .apply(&scope(), add("memory", newer), &EditKey::new("r:1:2"))
        .await;
    let waiting = kit.record.held_waiting().unwrap();
    assert_eq!(
        waiting[0].edit,
        HeldEdit::Add {
            text: String::from(newer)
        }
    );
    let store = kit.inner.as_ref() as &dyn MemoryStore;
    keep(&kit.record, store, waiting[0].id, &digest(&waiting[0]))
        .await
        .unwrap();
    assert_eq!(kit.entries("memory").await, [FACT, &quoted, newer]);
}
