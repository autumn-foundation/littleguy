//! A backup of a real memory store gives its live facts.

use std::sync::Arc;

use autumn_harvest_agent::memory::{EditKey, MemoryOp, MemoryScope, MemoryStore as _};
use autumn_plugin_aletheiadb::aletheiadb::AletheiaDB;
use littleguy_core::embed::HashingEmbedder;

use super::*;
use crate::aletheia::AletheiaStores;

fn add(block: &str, text: &str) -> MemoryOp {
    MemoryOp::Add {
        block: block.to_owned(),
        text: text.to_owned(),
    }
}

#[tokio::test]
async fn a_backup_gives_the_live_facts_and_no_ended_one() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("memory.aletheia");
    let scope = MemoryScope::new("agent:scout");
    {
        let store = AletheiaStores::open(&data, Arc::new(HashingEmbedder::new(32)), 0)
            .await
            .unwrap();
        for (n, op) in [
            add("memory", "mark | lives in | Rome (2026-12-20)"),
            add("memory", "mark | lives in | Paris"),
            add("user", "Mark likes tea"),
            MemoryOp::Remove {
                block: String::from("memory"),
                old: String::from("mark | lives in | Paris"),
            },
        ]
        .into_iter()
        .enumerate()
        {
            store
                .apply(&scope, op, &EditKey::new(format!("k{n}")))
                .await
                .unwrap();
        }
    }
    let backup = dir.path().join("snapshot.backup");
    AletheiaDB::open(&data).unwrap().backup(&backup).unwrap();

    let facts = live_facts(&backup).unwrap();
    let texts: Vec<(&str, &str)> = facts
        .iter()
        .map(|fact| (fact.block.as_str(), fact.text.as_str()))
        .collect();
    assert_eq!(
        texts,
        [
            ("memory", "mark | lives in | Rome (2026-12-20)"),
            ("user", "Mark likes tea"),
        ]
    );
    assert!(facts.iter().all(|fact| fact.added_ms.is_some()));
}

#[test]
fn a_file_that_is_no_backup_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("snapshot.backup");
    std::fs::write(&path, b"not a backup").unwrap();
    assert!(live_facts(&path).is_err());
    assert!(live_facts(&dir.path().join("missing")).is_err());
}
