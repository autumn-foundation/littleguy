//! The rebuild of a scope whose stored blocks do not decode (ADR
//! `a-scope-that-does-not-decode`).

use std::collections::BTreeSet;

use autumn_harvest_agent::ErrorKind;
use autumn_harvest_agent::memory::{EditKey, MemoryBlock, MemoryOp, MemoryScope, MemoryStore};
use serde_json::Value;

use super::AletheiaStores;
use super::graph::{FACT, SCOPE, find_all, find_one, join, patch, props};
use super::rebuild::head;
use super::tests::{add, remove, replace, scope, store};

/// A stored `blocks` value that does not decode, as issue 239 saw it.
const BAD: &str = "-x MemoryScope";

/// Puts `value` in place of `property` on each node of `label` in `scope`.
async fn spoil(
    store: &AletheiaStores,
    label: &'static str,
    scope: &str,
    property: &'static str,
    value: Value,
) {
    let scope = scope.to_owned();
    store
        .db
        .write(move |tx| {
            for node in find_all(tx, label, "scope", &scope)? {
                tx.update_node(node.id, &patch(vec![(property, value.clone())]))?;
            }
            Ok(())
        })
        .await
        .unwrap();
}

/// Puts `BAD` in place of the stored blocks of `scope`.
async fn spoil_blocks(store: &AletheiaStores, scope: &str) {
    spoil(store, SCOPE, scope, "blocks", Value::from(BAD)).await;
}

/// The stored `blocks` value of `scope`.
async fn stored(store: &AletheiaStores, scope: &MemoryScope) -> Value {
    let scope = scope.as_str().to_owned();
    store
        .db
        .read(move |tx| Ok(find_one(tx, SCOPE, "scope", &scope)?.unwrap()))
        .await
        .unwrap()
        .properties["blocks"]
        .clone()
}

/// The stored blocks of `scope`, decoded.
async fn decoded(store: &AletheiaStores, scope: &MemoryScope) -> Vec<MemoryBlock> {
    serde_json::from_str(stored(store, scope).await.as_str().unwrap()).unwrap()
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

/// Applies each op of `ops` to the test scope, with keys `k0`, `k1`, ...
async fn apply_all(store: &AletheiaStores, ops: Vec<MemoryOp>) {
    for (n, op) in ops.into_iter().enumerate() {
        store
            .apply(&scope(), op, &EditKey::new(format!("k{n}")))
            .await
            .unwrap();
    }
}

/// Adds four entries and removes one. Then puts a bad value in the stored
/// blocks.
async fn broken() -> AletheiaStores {
    let store = store().await;
    apply_all(
        &store,
        vec![
            add("one"),
            add("two"),
            user("tea"),
            remove("one"),
            add("three"),
        ],
    )
    .await;
    spoil_blocks(&store, scope().as_str()).await;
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
async fn a_load_writes_nothing() {
    let store = broken().await;
    MemoryStore::load(&store, &scope()).await.unwrap();
    assert_eq!(stored(&store, &scope()).await, Value::from(BAD));
}

#[tokio::test]
async fn blocks_that_are_not_a_string_rebuild_too() {
    let store = broken().await;
    spoil(&store, SCOPE, scope().as_str(), "blocks", Value::from(7)).await;
    let blocks = MemoryStore::load(&store, &scope()).await.unwrap();
    assert_eq!(block(&blocks, "memory").entries, ["two", "three"]);
}

#[tokio::test]
async fn an_edit_to_a_broken_scope_lands_and_repairs_it() {
    let store = broken().await;
    let memory = store
        .apply(&scope(), add("four"), &EditKey::new("k9"))
        .await
        .unwrap();
    assert_eq!(memory.entries, ["two", "three", "four"]);
    let repaired = decoded(&store, &scope()).await;
    assert_eq!(block(&repaired, "user").entries, ["tea"]);
}

#[tokio::test]
async fn a_retried_edit_to_a_broken_scope_answers_from_the_rebuild() {
    let store = broken().await;
    // `k4` is the last edit of `broken`: it added "three".
    let memory = store
        .apply(&scope(), add("three"), &EditKey::new("k4"))
        .await
        .unwrap();
    assert_eq!(memory.entries, ["two", "three"]);
}

#[tokio::test]
async fn set_limits_repairs_a_broken_scope() {
    let store = broken().await;
    store.set_limits(&[("memory", 9_000)]).await.unwrap();
    let repaired = decoded(&store, &scope()).await;
    assert_eq!(block(&repaired, "memory").entries, ["two", "three"]);
    assert_eq!(block(&repaired, "memory").limit_chars, 9_000);
    assert!(store.health().await.unwrap().last_error.is_none());
}

#[tokio::test]
async fn set_limits_writes_a_rebuilt_scope_with_the_same_sizes() {
    let store = broken().await;
    store.set_limits(&[]).await.unwrap();
    let repaired = decoded(&store, &scope()).await;
    assert_eq!(block(&repaired, "memory").entries, ["two", "three"]);
}

#[tokio::test]
async fn a_rebuild_keeps_the_flow_labels() {
    let store = store().await;
    let labels = BTreeSet::from([String::from("web")]);
    store
        .apply_labelled(&scope(), add("from a page"), &EditKey::new("k1"), &labels)
        .await
        .unwrap();
    spoil_blocks(&store, scope().as_str()).await;
    let blocks = MemoryStore::load(&store, &scope()).await.unwrap();
    assert_eq!(block(&blocks, "memory").labels["from a page"], labels);
}

#[tokio::test]
async fn a_replaced_entry_moves_to_the_end_of_its_block() {
    let store = store().await;
    apply_all(&store, vec![add("one"), add("two"), replace("one", "uno")]).await;
    spoil_blocks(&store, scope().as_str()).await;
    let blocks = MemoryStore::load(&store, &scope()).await.unwrap();
    assert_eq!(block(&blocks, "memory").entries, ["two", "uno"]);
}

#[tokio::test]
async fn a_cleared_scope_does_not_bring_back_its_facts() {
    let store = store().await;
    apply_all(&store, vec![add("old")]).await;
    store.clear(&scope()).await.unwrap();
    store
        .apply(&scope(), add("new"), &EditKey::new("k9"))
        .await
        .unwrap();
    spoil_blocks(&store, scope().as_str()).await;
    let blocks = MemoryStore::load(&store, &scope()).await.unwrap();
    assert_eq!(block(&blocks, "memory").entries, ["new"]);
}

#[tokio::test]
async fn a_rebuilt_block_holds_its_entries() {
    let store = store().await;
    apply_all(&store, vec![add(&"x".repeat(300))]).await;
    spoil_blocks(&store, scope().as_str()).await;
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
    apply_all(&store, vec![add("one")]).await;
    // The engine refuses an add to a block that the scope does not have.
    // So the test writes the fact directly. An old config can leave such a
    // fact.
    store
        .db
        .write(|tx| {
            let live = join(&[scope().as_str(), "notes", "a café"]);
            let more = vec![
                ("block", Value::from("notes")),
                ("text", Value::from("a café")),
                ("labels", Value::from("[]")),
                ("live", Value::from(live)),
            ];
            tx.create_node(FACT, &props(FACT, scope().as_str(), more))
                .map(|_| ())
        })
        .await
        .unwrap();
    spoil_blocks(&store, scope().as_str()).await;
    let blocks = MemoryStore::load(&store, &scope()).await.unwrap();
    assert_eq!(block(&blocks, "memory").entries, ["one"]);
    let notes = block(&blocks, "notes");
    assert_eq!(notes.entries, ["a café"]);
    assert_eq!(notes.limit_chars, "a café".chars().count());
    assert_eq!(notes.description, "");
}

/// Adds "a" to the test scope and to `broken`. Then puts `value` in place
/// of `property` on each fact of `broken`, and spoils its blocks.
async fn spoiled_fact(property: &'static str, value: Value) -> AletheiaStores {
    let store = store().await;
    for scope in [&scope(), &MemoryScope::new("broken")] {
        store
            .apply(scope, add("a"), &EditKey::new("k1"))
            .await
            .unwrap();
    }
    spoil(&store, FACT, "broken", property, value).await;
    spoil_blocks(&store, "broken").await;
    store
}

/// Fails unless a load and an edit of `broken` fail with a decode error
/// whose text holds `why`.
async fn refuses(store: &AletheiaStores, why: &str) {
    let broken = MemoryScope::new("broken");
    let error = MemoryStore::load(store, &broken).await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Decode);
    assert!(error.to_string().contains(why), "{error}");
    let error = store
        .apply(&broken, add("b"), &EditKey::new("k2"))
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Decode);
    assert!(error.to_string().contains(why), "{error}");
}

#[tokio::test]
async fn labels_that_do_not_decode_stop_the_rebuild() {
    let store = spoiled_fact("labels", Value::from(BAD)).await;
    refuses(&store, "the labels do not decode").await;
}

#[tokio::test]
async fn missing_labels_stop_the_rebuild() {
    let store = spoiled_fact("labels", Value::Null).await;
    refuses(&store, "no labels").await;
}

#[tokio::test]
async fn a_changed_text_stops_the_rebuild() {
    let store = spoiled_fact("text", Value::from("another text")).await;
    refuses(&store, "do not match the live key").await;
}

#[tokio::test]
async fn a_missing_text_stops_the_rebuild() {
    let store = spoiled_fact("text", Value::Null).await;
    refuses(&store, "no block or text").await;
}

#[tokio::test]
async fn set_limits_resizes_the_other_scopes_past_one_that_the_rebuild_cannot_make() {
    let store = spoiled_fact("labels", Value::from(BAD)).await;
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
    assert_eq!(head(BAD), "-x MemoryScope");
    assert_eq!(head(&"a".repeat(40)), "a".repeat(16));
    // Byte 16 falls inside a character, so the cut moves back one byte.
    assert_eq!(
        head(&format!("a{}", "é".repeat(9))),
        format!("a{}", "é".repeat(7))
    );
}
