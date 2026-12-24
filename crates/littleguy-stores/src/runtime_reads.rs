//! The reads of the runtime database `lg.db` that an owner starts: the
//! past conversations and the run log.
//!
//! A new connection parses the whole schema of the engine at its first
//! statement. That parse was half or more of the work of a history, a
//! rhythm, a diary or a spend read. So the daemon keeps one connection for
//! these reads (ADR `the-owner-reads-keep-a-connection`).

use std::panic::Location;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use autumn_harvest_agent::AgentError;
use rusqlite::Connection;

use crate::runtime_state::open;
use crate::sql_profile::{self, DbName};

/// A runtime database that a read can reach: a path, or the
/// [`RuntimeReads`] of the daemon.
///
/// A path opens a new connection for each read. [`RuntimeReads`] keeps one.
pub trait RuntimeFile {
    /// The path of the file.
    fn path(&self) -> &Path;

    /// Runs `read` on a connection that cannot write. The SQL profile
    /// records it under the caller (ADR sql-profiling). `fail` names a
    /// file that does not open.
    ///
    /// # Errors
    ///
    /// Returns `fail` of the error when the file does not open, and the
    /// error of `read`.
    #[track_caller]
    fn read<T>(
        &self,
        fail: impl FnOnce(&rusqlite::Error) -> AgentError,
        read: impl FnOnce(&Connection) -> Result<T, AgentError>,
    ) -> Result<T, AgentError>;
}

impl RuntimeFile for Path {
    fn path(&self) -> &Path {
        self
    }

    #[track_caller]
    fn read<T>(
        &self,
        fail: impl FnOnce(&rusqlite::Error) -> AgentError,
        read: impl FnOnce(&Connection) -> Result<T, AgentError>,
    ) -> Result<T, AgentError> {
        RuntimeReads::once(self).read(fail, read)
    }
}

impl RuntimeFile for PathBuf {
    fn path(&self) -> &Path {
        self
    }

    #[track_caller]
    fn read<T>(
        &self,
        fail: impl FnOnce(&rusqlite::Error) -> AgentError,
        read: impl FnOnce(&Connection) -> Result<T, AgentError>,
    ) -> Result<T, AgentError> {
        self.as_path().read(fail, read)
    }
}

/// The connection that the daemon keeps for the reads of the owner.
///
/// A read takes the kept connection and gives it back at its end. No lock
/// is held during a read, so a slow one makes no other read wait: a read
/// that finds the connection taken opens its own. One connection stays at
/// most. A read that fails closes its connection.
///
/// The connection cannot write and holds no transaction between reads, so
/// it never blocks the writer or a checkpoint.
#[derive(Debug)]
pub struct RuntimeReads {
    db: PathBuf,
    kept: Mutex<Kept>,
}

/// The connection between two reads.
#[derive(Debug, Default)]
struct Kept {
    conn: Option<Connection>,
    /// Whether no connection may stay after its read.
    closed: bool,
}

impl RuntimeReads {
    /// The reads of the runtime database `db`. It opens nothing yet.
    #[must_use]
    pub fn new(db: impl Into<PathBuf>) -> Self {
        Self {
            db: db.into(),
            kept: Mutex::default(),
        }
    }

    /// The reads of `db` for a caller that nothing closes: each one opens
    /// its own connection, and none stays.
    #[must_use]
    pub fn once(db: impl Into<PathBuf>) -> Self {
        let reads = Self::new(db);
        reads.close();
        reads
    }

    /// Closes the kept connection, for good. A connection that cannot
    /// write cannot checkpoint the WAL, so the runtime must close last. A
    /// later read opens its own connection and closes it.
    pub fn close(&self) {
        let conn = {
            let mut kept = self.kept();
            kept.closed = true;
            kept.conn.take()
        };
        drop(conn);
    }

    fn kept(&self) -> std::sync::MutexGuard<'_, Kept> {
        self.kept.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Keeps `conn` for the next read, unless one is kept already or the
    /// reads are closed. Then it closes, after the lock.
    fn give_back(&self, conn: Connection) {
        let spare = {
            let mut kept = self.kept();
            if kept.closed || kept.conn.is_some() {
                Some(conn)
            } else {
                kept.conn = Some(conn);
                None
            }
        };
        drop(spare);
    }
}

impl RuntimeFile for RuntimeReads {
    fn path(&self) -> &Path {
        &self.db
    }

    #[track_caller]
    fn read<T>(
        &self,
        fail: impl FnOnce(&rusqlite::Error) -> AgentError,
        read: impl FnOnce(&Connection) -> Result<T, AgentError>,
    ) -> Result<T, AgentError> {
        let site = Location::caller();
        let kept = self.kept().conn.take();
        let mut conn = match kept {
            Some(conn) => conn,
            None => open(&self.db).map_err(|error| fail(&error))?,
        };
        let answer =
            sql_profile::global().run(DbName::Runtime, site, Duration::ZERO, &mut conn, |conn| {
                read(conn)
            });
        if answer.is_ok() {
            self.give_back(conn);
        }
        answer
    }
}

#[cfg(test)]
mod tests {
    use autumn_harvest_agent::ErrorKind;

    use super::*;

    fn fail(error: &rusqlite::Error) -> AgentError {
        AgentError::new(ErrorKind::Tool, error.to_string())
    }

    /// A file of the runtime, and a connection that writes to it.
    fn database(dir: &Path) -> (PathBuf, Connection) {
        let db = dir.join("lg.db");
        drop(autumn_harvest_sqlite::SqliteRuntime::open(&db).unwrap());
        let conn = Connection::open(&db).unwrap();
        (db, conn)
    }

    /// Marks the connection of a read, and says whether an earlier read
    /// marked it. The cache size is a setting of one connection, and no
    /// other code sets it.
    fn marked(conn: &Connection) -> Result<bool, AgentError> {
        const MARK: i64 = 1_234;
        let size: i64 = conn
            .pragma_query_value(None, "cache_size", |row| row.get(0))
            .map_err(|error| fail(&error))?;
        conn.pragma_update(None, "cache_size", MARK)
            .map_err(|error| fail(&error))?;
        Ok(size == MARK)
    }

    #[test]
    fn a_read_reuses_the_connection_of_the_last_read() {
        let dir = tempfile::tempdir().unwrap();
        let (db, _writer) = database(dir.path());
        let reads = RuntimeReads::new(&db);
        assert!(!reads.read(fail, marked).unwrap(), "the first read opens");
        assert!(reads.read(fail, marked).unwrap());
        assert!(reads.read(fail, marked).unwrap());
        assert!(!db.read(fail, marked).unwrap(), "a path keeps none");
        assert!(!db.read(fail, marked).unwrap());
    }

    #[test]
    fn a_read_inside_a_read_opens_its_own_and_one_stays() {
        let dir = tempfile::tempdir().unwrap();
        let (db, _writer) = database(dir.path());
        let reads = RuntimeReads::new(&db);
        reads.read(fail, marked).unwrap();
        // The outer read has the kept connection, so the inner one does
        // not wait for it.
        let inner = reads
            .read(fail, |outer| {
                assert!(marked(outer)?);
                reads.read(fail, marked)
            })
            .unwrap();
        assert!(!inner);
        assert!(reads.kept().conn.is_some());
        assert!(reads.read(fail, marked).unwrap());
    }

    #[test]
    fn a_failed_read_closes_its_connection() {
        let dir = tempfile::tempdir().unwrap();
        let (db, _writer) = database(dir.path());
        let reads = RuntimeReads::new(&db);
        reads.read(fail, marked).unwrap();
        reads
            .read(fail, |conn| {
                conn.prepare("SELECT x FROM no_such_table")
                    .map(|_| ())
                    .map_err(|error| fail(&error))
            })
            .unwrap_err();
        assert!(!reads.read(fail, marked).unwrap(), "a new connection");
    }

    #[test]
    fn a_kept_connection_cannot_write() {
        let dir = tempfile::tempdir().unwrap();
        let (db, _writer) = database(dir.path());
        let reads = RuntimeReads::new(&db);
        for _ in 0..2 {
            reads.read(fail, marked).unwrap();
            let conn = reads.kept().conn.take().unwrap();
            conn.execute("DELETE FROM harvest_signals", []).unwrap_err();
            reads.give_back(conn);
        }
    }

    /// A kept connection cannot remove the WAL. So it closes before the
    /// runtime, and a read after that keeps none.
    #[test]
    fn closed_reads_leave_the_wal_to_the_last_writer() {
        let dir = tempfile::tempdir().unwrap();
        let (db, writer) = database(dir.path());
        writer
            .execute("DELETE FROM harvest_signals WHERE signal_seq = 0", [])
            .unwrap();
        let reads = RuntimeReads::new(&db);
        reads.read(fail, marked).unwrap();
        reads.close();
        assert!(
            !reads.read(fail, marked).unwrap(),
            "a late read still answers"
        );
        assert!(reads.kept().conn.is_none());
        writer
            .execute(
                "INSERT INTO harvest_executions (exec_id, workflow_name, input_json, state) \
                 VALUES ('r1', 'agent', '{}', 'RUNNING')",
                [],
            )
            .unwrap();
        let wal = dir.path().join("lg.db-wal");
        assert!(wal.exists());
        drop(writer);
        assert!(!wal.exists(), "the writer closed last");
    }

    #[test]
    fn a_missing_file_gives_the_error_of_the_caller() {
        let dir = tempfile::tempdir().unwrap();
        let reads = RuntimeReads::new(dir.path().join("none.db"));
        let error = reads
            .read(|_| AgentError::new(ErrorKind::Tool, "no file"), |_| Ok(()))
            .unwrap_err();
        assert!(error.to_string().contains("no file"), "{error}");
    }
}
