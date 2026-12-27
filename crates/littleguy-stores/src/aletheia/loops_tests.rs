//! Tests for the mend of a looped history (ADR
//! `a-looped-history-mends-at-open`).

use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use autumn_harvest_agent::memory::EditKey;
use autumn_plugin_aletheiadb::aletheiadb::storage::index_persistence::formats::{
    NodeVersionEntry, PersistedPropertyMap, PersistedPropertyValue, PersistedVersionType,
    TemporalIndexData,
};
use autumn_plugin_aletheiadb::aletheiadb::storage::index_persistence::temporal::{
    load_temporal_index, save_temporal_index,
};
use proptest::prelude::*;

use super::loops::{Version, mend, mend_versions};
use super::tests::{add, embedder, recall, replace, scope};
use super::*;

/// The history file of the store in `dir`.
fn history(dir: &Path) -> PathBuf {
    dir.join("indexes/indexes/temporal/versions.idx")
}

/// The properties with the one value `value`.
fn holds(value: i64) -> PersistedPropertyMap {
    PersistedPropertyMap {
        entries: vec![(1, PersistedPropertyValue::Int(value))],
    }
}

/// Version `id` of node `node`, written at `at`. It is a delta when it has
/// a version before it.
fn version(id: u64, node: u64, at: i64, prev: Option<u64>, next: Option<u64>) -> NodeVersionEntry {
    NodeVersionEntry {
        version_id: id,
        node_id: node,
        label_idx: 0,
        valid_from: at,
        valid_to: None,
        valid_from_logical: 0,
        valid_to_logical: None,
        tx_time: at,
        tx_time_logical: 0,
        version_type: if prev.is_some() {
            PersistedVersionType::Delta {
                base_anchor_tx: 0,
                base_anchor_tx_logical: 0,
                removed_keys: Vec::new(),
            }
        } else {
            PersistedVersionType::Anchor
        },
        properties: holds(at),
        vector_snapshot_id: None,
        provenance: None,
        tx_end: None,
        tx_end_logical: None,
        prev_version: prev,
        next_version: next,
    }
}

/// The links of `versions`: id, before and after.
fn chain(versions: &[NodeVersionEntry]) -> Vec<(u64, Option<u64>, Option<u64>)> {
    versions
        .iter()
        .map(|v| (v.version_id, v.prev_version, v.next_version))
        .collect()
}

/// True when a walk back from each version ends.
fn ends(versions: &[NodeVersionEntry]) -> bool {
    let prev: HashMap<u64, Option<u64>> = versions
        .iter()
        .map(|v| (v.version_id, v.prev_version))
        .collect();
    versions.iter().all(|v| {
        let mut at = Some(v.version_id);
        for _ in 0..=versions.len() {
            match at {
                Some(id) => at = prev.get(&id).copied().flatten(),
                None => return true,
            }
        }
        at.is_none()
    })
}

#[test]
fn a_version_that_names_itself_goes_back_behind_the_one_that_names_it() {
    let mut versions = [
        version(1, 7, 10, None, Some(2)),
        version(2, 7, 20, Some(2), Some(2)),
    ];
    let found = mend_versions(&mut versions, |node| (node == 7).then(|| (2, holds(99))));
    assert_eq!(found, 1);
    assert_eq!(chain(&versions), [(1, None, Some(2)), (2, Some(1), None)]);
    // The live version holds all that the graph holds.
    assert!(!versions[1].is_delta());
    assert_eq!(versions[1].properties, holds(99));
}

#[test]
fn a_past_version_keeps_its_change_when_its_place_is_known() {
    let mut versions = [
        version(1, 7, 10, None, Some(2)),
        version(2, 7, 20, Some(2), Some(3)),
        version(3, 7, 30, Some(2), None),
    ];
    assert_eq!(mend_versions(&mut versions, |_| Some((3, holds(99)))), 1);
    assert_eq!(
        chain(&versions),
        [
            (1, None, Some(2)),
            (2, Some(1), Some(3)),
            (3, Some(2), None)
        ]
    );
    assert!(versions[1].is_delta());
    assert_eq!(versions[1].properties, holds(20));
    assert_eq!(versions[2].properties, holds(99));
}

#[test]
fn a_loop_that_nothing_names_starts_its_chain() {
    // Version 2 took the id of the first version, so nothing is before it.
    let mut versions = [
        version(3, 7, 30, Some(2), Some(2)),
        version(2, 7, 20, Some(3), Some(3)),
        version(4, 7, 40, Some(3), None),
    ];
    assert_eq!(mend_versions(&mut versions, |_| None), 1);
    assert_eq!(
        chain(&versions),
        [(3, Some(2), None), (2, None, Some(3)), (4, Some(3), None)]
    );
    assert!(!versions[1].is_delta(), "a chain starts with a full copy");
    assert!(versions[0].is_delta());
}

#[test]
fn a_version_of_another_node_never_joins_the_chain() {
    let mut versions = [
        version(1, 8, 10, None, Some(2)),
        version(2, 7, 20, Some(2), None),
    ];
    assert_eq!(mend_versions(&mut versions, |_| None), 1);
    assert_eq!(versions[1].prev_version, None);
    assert!(!versions[1].is_delta());
}

proptest! {
    #[test]
    fn a_mended_history_has_no_loop_and_a_sound_one_stays(
        wild in proptest::collection::vec(
            (proptest::option::of(0_u64..12), proptest::option::of(0_u64..12), 0_i64..4, 0_u64..3),
            1..12,
        ),
    ) {
        let mut versions: Vec<NodeVersionEntry> = wild
            .iter()
            .enumerate()
            .map(|(id, &(prev, next, at, node))| version(id as u64, node, at, prev, next))
            .collect();
        let sound = ends(&versions);
        let before = chain(&versions);
        let found = mend_versions(&mut versions, |_| None);
        prop_assert!(ends(&versions));
        prop_assert_eq!(found == 0, sound);
        if sound {
            prop_assert_eq!(chain(&versions), before);
        }
        prop_assert_eq!(mend_versions(&mut versions, |_| None), 0, "one mend is enough");
    }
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
        if version.is_delta() {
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
    let broken = std::fs::read(history(&dir)).unwrap();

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

    // The file as it was stays beside the mended one.
    let copy = history(&dir).with_file_name("versions.idx.looped");
    assert_eq!(std::fs::read(copy).unwrap(), broken);
    assert_eq!(mend(&dir).unwrap(), 0, "one mend is enough");
    let store = AletheiaStores::open(&dir, embedder(), 0).await.unwrap();
    let text = format!("{:?}", MemoryStore::load(&store, &scope()).await.unwrap());
    assert!(text.contains("Mark rides a tandem"), "{text}");
}

#[tokio::test]
async fn a_sound_history_stays_as_it_is() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join(DIRECTORY);
    assert_eq!(mend(&dir).unwrap(), 0, "a new directory has no history");
    seed(&dir).await;
    let before = std::fs::read(history(&dir)).unwrap();
    assert_eq!(mend(&dir).unwrap(), 0);
    assert_eq!(std::fs::read(history(&dir)).unwrap(), before);
    // The open says why a cut file does not read, not the mend.
    std::fs::write(history(&dir), &before[..before.len() / 2]).unwrap();
    assert_eq!(mend(&dir).unwrap(), 0);
}
