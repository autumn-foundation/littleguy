//! The running jobs on project Sprites (ADR `background-jobs`, amendment
//! "cargo runs in the background").
//!
//! Such a job runs on another Sprite, so it outlives a restart of `lg`. A
//! row here lets the next daemon find it again and tell the assistant when
//! it ends. The row goes with the end of the job.

use autumn_harvest_agent::AgentError;
use rusqlite::params;

use super::SqliteStores;

/// The start of the key of the wake at the end of a job.
pub const END_KEY: &str = "job-end:";

/// One running job on a project Sprite.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeptJob {
    /// The id that the assistant knows.
    pub id: String,
    /// The key of the call that started it.
    pub call: String,
    /// The key of the run at zerg.
    pub run: String,
    /// Its project.
    pub project: String,
    /// Its runtime.
    pub runtime: String,
    /// The seat of the conversation that started it.
    pub seat: u64,
    /// When it started, in epoch milliseconds.
    pub started_ms: i64,
}

impl SqliteStores {
    /// Keeps `job` until [`Self::forget_job`]. A second call changes nothing.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn keep_job(&self, job: &KeptJob) -> Result<(), AgentError> {
        self.write(|tx| {
            tx.execute(
                "INSERT OR IGNORE INTO kept_jobs \
                 (id, call, run, project, runtime, seat, started_ms) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    job.id,
                    job.call,
                    job.run,
                    job.project,
                    job.runtime,
                    i64::try_from(job.seat).unwrap_or(i64::MAX),
                    job.started_ms
                ],
            )?;
            Ok(())
        })
    }

    /// Forgets the job `id`, which ended.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn forget_job(&self, id: &str) -> Result<(), AgentError> {
        self.write(|tx| {
            tx.execute("DELETE FROM kept_jobs WHERE id = ?1", params![id])?;
            Ok(())
        })
    }

    /// The jobs that did not end, oldest first.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn kept_jobs(&self) -> Result<Vec<KeptJob>, AgentError> {
        self.read(|conn| {
            let mut statement = conn.prepare_cached(
                "SELECT id, call, run, project, runtime, seat, started_ms FROM kept_jobs \
                 ORDER BY started_ms, id /* scan: only the running jobs have a row */",
            )?;
            let rows = statement.query_map([], |row| {
                Ok(KeptJob {
                    id: row.get(0)?,
                    call: row.get(1)?,
                    run: row.get(2)?,
                    project: row.get(3)?,
                    runtime: row.get(4)?,
                    seat: u64::try_from(row.get::<_, i64>(5)?).unwrap_or_default(),
                    started_ms: row.get(6)?,
                })
            })?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_running_job_stays_until_its_end() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lg.db");
        let job = KeptJob {
            id: String::from("a-1"),
            call: String::from("c1"),
            run: String::from("r1"),
            project: String::from("app"),
            runtime: String::from("bash"),
            seat: 3,
            started_ms: 5,
        };
        let stores = SqliteStores::open(&path).unwrap();
        stores.keep_job(&job).unwrap();
        stores.keep_job(&job).unwrap();
        drop(stores);
        let stores = SqliteStores::open(&path).unwrap();
        assert_eq!(stores.kept_jobs().unwrap(), vec![job]);
        stores.forget_job("a-1").unwrap();
        assert_eq!(stores.kept_jobs().unwrap(), Vec::new());
    }
}
