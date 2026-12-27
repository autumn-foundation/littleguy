//! Tests for the facts that the move from `memory.db` writes (issue 129).
//! `memory.db` keeps no add time, so a moved fact is undated.

use autumn_harvest_agent::memory::{EditKey, MemoryStore};

use super::reembed::Settings;
use super::tests::{add, embedder, episode, log_scope, recall, remove, scope, store};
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

/// The rows of a `memory.db` with `edits` edit keys, one fact and one
/// episode log.
fn large_rows(edits: usize) -> MemoryRows {
    let mut rows = rows_with(&["I prefer green tea"]);
    rows.edits = (0..edits)
        .map(|n| (scope().as_str().to_owned(), format!("k{n}"), None))
        .collect();
    rows
}

/// Issue 493: one commit holds more entries than one default stripe of the
/// write-ahead log, and the move still commits on the disk.
#[tokio::test]
async fn a_large_memory_db_moves_in_one_commit() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DIRECTORY);
    let edits = usize::try_from(MAX_EDIT_KEYS).unwrap();
    {
        let store = AletheiaStores::open(&path, embedder(), 0).await.unwrap();
        assert!(store.import(large_rows(edits)).await.unwrap());
    }
    let store = AletheiaStores::open(&path, embedder(), 0).await.unwrap();
    assert!(store.imported().await.unwrap());
    let keys = store
        .db
        .read(|tx| Ok(find_all(tx, EDIT_KEY, "kind", EDIT_KEY)?.len()))
        .await
        .unwrap();
    assert_eq!(keys, edits, "the reopen reads each edit key back");
    // A clear retracts them all in one commit.
    MemoryStore::clear(&store, &scope()).await.unwrap();
}

/// The most operations that the engine takes in one transaction.
const TRANSACTION: usize = 50_000;

/// Issue 493: a move that fails names its step and its counts, and no value
/// of the owner. It writes nothing, so the next start tries again.
#[tokio::test]
async fn a_move_that_fails_names_its_step() {
    let store = store().await;
    let error = store.import(large_rows(TRANSACTION)).await.unwrap_err();
    let text = error.to_string();
    assert!(
        text.contains("the move stopped at the facts of scope 1"),
        "{text}"
    );
    assert!(text.contains("50000 edit keys, 1 scopes"), "{text}");
    assert!(
        !text.contains("green tea") && !text.contains("mark"),
        "{text}"
    );
    assert!(!store.imported().await.unwrap());
    assert!(store.import(rows_with(&["a fact"])).await.unwrap());
}

/// AletheiaDB 0.6 takes a commit that is larger than the stripe of the log,
/// and a reopen reads it back.
#[tokio::test]
async fn a_move_larger_than_the_log_stripe_commits() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DIRECTORY);
    {
        let store = AletheiaStores::open(&path, embedder(), 0).await.unwrap();
        assert!(store.import(large_rows(LOG_ENTRIES)).await.unwrap());
    }
    let store = AletheiaStores::open(&path, embedder(), 0).await.unwrap();
    assert!(store.imported().await.unwrap());
    let keys = store
        .db
        .read(|tx| Ok(find_all(tx, EDIT_KEY, "kind", EDIT_KEY)?.len()))
        .await
        .unwrap();
    assert_eq!(keys, LOG_ENTRIES);
}

#[test]
fn an_open_names_its_step_and_keeps_other_dimensions() {
    let failed: Result<(), _> = Err(AletheiaDbError::Internal("a storage error occurred".into()));
    let error = named("the write of the edges", failed).unwrap_err();
    assert!(
        error
            .to_string()
            .starts_with("the open stopped at the write of the edges: "),
        "{error}"
    );
    let other: Result<(), _> = Err(OpenError::Dimensions {
        stored: 8,
        configured: 16,
    });
    assert!(matches!(
        named("the check of the embedder", other),
        Err(OpenError::Dimensions { .. })
    ));
}

/// The nodes of `label` in the store.
async fn count(store: &AletheiaStores, label: &'static str) -> usize {
    store
        .db
        .read(move |tx| Ok(find_all(tx, label, "kind", label)?.len()))
        .await
        .unwrap()
}

/// A clear of the memory takes the ended facts too.
#[tokio::test]
async fn a_clear_of_the_memory_leaves_no_ended_fact() {
    let store = store().await;
    for (key, op) in [
        ("a", add("I like tea")),
        ("b", remove("tea")),
        ("c", add("I ski")),
    ] {
        store.apply(&scope(), op, &EditKey::new(key)).await.unwrap();
    }
    assert_eq!(count(&store, FACT).await, 2);
    MemoryStore::clear(&store, &scope()).await.unwrap();
    assert_eq!(count(&store, FACT).await, 0);
}

/// A clear of the episodes takes those that left the log too.
#[tokio::test]
async fn a_clear_of_the_episodes_leaves_none_that_left_the_log() {
    let store = store().await;
    for n in 0..4 {
        let (key, id) = (format!("k{n}"), format!("e{n}"));
        EpisodeStore::append(
            &store,
            &log_scope(),
            &EditKey::new(key),
            episode(&id, "a talk"),
            2,
        )
        .await
        .unwrap();
    }
    assert_eq!(count(&store, EPISODE).await, 4);
    EpisodeStore::clear(&store, &log_scope(), &EditKey::new("c1"))
        .await
        .unwrap();
    assert_eq!(count(&store, EPISODE).await, 0);
}
