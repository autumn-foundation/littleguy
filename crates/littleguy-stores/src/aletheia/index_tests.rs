//! Tests for the vector index at open (ADR
//! `the-open-keeps-a-full-vector-index`): an index that holds each vector
//! stays as it is, and one that lost a vector fills again.

use std::path::Path;

use autumn_harvest_agent::episode::EpisodeStore;
use autumn_harvest_agent::memory::EditKey;

use super::graph::find_all;
use super::health::Search;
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
    let mut config = fleet_template(embedder().dimensions(), history);
    config.auto_vector_index = false;
    config.path = dir.to_string_lossy().into_owned();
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
        // Exercise the index even when recall would scan this small store.
        let query = Search {
            embedding: embedder()
                .embed(&[topic.to_owned()])
                .await
                .unwrap()
                .remove(0),
            k: 1,
            label: Some(EPISODE),
            as_of: None,
        };
        let hits = store.db.semantic_search(query).await.unwrap();
        found.push(super::graph::text(&hits[0].node, "text").unwrap());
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

/// A stop cut a save between the vectors and the ids of their nodes. The
/// times of the files show it.
#[tokio::test]
async fn vectors_without_the_ids_of_their_nodes_fill_again() {
    for history in [0, TEST_HISTORY] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DIRECTORY);
        write(&path, history, 0..5, true).await;
        let ids = Ids::of(&path);
        write(&path, history, 5..8, true).await;
        ids.put_back(false);
        assert_eq!(best(&path, history).await, TOPICS, "history {history}");
    }
}

/// The ids are of the first save, the vectors of the second and the nodes
/// of the third, and the times of the files do not show it. The fill gives
/// a node a key that the vectors hold already, and the engine refuses it.
#[tokio::test]
async fn an_index_that_the_engine_refuses_fills_again() {
    for history in [0, TEST_HISTORY] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DIRECTORY);
        write(&path, history, 0..4, true).await;
        let ids = Ids::of(&path);
        write(&path, history, 4..6, true).await;
        let file = vectors(&path).join(EMBEDDING).join("current.usearch");
        let second = std::fs::read(&file).unwrap();
        write(&path, history, 6..8, true).await;
        overwrite(&file, &second, true);
        ids.put_back(true);
        assert_eq!(best(&path, history).await, TOPICS, "history {history}");
    }
}

/// The files that name the node of each vector, as one save wrote them.
struct Ids(Vec<(PathBuf, Vec<u8>)>);

impl Ids {
    fn of(dir: &Path) -> Self {
        let folder = vectors(dir).join(EMBEDDING);
        Self(
            ["current.usearch.mappings", "mappings.idx"]
                .map(|name| folder.join(name))
                .map(|file| (file.clone(), std::fs::read(file).unwrap()))
                .into(),
        )
    }

    /// Writes the files again. `hidden` keeps the times of the files there.
    fn put_back(&self, hidden: bool) {
        for (file, bytes) in &self.0 {
            overwrite(file, bytes, hidden);
        }
    }
}

/// Writes `bytes` to `file` with an old time, or with the time that the
/// file has when `hidden` is set.
fn overwrite(file: &Path, bytes: &[u8], hidden: bool) {
    let at = if hidden {
        std::fs::metadata(file).unwrap().modified().unwrap()
    } else {
        std::time::UNIX_EPOCH
    };
    std::fs::write(file, bytes).unwrap();
    let file = std::fs::File::options().write(true).open(file).unwrap();
    file.set_modified(at).unwrap();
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
        let query = Search {
            embedding: moved,
            k: 1,
            label: None,
            as_of: None,
        };
        let hits = store.db.semantic_search(query).await.unwrap();
        assert_eq!(hits[0].node.id, first, "history {history}");
        assert!(hits[0].score > 0.99, "the index holds the new vector");
    }
}

/// Another handle, such as the `aletheia` tool, can have the memory open,
/// even in the middle of a save. Its files are not ours to move.
#[tokio::test]
async fn an_open_database_keeps_its_index_files() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DIRECTORY);
    write(&path, TEST_HISTORY, 0..3, true).await;
    let ids = Ids::of(&path);
    let config = db_config(
        path.to_string_lossy().into_owned(),
        embedder().dimensions(),
        TEST_HISTORY,
    );
    let other = open_ready(config).await.unwrap();
    // The times say that the save did not end.
    ids.put_back(false);
    drop_unordered(&path).unwrap();
    let error = index::set_aside(&path).unwrap_err();
    assert!(says_locked(&error.to_string()), "{error}");
    assert!(vectors(&path).join(EMBEDDING).exists());
    drop(other);
    let copies = std::fs::read_dir(dir.path())
        .unwrap()
        .filter(|entry| {
            let name = entry.as_ref().unwrap().file_name();
            name.to_string_lossy().contains(".old-index-")
        })
        .count();
    assert_eq!(copies, 0);
}

/// `lg serve --db lg.db` puts the memory at a path of one word. Its parent
/// is the empty path, which no read of a folder accepts.
#[test]
fn the_copies_of_a_directory_of_one_word_are_in_the_current_folder() {
    let word = std::path::Path::new("memory.aletheia");
    assert_eq!(index::beside(word), std::path::Path::new("."));
    assert!(std::fs::read_dir(index::beside(word)).is_ok());
    let nested = std::path::Path::new("data/memory.aletheia");
    assert_eq!(index::beside(nested), std::path::Path::new("data"));
}

#[test]
fn the_newest_two_copies_of_old_index_files_stay() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DIRECTORY);
    let other = dir.path().join("other.aletheia.old-index-0000000000001");
    std::fs::create_dir_all(&other).unwrap();
    // A directory with no index files makes no copy.
    index::set_aside(&path).unwrap();
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    for n in 0..4 {
        std::fs::create_dir_all(vectors(&path)).unwrap();
        std::fs::write(vectors(&path).join("save"), n.to_string()).unwrap();
        std::fs::write(path.join("node"), "kept").unwrap();
        index::set_aside(&path).unwrap();
        assert!(!vectors(&path).exists());
    }
    let mut saves: Vec<String> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().path().join("vector").join("save"))
        .filter_map(|save| std::fs::read_to_string(save).ok())
        .collect();
    saves.sort();
    assert_eq!(saves, ["2", "3"]);
    assert_eq!(std::fs::read_to_string(path.join("node")).unwrap(), "kept");
    assert!(other.exists(), "the copy of another memory stays");
}

/// A prune frees the oldest name. A new copy of the same millisecond must not
/// take it, or it is the next one to go. A clock that goes back does the same.
#[test]
fn a_new_copy_of_old_index_files_is_the_newest() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DIRECTORY);
    let copy = |at: &str| dir.path().join(format!("{DIRECTORY}.old-index-{at}"));
    for ahead in ["9000000000001", "9000000000002"] {
        std::fs::create_dir_all(copy(ahead)).unwrap();
    }
    std::fs::create_dir_all(vectors(&path)).unwrap();
    index::set_aside(&path).unwrap();
    assert!(!copy("9000000000001").exists());
    assert!(copy("9000000000002").exists());
    assert!(copy("9000000000003").join("vector").is_dir());
}

/// Runs a store on `dir` that saves its indexes in the background each
/// second. It appends the episodes of `range`, and closes when the saved
/// files hold each write. The close then writes no file.
async fn write_and_idle(dir: &Path, range: std::ops::Range<usize>) {
    use autumn_plugin_aletheiadb::aletheiadb::storage::{
        index_persistence::manifest::load_manifest, wal::LSN, wal::segment_reader,
    };
    let mut config = db_config(
        dir.to_string_lossy().into_owned(),
        embedder().dimensions(),
        TEST_HISTORY,
    );
    let policies = "[persistence.policies]\nvector.time_interval_secs = 1\n\
         graph.time_interval_secs = 1\ntemporal.time_interval_secs = 1\n\
         strings.time_interval_secs = 1";
    config
        .database
        .extend(policies.parse::<toml::Table>().unwrap());
    let db = AletheiaDb::open(config).await.unwrap();
    let store = AletheiaStores::on_fleet(db, dir, embedder(), TEST_HISTORY, 0)
        .await
        .unwrap();
    for n in range {
        let (id, key) = (format!("e{n}"), EditKey::new(format!("k{n}")));
        store
            .append(&log_scope(), &key, episode(&id, TOPICS[n]), 200)
            .await
            .unwrap();
    }
    for _ in 0..300 {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        let saved = load_manifest(&dir.join("indexes/indexes/manifest.idx"));
        let Ok(saved) = saved else { continue };
        let later = segment_reader::read_entries_from_dir(&dir.join("wal"), LSN(saved.lsn));
        if later.unwrap().is_empty() {
            return;
        }
    }
    panic!("no background save holds the writes");
}

/// A save in the background writes the vectors before the nodes. Since
/// AletheiaDB 0.7 a close after it writes nothing, when nothing changed. An
/// agent that idles before each upgrade must not fill its index each time.
#[tokio::test]
async fn an_idle_close_after_a_background_save_keeps_the_index() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DIRECTORY);
    write_and_idle(&path, 0..8).await;
    let indexes = path.join("indexes").join("indexes");
    let time = |file: PathBuf| std::fs::metadata(file).unwrap().modified().unwrap();
    assert!(
        time(vectors(&path).join(EMBEDDING).join("current.usearch"))
            <= time(indexes.join("graph").join("adjacency.idx")),
        "the save wrote the nodes last"
    );
    drop_unordered(&path).unwrap();
    assert!(vectors(&path).exists(), "the index files stay");
    let (db, index) = ready(&path, TEST_HISTORY).await;
    assert_eq!(index, Index::Kept);
    drop(db);
    assert_eq!(best(&path, TEST_HISTORY).await, TOPICS);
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

#[tokio::test]
async fn equal_episodes_do_not_hide_facts_after_a_restart() {
    use super::tests::{add, remove, scope};
    use autumn_harvest_agent::memory::MemoryStore;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DIRECTORY);
    let mut query = recall("box", vec![RecallKind::Fact]);
    query.limit = 10;
    let facts: Vec<_> = (0..8)
        .map(|i| format!("fact {i} is of box {}", i % 3))
        .collect();
    for start in 0..=8 {
        let mut config = fleet_template(256, TEST_HISTORY);
        config.auto_vector_index = false;
        config.path = path.to_string_lossy().into_owned();
        let db = AletheiaDb::open(config).await.unwrap();
        let embedder = Arc::new(littleguy_core::embed::HashingEmbedder::new(256));
        crate::aletheia::ready_on_fleet(&db).await.unwrap();
        let store = AletheiaStores::on_fleet(db, &path, embedder, TEST_HISTORY, 0)
            .await
            .unwrap();
        if start == 0 {
            let edits = [add("Ada likes tea"), remove("Ada likes tea")]
                .into_iter()
                .chain(facts.iter().map(|fact| add(fact)));
            for (n, edit) in edits.enumerate() {
                store
                    .apply(&scope(), edit, &EditKey::new(format!("f{n}")))
                    .await
                    .unwrap();
            }
            for n in 0..60 {
                let id = format!("e{n}");
                store
                    .append(&log_scope(), &EditKey::new(&id), episode(&id, "ok"), 200)
                    .await
                    .unwrap();
            }
        }
        let mut found: Vec<_> = store
            .recall(&query)
            .await
            .unwrap()
            .into_iter()
            .map(|hit| hit.text)
            .collect();
        found.sort();
        assert_eq!(found, facts, "restart {start}");
    }
}

/// Even without a fleet, restoring the temporal index can change the
/// links between live vectors. Equal scores must not shuffle the hits.
#[tokio::test]
async fn a_plain_reopen_keeps_all_matching_episodes_in_order() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DIRECTORY);
    let mut query = recall("box", vec![RecallKind::Episode]);
    query.limit = 50;
    let store = AletheiaStores::open(&path, embedder(), TEST_HISTORY)
        .await
        .unwrap();
    for n in 0..48 {
        let id = format!("e{n}");
        let entry = episode(&id, &format!("box {n}"));
        store
            .append(&log_scope(), &EditKey::new(id), entry, 200)
            .await
            .unwrap();
    }
    let before = store.recall(&query).await.unwrap();
    assert_eq!(before.len(), 48);
    drop(store);
    let store = AletheiaStores::open(&path, embedder(), TEST_HISTORY)
        .await
        .unwrap();
    assert_eq!(store.recall(&query).await.unwrap(), before);
}
