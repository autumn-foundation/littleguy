//! A memory with a looped history opens (ADR
//! `a-looped-history-mends-at-open`). The engine breaks the loops since
//! AletheiaDB 0.6. Before that, such an open never ended.

use std::path::Path;
use std::time::Duration;

use autumn_harvest_agent::memory::EditKey;
use autumn_plugin_aletheiadb::aletheiadb::storage::index_persistence::formats::{
    PersistedVersionType, TemporalIndexData,
};
use autumn_plugin_aletheiadb::aletheiadb::storage::index_persistence::temporal::{
    load_temporal_index, save_temporal_index,
};

use super::tests::{add, embedder, recall, replace, scope};
use super::*;

/// The history file of the store in `dir`.
fn history(dir: &Path) -> PathBuf {
    dir.join("indexes/indexes/temporal/versions.idx")
}

/// Writes a fact, changes it, saves the indexes and closes the store.
async fn seed(dir: &Path) {
    let store = AletheiaStores::open(dir, embedder(), 0).await.unwrap();
    for (key, op) in [
        ("k1", add("Mark likes green tea")),
        ("k2", add("Mark rides a bicycle")),
        ("k3", replace("green tea", "Mark likes black tea")),
    ] {
        store.apply(&scope(), op, &EditKey::new(key)).await.unwrap();
    }
    store
        .db
        .with_engine("persist", |engine| {
            engine.persist_indexes().map_err(AletheiaDbError::from)
        })
        .await
        .unwrap();
}

/// Makes each delta of the history of `dir` name itself, as the second
/// replay did. Gives how many.
fn tamper(dir: &Path) -> usize {
    let mut data: TemporalIndexData = load_temporal_index(&history(dir)).unwrap();
    let mut looped = 0;
    for version in &mut data.node_versions {
        if matches!(version.version_type, PersistedVersionType::Delta { .. }) {
            version.prev_version = Some(version.version_id);
            looped += 1;
        }
    }
    save_temporal_index(&data, &history(dir)).unwrap();
    looped
}

#[tokio::test]
async fn a_looped_memory_opens_and_keeps_what_it_knows() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join(DIRECTORY);
    seed(&dir).await;
    let looped = tamper(&dir);
    assert!(looped > 0, "the seed changes a node");

    let store = tokio::time::timeout(
        Duration::from_secs(60),
        AletheiaStores::open(&dir, embedder(), 0),
    )
    .await
    .expect("the open ends")
    .unwrap();
    let block = MemoryStore::load(&store, &scope()).await.unwrap();
    let text = format!("{block:?}");
    assert!(text.contains("Mark likes black tea"), "{text}");
    assert!(text.contains("Mark rides a bicycle"), "{text}");
    let hits = store
        .recall(&recall("bicycle", vec![RecallKind::Fact]))
        .await
        .unwrap();
    assert!(hits.iter().any(|hit| hit.text.contains("bicycle")));
    // The memory still takes a change.
    let op = replace("bicycle", "Mark rides a tandem");
    store
        .apply(&scope(), op, &EditKey::new("k4"))
        .await
        .unwrap();
    drop(store);

    // The next open reads what the first one kept.
    let store = AletheiaStores::open(&dir, embedder(), 0).await.unwrap();
    let text = format!("{:?}", MemoryStore::load(&store, &scope()).await.unwrap());
    assert!(text.contains("Mark rides a tandem"), "{text}");
}
