//! The property indexes of the memory (ADR
//! `the-memory-indexes-its-lookup-keys`).
//!
//! AletheiaDB finds a node by a property with a scan of each node of the
//! label, unless an index holds the pair. An edit or an episode finds its
//! nodes by key, so its cost would grow with the age of the memory.

use autumn_plugin_aletheiadb::{AletheiaDbError, aletheiadb};

use super::graph::{
    EDIT_KEY, ENTITY, EPISODE, FACT, FINDING, GOAL, IDEA, NOTE, SCRIPT, SKILL, TOOL,
};

/// The lookups that the engine indexes: a label and its property.
///
/// A directory of an engine before 0.6, and one that comes back from a
/// backup, has no index on disk. So each open enables them.
const INDEXED: [(&str, &str); 16] = [
    // The entry that an edit ends, and the facts of a run.
    (FACT, "live"),
    (FACT, "run"),
    // The answer that a key keeps, and the oldest key, which goes.
    (EDIT_KEY, "id"),
    (EDIT_KEY, "slot"),
    // An episode by its key, the episodes of a run and those of a scope.
    (EPISODE, "eid"),
    (EPISODE, "episode_id"),
    (EPISODE, "scope"),
    // The entity of a name, and the entities of a scope.
    (ENTITY, "eid"),
    (ENTITY, "scope"),
    (FINDING, "key"),
    // The current version of a mirrored row.
    (NOTE, "live"),
    (IDEA, "live"),
    (GOAL, "live"),
    (SKILL, "live"),
    (SCRIPT, "live"),
    (TOOL, "live"),
];

/// The properties that a lookup reads without an index. Most nodes of a
/// label share the value, so an index saves little.
const WHOLE: [&str; 2] = ["kind", "scope"];

/// Whether a lookup of `label` by `property` reads an index, or reads
/// most of the label on purpose.
pub(super) fn covered(label: &str, property: &str) -> bool {
    WHOLE.contains(&property) || INDEXED.contains(&(label, property))
}

/// Enables the property indexes of [`INDEXED`].
///
/// # Errors
///
/// Returns an error when the engine refuses an index. An index that it has
/// already is no error.
pub(super) async fn index(db: &super::health::Db) -> Result<(), AletheiaDbError> {
    db.with_engine("memory_lookups", |engine| {
        for (label, property) in INDEXED {
            engine.property_index(label, property).enable()?;
        }
        Ok::<_, aletheiadb::Error>(())
    })
    .await
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::path::Path;

    use super::super::tests::embedder;
    use super::super::{AletheiaStores, DIRECTORY};
    use super::*;

    /// The pairs that the engine of the store in `dir` indexes after an
    /// open.
    async fn indexes(dir: &Path) -> BTreeSet<(String, String)> {
        let store = AletheiaStores::open(dir, embedder(), 0).await.unwrap();
        store
            .db
            .with_engine("list", |engine| {
                Ok::<_, AletheiaDbError>(engine.list_property_indexes())
            })
            .await
            .unwrap()
            .into_iter()
            .map(|index| (index.label, index.property))
            .collect()
    }

    #[tokio::test]
    async fn an_open_enables_each_index_also_when_the_disk_has_none() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join(DIRECTORY);
        let all: BTreeSet<(String, String)> = INDEXED
            .iter()
            .map(|(label, property)| ((*label).to_owned(), (*property).to_owned()))
            .collect();
        assert_eq!(indexes(&dir).await, all);
        assert_eq!(indexes(&dir).await, all, "a reopen keeps them");
        // A directory of an older engine, or of a backup, has no such file.
        let mut left = vec![dir.clone()];
        let mut removed = 0;
        while let Some(at) = left.pop() {
            for entry in std::fs::read_dir(at).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    left.push(path);
                } else if path.ends_with("property_indexes.dat") {
                    std::fs::remove_file(path).unwrap();
                    removed += 1;
                }
            }
        }
        assert_eq!(removed, 1);
        assert_eq!(indexes(&dir).await, all);
    }

    #[test]
    fn a_lookup_by_a_key_needs_an_index() {
        assert!(covered(FACT, "live"));
        assert!(covered(FACT, "kind"));
        assert!(!covered(FACT, "text"));
        assert!(!covered(NOTE, "eid"));
    }
}
