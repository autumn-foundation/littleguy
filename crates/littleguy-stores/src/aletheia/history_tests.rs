//! Tests for the temporal vector index of the store (ADR 0047, amended):
//! an as-of recall of a retracted node, the reopen, the settings and the
//! change of embedder.

use std::sync::Arc;

use autumn_harvest_agent::episode::EpisodeStore;
use autumn_harvest_agent::memory::{EditKey, MemoryStore};
use littleguy_core::embed::{Embedder, HashingEmbedder};

use super::tests::{add, embedder, episode, log_scope, recall, scope, store};
use super::*;

/// A pause, so two writes and a read fall on distinct milliseconds.
async fn tick() {
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
}

/// Appends an episode about the dentist, then clears the log. Returns a
/// time between the two.
async fn append_then_clear(store: &AletheiaStores) -> i64 {
    store
        .append(
            &log_scope(),
            &EditKey::new("a1"),
            episode("e1", "booked the dentist for Tuesday"),
            10,
        )
        .await
        .unwrap();
    tick().await;
    let then = now_ms();
    tick().await;
    EpisodeStore::clear(store, &log_scope(), &EditKey::new("c1"))
        .await
        .unwrap();
    then
}

/// The dentist episodes that a recall finds, as of `as_of_ms`.
async fn dentist(store: &AletheiaStores, as_of_ms: Option<i64>) -> Vec<Recalled> {
    let mut query = recall("dentist Tuesday", vec![RecallKind::Episode]);
    query.window = Window::of(as_of_ms);
    store
        .recall(&query)
        .await
        .unwrap()
        .into_iter()
        .filter(|hit| hit.text.contains("dentist"))
        .collect()
}

#[tokio::test]
async fn a_cleared_episode_is_found_as_of_a_time_before_the_clear() {
    let store = store().await;
    let then = append_then_clear(&store).await;
    assert_eq!(dentist(&store, None).await, Vec::new(), "gone now");
    let past = dentist(&store, Some(then)).await;
    assert_eq!(past.len(), 1, "found as of then");
    assert_eq!(past[0].kind, RecallKind::Episode);
    assert_eq!(past[0].at_ms, 1_700_000_000_000);
    assert!(!past[0].current, "the clear removed it");
    // The engine dates the clear in microseconds, and an as-of time is a
    // whole millisecond. So the millisecond of the clear is before it.
    tick().await;
    let after = dentist(&store, Some(now_ms())).await;
    assert_eq!(after, Vec::new(), "gone as of a time after the clear");
}

#[tokio::test]
async fn a_memory_clear_keeps_the_facts_for_an_as_of_recall() {
    let store = store().await;
    store
        .apply(
            &scope(),
            add("The owner lives in Lisbon"),
            &EditKey::new("k1"),
        )
        .await
        .unwrap();
    tick().await;
    let then = now_ms();
    tick().await;
    MemoryStore::clear(&store, &scope()).await.unwrap();
    let mut query = recall("where does the owner live Lisbon", vec![RecallKind::Fact]);
    assert_eq!(store.recall(&query).await.unwrap(), Vec::new());
    query.window = Window::Then(then);
    let past = store.recall(&query).await.unwrap();
    assert_eq!(past.len(), 1, "{past:?}");
    assert_eq!(past[0].text, "The owner lives in Lisbon");
    assert_eq!(past[0].block.as_deref(), Some("memory"));
    assert!(!past[0].current);
}

#[tokio::test]
async fn the_history_survives_a_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DIRECTORY);
    let then = {
        let store = AletheiaStores::open(&path, embedder(), TEST_HISTORY)
            .await
            .unwrap();
        append_then_clear(&store).await
    };
    let store = AletheiaStores::open(&path, embedder(), TEST_HISTORY)
        .await
        .unwrap();
    assert!(store.history_snapshots().await.unwrap().is_some());
    assert_eq!(dentist(&store, None).await, Vec::new());
    assert_eq!(dentist(&store, Some(then)).await.len(), 1);
}

#[tokio::test]
async fn another_history_size_starts_the_index_again() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DIRECTORY);
    let then = {
        let store = AletheiaStores::open(&path, embedder(), 8).await.unwrap();
        append_then_clear(&store).await
    };
    let store = AletheiaStores::open(&path, embedder(), 16).await.unwrap();
    assert!(store.history_snapshots().await.unwrap().is_some());
    assert_eq!(
        dentist(&store, Some(then)).await.len(),
        1,
        "the engine fills the new index from the history"
    );
}

#[tokio::test]
async fn a_history_of_zero_turns_the_index_off() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DIRECTORY);
    let then = {
        let store = AletheiaStores::open(&path, embedder(), TEST_HISTORY)
            .await
            .unwrap();
        store
            .apply(&scope(), add("The owner likes tea"), &EditKey::new("k1"))
            .await
            .unwrap();
        append_then_clear(&store).await
    };
    let store = AletheiaStores::open(&path, embedder(), 0).await.unwrap();
    assert_eq!(store.history_snapshots().await.unwrap(), None);
    assert_eq!(
        dentist(&store, Some(then)).await,
        Vec::new(),
        "only the index finds a retracted node"
    );
    let mut tea = recall("tea", vec![RecallKind::Fact]);
    tea.window = Window::Then(now_ms());
    assert_eq!(
        store.recall(&tea).await.unwrap().len(),
        1,
        "the live search"
    );
    drop(store);
    let store = AletheiaStores::open(&path, embedder(), TEST_HISTORY)
        .await
        .unwrap();
    assert_eq!(dentist(&store, Some(then)).await.len(), 1, "on again");
}

#[tokio::test]
async fn a_recall_skips_the_snapshots_of_an_old_embedder() {
    #[derive(Debug)]
    struct Renamed(HashingEmbedder);
    impl Embedder for Renamed {
        fn name(&self) -> &'static str {
            "renamed"
        }
        fn dimensions(&self) -> u32 {
            self.0.dimensions()
        }
        fn embed<'a>(
            &'a self,
            texts: &'a [String],
        ) -> BoxFuture<'a, Result<Vec<Vec<f32>>, AgentError>> {
            self.0.embed(texts)
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DIRECTORY);
    let before = {
        let store = AletheiaStores::open(&path, embedder(), TEST_HISTORY)
            .await
            .unwrap();
        append_then_clear(&store).await
    };
    let renamed = || Arc::new(Renamed(HashingEmbedder::new(64)));
    let store = AletheiaStores::open(&path, renamed(), TEST_HISTORY)
        .await
        .unwrap();
    assert_eq!(
        dentist(&store, Some(before)).await,
        Vec::new(),
        "the old snapshots hold vectors of the old model"
    );
    let meta = store
        .db
        .read(|tx| find_one(tx, META, "kind", META))
        .await
        .unwrap()
        .unwrap();
    assert!(int(&meta, "embedded_ms") > before);
    // A clear under the new model is found as of a time before it.
    store
        .append(
            &log_scope(),
            &EditKey::new("a2"),
            episode("e2", "moved the dentist to Friday"),
            10,
        )
        .await
        .unwrap();
    tick().await;
    let then = now_ms();
    tick().await;
    EpisodeStore::clear(&store, &log_scope(), &EditKey::new("c2"))
        .await
        .unwrap();
    let past = dentist(&store, Some(then)).await;
    assert_eq!(past.len(), 1, "{past:?}");
    assert_eq!(past[0].text, "moved the dentist to Friday");
    drop(store);
    let store = AletheiaStores::open(&path, renamed(), TEST_HISTORY)
        .await
        .unwrap();
    assert_eq!(
        dentist(&store, Some(before)).await,
        Vec::new(),
        "a reopen keeps the time of the change"
    );
}

/// Issue 130: a recall as of a past time also keeps out a hit with no
/// likeness. The clear leaves the facts to the temporal index only.
#[tokio::test]
async fn an_as_of_recall_keeps_out_a_hit_with_no_likeness() {
    let store = store().await;
    for (n, text) in ["Mark drinks green tea", "the car is blue"]
        .into_iter()
        .enumerate()
    {
        store
            .apply(&scope(), add(text), &EditKey::new(format!("k{n}")))
            .await
            .unwrap();
    }
    tick().await;
    let then = now_ms();
    tick().await;
    MemoryStore::clear(&store, &scope()).await.unwrap();
    let mut query = recall("tea", vec![RecallKind::Fact]);
    query.window = Window::Then(then);
    let past = store.recall(&query).await.unwrap();
    let texts: Vec<&str> = past.iter().map(|hit| hit.text.as_str()).collect();
    assert_eq!(texts, vec!["Mark drinks green tea"]);
}
