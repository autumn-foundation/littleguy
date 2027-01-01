//! A copy holds the rows of one call, writes them in chunks, refuses a copy
//! past its cap, and leaves no folder behind.

use std::time::{Duration, Instant};

use autumn_plugin_aletheiadb::aletheiadb::db::SimilarityQuery;
use autumn_plugin_aletheiadb::aletheiadb::{PropertyMapBuilder, PropertyValue, ReadOps};

use super::super::tests::store;
use super::*;

fn rows(len: usize) -> Vec<Row> {
    (0..len)
        .map(|n| Row {
            id: 10_000 + n as u64,
            label: String::from("Fact"),
            properties: PropertyMapBuilder::new()
                .insert("n", i64::try_from(n).unwrap())
                .build(),
        })
        .collect()
}

fn soon() -> Instant {
    Instant::now() + Duration::from_secs(60)
}

#[test]
fn a_copy_past_one_commit_writes_in_chunks_and_maps_each_id_back() {
    // More than the 1 024 entries of one commit, of nodes and of edges.
    let rows = rows(2_500);
    let links: Vec<Link> = (0..2_100)
        .map(|n| Link {
            source: 10_000 + n,
            target: 10_001 + n,
            label: String::from("NEXT"),
        })
        .collect();
    let copy = build(None, rows, &links, 5_000, soon()).unwrap();
    assert_eq!((copy.nodes(), copy.edges()), (2_500, 2_100));
    for real in [10_000, 11_234, 12_499] {
        let id = copy.copied(real).unwrap();
        assert_eq!(copy.real(id), Some(real));
        let n = copy.db().read(|tx| tx.get_node(id)).unwrap();
        assert_eq!(
            n.properties.get("n").and_then(PropertyValue::as_int),
            Some(i64::try_from(real - 10_000).unwrap())
        );
    }
    assert_eq!(copy.real(NodeId::new(999_999).unwrap()), None);
}

#[test]
fn a_link_to_a_node_outside_the_copy_stays_out() {
    let links = [
        Link {
            source: 10_000,
            target: 10_001,
            label: String::from("NEXT"),
        },
        Link {
            source: 10_001,
            target: 77,
            label: String::from("NEXT"),
        },
    ];
    let copy = build(None, rows(2), &links, 10, soon()).unwrap();
    assert_eq!(copy.edges(), 1);
}

#[test]
fn a_copy_past_its_cap_is_refused_whole() {
    let error = build(None, rows(11), &[], 10, soon()).unwrap_err();
    assert!(
        matches!(error, CopyError::TooBig { len: 11, cap: 10 }),
        "{error}"
    );
    let refused = error.agent("ask for less");
    assert_eq!(refused.kind(), ErrorKind::Refused);
    assert!(refused.to_string().contains("ask for less"), "{refused}");
    assert!(build(None, rows(10), &[], 10, soon()).is_ok());
}

#[test]
fn a_copy_past_its_deadline_stops_between_chunks() {
    let late = Instant::now().checked_sub(Duration::from_secs(1)).unwrap();
    let error = build(None, rows(3), &[], 10, late).unwrap_err();
    assert!(matches!(error, CopyError::Late), "{error}");
    assert_eq!(error.agent("ask for less").kind(), ErrorKind::Tool);
}

#[test]
fn the_folder_of_a_copy_goes_with_it_and_the_open_sweeps_a_leftover() {
    let parent = tempfile::tempdir().unwrap();
    let store = parent.path().join("memory");
    let copies = root(&store);
    assert_eq!(copies, parent.path().join("memory.copies"));
    let copy = build(Some(&copies), rows(3), &[], 10, soon()).unwrap();
    assert_eq!(std::fs::read_dir(&copies).unwrap().count(), 1);
    drop(copy);
    assert_eq!(std::fs::read_dir(&copies).unwrap().count(), 0);
    // A killed daemon leaves a folder. The sweep removes it, and a sweep
    // of nothing is no error.
    std::fs::create_dir_all(copies.join("123-0/wal")).unwrap();
    sweep(&store).unwrap();
    assert!(!copies.exists());
    sweep(&store).unwrap();
}

/// Each open of a store on disk sweeps the copies that a killed daemon
/// left: the open that takes the lock, and the open on a durable fleet.
#[tokio::test]
async fn each_open_of_a_store_on_disk_sweeps_the_copies_left_behind() {
    use super::super::tests::embedder;
    use super::super::{TEST_HISTORY, fleet_template};

    let parent = tempfile::tempdir().unwrap();
    let dir = parent.path().join("memory");
    let left = root(&dir).join("123-0/wal");
    std::fs::create_dir_all(&left).unwrap();
    let store = AletheiaStores::open(&dir, embedder(), TEST_HISTORY)
        .await
        .unwrap();
    assert!(!root(&dir).exists());
    drop(store);

    std::fs::create_dir_all(&left).unwrap();
    let mut config = fleet_template(embedder().dimensions(), TEST_HISTORY);
    config.path = dir.to_string_lossy().into_owned();
    let db = autumn_plugin_aletheiadb::AletheiaDb::open(config)
        .await
        .unwrap();
    crate::aletheia::ready_on_fleet(&db).await.unwrap();
    let store = AletheiaStores::on_fleet(db, &dir, embedder(), TEST_HISTORY, 0)
        .await
        .unwrap();
    assert!(!root(&dir).exists());
    // A copy of the store on the fleet goes in the folder, and goes with
    // the call.
    let rows = rows(3);
    let held = store
        .with_copy(rows, Vec::new(), 10, "less", |copy| Ok(copy.nodes()))
        .await
        .unwrap();
    assert_eq!(held, 3);
    assert_eq!(std::fs::read_dir(root(&dir)).unwrap().count(), 0);
}

#[tokio::test]
async fn a_panic_on_the_copy_is_an_error_and_lets_the_next_copy_run() {
    let store = store().await;
    let error = store
        .with_copy(
            rows(2),
            Vec::new(),
            10,
            "less",
            |_copy| -> Result<(), aletheiadb::Error> { panic!("the engine broke") },
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Tool);
    let nodes = store
        .with_copy(rows(2), Vec::new(), 10, "less", |copy| Ok(copy.nodes()))
        .await
        .unwrap();
    assert_eq!(nodes, 2);
    let error = store
        .with_copy(rows(3), Vec::new(), 2, "less", |copy| Ok(copy.nodes()))
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Refused);
}

#[test]
fn an_indexed_copy_finds_the_nearest_rows_by_their_vectors() {
    let row = |id: u64, vector: Vec<f32>| Row {
        id,
        label: String::from("Fact"),
        properties: PropertyMapBuilder::new()
            .insert(EMBEDDING, PropertyValue::from(vector))
            .build(),
    };
    let rows = vec![
        row(10, vec![1.0, 0.0]),
        row(20, vec![0.9, 0.1]),
        row(30, vec![0.0, 1.0]),
    ];
    let copy = build_with(None, rows, &[], 10, soon(), Some(2)).unwrap();
    let at = copy.copied(10).unwrap();
    let near: Vec<u64> = copy
        .db()
        .similarity_search(SimilarityQuery::from_node(at).k(1))
        .unwrap()
        .into_iter()
        .filter_map(|(id, _)| copy.real(id))
        .collect();
    assert_eq!(near, vec![20]);
    // A copy with no index has no similarity search.
    let plain = build(None, vec![row(10, vec![1.0, 0.0])], &[], 10, soon()).unwrap();
    let query = SimilarityQuery::from_node(plain.copied(10).unwrap()).k(1);
    assert!(plain.db().similarity_search(query).is_err());
}
