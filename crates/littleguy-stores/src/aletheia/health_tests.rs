//! The health of the store and the browse of its graph (ADR
//! `memory-health`).

use autumn_harvest_agent::episode::EpisodeStore;
use autumn_harvest_agent::memory::{EditKey, MemoryStore};

use super::health::{LABELS, MAX_BROWSE, disk_of};
use super::tests::{add, embedder, episode, log_scope, replace, scope, store};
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

#[tokio::test]
async fn a_store_on_disk_syncs_its_log_on_each_write() {
    // ADR `the-memory-log-syncs-on-the-write`: no flusher thread wakes on
    // a timer, and a write still lasts across a reopen.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DIRECTORY);
    let store = AletheiaStores::open(&path, embedder(), 0).await.unwrap();
    store
        .apply(&scope(), add("Mark likes tea"), &EditKey::new("k1"))
        .await
        .unwrap();
    let health = store.health().await.unwrap();
    assert_eq!(health.wal.durability, "synchronous");
    assert!(health.wal.healthy);
    let nodes = health.nodes;
    drop(store);
    let store = AletheiaStores::open(&path, embedder(), 0).await.unwrap();
    assert_eq!(store.health().await.unwrap().nodes, nodes);
}

#[tokio::test]
async fn a_store_in_memory_syncs_its_log_on_each_write() {
    let store = store().await;
    let health = store.health().await.unwrap();
    assert_eq!(health.wal.durability, "synchronous");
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

/// Copies the WAL of the directory `from` to `to`, and nothing else. A
/// crash before a persist leaves this state.
fn copy_wal(from: &std::path::Path, to: &std::path::Path) {
    let (from, to) = (from.join("wal"), to.join("wal"));
    std::fs::create_dir_all(&to).unwrap();
    for file in std::fs::read_dir(&from).unwrap() {
        let file = file.unwrap();
        std::fs::copy(file.path(), to.join(file.file_name())).unwrap();
    }
}

/// Appends the episode `id` of one chat.
async fn chat(store: &AletheiaStores, id: &str) {
    store
        .append(
            &log_scope(),
            &EditKey::new(format!("episode:{id}")),
            episode(id, "a chat"),
            100,
        )
        .await
        .unwrap();
}

/// Writes two chats, an add and then a replace, as the daemon does. Then
/// copies the WAL alone to `<dir>/crashed`, and returns that directory.
async fn crashed_after_a_replace(dir: &std::path::Path, history: usize) -> std::path::PathBuf {
    let path = dir.join(DIRECTORY);
    let crashed = dir.join("crashed").join(DIRECTORY);
    let store = AletheiaStores::open(&path, embedder(), history)
        .await
        .unwrap();
    store
        .apply(&scope(), add("Snag likes tea"), &EditKey::new("k1"))
        .await
        .unwrap();
    chat(&store, "e1").await;
    store
        .apply(
            &scope(),
            replace("tea", "Snag likes cake"),
            &EditKey::new("k2"),
        )
        .await
        .unwrap();
    chat(&store, "e2").await;
    copy_wal(&path, &crashed);
    crashed
}

/// Opens `dir` with no recount, as the fleet opens it.
async fn open_raw(dir: &std::path::Path, history: usize) -> AletheiaDb {
    let mut config = fleet_template(embedder().dimensions(), history);
    config.path = dir.to_string_lossy().into_owned();
    AletheiaDb::open(config).await.unwrap()
}

/// Issue #228: a full replay of the WAL counts a replaced version two
/// times. The open recounts, so the health answers.
#[tokio::test]
async fn a_replace_and_a_full_replay_keep_the_health_whole() {
    let dir = tempfile::tempdir().unwrap();
    let crashed = crashed_after_a_replace(dir.path(), TEST_HISTORY).await;
    // The replay counts a version two times. So the test shows the bug.
    let copy = dir.path().join("copy").join(DIRECTORY);
    copy_wal(&crashed, &copy);
    let db = open_raw(&copy, TEST_HISTORY).await;
    assert!(!counters_agree(&db).await.unwrap());
    drop(db);

    let store = AletheiaStores::open(&crashed, embedder(), TEST_HISTORY)
        .await
        .unwrap();
    let versions = store.health().await.unwrap().versions;
    assert!(!versions.miscounted, "{versions:?}");
    assert_eq!(
        versions.anchors + versions.deltas,
        versions.node_versions + versions.edge_versions,
        "{versions:?}"
    );
    let blocks = MemoryStore::load(&store, &scope()).await.unwrap();
    let memory = blocks.iter().find(|b| b.label == "memory").unwrap();
    assert_eq!(memory.entries, vec![String::from("Snag likes cake")]);

    // The facts keep the history that the store wrote before the crash.
    let intact = AletheiaStores::open(dir.path().join(DIRECTORY), embedder(), TEST_HISTORY)
        .await
        .unwrap();
    for fact in intact.browse(FACT, MAX_BROWSE).await.unwrap() {
        let before = intact.node_detail(fact.id).await.unwrap().unwrap();
        let after = store.node_detail(fact.id).await.unwrap().unwrap();
        assert_eq!(after.versions, before.versions, "fact {}", fact.id);
    }
    drop(intact);

    // The recount persisted the indexes, so a later open restores them.
    drop(store);
    let store = AletheiaStores::open(&crashed, embedder(), TEST_HISTORY)
        .await
        .unwrap();
    assert_eq!(store.health().await.unwrap().versions, versions);
}

/// Counters that still disagree never fail the health read, and never
/// panic. The health marks its version counts, and every other count
/// matches a store whose counters agree (issue #228).
#[tokio::test]
async fn a_health_read_on_counters_that_disagree_still_answers() {
    let dir = tempfile::tempdir().unwrap();
    let crashed = crashed_after_a_replace(dir.path(), 0).await;
    // `on_fleet` takes the database as the fleet opened it, with no
    // recount. So the counters of the replay stay.
    let db = open_raw(&crashed, 0).await;
    assert!(!counters_agree(&db).await.unwrap());
    let store = AletheiaStores::on_fleet(db, &crashed, embedder(), 0, 0)
        .await
        .unwrap();
    let health = store.health().await.unwrap();
    assert!(health.versions.miscounted, "{:?}", health.versions);

    // The store that the crash left behind holds the same graph.
    let intact = AletheiaStores::open(dir.path().join(DIRECTORY), embedder(), 0)
        .await
        .unwrap();
    let whole = intact.health().await.unwrap();
    assert!(!whole.versions.miscounted, "{:?}", whole.versions);
    assert_eq!(health.nodes, whole.nodes);
    assert_eq!(health.edges, whole.edges);
    assert_eq!(health.vectors, whole.vectors);
    assert_eq!(health.labels, whole.labels);
    assert_eq!(health.entities, whole.entities);
    assert_eq!(health.relations, whole.relations);
    assert!(health.nodes > 0, "{health:?}");
    // A second read answers the same: the read changes no state.
    assert_eq!(store.health().await.unwrap().versions, health.versions);
}

/// A recount that does not repair the counters warns and keeps the store.
/// It never reopens a second time.
#[tokio::test]
async fn a_recount_that_does_not_repair_reopens_one_time() {
    let dir = tempfile::tempdir().unwrap();
    let crashed = crashed_after_a_replace(dir.path(), 0).await;
    let second = dir.path().join("second").join(DIRECTORY);
    copy_wal(&crashed, &second);
    let reopens = std::sync::atomic::AtomicUsize::new(0);
    // The reopen opens a second copy that the persist did not touch.
    let db = open_counted(open_raw(&crashed, 0).await, |db| {
        drop(db);
        reopens.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let second = second.clone();
        async move { Ok::<_, AletheiaDbError>(open_raw(&second, 0).await) }
    })
    .await
    .unwrap();
    assert_eq!(reopens.into_inner(), 1);
    assert!(!counters_agree(&db).await.unwrap());
}

/// Counters that agree never reopen the store.
#[tokio::test]
async fn counters_that_agree_never_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DIRECTORY);
    let store = AletheiaStores::open(&path, embedder(), 0).await.unwrap();
    store
        .apply(&scope(), add("Snag likes tea"), &EditKey::new("k1"))
        .await
        .unwrap();
    drop(store);
    let db = open_counted(open_raw(&path, 0).await, |_| async {
        Err::<AletheiaDb, _>(AletheiaDbError::Internal(String::from("no reopen")))
    })
    .await
    .unwrap();
    assert!(counters_agree(&db).await.unwrap());
}

/// A persist that fails keeps the store open: the counters only break the
/// health read.
#[tokio::test]
async fn a_persist_that_fails_keeps_the_store_open() {
    let dir = tempfile::tempdir().unwrap();
    let crashed = crashed_after_a_replace(dir.path(), 0).await;
    let db = open_raw(&crashed, 0).await;
    // A file in the place of the folder of the indexes makes the persist fail.
    let indexes = crashed.join("indexes");
    if indexes.exists() {
        std::fs::remove_dir_all(&indexes).unwrap();
    }
    std::fs::write(&indexes, b"not a folder").unwrap();
    let db = open_counted(db, |_| async {
        Err::<AletheiaDb, _>(AletheiaDbError::Internal(String::from("no reopen")))
    })
    .await
    .unwrap();
    assert!(!counters_agree(&db).await.unwrap());
}
