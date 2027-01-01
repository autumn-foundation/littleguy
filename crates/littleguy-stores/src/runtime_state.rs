//! The newest state of an entity in the runtime database `lg.db`.
//!
//! The daemon answers the reads of the owner beside its loop (ADR 0038).
//! The state of the assistant is one of them. The engine records a state
//! snapshot at the start of each run and after each op. This module reads
//! the newest one over a connection that cannot write, as the run log
//! does. The file is in WAL mode, so the read never blocks the writer.

use std::collections::BTreeSet;
use std::panic::Location;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use autumn_harvest_agent::{AgentError, ErrorKind};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};

use crate::sql_profile::{self, DbName};

/// How long a read waits for a lock before it fails.
const BUSY_TIMEOUT: Duration = Duration::from_secs(2);

/// The newest state of one entity, as the runtime database holds it.
/// `T` is the decoded snapshot: a JSON value by default.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EntityState<T = serde_json::Value> {
    /// The entity has no run.
    NoRun,
    /// The value of the newest state snapshot of the run.
    Snapshot(T),
    /// The run has no snapshot yet.
    Unknown,
}

/// What a walk of the events found, before a decode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Found {
    /// The entity has no run.
    NoRun,
    /// The run has a snapshot, which [`Seen`] keeps as text.
    Snapshot,
    /// The run has no snapshot yet.
    Unknown,
}

/// The snapshot text `text` as a JSON value.
fn json_value(text: &str) -> Result<serde_json::Value, AgentError> {
    serde_json::from_str(text).map_err(|e| {
        AgentError::new(
            ErrorKind::Tool,
            format!("a state snapshot is not JSON: {e}"),
        )
    })
}

/// A read error as a store error.
fn read_error(error: &rusqlite::Error) -> AgentError {
    AgentError::new(
        ErrorKind::Tool,
        format!("the runtime database cannot be read: {error}"),
    )
}

/// Whether Harvest already has this signal key in any run of the workflow.
/// Match the chain-wide duplicate check of Harvest SQLite 0.12.
///
/// # Errors
///
/// Returns an error when the runtime cannot be read.
#[cfg(feature = "subthreads")]
pub fn has_signal_key(
    db: &impl crate::runtime_reads::RuntimeFile,
    workflow: &str,
    id: &str,
    key: &str,
) -> Result<bool, AgentError> {
    db.read(read_error, |conn| {
        conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM harvest_executions AS e \
             JOIN harvest_signals AS s ON s.exec_id = e.exec_id \
             WHERE e.workflow_name = ?1 AND e.workflow_id = ?2 AND s.idempotency_key = ?3)",
            params![workflow, id, key],
            |row| row.get(0),
        )
        .map_err(|error| read_error(&error))
    })
}

/// A connection to `db` that cannot write, which reports to the SQL
/// profile (ADR sql-profiling).
pub(crate) fn open(db: &Path) -> rusqlite::Result<Connection> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let mut conn = Connection::open_with_flags(db, flags)?;
    sql_profile::global().attach(&mut conn, DbName::Runtime)?;
    conn.busy_timeout(BUSY_TIMEOUT)?;
    conn.pragma_update(None, "query_only", true)?;
    Ok(conn)
}

/// The newest committed state of the entity `workflow_id` of
/// `workflow_name`: the value of the newest side effect named
/// `snapshot` in its running run.
///
/// It reads the whole run each time. The daemon keeps a [`StateReader`],
/// which reads only the events after its last read.
///
/// # Errors
///
/// Returns a `Tool` error when the file cannot be read or a snapshot is
/// not JSON.
#[track_caller]
pub fn entity_state(
    db: &Path,
    workflow_name: &str,
    workflow_id: &str,
    snapshot: &str,
) -> Result<EntityState, AgentError> {
    StateReader::default().read(db, workflow_name, workflow_id, snapshot)
}

/// Which of `texts` the running run of the entity `workflow_id` of
/// `workflow_name` recorded, in any event. With no running run, none.
///
/// Each text must read the same in JSON, such as a digest in hex.
///
/// # Errors
///
/// Returns a `Tool` error when the file cannot be read.
#[track_caller]
pub fn recorded(
    db: &Path,
    workflow_name: &str,
    workflow_id: &str,
    texts: &BTreeSet<String>,
) -> Result<BTreeSet<String>, AgentError> {
    let find = || {
        let conn = open(db)?;
        let mut statement = conn.prepare(
            "SELECT EXISTS (SELECT 1 FROM harvest_events \
             WHERE exec_id = (SELECT exec_id FROM harvest_executions \
                 WHERE workflow_name = ?1 AND workflow_id = ?2 AND state = 'RUNNING' \
                 ORDER BY rowid DESC LIMIT 1) \
               AND instr(event_json, ?3) > 0)",
        )?;
        let mut found = BTreeSet::new();
        for text in texts {
            if statement.query_row(params![workflow_name, workflow_id, text], |row| row.get(0))? {
                found.insert(text.clone());
            }
        }
        Ok(found)
    };
    find().map_err(|error| read_error(&error))
}

/// The side effect whose newest value the engine keeps in the projection
/// `harvest_entity_state` (`autumn_harvest::entity`).
const PROJECTED: &str = "harvest.entity.state";

/// Whether `error` says that the file has no projection table yet. A
/// reader cannot create it.
fn is_missing_table(error: &rusqlite::Error) -> bool {
    error.to_string().contains("no such table")
}

/// Reads the newest state of one entity, and keeps what it read.
///
/// The engine keeps the newest snapshot of each entity in one row of
/// `harvest_entity_state`, so a read takes that row. A state from before
/// the projection has no row until its next snapshot, and a new run has
/// none until its first. Then the reader walks the events of the run.
///
/// The owner pages read the state of the assistant often. A long run has
/// many events, and an event can hold a whole model answer. A walk from
/// the newest event to the newest snapshot took 0.3 s to 1.5 s on a
/// Sprite. The reader keeps its connection, the running run and the
/// newest snapshot. The next read checks that the run still runs, by its
/// key, and walks only the events after the last read.
///
/// The connection cannot write and holds no transaction between reads,
/// so it never blocks the writer or a checkpoint.
///
/// `T` is the decoded snapshot that [`StateReader::read_kept`] keeps
/// between reads: a JSON value by default.
#[derive(Debug)]
pub struct StateReader<T = serde_json::Value> {
    held: Mutex<Option<Held<T>>>,
}

impl<T> Default for StateReader<T> {
    fn default() -> Self {
        Self {
            held: Mutex::new(None),
        }
    }
}

/// The connection of a [`StateReader`] and what it read.
#[derive(Debug)]
struct Held<T> {
    db: PathBuf,
    conn: Connection,
    seen: Seen,
    /// The snapshot text of `seen`, decoded. A read that finds another
    /// text drops it.
    decoded: Option<Arc<T>>,
}

/// What a [`StateReader`] read last.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct Seen {
    /// The workflow name, the workflow id and the snapshot name.
    key: (String, String, String),
    /// The running run, when the last read found one.
    exec: Option<String>,
    /// The newest event of `exec` that a read walked past.
    last_seq: i64,
    /// The newest snapshot of `exec`, as JSON text.
    value: Option<String>,
    /// How many texts `value` held. Two reads with the same count saw the
    /// same text.
    texts: u64,
}

impl StateReader {
    /// The newest committed state of the entity `workflow_id` of
    /// `workflow_name` in the runtime database `db`: the value of the
    /// newest side effect named `snapshot` in its running run.
    ///
    /// # Errors
    ///
    /// Returns a `Tool` error when the file cannot be read or a snapshot
    /// is not JSON.
    #[track_caller]
    pub fn read(
        &self,
        db: &Path,
        workflow_name: &str,
        workflow_id: &str,
        snapshot: &str,
    ) -> Result<EntityState, AgentError> {
        self.read_with(db, workflow_name, workflow_id, snapshot, json_value)
    }
}

impl<T> StateReader<T> {
    /// The newest committed state of an entity, as [`StateReader::read`]
    /// finds it, with the snapshot text decoded by `decode`.
    ///
    /// A caller that wants a typed state decodes the text once. A decode
    /// into a JSON value first builds a tree that the typed decode then
    /// copies and drops.
    ///
    /// # Errors
    ///
    /// Returns a `Tool` error when the file cannot be read, and the error
    /// of `decode` when the snapshot does not decode.
    #[track_caller]
    pub fn read_with<D>(
        &self,
        db: &Path,
        workflow_name: &str,
        workflow_id: &str,
        snapshot: &str,
        decode: impl FnOnce(&str) -> Result<D, AgentError>,
    ) -> Result<EntityState<D>, AgentError> {
        self.walk(
            db,
            (workflow_name, workflow_id, snapshot),
            Location::caller(),
            |text, _| decode(text).map(EntityState::Snapshot),
        )
    }

    /// The newest committed state of an entity, as [`StateReader::read`]
    /// finds it, decoded by `decode` once for each snapshot.
    ///
    /// The reader keeps what `decode` gave until a read finds a newer
    /// snapshot or another run. So reads with no new snapshot between them
    /// share one value. `decode` must depend on the text alone. A decode
    /// that gives `None` or fails keeps nothing, and the next read decodes
    /// again.
    ///
    /// # Errors
    ///
    /// Returns a `Tool` error when the file cannot be read, and the error
    /// of `decode` when the snapshot does not decode.
    #[track_caller]
    pub fn read_kept<E: From<AgentError>>(
        &self,
        db: &Path,
        workflow_name: &str,
        workflow_id: &str,
        snapshot: &str,
        decode: impl FnOnce(&str) -> Result<Option<T>, E>,
    ) -> Result<EntityState<Arc<T>>, E> {
        self.walk(
            db,
            (workflow_name, workflow_id, snapshot),
            Location::caller(),
            |text, decoded| {
                if decoded.is_none() {
                    *decoded = decode(text)?.map(Arc::new);
                }
                Ok(decoded
                    .clone()
                    .map_or(EntityState::Unknown, EntityState::Snapshot))
            },
        )
    }

    /// Walks the events after the last read, and gives the text of the
    /// newest snapshot to `take`, with the place of its decoded value. The
    /// place is empty when the text is new. `key` holds the workflow name,
    /// the workflow id and the snapshot name.
    fn walk<D, E: From<AgentError>>(
        &self,
        db: &Path,
        key: (&str, &str, &str),
        site: &'static Location<'static>,
        take: impl FnOnce(&str, &mut Option<Arc<T>>) -> Result<EntityState<D>, E>,
    ) -> Result<EntityState<D>, E> {
        let asked = Instant::now();
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        let waited = asked.elapsed();
        if held.as_ref().is_none_or(|held| held.db != db) {
            *held = Some(Held {
                db: db.to_path_buf(),
                conn: open(db).map_err(|e| read_error(&e))?,
                seen: Seen::default(),
                decoded: None,
            });
        }
        let Some(Held {
            conn,
            seen,
            decoded,
            ..
        }) = held.as_mut()
        else {
            return Err(read_error(&rusqlite::Error::InvalidQuery).into());
        };
        let key = (key.0.to_owned(), key.1.to_owned(), key.2.to_owned());
        if seen.key != key {
            *seen = Seen {
                key,
                ..Seen::default()
            };
            *decoded = None;
        }
        let texts = seen.texts;
        let read = sql_profile::global().run(DbName::Runtime, site, waited, conn, |conn| {
            seen.advance(conn)
        });
        if seen.texts != texts {
            *decoded = None;
        }
        let state = match read {
            Ok(Found::NoRun) => Ok(EntityState::NoRun),
            Ok(Found::Unknown) => Ok(EntityState::Unknown),
            Ok(Found::Snapshot) => seen
                .value
                .as_deref()
                .map_or(Ok(EntityState::Unknown), |text| take(text, decoded)),
            Err(error) => {
                // A failed read starts over on a new connection.
                *held = None;
                Err(read_error(&error).into())
            }
        };
        drop(held);
        state
    }

    /// Closes the connection of the reader. A connection that cannot write
    /// cannot checkpoint the WAL. So the runtime must close last, or its
    /// WAL stays after a stop. The next read opens a new connection.
    pub fn close(&self) {
        *self.held.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }
}

/// Counts the commits of the other connections to the runtime database.
///
/// It reads the `data_version` of SQLite over a connection of its own,
/// which cannot write. A commit of any other connection, such as the one
/// of the runtime, changes the count. The idle tick reads it before and
/// after a drive (ADR `a-quiet-tick-replays-nothing`).
///
/// The connection sits behind a lock, so a reader with a shared borrow of
/// the daemon can count too (ADR `a-quiet-tick-reads-its-wake-once`).
#[derive(Debug)]
pub struct Commits {
    db: PathBuf,
    conn: Mutex<Option<Connection>>,
}

impl Commits {
    /// A counter of the commits to `db`. It opens its connection at the
    /// first count.
    #[must_use]
    pub fn new(db: &Path) -> Self {
        Self {
            db: db.to_path_buf(),
            conn: Mutex::new(None),
        }
    }

    /// Closes the connection of the counter, so that the runtime closes
    /// last and removes its WAL. The next count opens a new connection.
    pub fn close(&self) {
        *self.conn.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    /// The commit count now. Two counts are equal when no other
    /// connection committed between them.
    ///
    /// # Errors
    ///
    /// Returns a `Tool` error when the file cannot be read. The next count
    /// opens a new connection.
    pub fn count(&self) -> Result<i64, AgentError> {
        let mut held = self.conn.lock().unwrap_or_else(PoisonError::into_inner);
        if held.is_none() {
            *held = Some(open(&self.db).map_err(|e| read_error(&e))?);
        }
        let Some(conn) = held.as_ref() else {
            return Err(read_error(&rusqlite::Error::InvalidQuery));
        };
        // The statement is cached, so a count compiles none after the
        // first. SQLite reads the version at each step, not at the compile.
        let count = conn
            .prepare_cached("PRAGMA data_version")
            .and_then(|mut statement| statement.query_row([], |row| row.get(0)));
        if count.is_err() {
            // A failed count starts over on a new connection.
            *held = None;
        }
        drop(held);
        count.map_err(|error| read_error(&error))
    }
}

impl Seen {
    /// Reads what is new since the last read, and says what it found. The
    /// statements are cached, so a read compiles none after the first.
    fn advance(&mut self, conn: &Connection) -> rusqlite::Result<Found> {
        if self.key.2 == PROJECTED && self.project(conn)? {
            return Ok(Found::Snapshot);
        }
        self.walk(conn)
    }

    /// Takes the newest snapshot from the projection of the engine.
    /// Returns `false` when it holds none for a running run. A snapshot
    /// that the last read took stays, and its text is not read again.
    ///
    /// One entity has one writer, so its running run is the newest one.
    fn project(&mut self, conn: &Connection) -> rusqlite::Result<bool> {
        let (workflow_name, workflow_id, _) = &self.key;
        let known = self.value.as_ref().and(self.exec.as_ref());
        let row: rusqlite::Result<Option<(String, i64, Option<String>)>> = conn
            .prepare_cached(
                "SELECT s.exec_id, s.seq, \
                        CASE WHEN s.exec_id = ?3 AND s.seq = ?4 THEN NULL ELSE s.snapshot END \
                   FROM harvest_entity_state s \
                   JOIN harvest_executions x ON x.exec_id = s.exec_id \
                  WHERE s.workflow_name = ?1 AND s.workflow_id = ?2 \
                    AND s.deleted = 0 AND s.snapshot <> 'null' AND x.state = 'RUNNING'",
            )
            .and_then(|mut statement| {
                statement
                    .query_row(
                        params![workflow_name, workflow_id, known, self.last_seq],
                        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                    )
                    .optional()
            });
        let (exec, seq, snapshot) = match row {
            Ok(Some(row)) => row,
            Ok(None) => return Ok(false),
            Err(error) if is_missing_table(&error) => return Ok(false),
            Err(error) => return Err(error),
        };
        if let Some(snapshot) = snapshot {
            self.value = Some(snapshot);
            self.texts += 1;
        }
        self.exec = Some(exec);
        self.last_seq = seq;
        Ok(true)
    }

    /// Walks the events after the last read, from the newest one back.
    fn walk(&mut self, conn: &Connection) -> rusqlite::Result<Found> {
        let (workflow_name, workflow_id, snapshot) = &self.key;
        if let Some(exec) = &self.exec {
            // The run of the last read, by its key.
            let running: Option<bool> = conn
                .prepare_cached(
                    "SELECT state = 'RUNNING' FROM harvest_executions WHERE exec_id = ?1",
                )?
                .query_row(params![exec], |row| row.get(0))
                .optional()?;
            if running != Some(true) {
                self.exec = None;
            }
        }
        if self.exec.is_none() {
            let exec: Option<String> = conn
                .prepare_cached(
                    "SELECT exec_id FROM harvest_executions \
                     WHERE workflow_name = ?1 AND workflow_id = ?2 AND state = 'RUNNING' \
                     ORDER BY rowid DESC LIMIT 1",
                )?
                .query_row(params![workflow_name, workflow_id], |row| row.get(0))
                .optional()?;
            let Some(exec) = exec else {
                return Ok(Found::NoRun);
            };
            self.exec = Some(exec);
            self.last_seq = i64::MIN;
            self.value = None;
            self.texts += 1;
        }
        let Some(exec) = &self.exec else {
            return Ok(Found::NoRun);
        };
        // The newest event bounds the walk, so an event that the engine
        // appends during it waits for the next read.
        let newest: Option<i64> = conn
            .prepare_cached("SELECT max(seq) FROM harvest_events WHERE exec_id = ?1")?
            .query_row(params![exec], |row| row.get(0))?;
        if let Some(newest) = newest.filter(|newest| *newest > self.last_seq) {
            let value: Option<Option<String>> = conn
                .prepare_cached(
                    "SELECT json_extract(event_json, '$.data.value') FROM harvest_events \
                     WHERE exec_id = ?1 AND seq > ?3 AND seq <= ?4 \
                       AND json_extract(event_json, '$.type') = 'SideEffectRecorded' \
                       AND json_extract(event_json, '$.data.name') = ?2 \
                     ORDER BY seq DESC LIMIT 1",
                )?
                .query_row(params![exec, snapshot, self.last_seq, newest], |row| {
                    row.get(0)
                })
                .optional()?;
            if let Some(value) = value {
                self.value = value;
                self.texts += 1;
            }
            self.last_seq = newest;
        }
        Ok(if self.value.is_some() {
            Found::Snapshot
        } else {
            Found::Unknown
        })
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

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
             VALUES (?1, 'agent', '{}', ?2, ?3, ?4)",
            params![id, state, started_us, error],
        )
        .unwrap();
    }

    #[test]
    fn only_a_text_of_the_running_run_is_recorded() {
        let dir = tempfile::tempdir().unwrap();
        let (db, conn) = database(dir.path());
        let texts = BTreeSet::from(["aa", "bb", "cc"].map(String::from));
        let found = || recorded(&db, "agent", "", &texts).unwrap();
        assert!(found().is_empty(), "no run");
        run(&conn, "r1", "COMPLETED", 1, None);
        event(&conn, "r1", 1, "{\"digest\":\"aa\"}");
        run(&conn, "r2", "RUNNING", 2, None);
        event(&conn, "r2", 1, "{\"digest\":\"bb\"}");
        assert_eq!(found(), BTreeSet::from([String::from("bb")]));
    }

    #[test]
    fn the_commit_count_moves_only_with_a_commit() {
        let dir = tempfile::tempdir().unwrap();
        let (db, conn) = database(dir.path());
        let commits = Commits::new(&db);
        let first = commits.count().unwrap();
        assert_eq!(commits.count().unwrap(), first, "a read is no commit");
        // A write that changes no row commits nothing.
        conn.execute("DELETE FROM harvest_executions WHERE exec_id = 'none'", [])
            .unwrap();
        run(&conn, "r1", "RUNNING", 1, None);
        let second = commits.count().unwrap();
        assert_ne!(second, first, "a commit of another connection moves it");
        assert_eq!(commits.count().unwrap(), second);
        // The counter reuses its statement. Each later commit still moves
        // the count, and each read between commits keeps it.
        let mut last = second;
        for n in 2..6 {
            run(&conn, &format!("r{n}"), "RUNNING", n, None);
            let now = commits.count().unwrap();
            assert_ne!(now, last, "commit {n} moves the count");
            assert_eq!(commits.count().unwrap(), now, "a read after commit {n}");
            last = now;
        }
    }

    #[test]
    fn an_entity_with_no_run_or_no_snapshot_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let (db, conn) = database(dir.path());
        let state = |id: &str| entity_state(&db, "agent", id, "harvest.entity.state").unwrap();
        assert_eq!(state("assistant/mark"), EntityState::NoRun);
        // A running run whose first snapshot is not written yet.
        run(&conn, "r1", "RUNNING", 1, None);
        assert_eq!(state(""), EntityState::Unknown);
        conn.execute(
            "INSERT INTO harvest_events (exec_id, seq, event_json) VALUES ('r1', 1, ?1)",
            params![
                r#"{"type":"SideEffectRecorded","data":{"name":"harvest.entity.state","value":{"state":{"segments":4}}}}"#
            ],
        )
        .unwrap();
        assert_eq!(
            state(""),
            EntityState::Snapshot(serde_json::json!({"state": {"segments": 4}}))
        );
    }

    fn event(conn: &Connection, exec: &str, seq: i64, json: &str) {
        conn.execute(
            "INSERT INTO harvest_events (exec_id, seq, event_json) VALUES (?1, ?2, ?3)",
            params![exec, seq, json],
        )
        .unwrap();
    }

    fn snapshot(n: u32) -> String {
        format!(
            r#"{{"type":"SideEffectRecorded","data":{{"name":"harvest.entity.state","value":{{"n":{n}}}}}}}"#
        )
    }

    const OTHER: &str = r#"{"type":"ActivityCompleted","data":{"result":"a long answer"}}"#;

    #[test]
    fn a_reader_walks_only_the_events_after_its_last_read() {
        let dir = tempfile::tempdir().unwrap();
        let (db, conn) = database(dir.path());
        let reader = StateReader::default();
        let read = || {
            reader
                .read(&db, "agent", "", "harvest.entity.state")
                .unwrap()
        };
        run(&conn, "r1", "RUNNING", 1, None);
        event(&conn, "r1", 1, &snapshot(1));
        for seq in 2..=50 {
            event(&conn, "r1", seq, OTHER);
        }
        assert_eq!(read(), EntityState::Snapshot(serde_json::json!({"n": 1})));
        let seen = |reader: &StateReader| {
            let held = reader.held.lock().unwrap();
            let seen = held.as_ref().unwrap().seen.clone();
            drop(held);
            (seen.exec, seen.last_seq)
        };
        assert_eq!(seen(&reader), (Some(String::from("r1")), 50));
        // No new event: the read keeps the snapshot.
        assert_eq!(read(), EntityState::Snapshot(serde_json::json!({"n": 1})));
        // A newer snapshot among new events replaces it.
        event(&conn, "r1", 51, OTHER);
        event(&conn, "r1", 52, &snapshot(2));
        event(&conn, "r1", 53, OTHER);
        assert_eq!(read(), EntityState::Snapshot(serde_json::json!({"n": 2})));
        assert_eq!(seen(&reader).1, 53);
        // New events with no snapshot keep the newest one.
        event(&conn, "r1", 54, OTHER);
        assert_eq!(read(), EntityState::Snapshot(serde_json::json!({"n": 2})));
    }

    /// The snapshot event as the engine records it, which its trigger
    /// copies into the projection.
    fn projected(n: u32) -> String {
        format!(
            r#"{{"type":"SideEffectRecorded","data":{{"kind":"EntityState","name":"harvest.entity.state","value":{{"n":{n}}}}}}}"#
        )
    }

    /// Regression: the first read after each new run walked the events of
    /// the run for its newest snapshot. On a Sprite with a slow disk that
    /// walk took 566 ms.
    #[test]
    fn a_projected_state_needs_no_walk() {
        let dir = tempfile::tempdir().unwrap();
        let (db, conn) = database(dir.path());
        run(&conn, "r1", "RUNNING", 1, None);
        event(&conn, "r1", 1, &projected(1));
        event(&conn, "r1", 2, OTHER);
        let reader = StateReader::default();
        let read = || {
            reader
                .read(&db, "agent", "", "harvest.entity.state")
                .unwrap()
        };
        let last_seq = || reader.held.lock().unwrap().as_ref().unwrap().seen.last_seq;
        let n = |n: u32| EntityState::Snapshot(serde_json::json!({ "n": n }));
        assert_eq!(read(), n(1));
        assert_eq!(last_seq(), 1, "the read took the row and walked no event");
        assert_eq!(read(), n(1), "an unchanged row keeps its snapshot");
        event(&conn, "r1", 3, &projected(2));
        assert_eq!(read(), n(2));
        // The next run has no snapshot yet, and the row is of the last run.
        conn.execute(
            "UPDATE harvest_executions SET state = 'CONTINUED_AS_NEW' WHERE exec_id = 'r1'",
            [],
        )
        .unwrap();
        assert_eq!(read(), EntityState::NoRun);
        run(&conn, "r2", "RUNNING", 2, None);
        assert_eq!(read(), EntityState::Unknown);
        event(&conn, "r2", 3, &projected(3));
        assert_eq!(read(), n(3), "the same seq of another run is new");
    }

    /// Regression: a new row of the projection did not count as a new text.
    /// So the kept state of a conversation never changed after its first op.
    #[test]
    fn a_new_projected_state_drops_the_kept_one() {
        let dir = tempfile::tempdir().unwrap();
        let (db, conn) = database(dir.path());
        run(&conn, "r1", "RUNNING", 1, None);
        let reader = StateReader::<String>::default();
        let read = || {
            reader
                .read_kept(&db, "agent", "", "harvest.entity.state", |text| {
                    Ok::<_, AgentError>(Some(text.to_owned()))
                })
                .unwrap()
        };
        for n in 1..=3 {
            event(&conn, "r1", i64::from(n), &projected(n));
            let EntityState::Snapshot(first) = read() else {
                panic!("the run has a snapshot");
            };
            assert_eq!(*first, format!(r#"{{"n":{n}}}"#));
            let EntityState::Snapshot(again) = read() else {
                panic!("the run has a snapshot");
            };
            assert!(Arc::ptr_eq(&first, &again), "no new text, no new decode");
        }
    }

    #[test]
    fn a_file_with_no_projection_is_walked() {
        let dir = tempfile::tempdir().unwrap();
        let (db, conn) = database(dir.path());
        run(&conn, "r1", "RUNNING", 1, None);
        event(&conn, "r1", 1, &projected(4));
        conn.execute_batch(
            "DROP TRIGGER harvest_entity_state_projection_trg; DROP TABLE harvest_entity_state;",
        )
        .unwrap();
        assert_eq!(
            entity_state(&db, "agent", "", "harvest.entity.state").unwrap(),
            EntityState::Snapshot(serde_json::json!({"n": 4}))
        );
    }

    #[test]
    fn a_reader_gives_the_snapshot_text_to_its_decode() {
        let dir = tempfile::tempdir().unwrap();
        let (db, conn) = database(dir.path());
        let reader = StateReader::default();
        let text = |reader: &StateReader| {
            reader.read_with(&db, "agent", "", "harvest.entity.state", |text| {
                Ok(text.to_owned())
            })
        };
        assert_eq!(text(&reader).unwrap(), EntityState::NoRun);
        run(&conn, "r1", "RUNNING", 1, None);
        assert_eq!(text(&reader).unwrap(), EntityState::Unknown);
        event(&conn, "r1", 1, &snapshot(7));
        assert_eq!(
            text(&reader).unwrap(),
            EntityState::Snapshot(String::from(r#"{"n":7}"#))
        );
        // The error of the decode is the error of the read.
        let failed = reader.read_with(&db, "agent", "", "harvest.entity.state", |_| {
            Err::<(), _>(AgentError::new(ErrorKind::Tool, "no"))
        });
        assert!(failed.unwrap_err().to_string().contains("no"));
        // A failed decode keeps the walk: the next read needs no new event.
        assert_eq!(
            text(&reader).unwrap(),
            EntityState::Snapshot(String::from(r#"{"n":7}"#))
        );
    }

    #[test]
    fn a_reader_follows_the_entity_to_its_next_run() {
        let dir = tempfile::tempdir().unwrap();
        let (db, conn) = database(dir.path());
        let reader = StateReader::default();
        let read = || {
            reader
                .read(&db, "agent", "", "harvest.entity.state")
                .unwrap()
        };
        run(&conn, "r1", "RUNNING", 1, None);
        event(&conn, "r1", 1, &snapshot(1));
        assert_eq!(read(), EntityState::Snapshot(serde_json::json!({"n": 1})));
        // The run continues as new. The next run has no snapshot yet.
        conn.execute(
            "UPDATE harvest_executions SET state = 'CONTINUED_AS_NEW' WHERE exec_id = 'r1'",
            [],
        )
        .unwrap();
        assert_eq!(read(), EntityState::NoRun);
        run(&conn, "r2", "RUNNING", 2, None);
        assert_eq!(read(), EntityState::Unknown);
        event(&conn, "r2", 1, &snapshot(3));
        assert_eq!(read(), EntityState::Snapshot(serde_json::json!({"n": 3})));
        // Another entity starts its own walk.
        assert_eq!(
            reader
                .read(&db, "agent", "other", "harvest.entity.state")
                .unwrap(),
            EntityState::NoRun
        );
        assert_eq!(read(), EntityState::Snapshot(serde_json::json!({"n": 3})));
    }

    #[test]
    fn a_kept_read_decodes_each_snapshot_once() {
        let dir = tempfile::tempdir().unwrap();
        let (db, conn) = database(dir.path());
        let reader = StateReader::<String>::default();
        let decodes = std::cell::Cell::new(0);
        let read_of = |id: &str| {
            reader
                .read_kept(&db, "agent", id, "harvest.entity.state", |text| {
                    decodes.set(decodes.get() + 1);
                    Ok::<_, AgentError>(Some(text.to_owned()))
                })
                .unwrap()
        };
        let kept = |id: &str| match read_of(id) {
            EntityState::Snapshot(text) => text,
            other => panic!("no snapshot: {other:?}"),
        };
        assert_eq!(read_of(""), EntityState::NoRun);
        run(&conn, "r1", "RUNNING", 1, None);
        assert_eq!(read_of(""), EntityState::Unknown);
        assert_eq!(decodes.get(), 0, "no snapshot, no decode");
        event(&conn, "r1", 1, &snapshot(1));
        let first = kept("");
        assert_eq!(*first, r#"{"n":1}"#);
        // New events with no snapshot keep the value.
        event(&conn, "r1", 2, OTHER);
        assert!(Arc::ptr_eq(&first, &kept("")), "the reads share one value");
        assert_eq!(decodes.get(), 1);
        // A new snapshot decodes again, also when its text is the same.
        event(&conn, "r1", 3, &snapshot(2));
        assert_eq!(*kept(""), r#"{"n":2}"#);
        event(&conn, "r1", 4, &snapshot(2));
        assert_eq!(*kept(""), r#"{"n":2}"#);
        assert_eq!(decodes.get(), 3);
        // The next run never answers with the state of the last one.
        conn.execute(
            "UPDATE harvest_executions SET state = 'CONTINUED_AS_NEW' WHERE exec_id = 'r1'",
            [],
        )
        .unwrap();
        assert_eq!(read_of(""), EntityState::NoRun);
        run(&conn, "r2", "RUNNING", 2, None);
        assert_eq!(read_of(""), EntityState::Unknown);
        event(&conn, "r2", 1, &snapshot(3));
        assert_eq!(*kept(""), r#"{"n":3}"#);
        // Another entity never answers with this state, nor this with it.
        assert_eq!(read_of("other"), EntityState::NoRun);
        assert_eq!(*kept(""), r#"{"n":3}"#);
        // A closed reader starts over.
        reader.close();
        assert_eq!(*kept(""), r#"{"n":3}"#);
    }

    /// The projection gives a new text without a walk. The value of the
    /// old text must not stay then: the daemon would miss each answer.
    #[test]
    fn a_kept_read_decodes_each_projected_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let (db, conn) = database(dir.path());
        let reader = StateReader::<String>::default();
        let read = || {
            reader
                .read_kept(&db, "agent", "", "harvest.entity.state", |text| {
                    Ok::<_, AgentError>(Some(text.to_owned()))
                })
                .unwrap()
        };
        run(&conn, "r1", "RUNNING", 1, None);
        event(&conn, "r1", 1, &projected(1));
        let first = read();
        assert_eq!(read(), first, "no new snapshot");
        event(&conn, "r1", 2, &projected(2));
        let EntityState::Snapshot(second) = read() else {
            panic!("the run has a snapshot");
        };
        assert!(second.contains('2'), "{second}");
    }

    #[test]
    fn a_kept_read_keeps_no_failed_decode() {
        let dir = tempfile::tempdir().unwrap();
        let (db, conn) = database(dir.path());
        let reader = StateReader::<u32>::default();
        run(&conn, "r1", "RUNNING", 1, None);
        event(&conn, "r1", 1, &snapshot(1));
        let read = |decoded: Result<Option<u32>, AgentError>| {
            reader.read_kept(&db, "agent", "", "harvest.entity.state", |_| decoded)
        };
        let failed = read(Err(AgentError::new(ErrorKind::Tool, "no")));
        assert!(failed.unwrap_err().to_string().contains("no"));
        // The decode finds no state in the text.
        assert_eq!(read(Ok(None)).unwrap(), EntityState::Unknown);
        assert_eq!(
            read(Ok(Some(7))).unwrap(),
            EntityState::Snapshot(Arc::new(7))
        );
        assert_eq!(
            read(Ok(Some(8))).unwrap(),
            EntityState::Snapshot(Arc::new(7)),
            "no new snapshot, so the kept value answers"
        );
    }
}
