//! Old versions of the memory move to disk in the background, and each read
//! gives the same answer (ADR `old-history-goes-to-disk`).

use std::sync::Arc;
use std::time::Duration;

use autumn_harvest_agent::episode::EpisodeStore;
use autumn_harvest_agent::memory::{EditKey, MemoryStore};
use littleguy_core::embed::{Embedder, HashingEmbedder};

use super::tests::{add, embedder, episode, log_scope, recall, replace, scope};
use super::*;
use crate::memory_health::NodeDetail;

/// The folder of the sorted files in the memory directory.
const SORTED: &str = "cold.redb.sorted";

/// A pause, so two writes and a read fall on distinct milliseconds.
async fn tick() {
    tokio::time::sleep(Duration::from_millis(20)).await;
}

/// Writes a fact, changes it four times, and clears an episode. Returns a
/// time at which the third text of the fact and the episode were current.
async fn live_a_little(store: &AletheiaStores) -> i64 {
    let edit = |n: usize| EditKey::new(format!("k{n}"));
    store
        .apply(&scope(), add("The owner lives in city 0"), &edit(0))
        .await
        .unwrap();
    store
        .append(
            &log_scope(),
            &EditKey::new("a1"),
            episode("e1", "booked the dentist for Tuesday"),
            10,
        )
        .await
        .unwrap();
    let mut then = 0;
    for n in 1..5 {
        let text = format!("The owner lives in city {n}");
        store
            .apply(&scope(), replace("lives in city", &text), &edit(n))
            .await
            .unwrap();
        tick().await;
        if n == 2 {
            then = now_ms();
            tick().await;
        }
    }
    EpisodeStore::clear(store, &log_scope(), &EditKey::new("c1"))
        .await
        .unwrap();
    then
}

/// What a recall as of `then` finds, and each current node with its versions.
async fn answers(store: &AletheiaStores, then: i64) -> (Vec<String>, Vec<NodeDetail>) {
    let mut found = Vec::new();
    for (text, kind) in [
        ("where does the owner live city", RecallKind::Fact),
        ("dentist Tuesday", RecallKind::Episode),
    ] {
        let mut query = recall(text, vec![kind]);
        query.window = Window::Then(then);
        let hits = store.recall(&query).await.unwrap();
        found.extend(hits.into_iter().map(|hit| hit.text));
    }
    let mut nodes = Vec::new();
    for label in health::LABELS {
        for node in store.browse(label, health::MAX_BROWSE).await.unwrap() {
            nodes.push(store.node_detail(node.id).await.unwrap().unwrap());
        }
    }
    (found, nodes)
}

/// Moves each old version to disk, as the background flush does an hour
/// later.
async fn flush(store: &AletheiaStores) {
    let report = store
        .db
        .with_engine("flush_history", |engine| engine.flush_history())
        .await
        .unwrap();
    assert!(report.versions_moved() > 0, "{report:?}");
}

#[tokio::test]
async fn a_store_on_disk_flushes_its_old_versions_in_the_background() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DIRECTORY);
    let store = AletheiaStores::open(&path, embedder(), TEST_HISTORY)
        .await
        .unwrap();
    let stats = store
        .db
        .with_engine("flush_stats", |engine| {
            Ok::<_, AletheiaDbError>(engine.history_flush_stats())
        })
        .await
        .unwrap()
        .expect("cold storage is on");
    assert!(stats.automatic);
    assert!(path.join(SORTED).is_dir());
}

/// The settings of the fleet, with an age and an interval that a test can
/// wait for. No call starts the flush.
#[tokio::test]
async fn the_background_flush_moves_versions_with_no_call() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = fleet_template(embedder().dimensions(), TEST_HISTORY);
    config.path = dir.path().to_string_lossy().into_owned();
    let historical = config.database["historical"].as_table_mut().unwrap();
    let mut span = toml::Table::new();
    span.insert("secs".into(), 0.into());
    span.insert("nanos".into(), 0.into());
    historical.insert("migration_age_threshold".into(), span.clone().into());
    span.insert("nanos".into(), 50_000_000.into());
    historical.insert("flush_interval".into(), span.into());
    let db = AletheiaDb::open(config).await.unwrap();
    crate::aletheia::ready_on_fleet(&db).await.unwrap();
    let store = AletheiaStores::on_fleet(db, dir.path(), embedder(), TEST_HISTORY, 0)
        .await
        .unwrap();
    let then = live_a_little(&store).await;
    let mut versions = store.health().await.unwrap().versions;
    for _ in 0..200 {
        if versions.on_disk > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        versions = store.health().await.unwrap().versions;
    }
    assert!(versions.on_disk > 0, "{versions:?}");
    assert_eq!(versions.flush_error, None);
    let (found, _) = answers(&store, then).await;
    assert!(found.iter().any(|text| text.ends_with("city 2")));
}

#[tokio::test]
async fn each_read_gives_the_same_answer_after_a_flush_and_a_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DIRECTORY);
    let (then, before) = {
        let store = AletheiaStores::open(&path, embedder(), TEST_HISTORY)
            .await
            .unwrap();
        let then = live_a_little(&store).await;
        let before = answers(&store, then).await;
        assert!(before.0.iter().any(|text| text.ends_with("city 2")));
        assert!(before.0.iter().any(|text| text.contains("dentist")));
        let counted = store.health().await.unwrap().versions;
        assert_eq!(counted.on_disk, 0);
        flush(&store).await;
        assert_eq!(answers(&store, then).await, before);
        // The counts of the history hold both tiers, so a flush does not
        // look like a loss.
        let after = store.health().await.unwrap().versions;
        assert!(after.on_disk > 0, "{after:?}");
        assert_eq!(after.node_versions, counted.node_versions);
        assert_eq!(after.edge_versions, counted.edge_versions);
        assert_eq!(
            after.anchors + after.deltas + after.on_disk,
            after.node_versions + after.edge_versions,
        );
        (then, before)
    };
    let store = AletheiaStores::open(&path, embedder(), TEST_HISTORY)
        .await
        .unwrap();
    assert!(store.health().await.unwrap().versions.on_disk > 0);
    assert_eq!(answers(&store, then).await, before);
}

/// The move copies the directory and opens the copy with its own settings.
/// The old versions must come along.
#[tokio::test]
async fn a_move_to_other_dimensions_keeps_the_versions_on_disk() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DIRECTORY);
    let texts = |nodes: Vec<NodeDetail>| -> Vec<Vec<String>> {
        nodes
            .into_iter()
            .map(|node| {
                let mut texts: Vec<String> = node
                    .versions
                    .iter()
                    .filter_map(|v| Some(v.properties.get("text")?.as_str()?.to_owned()))
                    .collect();
                texts.dedup();
                texts
            })
            .collect()
    };
    let (then, before) = {
        let store = AletheiaStores::open(&path, embedder(), 0).await.unwrap();
        let then = live_a_little(&store).await;
        flush(&store).await;
        (then, texts(answers(&store, then).await.1))
    };
    let wider: Arc<dyn Embedder> = Arc::new(HashingEmbedder::new(32));
    let store = AletheiaStores::open(&path, wider, 0).await.unwrap();
    assert!(store.health().await.unwrap().versions.on_disk > 0);
    assert_eq!(texts(answers(&store, then).await.1), before);
}

#[tokio::test]
async fn a_store_in_memory_has_no_files_and_no_flush() {
    let store = super::tests::store().await;
    let stats = store
        .db
        .with_engine("flush_stats", |engine| {
            Ok::<_, AletheiaDbError>(engine.history_flush_stats())
        })
        .await
        .unwrap();
    assert_eq!(stats, None);
    assert_eq!(store.health().await.unwrap().versions.on_disk, 0);
}

/// The engine logs nothing when a flush fails, so the health says why. The
/// versions stay in memory.
#[tokio::test]
async fn a_flush_that_fails_shows_in_the_health_and_loses_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DIRECTORY);
    let store = AletheiaStores::open(&path, embedder(), TEST_HISTORY)
        .await
        .unwrap();
    let then = live_a_little(&store).await;
    let before = answers(&store, then).await;
    std::fs::remove_dir_all(path.join(SORTED)).unwrap();
    store
        .db
        .with_engine("flush_history", |engine| engine.flush_history())
        .await
        .unwrap_err();
    let versions = store.health().await.unwrap().versions;
    assert!(versions.flush_error.is_some(), "{versions:?}");
    assert_eq!(versions.on_disk, 0);
    assert_eq!(answers(&store, then).await, before);
}
