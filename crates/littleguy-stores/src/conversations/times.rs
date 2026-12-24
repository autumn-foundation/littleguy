//! When the turns of an agent arrived (ADR
//! `the-owner-sees-when-they-write`).
//!
//! The rhythm of the owner needs only the time of each turn, not its text
//! or its conversation. So this read skips the clears and the snapshots,
//! and returns the arrival times of the turns of a window.

use autumn_harvest_agent::AgentError;
use rusqlite::{Connection, params};

use super::{Agent, OP_SIGNAL, like, read_error};
use crate::runtime_reads::RuntimeFile;

/// The arrival times of the turns of an agent since a moment, oldest
/// first. The rhythm counts each turn of the window, so the read passes
/// each op of the agent.
const TIMES: &str = "\
    SELECT s.received_at \
    FROM harvest_signals AS s CROSS JOIN harvest_executions AS e ON e.exec_id = s.exec_id \
    WHERE s.name = ?4 AND e.workflow_name = ?1 AND e.workflow_id = ?2 \
      AND s.received_at >= ?5 \
      AND json_extract(s.payload_json, '$.op.type') = 'user_message' \
      AND s.idempotency_key LIKE ?3 ESCAPE '\\' \
    ORDER BY s.signal_seq \
    /* scan: the rhythm counts each turn of its window */";

/// The first op that the file keeps for the agent, in epoch milliseconds.
const FIRST: &str = "\
    SELECT min(s.received_at) \
    FROM harvest_signals AS s CROSS JOIN harvest_executions AS e ON e.exec_id = s.exec_id \
    WHERE s.name = ?3 AND e.workflow_name = ?1 AND e.workflow_id = ?2 \
    /* scan: the oldest op of the agent */";

/// The turns of a window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Times {
    /// When each turn arrived, in epoch milliseconds, oldest first.
    pub at_ms: Vec<i64>,
    /// When the oldest op that the file keeps for the agent arrived, of
    /// any kind and before the window too. `None` when it keeps none.
    pub first_ms: Option<i64>,
}

/// The arrival times of the turns of `agent` in `db` at or after
/// `since_ms`. A file with no run has none.
///
/// # Errors
///
/// Returns a `Tool` error when the file cannot be read.
pub fn since(
    db: &(impl RuntimeFile + ?Sized),
    agent: Agent<'_>,
    since_ms: i64,
) -> Result<Times, AgentError> {
    if !db.path().exists() {
        return Ok(Times {
            at_ms: Vec::new(),
            first_ms: None,
        });
    }
    db.read(read_error, |conn| times(conn, agent, since_ms))
}

/// The arrival times of the turns of `agent` over `conn`. The connection
/// keeps each statement for the next read.
fn times(conn: &Connection, agent: Agent<'_>, since_ms: i64) -> Result<Times, AgentError> {
    let mut statement = conn.prepare_cached(TIMES).map_err(|e| read_error(&e))?;
    let at_ms = statement
        .query_map(
            params![
                agent.workflow,
                agent.id,
                like(agent.key_prefix),
                OP_SIGNAL,
                since_ms
            ],
            |row| row.get(0),
        )
        .map_err(|e| read_error(&e))?
        .collect::<Result<Vec<i64>, _>>()
        .map_err(|e| read_error(&e))?;
    // The caller compares it with the retention of the runs. A clear of
    // the transcript leaves no mark of a purge, so the transcript of the
    // oldest run cannot tell one.
    let first_ms = conn
        .prepare_cached(FIRST)
        .map_err(|e| read_error(&e))?
        .query_row(params![agent.workflow, agent.id, OP_SIGNAL], |row| {
            row.get(0)
        })
        .map_err(|e| read_error(&e))?;
    Ok(Times { at_ms, first_ms })
}

#[cfg(test)]
mod tests {
    use super::super::tests::{AGENT, clear, database, op, say};
    use super::*;

    #[test]
    fn the_turns_of_the_window_come_oldest_first() {
        let dir = tempfile::tempdir().unwrap();
        let (db, conn) = database(dir.path());
        say(&conn, "cli-1", "too old", 10);
        say(&conn, "cli-2", "first", 20);
        say(&conn, "slack:D1:1.0", "from slack", 25);
        op(
            &conn,
            "heartbeat:1",
            &serde_json::json!({"type": "control", "action": "set_heartbeat"}),
            27,
        );
        clear(&conn, "new-conversation:2", 30);
        say(&conn, "cli-3", "second", 40);
        let times = since(&db, AGENT, 20).unwrap();
        assert_eq!(times.at_ms, [20, 40]);
        assert_eq!(times.first_ms, Some(10), "the oldest op of any kind");
        assert_eq!(since(&db, AGENT, 41).unwrap().at_ms, Vec::<i64>::new());
    }

    #[test]
    fn a_file_with_no_run_has_no_turns() {
        let dir = tempfile::tempdir().unwrap();
        let times = since(&dir.path().join("none.db"), AGENT, 0).unwrap();
        assert_eq!(times.at_ms, Vec::<i64>::new());
        assert_eq!(times.first_ms, None);
    }
}
