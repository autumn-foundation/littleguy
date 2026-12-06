//! The calls of named tools that ticks made (ADR `a-tick-calls-named-tools`).
//!
//! The owner may let a tick call a few tools beyond its workspace, each with
//! a cap of calls in a day. This log keeps one row per call that a tick
//! took, so the cap holds across a restart and a reload. A row holds the
//! tool name and the time, and no argument.

use autumn_harvest_agent::AgentError;
use rusqlite::params;

use super::SqliteStores;

/// How long a row stays, in milliseconds: two days. A cap looks back one
/// day, so an older row counts for nothing.
pub const KEEP_MS: i64 = 2 * 86_400_000;

impl SqliteStores {
    /// Takes one call of `tool` at `at_ms` when `admit` passes the count of
    /// the calls of `tool` at or after `since_ms`. Returns the id of the
    /// new row, or `None` when `admit` refused.
    ///
    /// The count and the insert run in one immediate transaction. So two
    /// ticks at once never both take the last call under a cap.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn take_tick_call(
        &self,
        tool: &str,
        at_ms: i64,
        since_ms: i64,
        admit: impl FnOnce(u32) -> bool,
    ) -> Result<Option<i64>, AgentError> {
        self.write(|tx| {
            tx.execute(
                "DELETE FROM tick_calls WHERE at_ms < ?1",
                params![at_ms.saturating_sub(KEEP_MS)],
            )?;
            let used: i64 = tx.query_row(
                "SELECT count(*) FROM tick_calls WHERE tool = ?1 AND at_ms >= ?2",
                params![tool, since_ms],
                |row| row.get(0),
            )?;
            // A count past `u32::MAX` is past every cap.
            if !admit(u32::try_from(used).unwrap_or(u32::MAX)) {
                return Ok(None);
            }
            tx.execute(
                "INSERT INTO tick_calls (tool, at_ms) VALUES (?1, ?2)",
                params![tool, at_ms],
            )?;
            Ok(Some(tx.last_insert_rowid()))
        })
    }

    /// Gives back the call with row `id`, when a later rule refused it. An
    /// id that is gone changes nothing.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot write.
    pub fn give_back_tick_call(&self, id: i64) -> Result<(), AgentError> {
        self.write(|tx| {
            tx.execute("DELETE FROM tick_calls WHERE id = ?1", params![id])?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: i64 = 86_400_000;

    fn take(stores: &SqliteStores, tool: &str, at: i64, cap: u32) -> Option<i64> {
        stores
            .take_tick_call(tool, at, at - DAY + 1, |used| used < cap)
            .unwrap()
    }

    #[test]
    fn a_cap_holds_for_one_tool_in_a_day() {
        let stores = SqliteStores::open_in_memory().unwrap();
        assert!(take(&stores, "fleet__fleet_chat", 1_000, 2).is_some());
        assert!(take(&stores, "fleet__fleet_chat", 2_000, 2).is_some());
        assert_eq!(take(&stores, "fleet__fleet_chat", 3_000, 2), None);
        // Another tool has its own count.
        assert!(take(&stores, "board__board_post", 3_000, 2).is_some());
        // A day after the first call, one call is free again.
        assert!(take(&stores, "fleet__fleet_chat", 1_000 + DAY, 2).is_some());
        assert_eq!(take(&stores, "fleet__fleet_chat", 1_500 + DAY, 2), None);
    }

    #[test]
    fn a_call_given_back_frees_its_place() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let id = take(&stores, "fleet__fleet_chat", 1_000, 1).unwrap();
        assert_eq!(take(&stores, "fleet__fleet_chat", 2_000, 1), None);
        stores.give_back_tick_call(id).unwrap();
        assert!(take(&stores, "fleet__fleet_chat", 3_000, 1).is_some());
        // A second give back of the same id changes nothing.
        stores.give_back_tick_call(id).unwrap();
        assert_eq!(take(&stores, "fleet__fleet_chat", 4_000, 1), None);
    }

    #[test]
    fn old_rows_go() {
        let stores = SqliteStores::open_in_memory().unwrap();
        take(&stores, "fleet__fleet_chat", 0, 5).unwrap();
        take(&stores, "fleet__fleet_chat", KEEP_MS + 1, 5).unwrap();
        let rows: i64 = stores
            .read(|conn| {
                Ok(conn.query_row("SELECT count(*) FROM tick_calls", [], |row| row.get(0))?)
            })
            .unwrap();
        assert_eq!(rows, 1);
    }

    #[test]
    fn the_count_survives_a_new_open_of_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("memory.db");
        {
            let stores = SqliteStores::open(&path).unwrap();
            take(&stores, "fleet__fleet_chat", 1_000, 1).unwrap();
        }
        let stores = SqliteStores::open(&path).unwrap();
        assert_eq!(take(&stores, "fleet__fleet_chat", 2_000, 1), None);
    }
}
