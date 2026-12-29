//! Prepares the runtime file for the open of the engine (ADR
//! `a-start-reads-no-finished-task`).
//!
//! The engine puts each task that a stopped process left `RUNNING` back in
//! its queue at each open. No index of autumn-harvest 0.12 serves that
//! statement, so `SQLite` reads the whole task table. The table keeps each
//! finished task with its input until retention removes it, which is
//! gigabytes on a busy agent. On a slow disk the read holds the start of `lg`
//! for minutes.
//!
//! A partial index of the running tasks serves the statement. It holds a
//! handful of rows. The first start with it still reads the table once.

use std::path::Path;

/// The index of the running tasks. `SQLite` uses a partial index only when
/// the statement repeats its condition, so the condition is the one of the
/// engine, word for word.
const RUNNING_TASKS: &str = "CREATE INDEX IF NOT EXISTS lg_harvest_tasks_running \
     ON harvest_tasks (seq) WHERE state = 'RUNNING'";

/// Adds the index of the running tasks to the runtime file at `path`.
///
/// Returns whether it built one. A missing file and a file with no task
/// table stay as they are: the engine creates them, and the next start adds
/// the index.
///
/// Call it before the engine opens the file. The connection does not
/// checkpoint, because the replicator is the one checkpointer.
///
/// # Errors
///
/// Returns an error when the file does not open, or the index does not
/// build. The engine then opens the file as before, only slower.
pub fn index_running_tasks(path: &Path) -> rusqlite::Result<bool> {
    if !path.exists() {
        return Ok(false);
    }
    let conn = crate::connect_shared(path)?;
    let named = |kind: &str, name: &str| -> rusqlite::Result<bool> {
        conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = ?1 AND name = ?2)",
            [kind, name],
            |row| row.get(0),
        )
    };
    if !named("table", "harvest_tasks")? || named("index", "lg_harvest_tasks_running")? {
        return Ok(false);
    }
    conn.execute_batch(RUNNING_TASKS)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use autumn_harvest_sqlite::SqliteRuntime;

    use super::*;

    /// The tasks of the file, and the bytes of the input of each.
    const TASKS: usize = 48;
    const INPUT: usize = 256 << 10;

    /// A runtime file with many finished tasks and one that a crash left
    /// running.
    fn busy_file(path: &Path) {
        drop(SqliteRuntime::open_replicated(path).unwrap());
        let conn = crate::connect_shared(path).unwrap();
        for n in 0..=TASKS {
            let state = if n == TASKS { "RUNNING" } else { "DONE" };
            conn.execute(
                "INSERT INTO harvest_tasks (task_id, exec_id, activity_id, name, input_json, \
                 queue, state, attempt, run_at, seq, scheduled_at) \
                 VALUES (?1, 'e', ?1, 'model', ?2, 'q', ?3, 1, 0, ?4, 0)",
                rusqlite::params![format!("t{n}"), "x".repeat(INPUT), state, n.to_string()],
            )
            .unwrap();
        }
        // An open reads the whole WAL, so the tasks go into the file first.
        conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
            .unwrap();
    }

    fn running(path: &Path) -> i64 {
        crate::connect_shared(path)
            .unwrap()
            .query_row(
                "SELECT count(*) FROM harvest_tasks WHERE state = 'RUNNING'",
                [],
                |row| row.get(0),
            )
            .unwrap()
    }

    /// The bytes that this thread read so far. Other tests run on other
    /// threads, so they do not count.
    #[cfg(target_os = "linux")]
    fn bytes_read() -> usize {
        std::fs::read_to_string("/proc/thread-self/io")
            .unwrap()
            .lines()
            .find_map(|line| line.strip_prefix("rchar: "))
            .unwrap()
            .parse()
            .unwrap()
    }

    /// The fault: each open of the engine read each finished task.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_start_reads_no_finished_task() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("runtime.db");
        busy_file(&path);
        assert!(index_running_tasks(&path).unwrap());

        let before = bytes_read();
        drop(SqliteRuntime::open_replicated(&path).unwrap());
        let read = bytes_read() - before;

        assert!(
            read < TASKS * INPUT / 4,
            "the open read {read} bytes of {}",
            TASKS * INPUT
        );
        assert_eq!(running(&path), 0, "the engine still takes the task back");
    }

    #[test]
    fn the_index_is_built_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("runtime.db");
        busy_file(&path);
        assert!(index_running_tasks(&path).unwrap());
        assert!(!index_running_tasks(&path).unwrap());
        assert_eq!(running(&path), 1, "the index changes no task");
    }

    /// The engine creates the file, so nothing else may.
    #[test]
    fn a_new_file_waits_for_the_engine() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("runtime.db");
        assert!(!index_running_tasks(&path).unwrap());
        assert!(!path.exists());

        std::fs::write(&path, "").unwrap();
        assert!(!index_running_tasks(&path).unwrap());
    }

    /// The replicator loses its place when another connection folds the WAL.
    #[test]
    fn the_index_folds_no_wal() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("runtime.db");
        let keeper = SqliteRuntime::open_replicated(&path).unwrap();
        let file = std::fs::read(&path).unwrap();
        assert!(index_running_tasks(&path).unwrap());
        assert_eq!(std::fs::read(&path).unwrap(), file);
        drop(keeper);
    }
}
