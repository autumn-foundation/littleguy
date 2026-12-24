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

/// Whether the file keeps an op of the agent that arrived at or before a
/// moment. The time leads the filter, so a later op costs no look at its
/// run. The walk starts at the oldest signal and stops at the first hit.
const OLDER: &str = "\
    SELECT EXISTS (SELECT 1 \
    FROM harvest_signals AS s CROSS JOIN harvest_executions AS e ON e.exec_id = s.exec_id \
    WHERE s.received_at <= ?4 AND s.name = ?3 \
      AND e.workflow_name = ?1 AND e.workflow_id = ?2) \
    /* scan: from the oldest signal to the first one of the agent before the moment */";

/// The arrival times of the turns of `agent` in `db` at or after
/// `since_ms`, in epoch milliseconds, oldest first. A file with no run has
/// none.
///
/// # Errors
///
/// Returns a `Tool` error when the file cannot be read.
pub fn since(
    db: &(impl RuntimeFile + ?Sized),
    agent: Agent<'_>,
    since_ms: i64,
) -> Result<Vec<i64>, AgentError> {
    if !db.path().exists() {
        return Ok(Vec::new());
    }
    db.read(read_error, |conn| times(conn, agent, since_ms))
}

/// The arrival times of the turns of `agent` over `conn`. The connection
/// keeps the statement for the next read.
fn times(conn: &Connection, agent: Agent<'_>, since_ms: i64) -> Result<Vec<i64>, AgentError> {
    conn.prepare_cached(TIMES)
        .map_err(|e| read_error(&e))?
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
        .map_err(|e| read_error(&e))
}

/// Whether `db` keeps an op of `agent`, of any kind, that arrived at or
/// before `at_ms`.
///
/// A purge deletes the oldest runs, so an op that old
/// tells that a window from `at_ms` lost nothing. A clear of the
/// transcript leaves no mark of a purge, so the transcript of the oldest
/// run cannot tell one. A file with no run keeps no op.
///
/// With no such op, the read passes every signal of the file. So a caller
/// asks only when its answer depends on it.
///
/// # Errors
///
/// Returns a `Tool` error when the file cannot be read.
pub fn reaches(
    db: &(impl RuntimeFile + ?Sized),
    agent: Agent<'_>,
    at_ms: i64,
) -> Result<bool, AgentError> {
    if !db.path().exists() {
        return Ok(false);
    }
    db.read(read_error, |conn| {
        conn.prepare_cached(OLDER)
            .map_err(|e| read_error(&e))?
            .query_row(params![agent.workflow, agent.id, OP_SIGNAL, at_ms], |row| {
                row.get(0)
            })
            .map_err(|e| read_error(&e))
    })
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
        assert_eq!(since(&db, AGENT, 20).unwrap(), [20, 40]);
        assert_eq!(since(&db, AGENT, 41).unwrap(), Vec::<i64>::new());
        assert!(reaches(&db, AGENT, 10).unwrap(), "at the oldest op");
        assert!(!reaches(&db, AGENT, 9).unwrap());
    }

    #[test]
    fn a_file_with_no_run_has_no_turns() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("none.db");
        assert_eq!(since(&db, AGENT, 0).unwrap(), Vec::<i64>::new());
        assert!(!reaches(&db, AGENT, i64::MAX).unwrap());
    }

    /// The oldest arrival time, as the read before [`OLDER`] took it. It
    /// passes every op of the agent.
    fn first(conn: &Connection) -> Option<i64> {
        conn.query_row(
            "SELECT min(s.received_at) \
             FROM harvest_signals AS s \
             CROSS JOIN harvest_executions AS e ON e.exec_id = s.exec_id \
             WHERE s.name = ?3 AND e.workflow_name = ?1 AND e.workflow_id = ?2",
            params![AGENT.workflow, AGENT.id, OP_SIGNAL],
            |row| row.get(0),
        )
        .unwrap()
    }

    /// Adds the signal `pick` at `at`: an op of the agent of each kind, an
    /// op of another agent, a signal that is no op, or one with no run.
    fn add(conn: &Connection, n: usize, pick: u8, at: i64) {
        let signal = |exec: &str, name: &str| {
            conn.execute(
                "INSERT INTO harvest_signals \
                 (exec_id, name, payload_json, delivered, received_at, idempotency_key) \
                 VALUES (?1, ?2, '{}', 1, ?3, NULL)",
                params![exec, name, at],
            )
            .unwrap();
        };
        match pick {
            0 => say(conn, &format!("cli-{n}"), "tea", at),
            1 => say(conn, &format!("slack:{n}"), "tea", at),
            2 => clear(conn, &format!("clear:{n}"), at),
            3 => signal("r1", OP_SIGNAL),
            4 => signal("other", OP_SIGNAL),
            5 => signal("r1", "harvest.approval"),
            _ => signal("gone", OP_SIGNAL),
        }
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(64))]

        /// The search answers what the oldest arrival time answers, at
        /// each time around a signal. The times come in any order, as
        /// after a step back of the clock, and some are equal.
        #[test]
        fn the_search_answers_as_the_oldest_op(
            signals in proptest::collection::vec((0_u8..7, 1_i64..9), 0..16),
        ) {
            let dir = tempfile::tempdir().unwrap();
            let (db, conn) = database(dir.path());
            conn.execute(
                "INSERT INTO harvest_executions \
                 (exec_id, workflow_name, workflow_id, input_json, state) \
                 VALUES ('other', 'agent', 'assistant/guest', '{}', 'RUNNING')",
                [],
            )
            .unwrap();
            for (n, (pick, at)) in signals.iter().enumerate() {
                add(&conn, n, *pick, *at);
            }
            let first = first(&conn);
            let kept = crate::runtime_reads::RuntimeReads::new(&db);
            for at_ms in 0..=9 {
                proptest::prop_assert_eq!(
                    reaches(&kept, AGENT, at_ms).unwrap(),
                    first.is_some_and(|first| first <= at_ms)
                );
            }
        }
    }
}
