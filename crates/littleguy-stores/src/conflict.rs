//! The backlog of the conflict check and the record of each end (ADR
//! `a-fact-ends-what-it-makes-false`).
//!
//! Each fact that a consolidation pass adds or replaces goes into
//! `fact_checks`. The check after a pass reads the oldest few and deletes
//! each that it checked. A model error counts against the fact, so one bad
//! fact never stops the backlog. Each entry that a check ends goes into
//! `fact_ends` with the fact that ended it, so the owner can restore it.
//! Both tables live in `memory.db` on each backend.

use autumn_harvest_agent::AgentError;
use rusqlite::{OptionalExtension, params};

use super::SqliteStores;

/// One fact that waits for its check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FactCheck {
    /// The row id.
    pub id: i64,
    /// The memory scope of the block.
    pub scope: String,
    /// The label of the block.
    pub block: String,
    /// The whole text of the fact, as the block holds it.
    pub fact: String,
    /// When the pass wrote it, in epoch milliseconds.
    pub at_ms: i64,
    /// The model errors in a row on this fact.
    pub errors: u32,
}

/// One entry that a newer fact ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FactEnd {
    /// The row id, for a restore.
    pub id: i64,
    /// The memory scope of the block.
    pub scope: String,
    /// The label of the block.
    pub block: String,
    /// The whole text of the entry that ended.
    pub entry: String,
    /// The fact that ended it.
    pub ended_by: String,
    /// When it ended, in epoch milliseconds.
    pub at_ms: i64,
    /// When the owner restored it, if the owner did.
    pub restored_ms: Option<i64>,
    /// The block state of the last restore attempt, unless the store
    /// refused it. A retry uses it again (`littleguy_core::edit_attempt`).
    pub attempt: Option<u64>,
    /// The current fact of the same key that the last restore attempt
    /// replaces, if any. After a crash the block no longer shows it, so the
    /// row keeps it with the attempt.
    pub displaced: Option<String>,
}

fn check(row: &rusqlite::Row<'_>) -> rusqlite::Result<FactCheck> {
    Ok(FactCheck {
        id: row.get(0)?,
        scope: row.get(1)?,
        block: row.get(2)?,
        fact: row.get(3)?,
        at_ms: row.get(4)?,
        errors: row.get(5)?,
    })
}

fn end(row: &rusqlite::Row<'_>) -> rusqlite::Result<FactEnd> {
    Ok(FactEnd {
        id: row.get(0)?,
        scope: row.get(1)?,
        block: row.get(2)?,
        entry: row.get(3)?,
        ended_by: row.get(4)?,
        at_ms: row.get(5)?,
        restored_ms: row.get(6)?,
        attempt: row.get::<_, Option<i64>>(7)?.map(i64::cast_unsigned),
        displaced: row.get(8)?,
    })
}

const END_COLUMNS: &str =
    "id, scope, block, entry, ended_by, at_ms, restored_ms, attempt, displaced";

impl SqliteStores {
    /// Puts `fact` of `block` in `scope` in the backlog, once.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn enqueue_check(
        &self,
        scope: &str,
        block: &str,
        fact: &str,
        at_ms: i64,
    ) -> Result<(), AgentError> {
        self.write(|tx| {
            tx.execute(
                "INSERT INTO fact_checks (scope, block, fact, at_ms) VALUES (?1, ?2, ?3, ?4) \
                 ON CONFLICT (scope, block, fact) DO NOTHING",
                params![scope, block, fact, at_ms],
            )?;
            Ok(())
        })
    }

    /// The oldest `limit` facts of `scope` that wait for their check.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn checks_due(&self, scope: &str, limit: u32) -> Result<Vec<FactCheck>, AgentError> {
        self.read(|conn| {
            let mut statement = conn.prepare_cached(
                "SELECT id, scope, block, fact, at_ms, errors FROM fact_checks \
                 WHERE scope = ?1 ORDER BY id LIMIT ?2",
            )?;
            let rows = statement.query_map(params![scope, limit], check)?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        })
    }

    /// The block and text of each fact of `scope` that came into the
    /// backlog after the check `id`, and still waits.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn checks_after(&self, scope: &str, id: i64) -> Result<Vec<(String, String)>, AgentError> {
        self.read(|conn| {
            let mut statement = conn.prepare_cached(
                "SELECT block, fact FROM fact_checks WHERE scope = ?1 AND id > ?2 ORDER BY id",
            )?;
            let rows =
                statement.query_map(params![scope, id], |row| Ok((row.get(0)?, row.get(1)?)))?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        })
    }

    /// When the newest fact of `scope` came into the backlog, if any waits.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn newest_check(&self, scope: &str) -> Result<Option<i64>, AgentError> {
        self.read(|conn| {
            Ok(conn.query_row(
                "SELECT MAX(at_ms) FROM fact_checks WHERE scope = ?1",
                params![scope],
                |row| row.get(0),
            )?)
        })
    }

    /// Takes the fact `id` out of the backlog.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn check_done(&self, id: i64) -> Result<(), AgentError> {
        self.write(|tx| {
            tx.execute("DELETE FROM fact_checks WHERE id = ?1", params![id])?;
            Ok(())
        })
    }

    /// Counts one more model error on the fact `id`. Returns the errors in
    /// a row now.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn check_failed(&self, id: i64) -> Result<u32, AgentError> {
        self.write(|tx| {
            Ok(tx
                .query_row(
                    "UPDATE fact_checks SET errors = errors + 1 WHERE id = ?1 RETURNING errors",
                    params![id],
                    |row| row.get(0),
                )
                .optional()?
                .unwrap_or(0))
        })
    }

    /// Records that `ended_by` ended `entry` of `block` in `scope`.
    /// Returns the id of the record.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn record_end(
        &self,
        scope: &str,
        block: &str,
        entry: &str,
        ended_by: &str,
        at_ms: i64,
    ) -> Result<i64, AgentError> {
        self.write(|tx| {
            tx.execute(
                "INSERT INTO fact_ends (scope, block, entry, ended_by, at_ms) \
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![scope, block, entry, ended_by, at_ms],
            )?;
            Ok(tx.last_insert_rowid())
        })
    }

    /// The ends at or after `since_ms`, newest first.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn ends_since(&self, since_ms: i64) -> Result<Vec<FactEnd>, AgentError> {
        self.read(|conn| {
            let mut statement = conn.prepare_cached(&format!(
                "SELECT {END_COLUMNS} FROM fact_ends WHERE at_ms >= ?1 ORDER BY at_ms DESC, id DESC"
            ))?;
            let rows = statement.query_map(params![since_ms], end)?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        })
    }

    /// The end `id`.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn fact_end(&self, id: i64) -> Result<Option<FactEnd>, AgentError> {
        self.read(|conn| {
            Ok(conn
                .query_row(
                    &format!("SELECT {END_COLUMNS} FROM fact_ends WHERE id = ?1"),
                    params![id],
                    end,
                )
                .optional()?)
        })
    }

    /// Saves `attempt`, the block state of a restore, on the end `id`
    /// while it waits, with the fact `displaced` that the restore replaces.
    /// `None` clears both. Returns false when the end is restored or not
    /// there.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn save_end_attempt(
        &self,
        id: i64,
        attempt: Option<u64>,
        displaced: Option<&str>,
    ) -> Result<bool, AgentError> {
        let displaced = attempt.and(displaced);
        self.write(|tx| {
            Ok(tx.execute(
                "UPDATE fact_ends SET attempt = ?2, displaced = ?3 \
                 WHERE id = ?1 AND restored_ms IS NULL",
                params![id, attempt.map(u64::cast_signed), displaced],
            )? > 0)
        })
    }

    /// Marks the end `id` restored. The fact that the restore replaced gets
    /// an end of its own in the same transaction, so the owner can restore
    /// it too. Returns false when the end was restored already or is not
    /// there.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn restore_end(&self, id: i64, now_ms: i64) -> Result<bool, AgentError> {
        self.write(|tx| {
            let restored = tx.execute(
                "UPDATE fact_ends SET restored_ms = ?2 WHERE id = ?1 AND restored_ms IS NULL",
                params![id, now_ms],
            )? > 0;
            if restored {
                tx.execute(
                    "INSERT INTO fact_ends (scope, block, entry, ended_by, at_ms) \
                     SELECT scope, block, displaced, entry, ?2 FROM fact_ends \
                     WHERE id = ?1 AND displaced IS NOT NULL",
                    params![id, now_ms],
                )?;
            }
            Ok(restored)
        })
    }
}

#[cfg(test)]
mod tests;
