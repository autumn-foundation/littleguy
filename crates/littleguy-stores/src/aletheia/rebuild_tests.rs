//! The rebuild of a scope whose stored blocks do not decode (issue 239).

use std::collections::BTreeSet;

use autumn_harvest_agent::ErrorKind;
use autumn_harvest_agent::memory::{EditKey, MemoryBlock, MemoryOp, MemoryScope, MemoryStore};
use serde_json::Value;

use super::AletheiaStores;
use super::graph::{FACT, SCOPE, find_all, find_one, join, patch, props, text};
use super::tests::{add, remove, scope, store};

/// A stored `blocks` value that does not decode, as issue 239 saw it.
const BAD: &str = "-x MemoryScope";

/// Puts `value` in place of a stored property of each node of `label` in
/// `scope`.
async fn spoil(store: &AletheiaStores, label: &'static str, scope: &str, property: &'static str) {
    let scope = scope.to_owned();
    store
        .db
        .write(move |tx| {
            for node in find_all(tx, label, "scope", &scope)? {
                tx.update_node(node.id, &patch(vec![(property, Value::from(BAD))]))?;
            }
            Ok(())
        })
        .await
        .unwrap();
}

/// The stored `blocks` value of `scope`.
async fn stored(store: &AletheiaStores, scope: &MemoryScope) -> String {
    let scope = scope.as_str().to_owned();
    store
        .db
        .read(move |tx| Ok(find_one(tx, SCOPE, "scope", &scope)?.and_then(|n| text(&n, "blocks"))))
        .await
        .unwrap()
        .unwrap()
}

fn block<'a>(blocks: &'a [MemoryBlock], label: &str) -> &'a MemoryBlock {
    blocks.iter().find(|b| b.label == label).unwrap()
}

fn user(text: &str) -> MemoryOp {
    MemoryOp::Add {
        block: String::from("user"),
        text: String::from(text),
    }
}

/// Adds three entries, removes one, then spoils the stored blocks.
async fn broken() -> AletheiaStores {
    let store = store().await;
    for (n, op) in [
        add("one"),
        add("two"),
        user("tea"),
        remove("one"),
        add("three"),
    ]
    .into_iter()
    .enumerate()
    {
        store
            .apply(&scope(), op, &EditKey::new(format!("k{n}")))
            .await
            .unwrap();
    }
    spoil(&store, SCOPE, scope().as_str(), "blocks").await;
    store
}

#[tokio::test]
async fn a_load_rebuilds_the_blocks_from_the_live_facts() {
    let store = broken().await;
    let blocks = MemoryStore::load(&store, &scope()).await.unwrap();
    assert_eq!(block(&blocks, "memory").entries, ["two", "three"]);
    assert_eq!(block(&blocks, "user").entries, ["tea"]);
    let template = store.template();
    assert_eq!(
        block(&blocks, "memory").description,
        block(&template, "memory").description
    );
    assert_eq!(
        block(&blocks, "memory").limit_chars,
        block(&template, "memory").limit_chars
    );
}

#[tokio::test]
async fn an_edit_to_a_broken_scope_lands_and_repairs_it() {
    let store = broken().await;
    let memory = store
        .apply(&scope(), add("four"), &EditKey::new("k9"))
        .await
        .unwrap();
    assert_eq!(memory.entries, ["two", "three", "four"]);
    let repaired: Vec<MemoryBlock> = serde_json::from_str(&stored(&store, &scope()).await).unwrap();
    assert_eq!(block(&repaired, "user").entries, ["tea"]);
}

#[tokio::test]
async fn set_limits_repairs_a_broken_scope() {
    let store = broken().await;
    store.set_limits(&[("memory", 9_000)]).await.unwrap();
    let repaired: Vec<MemoryBlock> = serde_json::from_str(&stored(&store, &scope()).await).unwrap();
    assert_eq!(block(&repaired, "memory").entries, ["two", "three"]);
    assert_eq!(block(&repaired, "memory").limit_chars, 9_000);
    assert!(store.health().await.unwrap().last_error.is_none());
}

#[tokio::test]
async fn a_rebuild_keeps_the_flow_labels() {
    let store = store().await;
    let labels = BTreeSet::from([String::from("web")]);
    store
        .apply_labelled(&scope(), add("from a page"), &EditKey::new("k1"), &labels)
        .await
        .unwrap();
    spoil(&store, SCOPE, scope().as_str(), "blocks").await;
    let blocks = MemoryStore::load(&store, &scope()).await.unwrap();
    assert_eq!(block(&blocks, "memory").labels["from a page"], labels);
}

#[tokio::test]
async fn a_rebuilt_block_holds_its_entries() {
    let store = store().await;
    store
        .apply(&scope(), add(&"x".repeat(300)), &EditKey::new("k1"))
        .await
        .unwrap();
    spoil(&store, SCOPE, scope().as_str(), "blocks").await;
    for block in store.template.lock().unwrap().iter_mut() {
        block.limit_chars = 100;
    }
    let blocks = MemoryStore::load(&store, &scope()).await.unwrap();
    assert_eq!(block(&blocks, "memory").limit_chars, 300);
    assert_eq!(block(&blocks, "user").limit_chars, 100);
}

#[tokio::test]
async fn a_fact_of_a_block_that_the_template_lacks_gets_its_own_block() {
    let store = store().await;
    store
        .apply(&scope(), add("one"), &EditKey::new("k1"))
        .await
        .unwrap();
    // The engine refuses a block that the scope lacks. So the fact goes in
    // directly, as an old config can leave it.
    store
        .db
        .write(|tx| {
            let live = join(&[scope().as_str(), "notes", "a note"]);
            let more = vec![
                ("block", Value::from("notes")),
                ("text", Value::from("a note")),
                ("labels", Value::from("[]")),
                ("live", Value::from(live)),
            ];
            tx.create_node(FACT, &props(FACT, scope().as_str(), more))
                .map(|_| ())
        })
        .await
        .unwrap();
    spoil(&store, SCOPE, scope().as_str(), "blocks").await;
    let blocks = MemoryStore::load(&store, &scope()).await.unwrap();
    assert_eq!(block(&blocks, "memory").entries, ["one"]);
    let notes = block(&blocks, "notes");
    assert_eq!(notes.entries, ["a note"]);
    assert_eq!(notes.limit_chars, "a note".len());
    assert_eq!(notes.description, "");
}

#[tokio::test]
async fn labels_that_do_not_decode_fail_the_rebuild() {
    let store = store().await;
    let broken = MemoryScope::new("broken");
    for scope in [&scope(), &broken] {
        store
            .apply(scope, add("a"), &EditKey::new("k1"))
            .await
            .unwrap();
    }
    spoil(&store, SCOPE, "broken", "blocks").await;
    spoil(&store, FACT, "broken", "labels").await;

    let error = MemoryStore::load(&store, &broken).await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Decode);
    let error = store
        .apply(&broken, add("b"), &EditKey::new("k2"))
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Decode);

    let error = store.set_limits(&[("memory", 9_000)]).await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Decode);
    assert!(error.to_string().contains("\"broken\""), "{error}");
    let kept = MemoryStore::load(&store, &scope()).await.unwrap();
    assert_eq!(block(&kept, "memory").limit_chars, 9_000);
    let last = store.health().await.unwrap().last_error.unwrap();
    assert_eq!(last.kind, "write");
    assert!(last.message.contains("\"broken\""), "{}", last.message);
}

#[test]
fn the_log_shows_the_head_of_a_bad_value() {
    assert_eq!(super::rebuild::head(BAD), "-x MemoryScope");
    assert_eq!(super::rebuild::head(&"a".repeat(40)), "a".repeat(16));
    // A cut never splits a character.
    assert_eq!(super::rebuild::head(&"é".repeat(9)), "é".repeat(8));
}
