//! A read-only view of the runs that the runtime records in `lg.db`.
//!
//! The assistant debugs its own runs with it: which runs ended how, which
//! attempts failed and why, and which models it called at what cost. Each
//! call reads over a connection that cannot write, with `query_only` on,
//! and runs one fixed query. So no call can write, and no call reaches a
//! column outside its query.
//!
//! The queries read no message text. Run inputs, outputs and events hold
//! the conversation, so no query selects them. An error text comes whole:
//! the assistant reads it to learn what failed.
//!
//! The runtime keeps its single-writer lock on a sidecar file, and the file
//! is in WAL mode. A reader therefore never blocks the writer, and the
//! writer never blocks a reader.

use std::path::Path;
use std::sync::Arc;

use autumn_harvest_agent::{AgentError, ErrorKind};
use rusqlite::params;

use crate::runtime_reads::{RuntimeFile, RuntimeReads};

/// One workflow run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    /// The id of the run.
    pub id: String,
    /// The workflow, such as the agent loop or a schedule.
    pub workflow: String,
    /// `RUNNING`, `COMPLETED`, `FAILED`, `CONTINUED_AS_NEW` and the like.
    pub state: String,
    /// The start, in epoch milliseconds.
    pub started_ms: Option<i64>,
    /// The end, in epoch milliseconds. `None` while the run is open.
    pub closed_ms: Option<i64>,
    /// The 1-based retry attempt of the run.
    pub attempt: i64,
    /// The schedule that started the run, if one did.
    pub schedule: Option<String>,
    /// The error of a run that failed.
    pub error: Option<String>,
}

/// One activity attempt that failed: a model call or a tool call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    /// The run of the attempt.
    pub run: String,
    /// The workflow of that run.
    pub workflow: String,
    /// The activity, such as a model turn or a tool call.
    pub activity: String,
    /// The 1-based attempt.
    pub attempt: i64,
    /// What went wrong.
    pub error: String,
}

/// The model calls of one model in a window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Usage {
    /// The model id.
    pub model: String,
    /// The calls.
    pub calls: i64,
    /// The input tokens.
    pub input_tokens: i64,
    /// The output tokens.
    pub output_tokens: i64,
    /// The cost in millionths of a US dollar. Calls with no price add
    /// nothing.
    pub cost_usd_micros: i64,
    /// The calls that had no price.
    pub unpriced: i64,
    /// The mean latency of one call, in milliseconds.
    pub mean_latency_ms: i64,
    /// The longest latency of one call, in milliseconds.
    pub max_latency_ms: i64,
}

/// The model calls of one slot of the ledger, of every model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Slot {
    /// The start of the slot, in epoch milliseconds.
    pub start_ms: i64,
    /// The calls.
    pub calls: i64,
    /// The cost in millionths of a US dollar. Calls with no price add
    /// nothing.
    pub cost_usd_micros: i64,
    /// The calls that had no price.
    pub unpriced: i64,
}

/// The run log of the runtime database at a path.
#[derive(Debug, Clone)]
pub struct RunLog {
    db: Arc<RuntimeReads>,
}

/// A read error as the error of a tool.
fn read_error(error: &rusqlite::Error) -> AgentError {
    AgentError::new(
        ErrorKind::Tool,
        format!("the run log cannot be read: {error}"),
    )
}

/// A row count of at least 1.
fn cap(limit: u32) -> u32 {
    limit.max(1)
}

impl RunLog {
    /// The run log of the runtime database `db`. Each read opens its own
    /// connection, so nothing must close the log.
    #[must_use]
    pub fn new(db: impl AsRef<Path>) -> Self {
        Self {
            db: Arc::new(RuntimeReads::once(db.as_ref())),
        }
    }

    /// The run log over the reads that the daemon keeps and closes.
    #[must_use]
    pub const fn over(db: Arc<RuntimeReads>) -> Self {
        Self { db }
    }

    /// Whether the runtime database exists. A daemon with no run yet has
    /// none.
    #[must_use]
    pub fn exists(&self) -> bool {
        self.db.path().exists()
    }

    /// The newest runs, newest first. With `failed_only`, only the runs
    /// that failed, timed out or were cancelled or terminated.
    ///
    /// # Errors
    ///
    /// Returns a `Tool` error when the file cannot be read.
    pub fn runs(&self, limit: u32, failed_only: bool) -> Result<Vec<Run>, AgentError> {
        self.db.read(read_error, |conn| {
            // A run takes its row when it starts, so the row order is the start
            // order. The newest rows come first with no sort of the table. The
            // failed runs come through the state index of the engine, which
            // indexes `cast(state as blob)` (ADR sql-profiling).
            let filter = if failed_only {
                "WHERE cast(state as blob) IN (cast('FAILED' as blob), cast('TIMED_OUT' as blob), \
                    cast('CANCELLED' as blob), cast('TERMINATED' as blob))"
            } else {
                ""
            };
            let mut statement = conn
                .prepare_cached(&format!(
                    "SELECT exec_id, workflow_name, state, started_at, closed_at, \
                        workflow_attempt, schedule_name, error \
                 FROM harvest_executions {filter} \
                 ORDER BY rowid DESC \
                 LIMIT ?1"
                ))
                .map_err(|e| read_error(&e))?;
            let rows = statement
                .query_map(params![cap(limit)], |row| {
                    let micros = |at: Option<i64>| at.map(|at| at / 1000);
                    Ok(Run {
                        id: row.get(0)?,
                        workflow: row.get(1)?,
                        state: row.get(2)?,
                        started_ms: micros(row.get(3)?),
                        closed_ms: micros(row.get(4)?),
                        attempt: row.get(5)?,
                        schedule: row.get(6)?,
                        error: row.get(7)?,
                    })
                })
                .map_err(|e| read_error(&e))?;
            rows.collect::<Result<_, _>>().map_err(|e| read_error(&e))
        })
    }

    /// The newest activity attempts that failed, newest first.
    ///
    /// # Errors
    ///
    /// Returns a `Tool` error when the file cannot be read.
    pub fn failures(&self, limit: u32) -> Result<Vec<Failure>, AgentError> {
        self.db.read(read_error, |conn| {
            let mut statement = conn
                .prepare_cached(
                    "SELECT a.exec_id, coalesce(e.workflow_name, ''), a.name, a.attempt, a.detail \
                 FROM harvest_activity_attempts a \
                 LEFT JOIN harvest_executions e ON e.exec_id = a.exec_id \
                 WHERE a.ok = 0 \
                 ORDER BY a.attempt_seq DESC \
                 LIMIT ?1",
                )
                .map_err(|e| read_error(&e))?;
            let rows = statement
                .query_map(params![cap(limit)], |row| {
                    Ok(Failure {
                        run: row.get(0)?,
                        workflow: row.get(1)?,
                        activity: row.get(2)?,
                        attempt: row.get(3)?,
                        error: row.get(4)?,
                    })
                })
                .map_err(|e| read_error(&e))?;
            rows.collect::<Result<_, _>>().map_err(|e| read_error(&e))
        })
    }

    /// The model calls since `since_ms`, one row per model, the most
    /// expensive first.
    ///
    /// # Errors
    ///
    /// Returns a `Tool` error when the file cannot be read.
    pub fn usage(&self, since_ms: i64) -> Result<Vec<Usage>, AgentError> {
        self.db.read(read_error, |conn| {
            let mut statement = conn
                .prepare_cached(
                    "SELECT model, count(*), sum(input_tokens), sum(output_tokens), \
                        coalesce(sum(cost_usd_micros), 0), \
                        sum(cost_usd_micros IS NULL), \
                        cast(avg(latency_ms) AS INTEGER), max(latency_ms) \
                 FROM harvest_llm_ledger \
                 WHERE recorded_at >= ?1 \
                 GROUP BY model \
                 ORDER BY 5 DESC, 2 DESC, model",
                )
                .map_err(|e| read_error(&e))?;
            let rows = statement
                .query_map(params![since_ms], |row| {
                    Ok(Usage {
                        model: row.get(0)?,
                        calls: row.get(1)?,
                        input_tokens: row.get(2)?,
                        output_tokens: row.get(3)?,
                        cost_usd_micros: row.get(4)?,
                        unpriced: row.get(5)?,
                        mean_latency_ms: row.get(6)?,
                        max_latency_ms: row.get(7)?,
                    })
                })
                .map_err(|e| read_error(&e))?;
            rows.collect::<Result<_, _>>().map_err(|e| read_error(&e))
        })
    }

    /// When the oldest model call that the ledger keeps ran, in epoch
    /// milliseconds. `None` when it keeps none.
    ///
    /// # Errors
    ///
    /// Returns a `Tool` error when the file cannot be read.
    pub fn first_call_ms(&self) -> Result<Option<i64>, AgentError> {
        self.db.read(read_error, |conn| {
            conn.query_row(
                "SELECT min(recorded_at) FROM harvest_llm_ledger",
                [],
                |row| row.get(0),
            )
            .map_err(|e| read_error(&e))
        })
    }

    /// The model calls since `since_ms` in slots of `slot_ms`, the oldest
    /// first, one row for each slot with a call. The diary sums them into
    /// the days of the owner (ADR `the-owner-reads-the-diary`).
    ///
    /// # Errors
    ///
    /// Returns a `Tool` error when the file cannot be read.
    pub fn slots(&self, since_ms: i64, slot_ms: i64) -> Result<Vec<Slot>, AgentError> {
        self.db.read(read_error, |conn| {
            let mut statement = conn
                .prepare_cached(
                    "SELECT recorded_at / ?2 * ?2, count(*), \
                        coalesce(sum(cost_usd_micros), 0), \
                        sum(cost_usd_micros IS NULL) \
                 FROM harvest_llm_ledger \
                 WHERE recorded_at >= ?1 \
                 GROUP BY 1 \
                 ORDER BY 1",
                )
                .map_err(|e| read_error(&e))?;
            let rows = statement
                .query_map(params![since_ms, slot_ms.max(1)], |row| {
                    Ok(Slot {
                        start_ms: row.get(0)?,
                        calls: row.get(1)?,
                        cost_usd_micros: row.get(2)?,
                        unpriced: row.get(3)?,
                    })
                })
                .map_err(|e| read_error(&e))?;
            rows.collect::<Result<_, _>>().map_err(|e| read_error(&e))
        })
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use rusqlite::Connection;

    use super::*;

    /// A database with the schema of the runtime, made by the runtime.
    fn database(dir: &Path) -> (PathBuf, Connection) {
        let db = dir.join("lg.db");
        drop(autumn_harvest_sqlite::SqliteRuntime::open(&db).unwrap());
        let conn = Connection::open(&db).unwrap();
        (db, conn)
    }

    fn run(conn: &Connection, id: &str, state: &str, started_us: i64, error: Option<&str>) {
        conn.execute(
            "INSERT INTO harvest_executions \
             (exec_id, workflow_name, input_json, state, started_at, error) \
             VALUES (?1, 'agent', '{\"text\":\"a secret message\"}', ?2, ?3, ?4)",
            params![id, state, started_us, error],
        )
        .unwrap();
    }

    #[test]
    fn runs_come_newest_first_and_never_carry_their_input() {
        let dir = tempfile::tempdir().unwrap();
        let (db, conn) = database(dir.path());
        run(&conn, "r1", "COMPLETED", 1_000_000, None);
        run(&conn, "r2", "FAILED", 2_000_000, Some(&"x".repeat(900)));
        run(&conn, "r3", "RUNNING", 3_000_000, None);
        let log = RunLog::new(&db);
        let runs = log.runs(10, false).unwrap();
        let ids: Vec<&str> = runs.iter().map(|run| run.id.as_str()).collect();
        assert_eq!(ids, ["r3", "r2", "r1"]);
        assert_eq!(runs[0].started_ms, Some(3_000));
        let error = runs[1].error.as_deref().unwrap();
        assert_eq!(error, "x".repeat(900), "an error comes whole");
        assert!(!format!("{runs:?}").contains("secret"));

        let failed = log.runs(10, true).unwrap();
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0].id, "r2");
        assert_eq!(
            log.runs(0, false).unwrap().len(),
            1,
            "a limit of 0 reads one row"
        );
    }

    #[test]
    fn failures_name_the_activity_and_the_workflow() {
        let dir = tempfile::tempdir().unwrap();
        let (db, conn) = database(dir.path());
        run(&conn, "r1", "COMPLETED", 1, None);
        for (attempt, ok, detail) in [
            (1, 0, "ModelTimeout: no answer in 120s"),
            (2, 1, "{\"ok\":true}"),
        ] {
            conn.execute(
                "INSERT INTO harvest_activity_attempts (exec_id, name, attempt, ok, detail) \
                 VALUES ('r1', 'model_turn', ?1, ?2, ?3)",
                params![attempt, ok, detail],
            )
            .unwrap();
        }
        let failures = RunLog::new(&db).failures(10).unwrap();
        assert_eq!(
            failures,
            [Failure {
                run: String::from("r1"),
                workflow: String::from("agent"),
                activity: String::from("model_turn"),
                attempt: 1,
                error: String::from("ModelTimeout: no answer in 120s"),
            }]
        );
    }

    #[test]
    fn usage_sums_each_model_in_the_window() {
        let dir = tempfile::tempdir().unwrap();
        let (db, conn) = database(dir.path());
        let call = |seq: i64, model: &str, cost: Option<i64>, latency: i64, at: i64| {
            conn.execute(
                "INSERT INTO harvest_llm_ledger (exec_id, event_seq, call_index, activity_name, \
                 model, input_tokens, output_tokens, cost_usd_micros, latency_ms, recorded_at) \
                 VALUES ('r1', ?1, 0, 'model_turn', ?2, 100, 10, ?3, ?4, ?5)",
                params![seq, model, cost, latency, at],
            )
            .unwrap();
        };
        assert_eq!(RunLog::new(&db).first_call_ms().unwrap(), None);
        call(1, "openrouter:a/b", Some(300), 1000, 5_000);
        call(2, "openrouter:a/b", Some(200), 3000, 6_000);
        call(3, "littleguy-offline-1", None, 1, 7_000);
        call(4, "openrouter:a/b", Some(9_999), 1, 10);
        assert_eq!(RunLog::new(&db).first_call_ms().unwrap(), Some(10));
        let usage = RunLog::new(&db).usage(1_000).unwrap();
        assert_eq!(
            usage,
            [
                Usage {
                    model: String::from("openrouter:a/b"),
                    calls: 2,
                    input_tokens: 200,
                    output_tokens: 20,
                    cost_usd_micros: 500,
                    unpriced: 0,
                    mean_latency_ms: 2000,
                    max_latency_ms: 3000,
                },
                Usage {
                    model: String::from("littleguy-offline-1"),
                    calls: 1,
                    input_tokens: 100,
                    output_tokens: 10,
                    cost_usd_micros: 0,
                    unpriced: 1,
                    mean_latency_ms: 1,
                    max_latency_ms: 1,
                },
            ]
        );
    }

    #[test]
    fn slots_sum_every_model_in_each_quarter_hour() {
        let dir = tempfile::tempdir().unwrap();
        let (db, conn) = database(dir.path());
        let call = |seq: i64, model: &str, cost: Option<i64>, at: i64| {
            conn.execute(
                "INSERT INTO harvest_llm_ledger (exec_id, event_seq, call_index, activity_name, \
                 model, input_tokens, output_tokens, cost_usd_micros, latency_ms, recorded_at) \
                 VALUES ('r1', ?1, 0, 'model_turn', ?2, 1, 1, ?3, 1, ?4)",
                params![seq, model, cost, at],
            )
            .unwrap();
        };
        let slot = 900_000;
        call(1, "a", Some(300), slot + 5);
        call(2, "b", None, slot + 899_999);
        call(3, "a", Some(200), 3 * slot);
        call(4, "a", Some(9_999), slot - 1);
        let slots = RunLog::new(&db).slots(slot, slot).unwrap();
        assert_eq!(
            slots,
            [
                Slot {
                    start_ms: slot,
                    calls: 2,
                    cost_usd_micros: 300,
                    unpriced: 1,
                },
                Slot {
                    start_ms: 3 * slot,
                    calls: 1,
                    cost_usd_micros: 200,
                    unpriced: 0,
                },
            ]
        );
    }

    #[test]
    fn the_log_reads_beside_a_running_writer_and_cannot_write() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        // The writer holds its lock while the log reads.
        let _writer = autumn_harvest_sqlite::SqliteRuntime::open(&db).unwrap();
        let log = RunLog::new(&db);
        assert_eq!(log.runs(5, false).unwrap(), []);
        log.db
            .read(read_error, |conn| {
                assert!(conn.execute("DELETE FROM harvest_executions", []).is_err());
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn a_missing_file_is_a_tool_error() {
        let dir = tempfile::tempdir().unwrap();
        let error = RunLog::new(dir.path().join("none.db"))
            .runs(5, false)
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Tool);
    }
}
