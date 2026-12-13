//! When the turns of an agent arrived (ADR
//! `the-owner-sees-when-they-write`).
//!
//! The rhythm of the owner needs only the time of each turn, not its text
//! or its conversation. So this read skips the clears and the snapshots,
//! and returns the arrival times of the turns of a window.

use std::path::Path;

use autumn_harvest_agent::AgentError;
use rusqlite::params;

use super::{Agent, OP_SIGNAL, like, open, purged, read_error};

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
    /// Whether a purge took runs of the window, so its oldest turns are
    /// gone.
    pub partial: bool,
}

/// The arrival times of the turns of `agent` in `db` at or after
/// `since_ms`. A file with no run has none.
///
/// # Errors
///
/// Returns a `Tool` error when the file cannot be read.
pub fn since(db: &Path, agent: Agent<'_>, since_ms: i64) -> Result<Times, AgentError> {
    if !db.exists() {
        return Ok(Times {
            at_ms: Vec::new(),
            partial: false,
        });
    }
    let conn = open(db)?;
    let mut statement = conn.prepare(TIMES).map_err(|e| read_error(&e))?;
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
    // A purge took runs. When the first op that is left came after the
    // start of the window, the window lost turns.
    let partial = purged(&conn, agent)? && {
        let first: Option<i64> = conn
            .query_row(FIRST, params![agent.workflow, agent.id, OP_SIGNAL], |row| {
                row.get(0)
            })
            .map_err(|e| read_error(&e))?;
        first.is_some_and(|first| first > since_ms)
    };
    Ok(Times { at_ms, partial })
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
        assert!(!times.partial);
        assert_eq!(since(&db, AGENT, 41).unwrap().at_ms, Vec::<i64>::new());
    }

    #[test]
    fn a_file_with_no_run_has_no_turns() {
        let dir = tempfile::tempdir().unwrap();
        let times = since(&dir.path().join("none.db"), AGENT, 0).unwrap();
        assert_eq!(times.at_ms, Vec::<i64>::new());
        assert!(!times.partial);
    }

    #[test]
    fn a_purge_inside_the_window_marks_it_partial() {
        let dir = tempfile::tempdir().unwrap();
        let (db, conn) = database(dir.path());
        // The oldest run that is left started with a transcript: a purge
        // took the runs before it.
        conn.execute(
            "UPDATE harvest_executions \
             SET input_json = '{\"state\":{\"transcript\":[{\"role\":\"user\"}]}}'",
            [],
        )
        .unwrap();
        say(&conn, "cli-1", "kept", 100);
        assert!(since(&db, AGENT, 50).unwrap().partial);
        // A window that starts after the purge lost nothing.
        assert!(!since(&db, AGENT, 100).unwrap().partial);
    }
}
