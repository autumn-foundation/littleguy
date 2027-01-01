//! The runs of the mutant gate (ADR `a-test-proves-its-kills`).
//!
//! A push of a branch that changes a test path queues a run. The runner
//! takes the oldest run that waits, under a cap of runs a day, and records
//! its verdict. A new head of a branch supersedes the run of the old head.
//! A run saves its progress after each shard, so a restart goes on from
//! there (ADR `mutants-run-in-shards`).
//! The finished runs are the no-gain log of the owner. The store keeps the
//! newest of them, and always keeps the newest run of each branch.

use autumn_harvest_agent::AgentError;
use rusqlite::{OptionalExtension, Row, params};

use super::{Failure, SqliteStores, decode, encode};

/// The note of a run that waits for the daily cap.
pub const AT_THE_CAP: &str = "waits for the daily cap of mutant runs";

/// The finished runs that the store keeps, besides the newest run of each
/// branch with no PR.
pub const KEEP_FINISHED: usize = 500;

/// The starts of one run with no new progress. A run that stopped this
/// often ends `unmeasured`, so a crash at each start does not loop.
pub const MAX_TRIES: u32 = 3;

/// How the mutant runs of a project build, so that the build fits in the
/// memory of its machine. The default is the whole build.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MutantBuild {
    /// One compiler and one test at a time.
    pub frugal: bool,
    /// No default features.
    pub small: bool,
}

/// Why a run ended after [`MAX_TRIES`] starts.
pub const TOO_MANY_TRIES: &str = "the run stopped before its end three times";

/// One day in milliseconds.
const DAY_MS: i64 = 86_400_000;

/// Where a run is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunState {
    /// It waits for the runner.
    Queued,
    /// The runner runs it.
    Running,
    /// It ended with a verdict.
    Done,
    /// A newer head of its branch replaced it.
    Superseded,
}

impl RunState {
    /// The name in the store.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Done => "done",
            Self::Superseded => "superseded",
        }
    }

    fn of(label: &str) -> Self {
        match label {
            "running" => Self::Running,
            "done" => Self::Done,
            "superseded" => Self::Superseded,
            _ => Self::Queued,
        }
    }
}

/// Who opened the draft PR of a branch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Opener {
    /// The agent, with `open_pr`.
    Agent,
    /// The owner, with "Open anyway".
    Owner,
}

impl Opener {
    /// The name in the store.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Agent => "agent",
            Self::Owner => "owner",
        }
    }

    fn of(label: &str) -> Option<Self> {
        match label {
            "agent" => Some(Self::Agent),
            "owner" => Some(Self::Owner),
            _ => None,
        }
    }
}

/// A run to queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewMutantRun {
    /// The project.
    pub project: String,
    /// The pushed branch, `lg/<agent>/<topic>`.
    pub branch: String,
    /// The pushed commit.
    pub head: String,
    /// The fork point of the branch from its base.
    pub fork: String,
    /// The source files to mutate.
    pub files: Vec<String>,
    /// The test paths that the branch changes.
    pub tests: Vec<String>,
}

/// The end of a run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MutantEnding {
    /// `gain`, `no_gain` or `unmeasured`.
    pub verdict: String,
    /// Why the run measured nothing, or empty.
    pub reason: String,
    /// The mutants that counted.
    pub counted: u32,
    /// The kills that the new suite lost.
    pub lost: u32,
    /// The kills that the new suite gained.
    pub gained: u32,
    /// The counted mutants that the new suite missed.
    pub missed: u32,
    /// The names of some of the missed mutants.
    pub survivors: Vec<String>,
}

/// One run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MutantRun {
    /// The id.
    pub id: i64,
    /// The project.
    pub project: String,
    /// The branch.
    pub branch: String,
    /// The commit that the run measures.
    pub head: String,
    /// The fork point of the branch.
    pub fork: String,
    /// Where the run is.
    pub state: RunState,
    /// The verdict, once done.
    pub verdict: Option<String>,
    /// Why the run measured nothing, or empty.
    pub reason: String,
    /// The mutants that counted.
    pub counted: u32,
    /// The kills that the new suite lost.
    pub lost: u32,
    /// The kills that the new suite gained.
    pub gained: u32,
    /// The counted mutants that the new suite missed.
    pub missed: u32,
    /// The names of some of the missed mutants.
    pub survivors: Vec<String>,
    /// The source files that the run mutates.
    pub files: Vec<String>,
    /// The test paths that the branch changes.
    pub tests: Vec<String>,
    /// Why the run waits, or empty.
    pub note: String,
    /// When the push queued it.
    pub queued_ms: i64,
    /// When the runner started it.
    pub started_ms: Option<i64>,
    /// When it ended.
    pub ended_ms: Option<i64>,
    /// The draft PR of the branch, once opened.
    pub pr_url: Option<String>,
    /// Who opened the draft PR.
    pub opened_by: Option<Opener>,
}

/// What a start did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Start {
    /// The run runs now.
    Started,
    /// The day holds its cap of runs. The run waits.
    AtCap,
    /// The run does not wait any more.
    Gone,
}

const COLUMNS: &str = "id, project, branch, head, fork, state, verdict, reason, counted, \
                       lost, gained, missed, survivors, files, tests, note, queued_ms, \
                       started_ms, ended_ms, pr_url, opened_by";

/// A count of the store as a `u32`.
fn count(value: i64) -> u32 {
    u32::try_from(value.max(0)).unwrap_or(u32::MAX)
}

fn run_of(row: &Row<'_>) -> Result<MutantRun, Failure> {
    let state: String = row.get(5)?;
    let survivors: String = row.get(12)?;
    let files: String = row.get(13)?;
    let tests: String = row.get(14)?;
    let opened_by: Option<String> = row.get(20)?;
    Ok(MutantRun {
        id: row.get(0)?,
        project: row.get(1)?,
        branch: row.get(2)?,
        head: row.get(3)?,
        fork: row.get(4)?,
        state: RunState::of(&state),
        verdict: row.get(6)?,
        reason: row.get(7)?,
        counted: count(row.get(8)?),
        lost: count(row.get(9)?),
        gained: count(row.get(10)?),
        missed: count(row.get(11)?),
        survivors: decode(&survivors)?,
        files: decode(&files)?,
        tests: decode(&tests)?,
        note: row.get(15)?,
        queued_ms: row.get(16)?,
        started_ms: row.get(17)?,
        ended_ms: row.get(18)?,
        pr_url: row.get(19)?,
        opened_by: opened_by.as_deref().and_then(Opener::of),
    })
}

/// The runs that `sql` finds with `args`.
fn runs_where(
    conn: &rusqlite::Connection,
    sql: &str,
    args: impl rusqlite::Params,
) -> Result<Vec<MutantRun>, Failure> {
    let mut statement = conn.prepare(&format!("SELECT {COLUMNS} FROM mutant_runs {sql}"))?;
    let mut rows = statement.query(args)?;
    let mut runs = Vec::new();
    while let Some(row) = rows.next()? {
        runs.push(run_of(row)?);
    }
    Ok(runs)
}

/// Drops the progress of each run that does not wait and does not run.
fn drop_idle_progress(tx: &rusqlite::Connection) -> Result<(), Failure> {
    tx.execute(
        "DELETE FROM mutant_progress WHERE run_id NOT IN (
             SELECT id FROM mutant_runs WHERE state IN ('queued', 'running'))",
        [],
    )?;
    Ok(())
}

impl SqliteStores {
    /// Queues a run of `run`, and supersedes each queued or running run of
    /// its branch. When the newest run of the branch already measures the
    /// same head, it stays, and its id comes back.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn queue_mutant_run(&self, run: &NewMutantRun, now_ms: i64) -> Result<i64, AgentError> {
        self.write(|tx| {
            let latest = runs_where(
                tx,
                "WHERE project = ?1 AND branch = ?2 ORDER BY id DESC LIMIT 1",
                params![run.project, run.branch],
            )?;
            if let Some(found) = latest.first()
                && found.head == run.head
                && found.state != RunState::Superseded
            {
                return Ok(found.id);
            }
            tx.execute(
                "UPDATE mutant_runs SET state = 'superseded', ended_ms = ?3
                 WHERE project = ?1 AND branch = ?2 AND state IN ('queued', 'running')",
                params![run.project, run.branch, now_ms],
            )?;
            drop_idle_progress(tx)?;
            tx.execute(
                "INSERT INTO mutant_runs
                 (project, branch, head, fork, state, files, tests, queued_ms)
                 VALUES (?1, ?2, ?3, ?4, 'queued', ?5, ?6, ?7)",
                params![
                    run.project,
                    run.branch,
                    run.head,
                    run.fork,
                    encode(&run.files)?,
                    encode(&run.tests)?,
                    now_ms
                ],
            )?;
            Ok(tx.last_insert_rowid())
        })
    }

    /// The run `id`.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn mutant_run(&self, id: i64) -> Result<Option<MutantRun>, AgentError> {
        self.read(|conn| Ok(runs_where(conn, "WHERE id = ?1", params![id])?.pop()))
    }

    /// The newest run of `branch` in `project`.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn latest_mutant_run(
        &self,
        project: &str,
        branch: &str,
    ) -> Result<Option<MutantRun>, AgentError> {
        self.read(|conn| {
            Ok(runs_where(
                conn,
                "WHERE project = ?1 AND branch = ?2 ORDER BY id DESC LIMIT 1",
                params![project, branch],
            )?
            .pop())
        })
    }

    /// The newest run of the branch of `run` that opened a PR, up to `run`
    /// itself. A push after the PR queues a new run, so the run that
    /// opened the PR can be an earlier one.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn mutant_run_with_pr(&self, run: &MutantRun) -> Result<Option<MutantRun>, AgentError> {
        self.read(|conn| {
            Ok(runs_where(
                conn,
                "WHERE project = ?1 AND branch = ?2 AND id <= ?3 AND pr_url IS NOT NULL
                 ORDER BY id DESC LIMIT 1",
                params![run.project, run.branch, run.id],
            )?
            .pop())
        })
    }

    /// The oldest run that waits.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn next_mutant_run(&self) -> Result<Option<MutantRun>, AgentError> {
        self.read(|conn| {
            Ok(runs_where(
                conn,
                "WHERE state = 'queued' ORDER BY id LIMIT 1",
                params![],
            )?
            .pop())
        })
    }

    /// Starts the queued run `id` at `now_ms`, unless `daily_runs` runs
    /// started in the day before. Then the run waits with a note.
    ///
    /// The count and the start run in one transaction, so two starts never
    /// both take the last place under the cap.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn start_mutant_run(
        &self,
        id: i64,
        now_ms: i64,
        daily_runs: u32,
    ) -> Result<Start, AgentError> {
        self.write(|tx| {
            let row: Option<(String, i64)> = tx
                .query_row(
                    "SELECT state, tries FROM mutant_runs WHERE id = ?1",
                    params![id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;
            let Some(("queued", tries)) = row.as_ref().map(|(s, t)| (s.as_str(), *t)) else {
                return Ok(Start::Gone);
            };
            if count(tries) >= MAX_TRIES {
                tx.execute(
                    "UPDATE mutant_runs SET state = 'done', verdict = 'unmeasured', reason = ?2,
                     ended_ms = ?3, note = '' WHERE id = ?1",
                    params![id, TOO_MANY_TRIES, now_ms],
                )?;
                return Ok(Start::Gone);
            }
            // A run that goes on took its place under the cap already.
            let resumes: bool = tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM mutant_progress WHERE run_id = ?1)",
                params![id],
                |row| row.get(0),
            )?;
            if resumes {
                tx.execute(
                    "UPDATE mutant_runs SET state = 'running', started_ms = ?2,
                     tries = tries + 1 WHERE id = ?1",
                    params![id, now_ms],
                )?;
                return Ok(Start::Started);
            }
            // Each start stays in its own table. A requeue or a prune of a
            // run does not give its place under the cap back.
            let window = now_ms.saturating_sub(DAY_MS);
            tx.execute(
                "DELETE FROM mutant_run_starts WHERE started_ms <= ?1",
                params![window],
            )?;
            let started: i64 = tx.query_row(
                "SELECT count(*) FROM mutant_run_starts WHERE started_ms > ?1",
                params![window],
                |row| row.get(0),
            )?;
            if count(started) >= daily_runs {
                tx.execute(
                    "UPDATE mutant_runs SET note = ?1 WHERE state = 'queued'",
                    params![AT_THE_CAP],
                )?;
                return Ok(Start::AtCap);
            }
            tx.execute(
                "UPDATE mutant_runs SET state = 'running', started_ms = ?2, note = '',
                 tries = tries + 1 WHERE id = ?1",
                params![id, now_ms],
            )?;
            tx.execute(
                "INSERT INTO mutant_run_starts (started_ms) VALUES (?1)",
                params![now_ms],
            )?;
            Ok(Start::Started)
        })
    }

    /// Records the end of the running run `id`. Returns false when the run
    /// does not run any more, for example when a new head superseded it.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn finish_mutant_run(
        &self,
        id: i64,
        ending: &MutantEnding,
        now_ms: i64,
    ) -> Result<bool, AgentError> {
        let done = self.write(|tx| {
            let changed = tx.execute(
                "UPDATE mutant_runs SET state = 'done', verdict = ?2, reason = ?3,
                 counted = ?4, lost = ?5, gained = ?6, missed = ?7, survivors = ?8,
                 ended_ms = ?9, note = ''
                 WHERE id = ?1 AND state = 'running'",
                params![
                    id,
                    ending.verdict,
                    ending.reason,
                    ending.counted,
                    ending.lost,
                    ending.gained,
                    ending.missed,
                    encode(&ending.survivors)?,
                    now_ms
                ],
            )?;
            drop_idle_progress(tx)?;
            if changed == 1 && ending.verdict == "no_gain" {
                tx.execute(
                    "INSERT INTO mutant_gate_fired (project, fired)
                     SELECT project, 1 FROM mutant_runs WHERE id = ?1
                     ON CONFLICT (project) DO UPDATE SET fired = fired + 1",
                    params![id],
                )?;
            }
            Ok(changed == 1)
        })?;
        if done {
            self.prune_mutant_runs(KEEP_FINISHED)?;
        }
        Ok(done)
    }

    /// Saves the progress of the running run `id`, with a `note` for its
    /// status. `advanced` says that a step passed since the last save, so
    /// the run gets its tries back. Returns false when the run does not run
    /// any more.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn save_mutant_progress(
        &self,
        id: i64,
        progress: &str,
        note: &str,
        advanced: bool,
    ) -> Result<bool, AgentError> {
        self.write(|tx| {
            let changed = tx.execute(
                "UPDATE mutant_runs SET note = ?2, tries = CASE WHEN ?3 THEN 0 ELSE tries END
                 WHERE id = ?1 AND state = 'running'",
                params![id, note, advanced],
            )?;
            if changed == 1 {
                tx.execute(
                    "INSERT INTO mutant_progress (run_id, progress) VALUES (?1, ?2)
                     ON CONFLICT (run_id) DO UPDATE SET progress = excluded.progress",
                    params![id, progress],
                )?;
            }
            Ok(changed == 1)
        })
    }

    /// The saved progress of the run `id`.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn mutant_progress(&self, id: i64) -> Result<Option<String>, AgentError> {
        self.read(|conn| {
            Ok(conn
                .query_row(
                    "SELECT progress FROM mutant_progress WHERE run_id = ?1",
                    params![id],
                    |row| row.get(0),
                )
                .optional()?)
        })
    }

    /// Keeps `build` for the next runs of `project`: a larger one took the
    /// memory of its machine at `now_ms`.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn keep_mutant_build(
        &self,
        project: &str,
        build: MutantBuild,
        now_ms: i64,
    ) -> Result<(), AgentError> {
        self.write(|tx| {
            tx.execute(
                "INSERT INTO mutant_builds (project, frugal, small, learned_ms)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (project) DO UPDATE SET frugal = excluded.frugal,
                 small = excluded.small, learned_ms = excluded.learned_ms",
                params![project, build.frugal, build.small, now_ms],
            )?;
            Ok(())
        })
    }

    /// The build that a new run of `project` starts with. After a day it is
    /// the whole build again. Another build on the machine can be what took
    /// the memory, and a dependency can get smaller.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn mutant_build(&self, project: &str, now_ms: i64) -> Result<MutantBuild, AgentError> {
        self.read(|conn| {
            let kept = conn
                .query_row(
                    "SELECT frugal, small FROM mutant_builds
                     WHERE project = ?1 AND learned_ms > ?2",
                    params![project, now_ms.saturating_sub(DAY_MS)],
                    |row| {
                        Ok(MutantBuild {
                            frugal: row.get(0)?,
                            small: row.get(1)?,
                        })
                    },
                )
                .optional()?;
            Ok(kept.unwrap_or_default())
        })
    }

    /// Puts each running run back in the queue. A daemon calls it at start,
    /// because no run of the last daemon still runs. Returns the count.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn requeue_running_mutant_runs(&self) -> Result<u32, AgentError> {
        self.write(|tx| {
            let changed = tx.execute(
                "UPDATE mutant_runs SET state = 'queued', started_ms = NULL
                 WHERE state = 'running'",
                [],
            )?;
            Ok(u32::try_from(changed).unwrap_or(u32::MAX))
        })
    }

    /// Records the draft PR of the run `id`, and who opened it.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn mark_mutant_run_opened(&self, id: i64, url: &str, by: Opener) -> Result<(), AgentError> {
        self.write(|tx| {
            tx.execute(
                "UPDATE mutant_runs SET pr_url = ?2, opened_by = ?3 WHERE id = ?1",
                params![id, url, by.label()],
            )?;
            Ok(())
        })
    }

    /// The runs of `project`, or of every project, newest first, at most
    /// `limit`.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn mutant_runs(
        &self,
        project: Option<&str>,
        limit: u32,
    ) -> Result<Vec<MutantRun>, AgentError> {
        self.read(|conn| {
            runs_where(
                conn,
                "WHERE (?1 IS NULL OR project = ?1) ORDER BY id DESC LIMIT ?2",
                params![project, limit],
            )
        })
    }

    /// How often the gate fired: the runs of `project`, or of every
    /// project, that ended with no gain. The count outlives the prune.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn mutant_gate_fired(&self, project: Option<&str>) -> Result<u32, AgentError> {
        self.read(|conn| {
            let fired: i64 = conn.query_row(
                "SELECT coalesce(sum(fired), 0) FROM mutant_gate_fired
                 WHERE ?1 IS NULL OR project = ?1",
                params![project],
                |row| row.get(0),
            )?;
            Ok(count(fired))
        })
    }

    /// Keeps the newest `keep` finished runs, and the newest run of each
    /// branch while that run opened no PR. A queued or a running run always
    /// stays.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn prune_mutant_runs(&self, keep: usize) -> Result<(), AgentError> {
        let keep = i64::try_from(keep).unwrap_or(i64::MAX);
        self.write(|tx| {
            tx.execute(
                "DELETE FROM mutant_runs
                 WHERE state IN ('done', 'superseded')
                 AND id NOT IN (
                     SELECT id FROM mutant_runs WHERE state IN ('done', 'superseded')
                     ORDER BY id DESC LIMIT ?1)
                 AND id NOT IN (
                     SELECT id FROM mutant_runs WHERE pr_url IS NULL AND id IN (
                         SELECT max(id) FROM mutant_runs GROUP BY project, branch))",
                params![keep],
            )?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests;
