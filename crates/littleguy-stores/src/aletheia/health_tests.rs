//! The health of the store and the browse of its graph (ADR
//! `memory-health`).

use autumn_harvest_agent::memory::{EditKey, MemoryStore};

use super::health::{LABELS, MAX_BROWSE, disk_of};
use super::tests::{add, embedder, scope, store};
use super::*;

#[tokio::test]
async fn the_health_counts_what_the_store_holds() {
    let store = store().await;
    for (i, text) in ["Mark likes tea", "Mark lives in Ohio"].iter().enumerate() {
        store
            .apply(&scope(), add(text), &EditKey::new(format!("k{i}")))
            .await
            .unwrap();
    }
    let health = store.health().await.unwrap();
    assert_eq!(health.dimensions, 64);
    assert!(health.nodes >= 2, "{health:?}");
    let facts = health.labels.iter().find(|l| l.label == FACT).unwrap();
    assert_eq!(facts.nodes, 2);
    // Each fact carries an embedding, so each one is a vector.
    assert!(health.vectors >= 2, "{health:?}");
    assert!(health.versions.node_versions >= health.nodes);
    assert!(health.wal.healthy);
    // The test store keeps the temporal vector index.
    let history = health.history.unwrap();
    assert_eq!(history.max_snapshots, 64);
    // A store in memory has no directory.
    assert_eq!(health.disk.bytes, 0);
    assert!(store.directory().is_none());
    // The writes and the reads are counted, and none failed.
    let writes = health.calls.iter().find(|c| c.kind == "write").unwrap();
    assert!(writes.calls >= 2);
    assert_eq!(writes.errors, 0);
    assert!(writes.p50_micros <= writes.p99_micros);
    assert!(writes.p99_micros <= writes.max_micros);
    assert!(health.last_error.is_none());
    assert!(health.opened_ms > 0);
}

#[tokio::test]
async fn a_store_on_disk_reports_its_size_and_its_backups() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DIRECTORY);
    let backup = dir.path().join(format!("{DIRECTORY}.backup-256-1"));
    std::fs::create_dir_all(&backup).unwrap();
    std::fs::write(backup.join("old"), [0_u8; 100]).unwrap();
    let store = AletheiaStores::open(&path, embedder(), 0).await.unwrap();
    store
        .apply(&scope(), add("Mark likes tea"), &EditKey::new("k1"))
        .await
        .unwrap();
    let health = store.health().await.unwrap();
    assert_eq!(store.directory(), Some(path.as_path()));
    assert!(health.disk.bytes > 0, "{:?}", health.disk);
    assert_eq!(
        health.disk.bytes,
        health.disk.parts.iter().map(|p| p.bytes).sum::<u64>()
    );
    // The largest part comes first.
    assert!(
        health
            .disk
            .parts
            .windows(2)
            .all(|pair| pair[0].bytes >= pair[1].bytes)
    );
    assert_eq!(health.disk.backups.len(), 1);
    assert_eq!(health.disk.backups[0].bytes, 100);
    // History 0 turns the temporal vector index off.
    assert!(health.history.is_none());
}

#[test]
fn a_missing_directory_has_no_size() {
    let dir = tempfile::tempdir().unwrap();
    let disk = disk_of(&dir.path().join("gone"));
    assert_eq!(disk.bytes, 0);
    assert_eq!(disk.parts.len(), 0);
    assert_eq!(disk.backups.len(), 0);
}

#[tokio::test]
async fn a_browse_lists_the_newest_nodes_without_their_embedding() {
    let store = store().await;
    for (i, text) in ["first fact", "second fact", "third fact"]
        .iter()
        .enumerate()
    {
        store
            .apply(&scope(), add(text), &EditKey::new(format!("k{i}")))
            .await
            .unwrap();
    }
    let nodes = store.browse(FACT, 2).await.unwrap();
    assert_eq!(nodes.len(), 2);
    assert!(nodes[0].id > nodes[1].id, "newest first");
    for node in &nodes {
        assert_eq!(node.label, FACT);
        assert!(!node.properties.contains_key(EMBEDDING));
    }
    // A limit of 0 still lists one, and a huge one stops at the cap.
    assert_eq!(store.browse(FACT, 0).await.unwrap().len(), 1);
    assert_eq!(store.browse(FACT, usize::MAX).await.unwrap().len(), 3);
    const { assert!(MAX_BROWSE >= 3) };
    // A label that littleguy never writes does not browse.
    let error = store.browse("Secret", 5).await.unwrap_err();
    assert!(error.to_string().contains("not a label"), "{error}");
    assert!(LABELS.contains(&FACT));
}

#[tokio::test]
async fn a_node_shows_its_versions_and_edges() {
    let store = store().await;
    store
        .apply(&scope(), add("Mark likes tea"), &EditKey::new("k1"))
        .await
        .unwrap();
    let id = store.browse(FACT, 1).await.unwrap()[0].id;
    let detail = store.node_detail(id).await.unwrap().unwrap();
    assert_eq!(detail.node.id, id);
    assert!(!detail.node.properties.contains_key(EMBEDDING));
    assert_ne!(detail.versions.len(), 0);
    for version in &detail.versions {
        assert!(!version.properties.contains_key(EMBEDDING));
    }
    assert!(store.node_detail(u64::MAX / 2).await.unwrap().is_none());
}

#[tokio::test]
async fn a_checkpoint_saves_the_indexes_for_the_next_open() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DIRECTORY);
    let store = AletheiaStores::open(&path, embedder(), 0).await.unwrap();
    store
        .apply(&scope(), add("Mark likes tea"), &EditKey::new("k1"))
        .await
        .unwrap();
    store.checkpoint().await.unwrap();
    let saved = disk_of(&path);
    assert!(
        saved
            .parts
            .iter()
            .any(|part| part.name == "indexes" && part.bytes > 0),
        "{saved:?}"
    );
    // A store in memory has nothing to save.
    super::tests::store().await.checkpoint().await.unwrap();
}
