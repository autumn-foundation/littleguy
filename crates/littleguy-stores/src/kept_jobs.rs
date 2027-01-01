//! The running jobs on project Sprites (ADR `background-jobs`, amendment
//! "cargo runs in the background").
//!
//! Such a job runs on another Sprite, so it outlives a restart of `lg`. A
//! row here lets the next daemon find it again and tell the assistant when
//! it ends. The running row goes then. A separate table keeps the latest
//! results so a wake can read them without starting another poll.

use std::fmt;

use autumn_harvest_agent::AgentError;
use rusqlite::{OptionalExtension, params};
use serde_json::Value;

use super::SqliteStores;

/// The start of the key of the wake at the end of a job.
pub const END_KEY: &str = "job-end:";

/// An id of a job. Each kind has its own type, so no caller can swap two.
macro_rules! job_text {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(String);

        impl $name {
            /// Wraps `text`.
            #[must_use]
            pub fn new(text: impl Into<String>) -> Self {
                Self(text.into())
            }

            /// The id as text.
            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

job_text!(
    /// The id that the assistant knows a job by: a per-daemon prefix in
    /// base 36, and a count.
    JobId
);
job_text!(
    /// The key of the tool call that started a job.
    CallKey
);
job_text!(
    /// The key of the run of a job at zerg.
    RunKey
);

/// One running job on a project Sprite.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeptJob {
    /// The id that the assistant knows.
    pub id: JobId,
    /// The key of the call that started it.
    pub call: CallKey,
    /// The key of the run at zerg.
    pub run: RunKey,
    /// Its project.
    pub project: String,
    /// Its runtime.
    pub runtime: String,
    /// The seat of the conversation that started it.
    pub seat: u64,
    /// When it started, in epoch milliseconds.
    pub started_ms: i64,
}

/// How many ended jobs the registry and the result cache each keep.
pub const KEPT_ENDED: usize = 32;

impl SqliteStores {
    /// Saves the bounded status `view` before booking the wake for `id`.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn save_job_result(&self, id: &JobId, call: &str, view: &Value) -> Result<(), AgentError> {
        self.write(|tx| {
            tx.execute(
                "INSERT OR REPLACE INTO job_results (job, wake_key, result) VALUES (?1, ?2, ?3)",
                params![
                    id.as_str(),
                    format!("{END_KEY}{call}"),
                    super::encode(view)?
                ],
            )?;
            // Never leave an evicted result looking like a running job.
            tx.execute(
                "DELETE FROM kept_jobs WHERE id IN (SELECT job FROM job_results ORDER BY id DESC LIMIT -1 OFFSET ?1) /* scan: bounded result cache */",
                params![i64::try_from(KEPT_ENDED).unwrap_or(i64::MAX)],
            )?;
            tx.execute(
                "DELETE FROM job_results WHERE id <= \
                 (SELECT id FROM job_results ORDER BY id DESC LIMIT 1 OFFSET ?1) \
                 /* scan: the newest KEPT_ENDED + 1 rows, in id order */",
                params![i64::try_from(KEPT_ENDED).unwrap_or(i64::MAX)],
            )?;
            Ok(())
        })
    }

    /// Whether job lookups still need the cache without a configured Sprite.
    ///
    /// # Errors
    ///
    /// Returns an error if the store cannot be read.
    pub fn has_job_results(&self) -> Result<bool, AgentError> {
        self.read(|conn| {
            Ok(conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM job_results LIMIT 1)",
                [],
                |row| row.get(0),
            )?)
        })
    }

    /// The saved status of `id`, if it still fits in the cache.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails or the result is unreadable.
    pub fn job_result(&self, id: &JobId) -> Result<Option<Value>, AgentError> {
        self.read(|conn| {
            let result: Option<String> = conn
                .query_row(
                    "SELECT result FROM job_results WHERE job = ?1",
                    params![id.as_str()],
                    |row| row.get(0),
                )
                .optional()?;
            result.as_deref().map(super::decode).transpose()
        })
    }

    /// Take back a pending wake when a saved result is read.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn acknowledge_job(&self, id: &JobId, now_ms: i64) -> Result<(), AgentError> {
        self.write(|tx| {
            tx.execute("DELETE FROM kept_jobs WHERE id = ?1 AND EXISTS (SELECT 1 FROM job_results WHERE job = ?1)", params![id.as_str()])?;
            tx.execute(
                "UPDATE wakes SET status = 'cancelled' \
                 WHERE key = (SELECT wake_key FROM job_results WHERE job = ?1) \
                 AND status = 'pending' AND at_ms > ?2",
                params![id.as_str(), now_ms],
            )?;
            tx.execute(
                "UPDATE subthread_asks SET state = 'stopped' \
                 WHERE key = (SELECT wake_key FROM job_results WHERE job = ?1) AND state = 'waits'",
                params![id.as_str()],
            )?;
            Ok(())
        })
    }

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
                    job.id.as_str(),
                    job.call.as_str(),
                    job.run.as_str(),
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
    pub fn forget_job(&self, id: &JobId) -> Result<(), AgentError> {
        self.write(|tx| {
            tx.execute("DELETE FROM kept_jobs WHERE id = ?1", params![id.as_str()])?;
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
                    id: JobId(row.get(0)?),
                    call: CallKey(row.get(1)?),
                    run: RunKey(row.get(2)?),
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
    #[cfg(feature = "subthreads")]
    fn a_read_retires_only_the_matching_thread_wake() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let thread = stores
            .open_subthread("k", None, crate::subthreads::Opener::Owner, (None, None), 1)
            .unwrap()
            .id;
        let id = JobId::new("job-1");
        stores.save_job_result(&id, "call", &Value::Null).unwrap();
        let first = stores
            .wake_subthread(thread, &format!("{END_KEY}call"), "done", 2)
            .unwrap()
            .unwrap();
        let other = stores
            .wake_subthread(thread, "other", "unrelated", 3)
            .unwrap()
            .unwrap();
        assert_eq!(stores.next_ask(thread).unwrap().unwrap().id, first);
        stores.acknowledge_job(&id, 4).unwrap();
        assert_eq!(stores.next_ask(thread).unwrap().unwrap().id, other);
    }

    #[test]
    fn a_restart_keeps_only_the_latest_results() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lg.db");
        let stores = SqliteStores::open(&path).unwrap();
        let id = |n: usize| JobId::new(format!("job-{n}"));
        let view = serde_json::json!({"exit_code": 101, "stdout": "test failed"});
        stores
            .keep_job(&KeptJob {
                id: id(0),
                call: CallKey::new("call"),
                run: RunKey::new("run"),
                project: "app".to_owned(),
                runtime: "bash".to_owned(),
                seat: 0,
                started_ms: 1,
            })
            .unwrap();
        for n in 0..=KEPT_ENDED {
            stores.save_job_result(&id(n), "call", &view).unwrap();
        }
        drop(stores);
        let stores = SqliteStores::open(&path).unwrap();
        assert_eq!(stores.job_result(&id(0)).unwrap(), None);
        assert_eq!(stores.job_result(&id(1)).unwrap(), Some(view));
        assert_eq!(stores.kept_jobs().unwrap(), Vec::<KeptJob>::new());
    }

    #[test]
    fn a_running_job_stays_until_its_end() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lg.db");
        let job = KeptJob {
            id: JobId::new("a-1"),
            call: CallKey::new("c1"),
            run: RunKey::new("r1"),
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
        assert_eq!(stores.kept_jobs().unwrap(), vec![job.clone()]);
        stores.forget_job(&job.id).unwrap();
        assert_eq!(stores.kept_jobs().unwrap(), Vec::new());
    }
}
