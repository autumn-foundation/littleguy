//! The prompt cases and optimize runs of the assistant (ADR
//! `a-prompt-edit-proves-itself`).
//!
//! A prompt case is a task and the checks of its answer, with a side that
//! a hash of its id fixes: train or held out. The owner writes cases, and
//! saves the drafts that lg makes from replies that the owner marked
//! wrong.
//!
//! A run is `optimize`, `check`, `measure` or `improve`. An optimize run measures the base on
//! the train cases, diagnoses the worst trials, writes candidate overlays,
//! screens them on train and judges the survivors on the held-out cases.
//! A check run measures the active overlay against a control on the
//! held-out cases, after a change of the model. A measure run compares a
//! system prompt that the owner wrote with the one that runs. Each trial is recorded
//! here, so a run that a restart stopped goes on where it stopped.
//!
//! An improve run does for one kept skill what an optimize run does for the
//! prompt (ADR `a-kept-skill-improves`). It names its skill, and no list of
//! the prompt shows it.
//!
//! The run states are `queued`, `running`, `gain`, `trim`, `no_gain`,
//! `unmeasured`, `failed` and `superseded`.

use autumn_harvest_agent::AgentError;
use rusqlite::{OptionalExtension, params};

use super::{Failure, SqliteStores};

/// An optimize run.
pub const OPTIMIZE: &str = "optimize";

/// A check of the active overlay on a new model.
pub const CHECK: &str = "check";

/// A measure of a system prompt that the owner wrote and has not saved.
pub const MEASURE: &str = "measure";

/// A run that improves one kept skill.
pub const IMPROVE: &str = "improve";

/// The most finished runs that the log keeps. An older one goes, with its
/// trials, when a run ends.
pub const MAX_LOGGED_RUNS: i64 = 200;

/// One prompt case.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptCase {
    /// Its id.
    pub id: String,
    /// One message to the assistant.
    pub task: String,
    /// The checks of the answer, as JSON.
    pub checks: String,
    /// `train` or `held_out`.
    pub side: String,
    /// `owner` or `reply`.
    pub source: String,
    /// When it was saved, in epoch milliseconds.
    pub created_ms: i64,
}

/// One run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptRun {
    /// Its number.
    pub id: i64,
    /// [`OPTIMIZE`], [`CHECK`], [`MEASURE`] or [`IMPROVE`].
    pub kind: String,
    /// The skill that an improve run edits.
    pub skill: Option<String>,
    /// Why it ran, such as `owner` or `model changed`.
    pub reason: String,
    /// The state.
    pub state: String,
    /// The trials per arm per case.
    pub trials: u32,
    /// The margin, where a full score is 1000.
    pub margin: u32,
    /// The candidates that the edit step writes.
    pub k: u32,
    /// Why it waits or did not measure, for the owner.
    pub note: Option<String>,
    /// The report of the run so far, as JSON.
    pub report: String,
    /// The overlay version that the run stored, or the draft of an improve
    /// run, if any.
    pub version: Option<u64>,
    /// When it was queued, in epoch milliseconds.
    pub created_ms: i64,
    /// When it ended.
    pub finished_ms: Option<i64>,
}

impl PromptRun {
    /// Whether the run has not ended.
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.state == "queued" || self.state == "running"
    }
}

/// A run to queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NewRun<'a> {
    /// [`OPTIMIZE`], [`CHECK`], [`MEASURE`] or [`IMPROVE`].
    pub kind: &'a str,
    /// The skill that an improve run edits.
    pub skill: Option<&'a str>,
    /// Why it runs.
    pub reason: &'a str,
    /// The trials per arm per case.
    pub trials: u32,
    /// The margin, where a full score is 1000.
    pub margin: u32,
    /// The candidates that the edit step writes.
    pub k: u32,
    /// The key of the request, if any. A second request with the same key
    /// gets this run.
    pub key: Option<&'a str>,
    /// The report that the run starts with, as JSON. `{}` holds nothing.
    pub report: &'a str,
}

/// One trial of a run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptTrial {
    /// The case.
    pub case_id: String,
    /// The arm: `base`, `control` or `c<n>` for candidate `n`.
    pub arm: String,
    /// `train` or `held_out`.
    pub side: String,
    /// The round, from 0.
    pub round: u32,
    /// The score, from 0 to 1000.
    pub score: u32,
    /// The exit status of `lg run`, or -1.
    pub status: i32,
    /// The tool rounds, when the trial said.
    pub rounds: Option<u64>,
    /// The tokens, when the trial said.
    pub tokens: Option<u64>,
    /// How long it took, in milliseconds.
    pub ms: u64,
    /// When it started, in epoch milliseconds.
    pub started_ms: i64,
    /// The answer of the trial, kept while the run is open.
    pub answer: Option<String>,
    /// The trajectory of the trial, kept while the run is open.
    pub trajectory: Option<String>,
    /// Whether a trial of an improve run loaded the skill: the label of a
    /// `LoadObservation`. `None` is unknown.
    pub skill_load: Option<String>,
}

pub use crate::off_ledger::TrialUsage;

/// The end of a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunEnd<'a> {
    /// The final state.
    pub state: &'a str,
    /// Why, for the owner, or `None`.
    pub note: Option<&'a str>,
    /// The overlay version that the run stored, or the draft of an improve
    /// run, if any.
    pub version: Option<u64>,
}

const RUN_COLUMNS: &str = "id, kind, reason, state, trials, margin, k, note, report, version, \
                           created_ms, finished_ms, skill";

fn run_of(row: &rusqlite::Row<'_>) -> rusqlite::Result<PromptRun> {
    let version: Option<i64> = row.get(9)?;
    Ok(PromptRun {
        id: row.get(0)?,
        kind: row.get(1)?,
        reason: row.get(2)?,
        state: row.get(3)?,
        trials: row.get(4)?,
        margin: row.get(5)?,
        k: row.get(6)?,
        note: row.get(7)?,
        report: row.get(8)?,
        version: version.and_then(|v| u64::try_from(v).ok()),
        created_ms: row.get(10)?,
        finished_ms: row.get(11)?,
        skill: row.get(12)?,
    })
}

/// The id of the run that has `key`, if any.
fn keyed(conn: &rusqlite::Connection, key: &str) -> rusqlite::Result<Option<i64>> {
    conn.query_row(
        "SELECT id FROM prompt_runs WHERE key = ?1",
        params![key],
        |row| row.get(0),
    )
    .optional()
}

fn case_of(row: &rusqlite::Row<'_>) -> rusqlite::Result<PromptCase> {
    Ok(PromptCase {
        id: row.get(0)?,
        task: row.get(1)?,
        checks: row.get(2)?,
        side: row.get(3)?,
        source: row.get(4)?,
        created_ms: row.get(5)?,
    })
}

fn trial_of(row: &rusqlite::Row<'_>) -> rusqlite::Result<PromptTrial> {
    let unsigned = |n: Option<i64>| n.and_then(|n| u64::try_from(n).ok());
    let ms: i64 = row.get(9)?;
    Ok(PromptTrial {
        case_id: row.get(0)?,
        arm: row.get(1)?,
        side: row.get(2)?,
        round: row.get(3)?,
        score: row.get(4)?,
        status: row.get(5)?,
        rounds: unsigned(row.get(6)?),
        tokens: unsigned(row.get(7)?),
        ms: u64::try_from(ms).unwrap_or(0),
        started_ms: row.get(8)?,
        answer: row.get(10)?,
        trajectory: row.get(11)?,
        skill_load: row.get(12)?,
    })
}

fn signed(n: u64) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

impl SqliteStores {
    /// Saves the case `case`: a new one, or a new text of one with the
    /// same id. Its side never changes.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn put_prompt_case(&self, case: &PromptCase) -> Result<(), AgentError> {
        self.write(|tx| {
            tx.execute(
                "INSERT INTO prompt_cases (id, task, checks, side, source, created_ms) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
                 ON CONFLICT(id) DO UPDATE SET task = excluded.task, checks = excluded.checks",
                params![
                    case.id,
                    case.task,
                    case.checks,
                    case.side,
                    case.source,
                    case.created_ms
                ],
            )?;
            Ok(())
        })
    }

    /// Deletes the case `id`. Returns whether it existed.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn delete_prompt_case(&self, id: &str) -> Result<bool, AgentError> {
        self.write(|tx| Ok(tx.execute("DELETE FROM prompt_cases WHERE id = ?1", params![id])? > 0))
    }

    /// Every case, oldest first.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn prompt_cases(&self) -> Result<Vec<PromptCase>, AgentError> {
        self.read(|conn| {
            let mut statement = conn.prepare(
                "/* scan: the owner reads every case */ SELECT id, task, checks, side, \
                 source, created_ms FROM prompt_cases ORDER BY created_ms, id",
            )?;
            let rows = statement.query_map([], case_of)?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })
    }

    /// Queues a run and returns its id. If an earlier run has the key of
    /// `run`, it queues no run and returns the id of that run, also after
    /// that run ends. The key lookup ignores the kind. Otherwise, if a run
    /// of the same skill is open, it returns `None`. The runs on the prompt
    /// have no skill, so one of them at most is open.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn queue_prompt_run(
        &self,
        run: &NewRun<'_>,
        now_ms: i64,
    ) -> Result<Option<i64>, AgentError> {
        let NewRun {
            kind,
            skill,
            reason,
            trials,
            margin,
            k,
            key,
            report,
        } = *run;
        self.write(|tx| {
            if let Some(id) = key.map(|key| keyed(tx, key)).transpose()?.flatten() {
                return Ok(Some(id));
            }
            let open: Option<i64> = tx
                .query_row(
                    "SELECT id FROM prompt_runs WHERE state IN ('queued', 'running') \
                     AND skill IS ?1 LIMIT 1",
                    params![skill],
                    |row| row.get(0),
                )
                .optional()?;
            if open.is_some() {
                return Ok(None);
            }
            tx.execute(
                "INSERT INTO prompt_runs (kind, reason, trials, margin, k, created_ms, key, report, \
                 skill) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![kind, reason, trials, margin, k, now_ms, key, report, skill],
            )?;
            Ok(Some(tx.last_insert_rowid()))
        })
    }

    /// The id of the run that has the request key `key`, if any. The
    /// prune deletes the key with its run.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn keyed_prompt_run(&self, key: &str) -> Result<Option<i64>, AgentError> {
        self.read(|conn| Ok(keyed(conn, key)?))
    }

    /// The oldest open run, if any.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn next_prompt_run(&self) -> Result<Option<PromptRun>, AgentError> {
        self.read(|conn| {
            Ok(conn
                .query_row(
                    &format!(
                        "SELECT {RUN_COLUMNS} FROM prompt_runs \
                         WHERE state IN ('queued', 'running') ORDER BY id LIMIT 1"
                    ),
                    [],
                    run_of,
                )
                .optional()?)
        })
    }

    /// The open run on the prompt, if any.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn open_prompt_run(&self) -> Result<Option<PromptRun>, AgentError> {
        self.read(|conn| {
            Ok(conn
                .query_row(
                    &format!(
                        "SELECT {RUN_COLUMNS} FROM prompt_runs \
                         WHERE state IN ('queued', 'running') AND skill IS NULL \
                         ORDER BY id LIMIT 1"
                    ),
                    [],
                    run_of,
                )
                .optional()?)
        })
    }

    /// The runs that improve the skill `skill`, or every skill, newest
    /// first and at most `limit`.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn improve_runs(
        &self,
        skill: Option<&str>,
        limit: u32,
    ) -> Result<Vec<PromptRun>, AgentError> {
        self.read(|conn| {
            let mut statement = conn.prepare(&format!(
                "SELECT {RUN_COLUMNS} FROM prompt_runs WHERE skill IS NOT NULL \
                 AND (?1 IS NULL OR skill = ?1) ORDER BY id DESC LIMIT ?2 \
                 /* scan: the newest runs, at most the pruned log */"
            ))?;
            let rows = statement.query_map(params![skill, limit], run_of)?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })
    }

    /// The run `id`.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn prompt_run(&self, id: i64) -> Result<Option<PromptRun>, AgentError> {
        self.read(|conn| {
            Ok(conn
                .query_row(
                    &format!("SELECT {RUN_COLUMNS} FROM prompt_runs WHERE id = ?1"),
                    params![id],
                    run_of,
                )
                .optional()?)
        })
    }

    /// The newest `limit` runs on the prompt that are not superseded, newest
    /// first.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn prompt_runs(&self, limit: u32) -> Result<Vec<PromptRun>, AgentError> {
        self.recent_runs(limit, false)
    }

    /// The newest runs for `lg refine runs`, including skill improvements.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn refine_runs(&self, limit: u32) -> Result<Vec<PromptRun>, AgentError> {
        self.recent_runs(limit, true)
    }

    fn recent_runs(&self, limit: u32, include_skills: bool) -> Result<Vec<PromptRun>, AgentError> {
        self.read(|conn| {
            let mut statement = conn.prepare(&format!(
                "SELECT {RUN_COLUMNS} FROM prompt_runs WHERE state <> 'superseded' \
                 AND (?2 OR skill IS NULL) ORDER BY id DESC LIMIT ?1 \
                 /* scan: the newest runs, at most the pruned log */"
            ))?;
            let rows = statement.query_map(params![limit, include_skills], run_of)?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })
    }

    /// Marks the run `id` as running, with its report so far. Returns
    /// whether it is still open.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn save_prompt_run(&self, id: i64, report: &str) -> Result<bool, AgentError> {
        self.write(|tx| {
            Ok(tx.execute(
                "UPDATE prompt_runs SET state = 'running', report = ?2 \
                 WHERE id = ?1 AND state IN ('queued', 'running')",
                params![id, report],
            )? > 0)
        })
    }

    /// Records one trial of the run `run`, with its model calls. Returns
    /// false when the run is no longer open.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn record_prompt_trial(
        &self,
        run: i64,
        trial: &PromptTrial,
        usage: &[TrialUsage],
    ) -> Result<bool, AgentError> {
        self.write(|tx| {
            let open: Option<i64> = tx
                .query_row(
                    "SELECT id FROM prompt_runs WHERE id = ?1 AND state IN ('queued', 'running')",
                    params![run],
                    |row| row.get(0),
                )
                .optional()?;
            if open.is_none() {
                return Ok(false);
            }
            tx.execute(
                "INSERT INTO prompt_trials (run, case_id, arm, side, round, score, status, \
                 rounds, tokens, ms, started_ms, answer, trajectory, skill_load) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
                params![
                    run,
                    trial.case_id,
                    trial.arm,
                    trial.side,
                    trial.round,
                    trial.score,
                    trial.status,
                    trial.rounds.map(signed),
                    trial.tokens.map(signed),
                    signed(trial.ms),
                    trial.started_ms,
                    trial.answer,
                    trial.trajectory,
                    trial.skill_load,
                ],
            )?;
            let id = tx.last_insert_rowid();
            for row in usage {
                tx.execute(
                    "INSERT INTO prompt_trial_usage (trial, model, calls, input_tokens, \
                     output_tokens, cost_usd_micros, unpriced, at_ms) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    params![
                        id,
                        row.model,
                        signed(row.calls),
                        signed(row.input_tokens),
                        signed(row.output_tokens),
                        signed(row.cost_usd_micros),
                        signed(row.unpriced),
                        trial.started_ms,
                    ],
                )?;
            }
            Ok(true)
        })
    }

    /// The trials of the run `run`, in the order they ran.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn prompt_trials(&self, run: i64) -> Result<Vec<PromptTrial>, AgentError> {
        self.read(|conn| {
            let mut statement = conn.prepare(
                "SELECT case_id, arm, side, round, score, status, rounds, tokens, started_ms, \
                 ms, answer, trajectory, skill_load FROM prompt_trials WHERE run = ?1 ORDER BY run, id",
            )?;
            let rows = statement.query_map(params![run], trial_of)?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })
    }

    /// The trials that started since `since_ms`.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn prompt_trials_since(&self, since_ms: i64) -> Result<u32, AgentError> {
        self.read(|conn| {
            let n: i64 = conn.query_row(
                "SELECT COUNT(*) FROM prompt_trials WHERE started_ms >= ?1",
                params![since_ms],
                |row| row.get(0),
            )?;
            Ok(u32::try_from(n).unwrap_or(u32::MAX))
        })
    }

    /// The mean cost of one trial over the newest `limit` priced trials,
    /// in micro dollars, or `None` with none.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn prompt_trial_mean_cost(&self, limit: u32) -> Result<Option<u64>, AgentError> {
        self.read(|conn| {
            let mean: Option<f64> = conn.query_row(
                "SELECT AVG(cost) FROM (SELECT SUM(u.cost_usd_micros) AS cost \
                 FROM prompt_trial_usage u GROUP BY u.trial ORDER BY u.trial DESC LIMIT ?1)",
                params![limit],
                |row| row.get(0),
            )?;
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "a mean of non-negative micro dollars fits a u64"
            )]
            Ok(mean.map(|mean| mean.max(0.0).round() as u64))
        })
    }

    /// Ends the run `id` with `end`, drops the answers and trajectories of
    /// its trials, and keeps at most [`MAX_LOGGED_RUNS`] finished runs.
    /// Returns whether the run was open.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn finish_prompt_run(
        &self,
        id: i64,
        end: RunEnd<'_>,
        now_ms: i64,
    ) -> Result<bool, AgentError> {
        self.write(|tx| {
            let ended = tx.execute(
                "UPDATE prompt_runs SET state = ?2, note = ?3, version = ?4, finished_ms = ?5 \
                 WHERE id = ?1 AND state IN ('queued', 'running')",
                params![id, end.state, end.note, end.version.map(signed), now_ms],
            )? > 0;
            // A trial answer can quote private data. Only an open run reads
            // it, for the diagnose step.
            tx.execute(
                "UPDATE prompt_trials SET answer = NULL, trajectory = NULL WHERE run = ?1",
                params![id],
            )?;
            prune(tx)?;
            Ok(ended)
        })
    }

    /// Puts each run that was running back to the queue, so it goes on
    /// after a restart. Returns how many.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn requeue_running_prompt_runs(&self) -> Result<u32, AgentError> {
        self.write(|tx| {
            let n = tx.execute(
                "UPDATE prompt_runs SET state = 'queued' WHERE state = 'running'",
                [],
            )?;
            Ok(u32::try_from(n).unwrap_or(u32::MAX))
        })
    }

    /// The value of `key`.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn prompt_meta(&self, key: &str) -> Result<Option<String>, AgentError> {
        self.read(|conn| {
            Ok(conn
                .query_row(
                    "SELECT value FROM prompt_meta WHERE key = ?1",
                    params![key],
                    |row| row.get(0),
                )
                .optional()?)
        })
    }

    /// Sets the value of `key`.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn set_prompt_meta(&self, key: &str, value: &str) -> Result<(), AgentError> {
        self.write(|tx| {
            tx.execute(
                "INSERT INTO prompt_meta (key, value) VALUES (?1, ?2) \
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![key, value],
            )?;
            Ok(())
        })
    }
}

/// Deletes the oldest finished runs past [`MAX_LOGGED_RUNS`], with their
/// trials and usage.
fn prune(tx: &rusqlite::Transaction<'_>) -> Result<(), Failure> {
    let cutoff: Option<i64> = tx
        .query_row(
            "SELECT id FROM prompt_runs WHERE state NOT IN ('queued', 'running') \
             ORDER BY id DESC LIMIT 1 OFFSET ?1 \
             /* scan: the newest kept runs, in id order */",
            params![MAX_LOGGED_RUNS],
            |row| row.get(0),
        )
        .optional()?;
    let Some(cutoff) = cutoff else {
        return Ok(());
    };
    tx.execute(
        "DELETE FROM prompt_trial_usage WHERE trial IN \
         (SELECT id FROM prompt_trials WHERE run <= ?1 AND run IN \
             (SELECT id FROM prompt_runs WHERE id <= ?1 AND state NOT IN ('queued', 'running')))",
        params![cutoff],
    )?;
    tx.execute(
        "DELETE FROM prompt_trials WHERE run <= ?1 AND run IN \
         (SELECT id FROM prompt_runs WHERE id <= ?1 AND state NOT IN ('queued', 'running'))",
        params![cutoff],
    )?;
    tx.execute(
        "DELETE FROM prompt_runs WHERE id <= ?1 AND state NOT IN ('queued', 'running')",
        params![cutoff],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests;
