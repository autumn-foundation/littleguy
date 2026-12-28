//! Tests for the vector index at open (ADR
//! `the-open-keeps-a-full-vector-index`): an index that holds each vector
//! stays as it is, and one that lost a vector fills again.

use std::path::Path;

use autumn_harvest_agent::episode::EpisodeStore;
use autumn_harvest_agent::memory::EditKey;
use autumn_plugin_aletheiadb::SemanticQuery;

use super::graph::find_all;
use super::index::{Index, drop_unordered};
use super::tests::{embedder, episode, log_scope, recall};
use super::*;

/// The texts of the episodes, one topic each.
const TOPICS: [&str; 8] = [
    "the dentist moved to Tuesday",
    "the green bicycle needs a tyre",
    "Porto trains leave at noon",
    "the tax form is due in June",
    "a tea shop opened near the river",
    "the old piano goes to Chloe",
    "the garden wants rain",
    "Ben sold the blue car",
];

/// The folder of the persisted vector index of the directory `dir`.
fn vectors(dir: &Path) -> PathBuf {
    dir.join("indexes").join("indexes").join("vector")
}

/// Copies the files of `from` into `to`, with each folder and the time of
/// each last write.
fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).unwrap();
            let at = entry.metadata().unwrap().modified().unwrap();
            let file = std::fs::File::options().write(true).open(target).unwrap();
            file.set_modified(at).unwrap();
        }
    }
}

/// Appends the episodes of `range` to the store in `dir`, persists the
/// indexes when `persist` is set, and closes the store.
async fn write(dir: &Path, history: usize, range: std::ops::Range<usize>, persist: bool) {
    let store = AletheiaStores::open(dir, embedder(), history)
        .await
        .unwrap();
    for n in range {
        let (id, key) = (format!("e{n}"), EditKey::new(format!("k{n}")));
        store
            .append(&log_scope(), &key, episode(&id, TOPICS[n]), 200)
            .await
            .unwrap();
    }
    if persist {
        store
            .db
            .with_engine("persist", |engine| {
                engine.persist_indexes().map_err(AletheiaDbError::from)
            })
            .await
            .unwrap();
    }
}

/// Opens `dir` with no index from the plugin, and gives what became of the
/// index of the directory.
async fn ready(dir: &Path, history: usize) -> (AletheiaDb, Index) {
    let path = dir.to_string_lossy().into_owned();
    let mut config = db_config(path, embedder().dimensions(), history);
    config.auto_vector_index = false;
    let db = AletheiaDb::open(config).await.unwrap();
    let index = index::ready(&db).await.unwrap();
    (db, index)
}

/// The best episode for each topic, in a store on `dir`.
async fn best(dir: &Path, history: usize) -> Vec<String> {
    let store = AletheiaStores::open(dir, embedder(), history)
        .await
        .unwrap();
    let mut found = Vec::new();
    for topic in TOPICS {
        let hits = store
            .recall(&recall(topic, vec![RecallKind::Episode]))
            .await
            .unwrap();
        found.push(hits.first().map(|hit| hit.text.clone()).unwrap_or_default());
    }
    found
}

#[tokio::test]
async fn a_persisted_index_and_the_replay_of_later_writes_need_no_fill() {
    for history in [0, TEST_HISTORY] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DIRECTORY);
        write(&path, history, 0..5, true).await;
        let (db, index) = ready(&path, history).await;
        assert_eq!(index, Index::Kept, "the directory holds the index");
        drop(db);
        // These writes are in the log only.
        write(&path, history, 5..8, false).await;
        let (db, index) = ready(&path, history).await;
        assert_eq!(index, Index::Kept, "the replay indexed the later writes");
        drop(db);
        assert_eq!(best(&path, history).await, TOPICS);
    }
}

#[tokio::test]
async fn a_lost_index_fills_again() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DIRECTORY);
    write(&path, 0, 0..8, true).await;
    std::fs::remove_dir_all(vectors(&path)).unwrap();
    let (db, index) = ready(&path, 0).await;
    assert_eq!(index, Index::Filled(8));
    // The second call finds the index that the first one filled.
    assert_eq!(index::ready(&db).await.unwrap(), Index::Kept);
    drop(db);
    assert_eq!(best(&path, 0).await, TOPICS);
}

/// A save that did not end drops the index files. A new embedder at the
/// same start moves the memory, as it does with the files there.
#[tokio::test]
async fn a_lost_index_does_not_stop_a_move_to_new_dimensions() {
    for history in [0, TEST_HISTORY] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DIRECTORY);
        write(&path, history, 0..8, true).await;
        std::fs::remove_dir_all(vectors(&path)).unwrap();
        let wider = Arc::new(littleguy_core::embed::HashingEmbedder::new(32));
        let store = AletheiaStores::open(&path, wider, history).await.unwrap();
        let journal = reembed::status(&path).unwrap().expect("the memory moved");
        assert_eq!((journal.from.dimensions, journal.to.dimensions), (64, 32));
        node_of(&store.db, TOPICS[0]).await;
    }
}

#[tokio::test]
async fn an_index_that_lost_vectors_fills_again() {
    for history in [0, TEST_HISTORY] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DIRECTORY);
        let old = dir.path().join("old");
        write(&path, history, 0..5, true).await;
        copy(&vectors(&path), &old);
        write(&path, history, 5..8, true).await;
        // The index files of five vectors, under a manifest that covers
        // eight nodes. The replay adds none of the other three.
        std::fs::remove_dir_all(vectors(&path)).unwrap();
        copy(&old, &vectors(&path));
        let (db, index) = ready(&path, history).await;
        assert_eq!(index, Index::Filled(8), "history {history}");
        drop(db);
        assert_eq!(best(&path, history).await, TOPICS);
    }
}

/// The node of the episode whose text is `text`.
async fn node_of(db: &health::Db, text: &'static str) -> u64 {
    db.read(move |tx| {
        let all = find_all(tx, EPISODE, "kind", EPISODE)?;
        Ok(all
            .iter()
            .find(|node| node.properties["text"] == text)
            .map(|node| node.id))
    })
    .await
    .unwrap()
    .unwrap()
}

#[tokio::test]
async fn a_save_that_did_not_end_leaves_no_old_vector() {
    for history in [0, TEST_HISTORY] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DIRECTORY);
        write(&path, history, 0..5, true).await;
        let old = dir.path().join("old");
        copy(&path, &old);
        // The first episode moves next to a topic that no other one has.
        let moved = embedder()
            .embed(&[TOPICS[7].to_owned()])
            .await
            .unwrap()
            .remove(0);
        let store = AletheiaStores::open(&path, embedder(), history)
            .await
            .unwrap();
        let first = node_of(&store.db, TOPICS[0]).await;
        let values = moved.clone();
        store
            .db
            .write(move |tx| {
                tx.update_node(first, &patch(vec![(EMBEDDING, vector(&values))]))?;
                Ok(())
            })
            .await
            .unwrap();
        drop(store);
        // The daemon died after it saved the nodes: the vectors and the
        // manifest are those of the save before.
        std::fs::remove_dir_all(vectors(&path)).unwrap();
        copy(&vectors(&old), &vectors(&path));
        let manifest = ["indexes", "indexes", "manifest.idx"].join("/");
        std::fs::copy(old.join(&manifest), path.join(&manifest)).unwrap();

        let store = AletheiaStores::open(&path, embedder(), history)
            .await
            .unwrap();
        let query = SemanticQuery::new(moved).with_k(1);
        let hits = store.db.semantic_search(&query).await.unwrap();
        assert_eq!(hits[0].node.id, first, "history {history}");
        assert!(hits[0].score > 0.99, "the index holds the new vector");
    }
}

#[test]
fn only_a_save_that_ended_keeps_its_vector_files() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    // A new directory has nothing to drop.
    drop_unordered(path).unwrap();
    // Writes the files with the given times, and tells if the vectors stay.
    let stay = |nodes: u64, vector: u64, manifest: Option<u64>| {
        let indexes = path.join("indexes").join("indexes");
        let _ = std::fs::remove_dir_all(&indexes);
        let save = |file: PathBuf, at: u64| {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            let at = std::time::UNIX_EPOCH + std::time::Duration::from_secs(at);
            std::fs::File::create(file)
                .unwrap()
                .set_modified(at)
                .unwrap();
        };
        save(indexes.join("graph").join("adjacency.idx"), nodes);
        save(vectors(path).join("embedding").join("meta.idx"), vector);
        if let Some(at) = manifest {
            save(indexes.join("manifest.idx"), at);
        }
        drop_unordered(path).unwrap();
        vectors(path).exists()
    };
    assert!(stay(1, 2, Some(3)), "the save ended");
    assert!(stay(1, 2, Some(2)), "the manifest follows at once");
    assert!(!stay(3, 1, Some(2)), "the nodes are newer");
    assert!(!stay(2, 2, Some(2)), "the nodes can be of a later save");
    assert!(
        !stay(1, 3, Some(2)),
        "the vectors are newer than the manifest"
    );
    assert!(!stay(1, 2, None), "no manifest covers the vectors");
}
