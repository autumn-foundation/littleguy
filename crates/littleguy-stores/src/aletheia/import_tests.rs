//! Tests for the facts that the move from `memory.db` writes (issue 129).
//! `memory.db` keeps no add time, so a moved fact is undated.

use autumn_harvest_agent::memory::{EditKey, MemoryStore};

use super::reembed::Settings;
use super::tests::{add, recall, remove, scope, store};
use super::*;
use crate::tests::now as ready;

/// An hour, in milliseconds.
const HOUR: i64 = 3_600_000;

/// The rows of a `memory.db` that holds `facts`.
fn rows_with(facts: &[&str]) -> MemoryRows {
    let sqlite = crate::SqliteStores::open_in_memory().unwrap();
    for (n, fact) in facts.iter().enumerate() {
        ready(sqlite.apply(&scope(), add(fact), &EditKey::new(format!("k{n}")))).unwrap();
    }
    sqlite.memory_rows().unwrap()
}

/// A store that took `facts` from a `memory.db`, with their vectors.
/// Returns the store and the time before the move.
async fn moved_in(facts: &[&str]) -> (AletheiaStores, i64) {
    let store = store().await;
    let before = now_ms();
    assert!(store.import(rows_with(facts)).await.unwrap());
    store.fill(&Settings::default()).await.unwrap();
    (store, before)
}

/// The tea facts that a recall finds, as of `as_of_ms`.
async fn tea(store: &AletheiaStores, as_of_ms: Option<i64>) -> Vec<Recalled> {
    let mut query = recall("green tea", vec![RecallKind::Fact]);
    query.window = Window::of(as_of_ms);
    store
        .recall(&query)
        .await
        .unwrap()
        .into_iter()
        .filter(|hit| hit.text.contains("tea"))
        .collect()
}

#[tokio::test]
async fn a_moved_fact_is_found_as_of_a_time_before_the_move() {
    let (store, before) = moved_in(&["I prefer green tea"]).await;
    let past = tea(&store, Some(before - HOUR)).await;
    assert_eq!(past.len(), 1, "the memory held it before the move");
    assert!(past[0].undated, "its add time is not known");
    assert!(past[0].current);
    let now = tea(&store, None).await;
    assert_eq!(now.len(), 1);
    assert!(now[0].undated);
    assert!(
        now[0].at_ms >= before && now[0].at_ms <= now_ms(),
        "the time of the move bounds the add time"
    );
}

#[tokio::test]
async fn a_moved_fact_ends_when_an_edit_removes_it() {
    let (store, before) = moved_in(&["I prefer green tea"]).await;
    store
        .apply(&scope(), remove("green tea"), &EditKey::new("r1"))
        .await
        .unwrap();
    let past = tea(&store, Some(before - HOUR)).await;
    assert_eq!(past.len(), 1, "held before the move");
    assert!(!past[0].current, "the edit removed it");
    assert_eq!(tea(&store, Some(now_ms() + HOUR)).await, Vec::new());
    // A plain recall searches every time, so it finds the fact as not
    // current (issue 128). A search of now does not find it.
    let plain = tea(&store, None).await;
    assert_eq!(plain.len(), 1, "{plain:?}");
    assert!(!plain[0].current);
    assert!(plain[0].undated);
    let mut now = recall("green tea", vec![RecallKind::Fact]);
    now.window = Window::Now;
    assert_eq!(store.recall(&now).await.unwrap(), Vec::new());
}

#[tokio::test]
async fn a_fact_added_after_the_move_keeps_its_add_time() {
    let (store, before) = moved_in(&["The owner walks at dawn"]).await;
    store
        .apply(&scope(), add("I prefer green tea"), &EditKey::new("k9"))
        .await
        .unwrap();
    assert_eq!(
        tea(&store, Some(before - HOUR)).await,
        Vec::new(),
        "a dated fact is not held before its add"
    );
    let now = tea(&store, None).await;
    assert_eq!(now.len(), 1);
    assert!(!now[0].undated);
    let mut dawn = recall("walks at dawn", vec![RecallKind::Fact]);
    dawn.window = Window::Then(before - HOUR);
    let past = store.recall(&dawn).await.unwrap();
    assert!(
        past.iter()
            .any(|hit| hit.text.contains("dawn") && hit.undated),
        "the same store still finds the moved fact then: {past:?}"
    );
}

#[tokio::test]
async fn the_history_index_finds_a_moved_fact_after_a_clear() {
    let (store, _) = moved_in(&["I prefer green tea"]).await;
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    let then = now_ms();
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    MemoryStore::clear(&store, &scope()).await.unwrap();
    assert_eq!(tea(&store, None).await, Vec::new(), "the clear removed it");
    let past = tea(&store, Some(then)).await;
    assert_eq!(past.len(), 1, "the snapshot of then holds it: {past:?}");
    assert!(past[0].undated);
    assert!(!past[0].current);
}

#[tokio::test]
async fn only_the_facts_of_the_move_are_undated() {
    let (store, _) = moved_in(&["I prefer green tea"]).await;
    store
        .apply(&scope(), add("I like black tea too"), &EditKey::new("k9"))
        .await
        .unwrap();
    let marks: Vec<(String, bool)> = store
        .db
        .read(|tx| {
            Ok(find_all(tx, FACT, "kind", FACT)?
                .iter()
                .map(|node| {
                    (
                        text(node, "text").unwrap_or_default(),
                        flag(node, "undated"),
                    )
                })
                .collect())
        })
        .await
        .unwrap();
    assert_eq!(marks.len(), 2);
    for (fact, undated) in marks {
        assert_eq!(undated, fact.contains("green"), "{fact}");
    }
}
