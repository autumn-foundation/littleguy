//! A drive of the engine that meets a busy runtime file runs again (ADR
//! `a-busy-runtime-drives-again`).
//!
//! The engine waits 5 s for the write lock of its file, then fails with
//! `SQLITE_BUSY`. On a Sprite the replicator can hold that lock longer
//! while its checkpoint copies the WAL and syncs. The failed write rolls
//! back, and a new drive replays the run from its last commit. So a drive
//! that met a busy file runs again, as `littleguy_core::busy_drive` decides,
//! and the op keeps its answer.
//!
//! Each busy drive goes on the slow page with its wait and the size of the
//! WAL then. A large WAL points at a checkpoint of the replicator.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use autumn_harvest_agent::{AgentId, sqlite};
use autumn_harvest_sqlite::{ExecutionId, RunState, SqliteError, SqliteResult, SqliteRuntime};
use littleguy_core::busy_drive::{busy_pause_ms, drive_again};
use littleguy_stores::sql_profile::{self, DbName, SlowKind};

/// Whether `error` is a busy file: the engine waited out its busy timeout
/// for a lock of the file.
fn is_busy(error: &SqliteError) -> bool {
    matches!(error, SqliteError::Sqlite(inner) if littleguy_stores::is_busy(inner))
}

/// The WAL of the runtime file at `runtime`.
fn wal_of(runtime: &Path) -> PathBuf {
    let mut name = runtime.as_os_str().to_os_string();
    name.push("-wal");
    PathBuf::from(name)
}

/// Records one busy drive, which ran `took`, on the slow page and in the
/// log.
fn note_busy(runtime: &Path, error: &SqliteError, took: Duration, drives: u32, again: bool) {
    let wal_bytes = std::fs::metadata(wal_of(runtime)).map_or(0, |meta| meta.len());
    let pause_ms = if again { busy_pause_ms(drives) } else { 0 };
    tracing::warn!(
        %error,
        drives,
        again,
        pause_ms,
        wal_bytes,
        took_ms = took.as_millis(),
        "the runtime file was busy"
    );
    sql_profile::global().note(
        DbName::Runtime,
        SlowKind::Busy,
        took,
        Some(format!("drive {drives}, WAL {wal_bytes} bytes")),
    );
}

/// What a drive drives.
#[derive(Debug, Clone, Copy)]
enum Target<'a> {
    /// The running run of an agent, as [`sqlite::drive`] finds it.
    Agent(&'a AgentId),
    /// One run, and each run that it continues as.
    Run(ExecutionId),
}

/// One drive of `target` until it blocks.
async fn drive_once(rt: &mut SqliteRuntime, target: Target<'_>) -> SqliteResult<Option<RunState>> {
    match target {
        Target::Agent(id) => sqlite::drive(rt, id).await,
        Target::Run(first) => {
            let mut exec = first;
            loop {
                match rt.run_until_blocked(exec).await? {
                    RunState::ContinuedAsNew(next) => exec = next,
                    other => return Ok(Some(other)),
                }
            }
        }
    }
}

/// Drives `target` until it blocks. A drive that meets a busy file at
/// `runtime` runs again after a pause, as [`drive_again`] decides.
///
/// # Errors
///
/// Returns the error of the last drive: one that is not busy, or the busy
/// error of the last drive that [`drive_again`] allows.
async fn retried(
    rt: &mut SqliteRuntime,
    runtime: &Path,
    target: Target<'_>,
) -> SqliteResult<Option<RunState>> {
    let mut drives = 0_u32;
    loop {
        drives = drives.saturating_add(1);
        let started = Instant::now();
        let error = match drive_once(rt, target).await {
            Ok(state) => return Ok(state),
            Err(error) => error,
        };
        let busy = is_busy(&error);
        let again = drive_again(busy, drives);
        if busy {
            note_busy(runtime, &error, started.elapsed(), drives, again);
        }
        if !again {
            return Err(error);
        }
        tokio::time::sleep(Duration::from_millis(busy_pause_ms(drives))).await;
    }
}

/// Drives the agent `id` until it blocks, as [`sqlite::drive`] does. A
/// drive that meets a busy file at `runtime` runs again.
///
/// # Errors
///
/// As [`retried`].
pub async fn drive(
    rt: &mut SqliteRuntime,
    runtime: &Path,
    id: &AgentId,
) -> SqliteResult<Option<RunState>> {
    retried(rt, runtime, Target::Agent(id)).await
}

/// Drives the run `exec` until it blocks. Each checkpoint leads to the next
/// run. Returns `None` with no run. A drive that meets a busy file at
/// `runtime` runs again from `exec`.
///
/// # Errors
///
/// As [`retried`].
pub async fn drive_run(
    rt: &mut SqliteRuntime,
    runtime: &Path,
    exec: Option<ExecutionId>,
) -> SqliteResult<Option<RunState>> {
    let Some(exec) = exec else {
        return Ok(None);
    };
    retried(rt, runtime, Target::Run(exec)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A real busy error: a second connection asks for the write lock that
    /// the first one holds, with no wait.
    fn busy_error() -> SqliteError {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("busy.db");
        let first = rusqlite::Connection::open(&db).unwrap();
        first
            .execute_batch("PRAGMA journal_mode = wal; BEGIN IMMEDIATE")
            .unwrap();
        let second = rusqlite::Connection::open(&db).unwrap();
        second.busy_timeout(Duration::ZERO).unwrap();
        SqliteError::Sqlite(second.execute_batch("BEGIN IMMEDIATE").unwrap_err())
    }

    #[test]
    fn a_lock_that_does_not_come_is_busy() {
        assert!(is_busy(&busy_error()));
    }

    #[test]
    fn another_failure_is_not_busy() {
        let constraint = rusqlite::Connection::open_in_memory()
            .unwrap()
            .execute_batch("CREATE TABLE t (x NOT NULL); INSERT INTO t VALUES (NULL)")
            .unwrap_err();
        assert!(!is_busy(&SqliteError::Sqlite(constraint)));
        assert!(!is_busy(&SqliteError::Sqlite(
            rusqlite::Error::QueryReturnedNoRows
        )));
    }

    #[test]
    fn the_wal_sits_beside_the_runtime() {
        assert_eq!(
            wal_of(Path::new("/data/fleet/harvest/lg.db")),
            PathBuf::from("/data/fleet/harvest/lg.db-wal")
        );
    }
}
