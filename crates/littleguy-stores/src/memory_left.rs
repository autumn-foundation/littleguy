//! The entries that left a memory block (ADR `memory-makes-room`).
//!
//! A remove or a replace takes one entry out of a block. The daemon
//! records that entry here before the edit applies, with its flow labels.
//! The owner reads the record on the Memory tab of the Workspace page. No tool of the model
//! reads it, so a labelled entry never reaches a run without its labels.

use autumn_harvest_agent::AgentError;
use rusqlite::params;

use super::SqliteStores;

/// One entry that left a block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Left {
    /// The memory scope of the block.
    pub scope: String,
    /// The label of the block, such as `memory`.
    pub block: String,
    /// The whole text of the entry.
    pub entry: String,
    /// The flow labels of the entry.
    pub labels: Vec<String>,
    /// The new text of a replace. `None` for a remove.
    pub replaced_by: Option<String>,
    /// The key of the edit. One edit takes out one entry at most.
    pub key: String,
    /// When the record was made, in epoch milliseconds.
    pub at_ms: i64,
}

impl SqliteStores {
    /// Records `left`, once for its scope and edit key. Returns whether the
    /// record is new.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn record_left(&self, left: &Left) -> Result<bool, AgentError> {
        let labels = serde_json::to_string(&left.labels).unwrap_or_else(|_| String::from("[]"));
        self.write(|tx| {
            Ok(tx.execute(
                "INSERT INTO memory_left \
                 (scope, block, entry, labels, replaced_by, edit_key, at_ms) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) \
                 ON CONFLICT (scope, edit_key) DO NOTHING",
                params![
                    left.scope,
                    left.block,
                    left.entry,
                    labels,
                    left.replaced_by,
                    left.key,
                    left.at_ms
                ],
            )? > 0)
        })
    }

    /// Deletes the record of the edit `key` in `scope`, for an edit that
    /// failed. Returns whether there was one.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn forget_left(&self, scope: &str, key: &str) -> Result<bool, AgentError> {
        self.write(|tx| {
            Ok(tx.execute(
                "DELETE FROM memory_left WHERE scope = ?1 AND edit_key = ?2",
                params![scope, key],
            )? > 0)
        })
    }

    /// The newest `limit` records, newest first.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn memory_left(&self, limit: usize) -> Result<Vec<Left>, AgentError> {
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        self.read(|conn| {
            let mut statement = conn.prepare(
                "SELECT scope, block, entry, labels, replaced_by, edit_key, at_ms \
                 FROM memory_left ORDER BY id DESC LIMIT ?1",
            )?;
            let rows = statement.query_map(params![limit], |row| {
                let labels: String = row.get(3)?;
                Ok(Left {
                    scope: row.get(0)?,
                    block: row.get(1)?,
                    entry: row.get(2)?,
                    // A label list that does not parse shows as one label.
                    labels: serde_json::from_str(&labels).unwrap_or_else(|_| vec![labels]),
                    replaced_by: row.get(4)?,
                    key: row.get(5)?,
                    at_ms: row.get(6)?,
                })
            })?;
            Ok(rows.collect::<Result<_, _>>()?)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn left(entry: &str, key: &str, at_ms: i64) -> Left {
        Left {
            scope: String::from("agent:assistant/mark"),
            block: String::from("memory"),
            entry: entry.to_owned(),
            labels: vec![String::from("private")],
            replaced_by: None,
            key: key.to_owned(),
            at_ms,
        }
    }

    #[test]
    fn a_record_is_kept_once_for_its_edit_key() {
        let stores = SqliteStores::open_in_memory().unwrap();
        assert!(
            stores
                .record_left(&left("mark likes tea", "k1", 1))
                .unwrap()
        );
        // A retry of the edit names another entry, and keeps the first.
        assert!(
            !stores
                .record_left(&left("mark likes milk", "k1", 2))
                .unwrap()
        );
        let kept = stores.memory_left(10).unwrap();
        assert_eq!(kept, vec![left("mark likes tea", "k1", 1)]);
    }

    #[test]
    fn the_newest_record_comes_first_up_to_the_limit() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let replaced = Left {
            replaced_by: Some(String::from("mark drinks green tea")),
            labels: Vec::new(),
            ..left("mark likes tea", "k1", 1)
        };
        stores.record_left(&replaced).unwrap();
        stores
            .record_left(&left("mark lives in Ohio", "k2", 2))
            .unwrap();
        stores
            .record_left(&left("mark has a cat", "k3", 3))
            .unwrap();
        let kept = stores.memory_left(2).unwrap();
        let entries: Vec<&str> = kept.iter().map(|left| left.entry.as_str()).collect();
        assert_eq!(entries, ["mark has a cat", "mark lives in Ohio"]);
        assert_eq!(stores.memory_left(10).unwrap()[2], replaced);
    }

    #[test]
    fn a_failed_edit_forgets_its_record() {
        let stores = SqliteStores::open_in_memory().unwrap();
        stores
            .record_left(&left("mark likes tea", "k1", 1))
            .unwrap();
        assert!(stores.forget_left("agent:assistant/mark", "k1").unwrap());
        assert!(!stores.forget_left("agent:assistant/mark", "k1").unwrap());
        assert_eq!(stores.memory_left(10).unwrap(), Vec::new());
    }
}
