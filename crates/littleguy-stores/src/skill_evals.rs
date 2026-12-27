//! The eval runs of skills (ADR `a-skill-proves-its-gain`).
//!
//! A draft brings eval cases. Each new or revised draft queues an eval
//! run. The daemon runs each case in fresh trials with the skill and
//! without it, records each trial here, and ends the run with the verdict
//! of `littleguy_core::skill_gate`. A run that ends `no_gain` closes its
//! draft as `no_gain`, and stays as the log of the gate.
//!
//! An accepted skill keeps its cases in `skill_evals`. A re-run of a skill
//! queues a run with the subject `skill`. Its verdict marks the skill and
//! never retires it: an accepted skill is the owner's.
//!
//! A lesson draft of zerg queues a run with the subject `lesson` (ADR
//! `lessons-prove-their-gain`). Both of its arms read the same skills, and
//! each trial passes the `_meta` fields of its arm to the MCP calls. The
//! gateway of zerg serves the lesson by them. The run keeps the fields of
//! both arms in `trial_meta`, so a run that pauses goes on with them.
//!
//! The run states are `queued`, `running`, `gain`, `no_gain`,
//! `unmeasured`, `off` and `superseded`. A run is `off` when the owner
//! turned the evals off: its draft waits as before ADR
//! `a-skill-proves-its-gain`, and the council may decide it. A revision or a close of a draft
//! supersedes its open run, so a late trial of old text never counts.

use std::collections::BTreeMap;

use autumn_harvest_agent::AgentError;
use rusqlite::{OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};

use super::{Failure, SqliteStores};

/// The run of a draft.
pub const DRAFT: &str = "draft";

/// The run of an accepted skill.
pub const SKILL: &str = "skill";

/// The most finished runs that the log keeps. An older one goes, with its
/// trials, when a run ends.
pub const MAX_LOGGED_RUNS: i64 = 500;

/// The reason of the run of a new or revised draft.
pub const DRAFTED: &str = "drafted";

/// The run that compares the shelf of procedure skills with task skills
/// from the metaskill (ADR `a-metaskill-writes-the-skill`). Its `with`
/// arm is the metaskill, and its `without` arm the shelf.
pub const MODES: &str = "modes";

/// The name of each run of [`MODES`]. A skill name has no colon, so no
/// skill shares it.
pub const MODES_NAME: &str = "modes:compare";

/// The reason of a run of [`MODES`]: the owner asked for it.
pub const OWNER_ASKED: &str = "the owner asked";

/// The run of a lesson draft of zerg (ADR `lessons-prove-their-gain`).
pub const LESSON: &str = "lesson";

/// The name of each run of a [`LESSON`] is this prefix and the key of the
/// lesson. A skill name has no colon, so no skill shares it.
pub const LESSON_PREFIX: &str = "lesson:";

/// The run name of the lesson `key`.
#[must_use]
pub fn lesson_name(key: &str) -> String {
    format!("{LESSON_PREFIX}{key}")
}

/// What the two arms of a lesson run carry, kept with the run.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrialMeta {
    /// What the agent did before the lesson, and what changes with it.
    pub null_hypothesis: String,
    /// The `_meta` fields of each MCP call of a `with` trial.
    pub with: BTreeMap<String, String>,
    /// The `_meta` fields of each MCP call of a `without` trial.
    pub without: BTreeMap<String, String>,
}

impl TrialMeta {
    /// The fields of `arm`.
    #[must_use]
    pub const fn of(&self, arm: Arm) -> &BTreeMap<String, String> {
        match arm {
            Arm::With => &self.with,
            Arm::Without => &self.without,
        }
    }
}

/// A lesson run to queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NewLessonRun<'a> {
    /// The key of the lesson draft in zerg.
    pub key: &'a str,
    /// Why, for the log.
    pub reason: &'a str,
    /// The eval cases, as JSON.
    pub evals: &'a str,
    /// What the arms carry.
    pub meta: &'a TrialMeta,
}

/// One eval run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvalRun {
    /// Its number.
    pub id: i64,
    /// [`DRAFT`] or [`SKILL`].
    pub subject: String,
    /// The draft, for a run of a draft.
    pub draft: Option<i64>,
    /// The name of the skill.
    pub name: String,
    /// Why it ran, such as `drafted` or `model changed`.
    pub reason: String,
    /// The eval cases, as JSON.
    pub evals: String,
    /// The state.
    pub state: String,
    /// The trials per arm per case that it asked.
    pub trials: u32,
    /// The margin, where a full score is 1000.
    pub margin: u32,
    /// The mean of the trials with the skill.
    pub with_mean: Option<u32>,
    /// The mean of the trials without it.
    pub without_mean: Option<u32>,
    /// Why it waits or did not measure, for the owner.
    pub note: Option<String>,
    /// When it was queued, in epoch milliseconds.
    pub created_ms: i64,
    /// When it ended.
    pub finished_ms: Option<i64>,
    /// For a run of a draft, the status of the draft now: `draft` while it
    /// waits, then `accepted`, `declined` or `no_gain`. A page tells the
    /// run of an accepted draft from that of a rejected revision.
    pub draft_status: Option<String>,
    /// For a run of a variant, the name that it takes when the owner keeps
    /// it apart.
    pub keeps_apart_as: Option<String>,
    /// The model that its trials measured, once it ended with a verdict.
    pub model: Option<String>,
    /// What the arms of a lesson run carry. Other runs have none.
    pub trial_meta: Option<TrialMeta>,
    /// The cases from real messages that it runs after its own, as JSON
    /// (ADR `skill-cases-come-from-real-work`). `None` until it chose them.
    /// The choice stays, so a run that resumes scores the same cases.
    pub session_evals: Option<String>,
    /// Which cases show its gain, `author` or `real`. `None` with no gain
    /// and for a run from before that ADR.
    pub evidence: Option<String>,
}

impl EvalRun {
    /// Whether the run has not ended.
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.state == "queued" || self.state == "running"
    }
}

/// One arm of a trial.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arm {
    /// With the skill.
    With,
    /// Without it.
    Without,
}

impl Arm {
    /// The name that the store keeps.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::With => "with",
            Self::Without => "without",
        }
    }

    fn parse(text: &str) -> Self {
        if text == "with" {
            Self::With
        } else {
            Self::Without
        }
    }
}

/// What the history of a trial says about the measured skill.
///
/// It is a diagnostic (ADR `a-trial-says-whether-it-loaded-the-skill`): no
/// score and no verdict reads it. The skill is the version in the arm of
/// the trial, which is the old one for the `without` arm of a revision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadObservation {
    /// The history that was read holds no call of `load_skill` for it. That
    /// is no proof that the skill had no effect.
    NotSeen,
    /// A call asked for it, and no call shows a result that is certainly a
    /// success.
    Requested,
    /// A call asked for it, and its own activity gave the text.
    Succeeded,
}

impl LoadObservation {
    /// The word of the store and of the protocol.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::NotSeen => "not_seen",
            Self::Requested => "requested",
            Self::Succeeded => "succeeded",
        }
    }

    /// The observation of `text`. A word that this build does not know
    /// makes no claim.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        [Self::NotSeen, Self::Requested, Self::Succeeded]
            .into_iter()
            .find(|seen| seen.label() == text)
    }
}

/// One trial of a run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trial {
    /// The case, from 0.
    pub case_no: u32,
    /// The arm.
    pub arm: Arm,
    /// The score, from 0 to 1000.
    pub score: u32,
    /// The exit status of `lg run`, or -1 when it did not start or end.
    pub status: i32,
    /// The tool rounds, when the trial said.
    pub rounds: Option<u64>,
    /// The tokens, when the trial said.
    pub tokens: Option<u64>,
    /// How long it took, in milliseconds.
    pub ms: u64,
    /// When it started, in epoch milliseconds.
    pub started_ms: i64,
    /// Whether it loaded the measured skill. `None` is unknown.
    pub skill_load: Option<LoadObservation>,
}

pub use crate::off_ledger::TrialUsage;

/// The evals that an accepted skill keeps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeptEvals {
    /// The skill.
    pub name: String,
    /// What the assistant did before the skill.
    pub null_hypothesis: String,
    /// The eval cases, as JSON.
    pub evals: String,
    /// When the accept kept them.
    pub kept_ms: i64,
    /// The model and the cases of the last run that showed the gain of
    /// the skill, if one did.
    pub validated: Option<Validated>,
}

/// The run that last showed the gain of a kept skill (ADR
/// `skills-consolidate-before-accept`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Validated {
    /// The model of its trials.
    pub model: String,
    /// Its eval cases, as JSON.
    pub evals: String,
    /// When it ended.
    pub at_ms: i64,
    /// The digest of the skill text that its trials measured, or empty
    /// when the run did not say. A skill whose text has another digest now
    /// is not validated.
    pub text: String,
}

/// The end of a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ending<'a> {
    /// `gain`, `no_gain` or `unmeasured`.
    pub state: &'a str,
    /// The mean of the trials with the skill.
    pub with_mean: Option<u32>,
    /// The mean of the trials without it.
    pub without_mean: Option<u32>,
    /// Why it did not measure, or `None`.
    pub note: Option<&'a str>,
}

pub(crate) const RUN_COLUMNS: &str = "id, subject, draft, name, reason, evals, state, trials, margin, \
                           with_mean, without_mean, note, created_ms, finished_ms, \
                           (SELECT d.status FROM skill_drafts d \
                            WHERE d.id = skill_eval_runs.draft), \
                           (SELECT NULLIF(d.proposed_name, '') FROM skill_drafts d \
                            WHERE d.id = skill_eval_runs.draft AND d.variant_of <> ''), \
                           model, trial_meta, session_evals, evidence";

/// The id of the newest run of each skill that keeps evals. A skill with
/// no run of its own counts the run of its accepted draft. One run per
/// name, so old accepted revisions of a skill never pile up.
const KEPT_RUNS: &str = "SELECT MAX(r.id) FROM skill_eval_runs r \
     JOIN skill_evals k ON k.name = r.name \
     WHERE r.state <> 'superseded' AND (r.subject = 'skill' \
         OR r.draft IN (SELECT id FROM skill_drafts WHERE status = 'accepted')) \
     GROUP BY r.name";

/// The ids of the runs whose verdict still stands: the newest run of each
/// draft that waits, and the newest run of each skill that keeps evals.
const STANDING_RUNS: &str = "SELECT MAX(r.id) FROM skill_eval_runs r \
     WHERE r.state <> 'superseded' AND r.subject = 'draft' \
     AND r.draft IN (SELECT id FROM skill_drafts WHERE status = 'draft') \
     GROUP BY r.draft";

/// The id of the newest comparison of the skill modes. The owner reads it
/// before a switch. With no comparison it has no row, since a `NULL` in a
/// `NOT IN` list would keep every run.
const STANDING_MODES: &str = "SELECT r.id FROM skill_eval_runs r \
     WHERE r.name = 'modes:compare' AND r.subject = 'modes' AND r.state <> 'superseded' \
     ORDER BY r.id DESC LIMIT 1";

/// The ids of the newest run of each edit of the metaskill that the log
/// keeps (ADR `a-metaskill-writes-the-skill`). The owner reads its verdict
/// beside the edit.
const STANDING_EDITS: &str = "SELECT MAX(r.id) FROM skill_eval_runs r \
     WHERE r.state <> 'superseded' AND r.subject = 'metaskill' \
     AND r.name IN (SELECT 'metaskill:' || id FROM metaskill_edits) \
     GROUP BY r.name";

/// The ids of the newest run of each lesson that the log keeps (ADR
/// `lessons-prove-their-gain`). zerg reads its verdict before the owner
/// accepts the lesson.
const STANDING_LESSONS: &str = "SELECT MAX(r.id) FROM skill_eval_runs r \
     WHERE r.state <> 'superseded' AND r.subject = 'lesson' \
     GROUP BY r.name";

pub(crate) fn run_of(row: &rusqlite::Row<'_>) -> rusqlite::Result<EvalRun> {
    Ok(EvalRun {
        id: row.get(0)?,
        subject: row.get(1)?,
        draft: row.get(2)?,
        name: row.get(3)?,
        reason: row.get(4)?,
        evals: row.get(5)?,
        state: row.get(6)?,
        trials: row.get(7)?,
        margin: row.get(8)?,
        with_mean: row.get(9)?,
        without_mean: row.get(10)?,
        note: row.get(11)?,
        created_ms: row.get(12)?,
        finished_ms: row.get(13)?,
        draft_status: row.get(14)?,
        keeps_apart_as: row.get(15)?,
        model: row.get(16)?,
        // The store writes this JSON itself. A text that does not read
        // leaves a lesson run with no fields, and the run says so.
        trial_meta: row
            .get::<_, Option<String>>(17)?
            .and_then(|text| serde_json::from_str(&text).ok()),
        session_evals: row.get(18)?,
        evidence: row.get(19)?,
    })
}

/// The columns of a trial, in the order that [`trial_of`] reads them.
pub(crate) const TRIAL_COLUMNS: &str =
    "case_no, arm, score, status, rounds, tokens, ms, started_ms, skill_load";

/// Reads a trial from a row of [`TRIAL_COLUMNS`].
pub(crate) fn trial_of(row: &rusqlite::Row<'_>) -> rusqlite::Result<Trial> {
    let arm: String = row.get(1)?;
    let load: Option<String> = row.get(8)?;
    let unsigned = |n: Option<i64>| n.map(|n| u64::try_from(n).unwrap_or(0));
    Ok(Trial {
        case_no: row.get(0)?,
        arm: Arm::parse(&arm),
        score: row.get(2)?,
        status: row.get(3)?,
        rounds: unsigned(row.get(4)?),
        tokens: unsigned(row.get(5)?),
        ms: unsigned(row.get(6)?).unwrap_or(0),
        started_ms: row.get(7)?,
        skill_load: load.as_deref().and_then(LoadObservation::parse),
    })
}

/// Supersedes the open runs of `draft`.
pub(crate) fn supersede_draft_runs(tx: &Transaction<'_>, draft: i64) -> Result<(), Failure> {
    tx.execute(
        "UPDATE skill_eval_runs SET state = 'superseded' \
         WHERE draft = ?1 AND state IN ('queued', 'running')",
        params![draft],
    )?;
    Ok(())
}

/// Queues a run of the draft `draft`, and supersedes its open runs.
pub(crate) fn queue_draft_run(
    tx: &Transaction<'_>,
    draft: i64,
    name: &str,
    evals: &str,
    now_ms: i64,
) -> Result<(), Failure> {
    queue_draft_run_for(tx, draft, name, evals, DRAFTED, now_ms)
}

/// Queues a run of the draft `draft` for `reason`, and supersedes its open
/// runs.
fn queue_draft_run_for(
    tx: &Transaction<'_>,
    draft: i64,
    name: &str,
    evals: &str,
    reason: &str,
    now_ms: i64,
) -> Result<(), Failure> {
    supersede_draft_runs(tx, draft)?;
    tx.execute(
        "INSERT INTO skill_eval_runs (subject, draft, name, reason, evals, created_ms) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![DRAFT, draft, name, reason, evals, now_ms],
    )?;
    Ok(())
}

/// Supersedes the open runs of the lesson run name `name`. Returns how
/// many.
fn supersede_lesson_runs(tx: &Transaction<'_>, name: &str, now_ms: i64) -> Result<u32, Failure> {
    let ended = tx.execute(
        "UPDATE skill_eval_runs SET state = 'superseded', finished_ms = ?3 \
         WHERE subject = ?1 AND name = ?2 AND state IN ('queued', 'running')",
        params![LESSON, name, now_ms],
    )?;
    Ok(u32::try_from(ended).unwrap_or(u32::MAX))
}

fn count(n: u64) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

impl SqliteStores {
    /// Queues a run of the kept evals of the skill `name`, or of every
    /// skill that keeps evals. A skill whose run is open already gets no
    /// second one. Returns the runs queued.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn queue_skill_reruns(
        &self,
        name: Option<&str>,
        reason: &str,
        now_ms: i64,
    ) -> Result<u32, AgentError> {
        self.write(|tx| {
            let queued = tx.execute(
                "INSERT INTO skill_eval_runs (subject, name, reason, evals, created_ms) \
                 SELECT ?1, k.name, ?2, k.evals, ?3 FROM skill_evals k \
                 WHERE (?4 IS NULL OR k.name = ?4) \
                 AND NOT EXISTS (SELECT 1 FROM skill_eval_runs r WHERE r.name = k.name \
                     AND r.subject = ?1 AND r.state IN ('queued', 'running'))",
                params![SKILL, reason, now_ms, name],
            )?;
            Ok(u32::try_from(queued).unwrap_or(u32::MAX))
        })
    }

    /// Queues a run of the evals of the waiting draft `draft` again for
    /// `reason`, such as after a run that ended unmeasured. A draft with no
    /// eval cases, or with a run that is open, gets none. Returns whether
    /// a run waits now.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn rerun_draft_evals(
        &self,
        draft: i64,
        reason: &str,
        now_ms: i64,
    ) -> Result<bool, AgentError> {
        self.write(|tx| {
            let found: Option<(String, String)> = tx
                .query_row(
                    "SELECT name, evals FROM skill_drafts d WHERE id = ?1 AND status = 'draft' \
                     AND evals <> '[]' AND NOT EXISTS (SELECT 1 FROM skill_eval_runs r \
                         WHERE r.draft = d.id AND r.state IN ('queued', 'running'))",
                    params![draft],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;
            let Some((name, evals)) = found else {
                return Ok(false);
            };
            queue_draft_run_for(tx, draft, &name, &evals, reason, now_ms)?;
            Ok(true)
        })
    }

    /// Forgets the kept evals of the skill `name`, and ends its open runs as
    /// superseded, so a retired skill is never measured again. Returns
    /// whether it kept evals.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn forget_skill_evals(&self, name: &str, now_ms: i64) -> Result<bool, AgentError> {
        self.write(|tx| {
            tx.execute(
                "UPDATE skill_eval_runs SET state = 'superseded', finished_ms = ?3 \
                 WHERE subject = ?1 AND name = ?2 AND state IN ('queued', 'running')",
                params![SKILL, name, now_ms],
            )?;
            let forgotten = tx.execute("DELETE FROM skill_evals WHERE name = ?1", params![name])?;
            Ok(forgotten > 0)
        })
    }

    /// Starts each open run that has trials again under `reason`: the old
    /// run ends `superseded` and keeps its trials, so the spend and the
    /// daily cap still count them, and a fresh run of the same skill or
    /// draft waits. A run whose trials ran on another model must not mix
    /// them with new ones. Returns how many.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn restart_open_eval_runs(&self, reason: &str, now_ms: i64) -> Result<u32, AgentError> {
        self.write(|tx| {
            let open = "state IN ('queued', 'running') \
                 AND EXISTS (SELECT 1 FROM skill_trials t WHERE t.run = skill_eval_runs.id)";
            let restarted = tx.execute(
                &format!(
                    "INSERT INTO skill_eval_runs \
                     (subject, draft, name, reason, evals, created_ms, trial_meta) \
                     SELECT subject, draft, name, ?1, evals, ?2, trial_meta FROM skill_eval_runs \
                     WHERE {open} ORDER BY id"
                ),
                params![reason, now_ms],
            )?;
            // The new runs have no trials yet, so this ends only the old ones.
            tx.execute(
                &format!(
                    "UPDATE skill_eval_runs SET state = 'superseded', finished_ms = ?1 \
                     WHERE {open}"
                ),
                params![now_ms],
            )?;
            Ok(u32::try_from(restarted).unwrap_or(u32::MAX))
        })
    }

    /// Queues a comparison of the skill modes over the eval cases `evals`
    /// (ADR `a-metaskill-writes-the-skill`). A comparison that is open
    /// already gets no second one. Returns its run and whether this call
    /// queued it.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn queue_mode_comparison(
        &self,
        evals: &str,
        now_ms: i64,
    ) -> Result<(i64, bool), AgentError> {
        self.write(|tx| {
            let open: Option<i64> = tx
                .query_row(
                    "SELECT id FROM skill_eval_runs WHERE name = ?1 AND subject = ?2 \
                     AND state IN ('queued', 'running') ORDER BY id DESC LIMIT 1",
                    params![MODES_NAME, MODES],
                    |row| row.get(0),
                )
                .optional()?;
            if let Some(id) = open {
                return Ok((id, false));
            }
            tx.execute(
                "INSERT INTO skill_eval_runs (subject, name, reason, evals, created_ms) \
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![MODES, MODES_NAME, OWNER_ASKED, evals, now_ms],
            )?;
            Ok((tx.last_insert_rowid(), true))
        })
    }

    /// The newest comparison of the skill modes that was not superseded.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn mode_comparison(&self) -> Result<Option<EvalRun>, AgentError> {
        self.read(|conn| {
            Ok(conn
                .query_row(
                    &format!(
                        "SELECT {RUN_COLUMNS} FROM skill_eval_runs WHERE name = ?1 \
                         AND subject = ?2 AND state <> 'superseded' ORDER BY id DESC LIMIT 1"
                    ),
                    params![MODES_NAME, MODES],
                    run_of,
                )
                .optional()?)
        })
    }

    /// Queues a run of the lesson `run.key` (ADR `lessons-prove-their-gain`),
    /// and supersedes its open run. Returns the new run.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn queue_lesson_run(&self, run: NewLessonRun<'_>, now_ms: i64) -> Result<i64, AgentError> {
        let name = lesson_name(run.key);
        self.write(|tx| {
            let meta = super::encode(run.meta)?;
            supersede_lesson_runs(tx, &name, now_ms)?;
            tx.execute(
                "INSERT INTO skill_eval_runs \
                 (subject, name, reason, evals, created_ms, trial_meta) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![LESSON, name, run.reason, run.evals, now_ms, meta],
            )?;
            Ok(tx.last_insert_rowid())
        })
    }

    /// Supersedes the open run of the lesson `key`. Returns how many runs
    /// it ended.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn cancel_lesson_runs(&self, key: &str, now_ms: i64) -> Result<u32, AgentError> {
        let name = lesson_name(key);
        self.write(|tx| supersede_lesson_runs(tx, &name, now_ms))
    }

    /// The runs of the lesson `key`, newest first, the superseded ones
    /// too.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn lesson_runs(&self, key: &str) -> Result<Vec<EvalRun>, AgentError> {
        let name = lesson_name(key);
        self.read(|conn| {
            let mut statement = conn.prepare(&format!(
                "SELECT {RUN_COLUMNS} FROM skill_eval_runs WHERE subject = ?1 AND name = ?2 \
                 ORDER BY id DESC"
            ))?;
            let rows = statement.query_map(params![LESSON, name], run_of)?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// The oldest run that waits.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn next_eval_run(&self) -> Result<Option<EvalRun>, AgentError> {
        self.read(|conn| {
            Ok(conn
                .query_row(
                    &format!(
                        "SELECT {RUN_COLUMNS} FROM skill_eval_runs WHERE state = 'queued' \
                         ORDER BY id LIMIT 1"
                    ),
                    [],
                    run_of,
                )
                .optional()?)
        })
    }

    /// The run `id`.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn eval_run(&self, id: i64) -> Result<Option<EvalRun>, AgentError> {
        self.read(|conn| {
            Ok(conn
                .query_row(
                    &format!("SELECT {RUN_COLUMNS} FROM skill_eval_runs WHERE id = ?1"),
                    params![id],
                    run_of,
                )
                .optional()?)
        })
    }

    /// Pins the run `id` to `basis`, the digest of the skills folder and
    /// the config that its trials run on. The first pin sets it, and the
    /// same basis again holds. A run with trials on another basis must not
    /// mix them with new ones: it ends `superseded`, keeps its trials for
    /// the cap and the spend, and a fresh run waits under `reason`. Returns
    /// whether the run goes on.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn pin_eval_run_basis(
        &self,
        id: i64,
        basis: &str,
        reason: &str,
        now_ms: i64,
    ) -> Result<bool, AgentError> {
        self.write(|tx| {
            let found: Option<(Option<String>, bool)> = tx
                .query_row(
                    "SELECT basis, EXISTS (SELECT 1 FROM skill_trials t WHERE t.run = r.id) \
                     FROM skill_eval_runs r WHERE id = ?1 AND state = 'running'",
                    params![id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;
            let Some((pinned, tried)) = found else {
                return Ok(false);
            };
            if pinned.as_deref() == Some(basis) {
                return Ok(true);
            }
            // A run with no trials yet, or from before the pin, takes the
            // basis that it runs on now.
            if pinned.is_none() || !tried {
                tx.execute(
                    "UPDATE skill_eval_runs SET basis = ?2 WHERE id = ?1",
                    params![id, basis],
                )?;
                return Ok(true);
            }
            tx.execute(
                "INSERT INTO skill_eval_runs \
                 (subject, draft, name, reason, evals, created_ms, trial_meta) \
                 SELECT subject, draft, name, ?2, evals, ?3, trial_meta FROM skill_eval_runs \
                 WHERE id = ?1",
                params![id, reason, now_ms],
            )?;
            tx.execute(
                "UPDATE skill_eval_runs SET state = 'superseded', finished_ms = ?2 WHERE id = ?1",
                params![id, now_ms],
            )?;
            Ok(false)
        })
    }

    /// Starts the queued run `id` with `trials` and `margin`. Returns
    /// whether it waited.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn start_eval_run(&self, id: i64, trials: u32, margin: u32) -> Result<bool, AgentError> {
        self.write(|tx| {
            Ok(tx.execute(
                "UPDATE skill_eval_runs SET state = 'running', trials = ?2, margin = ?3, \
                 note = NULL WHERE id = ?1 AND state = 'queued'",
                params![id, trials, margin],
            )? == 1)
        })
    }

    /// Records a trial of the running run `run`, with its model calls.
    /// Returns whether the run still runs. A trial that ends after its run
    /// was superseded is kept with its calls, so the daily cap and the
    /// spend count them, but it returns `false`: a superseded run never
    /// gets a verdict.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn record_skill_trial(
        &self,
        run: i64,
        trial: &Trial,
        usage: &[TrialUsage],
    ) -> Result<bool, AgentError> {
        self.write(|tx| {
            let state: Option<String> = tx
                .query_row(
                    "SELECT state FROM skill_eval_runs WHERE id = ?1",
                    params![run],
                    |row| row.get(0),
                )
                .optional()?;
            let running = match state.as_deref() {
                Some("running") => true,
                Some("superseded") => false,
                _ => return Ok(false),
            };
            tx.execute(
                "INSERT INTO skill_trials \
                 (run, case_no, arm, score, status, rounds, tokens, ms, started_ms, \
                 skill_load) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    run,
                    trial.case_no,
                    trial.arm.label(),
                    trial.score,
                    trial.status,
                    trial.rounds.map(count),
                    trial.tokens.map(count),
                    count(trial.ms),
                    trial.started_ms,
                    trial.skill_load.map(LoadObservation::label),
                ],
            )?;
            let id = tx.last_insert_rowid();
            for used in usage {
                tx.execute(
                    "INSERT INTO skill_trial_usage (trial, model, calls, input_tokens, \
                     output_tokens, cost_usd_micros, unpriced, at_ms) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    params![
                        id,
                        used.model,
                        count(used.calls),
                        count(used.input_tokens),
                        count(used.output_tokens),
                        count(used.cost_usd_micros),
                        count(used.unpriced),
                        trial.started_ms,
                    ],
                )?;
            }
            Ok(running)
        })
    }

    /// Puts the running run `id` back in the queue with `note`, such as at
    /// the daily cap. Its trials stay, so it goes on where it stopped.
    /// Returns whether it ran.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn pause_eval_run(&self, id: i64, note: &str) -> Result<bool, AgentError> {
        self.write(|tx| {
            Ok(tx.execute(
                "UPDATE skill_eval_runs SET state = 'queued', note = ?2 \
                 WHERE id = ?1 AND state = 'running'",
                params![id, note],
            )? == 1)
        })
    }

    /// Ends the queued run `id` as `off`: the owner turned the evals off.
    /// Returns whether it waited.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn skip_eval_run(&self, id: i64, now_ms: i64) -> Result<bool, AgentError> {
        self.write(|tx| {
            Ok(tx.execute(
                "UPDATE skill_eval_runs SET state = 'off', note = 'the evals are off', \
                 finished_ms = ?2 WHERE id = ?1 AND state = 'queued'",
                params![id, now_ms],
            )? == 1)
        })
    }

    /// Puts each running run back in the queue: a daemon that stopped
    /// left them. Their trials stay. Returns how many.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn requeue_running_eval_runs(&self) -> Result<u32, AgentError> {
        self.write(|tx| {
            let n = tx.execute(
                "UPDATE skill_eval_runs SET state = 'queued' WHERE state = 'running'",
                [],
            )?;
            Ok(u32::try_from(n).unwrap_or(u32::MAX))
        })
    }

    /// Ends the running run `id`. A `no_gain` run of a draft closes the
    /// draft as `no_gain`. The oldest finished runs past
    /// [`MAX_LOGGED_RUNS`] go. Returns whether it ran.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn finish_eval_run(
        &self,
        id: i64,
        ending: Ending<'_>,
        now_ms: i64,
    ) -> Result<bool, AgentError> {
        self.write(|tx| {
            let ended = tx.execute(
                "UPDATE skill_eval_runs SET state = ?2, with_mean = ?3, without_mean = ?4, \
                 note = ?5, finished_ms = ?6 WHERE id = ?1 AND state = 'running'",
                params![
                    id,
                    ending.state,
                    ending.with_mean,
                    ending.without_mean,
                    ending.note,
                    now_ms
                ],
            )? == 1;
            if !ended {
                return Ok(false);
            }
            // A gain of a kept skill validates it on the model of the run.
            if ending.state == "gain" {
                tx.execute(
                    "UPDATE skill_evals SET \
                     validated_model = (SELECT model FROM skill_eval_runs WHERE id = ?1), \
                     validated_evals = (SELECT evals FROM skill_eval_runs WHERE id = ?1), \
                     validated_text = COALESCE((SELECT text_digest FROM skill_eval_runs \
                                                WHERE id = ?1), ''), \
                     validated_ms = ?3 \
                     WHERE name = (SELECT name FROM skill_eval_runs \
                                   WHERE id = ?1 AND subject = ?2 AND model IS NOT NULL)",
                    params![id, SKILL, now_ms],
                )?;
            }
            if ending.state == "no_gain" {
                tx.execute(
                    "UPDATE skill_drafts SET status = 'no_gain' WHERE status = 'draft' \
                     AND id = (SELECT draft FROM skill_eval_runs WHERE id = ?1 AND subject = ?2)",
                    params![id, DRAFT],
                )?;
                // An edit of the metaskill is marked, and the owner may
                // still accept it (ADR `a-metaskill-writes-the-skill`).
                tx.execute(
                    "UPDATE metaskill_edits SET status = 'no_gain' WHERE status = 'draft' \
                     AND 'metaskill:' || id = (SELECT name FROM skill_eval_runs \
                                              WHERE id = ?1 AND subject = ?2)",
                    params![id, crate::metaskill_edits::METASKILL],
                )?;
            }
            let cutoff: Option<i64> = tx
                .query_row(
                    "SELECT id FROM skill_eval_runs WHERE finished_ms IS NOT NULL \
                     ORDER BY id DESC LIMIT 1 OFFSET ?1",
                    params![MAX_LOGGED_RUNS],
                    |row| row.get(0),
                )
                .optional()?;
            if let Some(cutoff) = cutoff {
                // The newest verdict of a draft that waits and of a kept
                // skill stays, however many runs came after it: the owner
                // still decides on it.
                let old = format!(
                    "SELECT id FROM skill_eval_runs WHERE id <= ?1 AND finished_ms IS NOT NULL \
                     AND id NOT IN ({STANDING_RUNS}) AND id NOT IN ({KEPT_RUNS}) \
                     AND id NOT IN ({STANDING_EDITS}) AND id NOT IN ({STANDING_MODES}) \
                     AND id NOT IN ({STANDING_LESSONS})"
                );
                tx.execute(
                    &format!(
                        "DELETE FROM skill_trial_usage WHERE trial IN \
                         (SELECT id FROM skill_trials WHERE run IN ({old}))"
                    ),
                    params![cutoff],
                )?;
                tx.execute(
                    &format!("DELETE FROM skill_trials WHERE run IN ({old})"),
                    params![cutoff],
                )?;
                tx.execute(
                    &format!("DELETE FROM skill_eval_runs WHERE id IN ({old})"),
                    params![cutoff],
                )?;
            }
            Ok(true)
        })
    }

    /// The trials of the run `run`, in order.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn eval_run_trials(&self, run: i64) -> Result<Vec<Trial>, AgentError> {
        self.read(|conn| {
            let mut statement = conn.prepare(&format!(
                "SELECT {TRIAL_COLUMNS} FROM skill_trials WHERE run = ?1 \
                 ORDER BY case_no, arm, id"
            ))?;
            let rows = statement.query_map(params![run], trial_of)?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// The trials that started at or after `since_ms`, for the daily cap.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn skill_trials_since(&self, since_ms: i64) -> Result<u32, AgentError> {
        self.read(|conn| {
            let n: i64 = conn.query_row(
                "SELECT COUNT(*) FROM skill_trials WHERE started_ms >= ?1",
                params![since_ms],
                |row| row.get(0),
            )?;
            Ok(u32::try_from(n).unwrap_or(u32::MAX))
        })
    }

    /// The newest `limit` runs that are not superseded, newest first.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn eval_runs(&self, limit: i64) -> Result<Vec<EvalRun>, AgentError> {
        self.read(|conn| {
            let mut statement = conn.prepare(&format!(
                "SELECT {RUN_COLUMNS} FROM skill_eval_runs WHERE state <> 'superseded' \
                 ORDER BY id DESC LIMIT ?1"
            ))?;
            let rows = statement.query_map(params![limit], run_of)?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// The newest run of each skill that keeps evals, newest first. A skill
    /// with no run of its own has the run of the draft that the owner
    /// accepted. The log of [`Self::eval_runs`] is bounded, so a page
    /// adds these to keep each kept skill's verdict in view.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn kept_skill_runs(&self) -> Result<Vec<EvalRun>, AgentError> {
        self.read(|conn| {
            let mut statement = conn.prepare(&format!(
                "SELECT {RUN_COLUMNS} FROM skill_eval_runs WHERE id IN ({KEPT_RUNS}) \
                 ORDER BY id DESC"
            ))?;
            let rows = statement.query_map([], run_of)?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// The newest run of the draft `draft` that is not superseded.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn draft_eval_run(&self, draft: i64) -> Result<Option<EvalRun>, AgentError> {
        self.read(|conn| {
            Ok(conn
                .query_row(
                    &format!(
                        "SELECT {RUN_COLUMNS} FROM skill_eval_runs \
                         WHERE draft = ?1 AND state <> 'superseded' ORDER BY id DESC LIMIT 1"
                    ),
                    params![draft],
                    run_of,
                )
                .optional()?)
        })
    }

    /// How often the gate fired: the finished runs of drafts that ended
    /// `no_gain`, and the finished runs of drafts.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn eval_gate_counts(&self) -> Result<(u32, u32), AgentError> {
        self.read(|conn| {
            let (fired, finished): (i64, i64) = conn.query_row(
                "SELECT COALESCE(SUM(state = 'no_gain'), 0), COUNT(*) FROM skill_eval_runs \
                 WHERE subject = ?1 AND state IN ('gain', 'no_gain', 'unmeasured')",
                params![DRAFT],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            let small = |n: i64| u32::try_from(n).unwrap_or(u32::MAX);
            Ok((small(fired), small(finished)))
        })
    }

    /// Records the model that the trials of the running run `id` measure,
    /// and the digest of the skill text of its `with` arm. A gain of the
    /// run validates that text on that model.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn set_eval_run_model(
        &self,
        id: i64,
        model: &str,
        text_digest: &str,
    ) -> Result<(), AgentError> {
        self.write(|tx| {
            tx.execute(
                "UPDATE skill_eval_runs SET model = ?2, text_digest = ?3 WHERE id = ?1",
                params![id, model, text_digest],
            )?;
            Ok(())
        })
    }

    /// Records the cases from real messages, as JSON, that the running run
    /// `id` scores after its own.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn set_eval_run_session_evals(&self, id: i64, evals: &str) -> Result<(), AgentError> {
        self.write(|tx| {
            tx.execute(
                "UPDATE skill_eval_runs SET session_evals = ?2 WHERE id = ?1",
                params![id, evals],
            )?;
            Ok(())
        })
    }

    /// Records which cases show the gain of the run `id`.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn set_eval_run_evidence(&self, id: i64, evidence: &str) -> Result<(), AgentError> {
        self.write(|tx| {
            tx.execute(
                "UPDATE skill_eval_runs SET evidence = ?2 WHERE id = ?1",
                params![id, evidence],
            )?;
            Ok(())
        })
    }

    /// The evals that the accepted skills keep, by name.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn kept_skill_evals(&self) -> Result<Vec<KeptEvals>, AgentError> {
        self.read(|conn| {
            let mut statement = conn.prepare(
                "SELECT name, null_hypothesis, evals, kept_ms, validated_model, validated_evals, \
                 validated_ms, validated_text FROM skill_evals ORDER BY name",
            )?;
            let rows = statement.query_map([], |row| {
                let model: String = row.get(4)?;
                let at_ms: Option<i64> = row.get(6)?;
                Ok(KeptEvals {
                    name: row.get(0)?,
                    null_hypothesis: row.get(1)?,
                    evals: row.get(2)?,
                    kept_ms: row.get(3)?,
                    validated: at_ms.filter(|_| !model.is_empty()).map(|at_ms| Validated {
                        model,
                        evals: row.get(5).unwrap_or_default(),
                        at_ms,
                        text: row.get(7).unwrap_or_default(),
                    }),
                })
            })?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// The value of `key` that the evals keep, such as the model that the
    /// last runs used.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn skill_evals_meta(&self, key: &str) -> Result<Option<String>, AgentError> {
        self.read(|conn| {
            Ok(conn
                .query_row(
                    "SELECT value FROM skill_evals_meta WHERE key = ?1",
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
    pub fn set_skill_evals_meta(&self, key: &str, value: &str) -> Result<(), AgentError> {
        self.write(|tx| {
            tx.execute(
                "INSERT INTO skill_evals_meta (key, value) VALUES (?1, ?2) \
                 ON CONFLICT (key) DO UPDATE SET value = excluded.value",
                params![key, value],
            )?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skill_drafts::DraftEvals;

    const CASES: &str = r#"[{"task":"t","checks":[{"contains":"x"}]}]"#;

    fn evals() -> DraftEvals<'static> {
        DraftEvals {
            null_hypothesis: "I searched by hand.",
            evals: CASES,
        }
    }

    fn trial(case_no: u32, arm: Arm, score: u32, started_ms: i64) -> Trial {
        Trial {
            case_no,
            arm,
            score,
            status: 0,
            rounds: Some(2),
            tokens: Some(100),
            ms: 50,
            started_ms,
            skill_load: None,
        }
    }

    fn gain() -> Ending<'static> {
        Ending {
            state: "gain",
            with_mean: Some(1000),
            without_mean: Some(500),
            note: None,
        }
    }

    fn lesson_meta() -> TrialMeta {
        TrialMeta {
            null_hypothesis: String::from("I registered the library after the first part."),
            with: BTreeMap::from([(String::from("zerg.dev/arm"), String::from("w.sig"))]),
            without: BTreeMap::from([(String::from("zerg.dev/arm"), String::from("o.sig"))]),
        }
    }

    fn lesson<'a>(key: &'a str, meta: &'a TrialMeta) -> NewLessonRun<'a> {
        NewLessonRun {
            key,
            reason: "zerg asked",
            evals: CASES,
            meta,
        }
    }

    /// ADR `lessons-prove-their-gain`: a lesson run keeps its metas, a new
    /// run of the same lesson supersedes the open one, and a cancel ends it.
    #[test]
    fn a_lesson_run_keeps_its_metas_and_a_new_one_supersedes_it() {
        let meta = lesson_meta();
        let stores = SqliteStores::open_in_memory().unwrap();
        let first = stores
            .queue_lesson_run(lesson("register-first", &meta), 10)
            .unwrap();
        let run = stores.next_eval_run().unwrap().unwrap();
        assert_eq!(run.id, first);
        assert_eq!(run.subject, LESSON);
        assert_eq!(run.name, "lesson:register-first");
        assert_eq!(run.draft, None);
        assert_eq!(run.reason, "zerg asked");
        assert_eq!(run.evals, CASES);
        assert_eq!(run.trial_meta.as_ref(), Some(&meta));
        assert_eq!(
            run.trial_meta.as_ref().unwrap().of(Arm::With)["zerg.dev/arm"],
            "w.sig"
        );
        // Another lesson does not touch it.
        let other = stores.queue_lesson_run(lesson("other", &meta), 11).unwrap();
        let second = stores
            .queue_lesson_run(lesson("register-first", &meta), 12)
            .unwrap();
        let runs = stores.lesson_runs("register-first").unwrap();
        assert_eq!(
            runs.iter()
                .map(|run| (run.id, run.state.as_str()))
                .collect::<Vec<_>>(),
            [(second, "queued"), (first, "superseded")]
        );
        assert_eq!(stores.lesson_runs("other").unwrap()[0].id, other);
        assert_eq!(stores.cancel_lesson_runs("register-first", 13).unwrap(), 1);
        assert_eq!(stores.cancel_lesson_runs("register-first", 14).unwrap(), 0);
        assert_eq!(
            stores.lesson_runs("register-first").unwrap()[0].state,
            "superseded"
        );
        assert_eq!(stores.lesson_runs("nobody").unwrap(), []);
        assert_eq!(stores.next_eval_run().unwrap().unwrap().id, other);
    }

    /// ADR `lessons-prove-their-gain`: a lesson run that starts again, on a
    /// new model or a new basis, keeps the metas of its arms.
    #[test]
    fn a_restarted_lesson_run_keeps_its_metas() {
        let meta = lesson_meta();
        let stores = SqliteStores::open_in_memory().unwrap();
        let id = stores.queue_lesson_run(lesson("l", &meta), 10).unwrap();
        assert!(stores.start_eval_run(id, 5, 200).unwrap());
        stores
            .record_skill_trial(id, &trial(0, Arm::With, 1000, 11), &[])
            .unwrap();
        assert_eq!(
            stores.restart_open_eval_runs("model changed", 12).unwrap(),
            1
        );
        let restarted = stores.next_eval_run().unwrap().unwrap();
        assert_ne!(restarted.id, id);
        assert_eq!(restarted.trial_meta.as_ref(), Some(&meta));
        assert!(stores.start_eval_run(restarted.id, 5, 200).unwrap());
        assert!(
            stores
                .pin_eval_run_basis(restarted.id, "a", "basis", 13)
                .unwrap()
        );
        stores
            .record_skill_trial(restarted.id, &trial(0, Arm::With, 1000, 14), &[])
            .unwrap();
        assert!(
            !stores
                .pin_eval_run_basis(restarted.id, "b", "basis", 15)
                .unwrap()
        );
        let fresh = stores.next_eval_run().unwrap().unwrap();
        assert_eq!(fresh.reason, "basis");
        assert_eq!(fresh.trial_meta.as_ref(), Some(&meta));
        // A pause and a requeue keep the run itself.
        assert!(stores.start_eval_run(fresh.id, 5, 200).unwrap());
        assert!(stores.pause_eval_run(fresh.id, "cap").unwrap());
        assert_eq!(
            stores
                .eval_run(fresh.id)
                .unwrap()
                .unwrap()
                .trial_meta
                .as_ref(),
            Some(&meta)
        );
    }

    /// ADR `lessons-prove-their-gain`: the newest verdict of each lesson
    /// stays past the bound of the log.
    #[test]
    fn the_newest_lesson_run_stays_past_the_log_bound() {
        let meta = lesson_meta();
        let stores = SqliteStores::open_in_memory().unwrap();
        let id = stores.queue_lesson_run(lesson("kept", &meta), 1).unwrap();
        assert!(stores.start_eval_run(id, 5, 50).unwrap());
        assert!(stores.finish_eval_run(id, gain(), 2).unwrap());
        for at in 0..=MAX_LOGGED_RUNS {
            let (next, _) = stores.queue_mode_comparison(CASES, 10 + at).unwrap();
            assert!(stores.skip_eval_run(next, 10 + at).unwrap());
        }
        let (last, _) = stores.queue_mode_comparison(CASES, 9_000).unwrap();
        assert!(stores.start_eval_run(last, 5, 50).unwrap());
        assert!(stores.finish_eval_run(last, gain(), 9_001).unwrap());
        assert_eq!(stores.lesson_runs("kept").unwrap()[0].id, id);
    }

    /// Version 35: a file of version 34 gains the column of the lesson
    /// metas, and its old runs have none.
    #[test]
    fn a_version_34_file_gains_the_lesson_metas() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("memory.db");
        {
            let conn = rusqlite::Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE skill_eval_runs (
                    id INTEGER PRIMARY KEY AUTOINCREMENT, subject TEXT NOT NULL,
                    draft INTEGER, name TEXT NOT NULL, reason TEXT NOT NULL,
                    evals TEXT NOT NULL, state TEXT NOT NULL DEFAULT 'queued',
                    trials INTEGER NOT NULL DEFAULT 0, margin INTEGER NOT NULL DEFAULT 0,
                    with_mean INTEGER, without_mean INTEGER, note TEXT,
                    created_ms INTEGER NOT NULL, finished_ms INTEGER, basis TEXT,
                    model TEXT, text_digest TEXT
                );
                INSERT INTO skill_eval_runs (subject, name, reason, evals, created_ms)
                    VALUES ('skill', 'deploy', 'owner', '[]', 1);",
            )
            .unwrap();
            conn.pragma_update(None, "user_version", 34).unwrap();
        }
        let meta = lesson_meta();
        let stores = SqliteStores::open(&path).unwrap();
        assert_eq!(stores.next_eval_run().unwrap().unwrap().trial_meta, None);
        let id = stores.queue_lesson_run(lesson("l", &meta), 2).unwrap();
        assert_eq!(
            stores.eval_run(id).unwrap().unwrap().trial_meta.as_ref(),
            Some(&meta)
        );
    }

    /// ADR `a-trial-says-whether-it-loaded-the-skill`: each observation
    /// comes back, and an unknown one makes no claim.
    #[test]
    fn a_trial_keeps_whether_it_loaded_the_skill() {
        let stores = SqliteStores::open_in_memory().unwrap();
        stores
            .add_skill_draft("k", "deploy", "Ship.", "1. Build.", evals(), 10)
            .unwrap();
        let run = stores.next_eval_run().unwrap().unwrap();
        assert!(stores.start_eval_run(run.id, 5, 200).unwrap());
        let all = [
            Some(LoadObservation::NotSeen),
            Some(LoadObservation::Requested),
            Some(LoadObservation::Succeeded),
            None,
        ];
        for skill_load in all {
            let trial = Trial {
                skill_load,
                ..trial(0, Arm::With, 500, 20)
            };
            assert!(stores.record_skill_trial(run.id, &trial, &[]).unwrap());
        }
        let read = |stores: &SqliteStores| -> Vec<Option<LoadObservation>> {
            stores
                .eval_run_trials(run.id)
                .unwrap()
                .iter()
                .map(|trial| trial.skill_load)
                .collect()
        };
        assert_eq!(read(&stores), all);
        stores
            .write(|tx| Ok(tx.execute("UPDATE skill_trials SET skill_load = 'later'", [])?))
            .unwrap();
        assert_eq!(read(&stores), [None; 4], "a word of a later build");
    }

    /// A file from before version 40 gains the column, and its trials
    /// make no claim.
    #[test]
    fn a_trial_of_an_older_file_has_no_load() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("memory.db");
        {
            let conn = rusqlite::Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE skill_trials (
                    id INTEGER PRIMARY KEY AUTOINCREMENT, run INTEGER NOT NULL,
                    case_no INTEGER NOT NULL, arm TEXT NOT NULL, score INTEGER NOT NULL,
                    status INTEGER NOT NULL, rounds INTEGER, tokens INTEGER,
                    ms INTEGER NOT NULL, started_ms INTEGER NOT NULL
                );
                INSERT INTO skill_trials (run, case_no, arm, score, status, ms, started_ms)
                    VALUES (1, 0, 'with', 500, 0, 7, 9);",
            )
            .unwrap();
            conn.pragma_update(None, "user_version", 39).unwrap();
        }
        let stores = SqliteStores::open(&path).unwrap();
        let trials = stores.eval_run_trials(1).unwrap();
        assert_eq!(trials.len(), 1);
        assert_eq!((trials[0].score, trials[0].skill_load), (500, None));
    }

    /// ADR `a-metaskill-writes-the-skill`, step 4: one comparison is open
    /// at a time, and the newest one stays past the log bound.
    #[test]
    fn a_comparison_of_the_modes_is_queued_once_and_kept() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let (id, queued) = stores.queue_mode_comparison(CASES, 1).unwrap();
        assert!(queued);
        assert_eq!(stores.queue_mode_comparison(CASES, 2).unwrap(), (id, false));
        let run = stores.next_eval_run().unwrap().unwrap();
        assert_eq!((run.id, run.subject.as_str()), (id, MODES));
        assert_eq!(run.name, MODES_NAME);
        assert!(stores.start_eval_run(id, 5, 50).unwrap());
        assert!(stores.finish_eval_run(id, gain(), 3).unwrap());
        // Past the bound of the log, the newest comparison stays.
        for at in 0..=MAX_LOGGED_RUNS {
            let (next, _) = stores.queue_mode_comparison(CASES, 10 + at).unwrap();
            assert!(stores.skip_eval_run(next, 10 + at).unwrap());
        }
        let (last, queued) = stores.queue_mode_comparison(CASES, 9_000).unwrap();
        assert!(queued);
        assert!(stores.start_eval_run(last, 5, 50).unwrap());
        assert!(stores.finish_eval_run(last, gain(), 9_001).unwrap());
        assert_eq!(stores.mode_comparison().unwrap().unwrap().id, last);
        assert!(stores.eval_run(id).unwrap().is_none());
    }

    #[test]
    fn a_draft_queues_a_run_with_its_evals() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let draft = stores
            .add_skill_draft("k", "deploy", "Ship.", "1. Build.", evals(), 10)
            .unwrap();
        let found = stores.skill_draft(draft).unwrap().unwrap();
        assert_eq!(found.null_hypothesis, "I searched by hand.");
        assert_eq!(found.evals, CASES);
        let run = stores.next_eval_run().unwrap().unwrap();
        assert_eq!(run.draft, Some(draft));
        assert_eq!(run.subject, DRAFT);
        assert_eq!(run.reason, DRAFTED);
        assert_eq!(run.evals, CASES);
        assert!(run.is_open());
    }

    #[test]
    fn a_revision_supersedes_the_open_run_and_its_late_trials() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let draft = stores
            .add_skill_draft("k1", "deploy", "Ship.", "1. Build.", evals(), 10)
            .unwrap();
        let first = stores.next_eval_run().unwrap().unwrap();
        assert!(stores.start_eval_run(first.id, 5, 200).unwrap());
        stores
            .add_skill_draft("k2", "deploy", "Ship, then tag.", "1. Tag.", evals(), 20)
            .unwrap();
        let used = TrialUsage {
            model: String::from("m"),
            calls: 2,
            input_tokens: 10,
            output_tokens: 5,
            cost_usd_micros: 300,
            unpriced: 0,
        };
        assert!(
            !stores
                .record_skill_trial(first.id, &trial(0, Arm::With, 1000, 21), &[used])
                .unwrap(),
            "a trial of old text never counts"
        );
        // Its calls were paid for, so the cap and the spend still count it.
        assert_eq!(stores.skill_trials_since(0).unwrap(), 1);
        assert_eq!(
            stores
                .off_ledger_spend(&[crate::off_ledger::SKILL_EVALS], 0)
                .unwrap()[0]
                .1
                .calls,
            2
        );
        assert!(!stores.finish_eval_run(first.id, gain(), 22).unwrap());
        let second = stores.next_eval_run().unwrap().unwrap();
        assert_ne!(second.id, first.id);
        assert_eq!(stores.draft_eval_run(draft).unwrap().unwrap().id, second.id);
    }

    // Regression: a variant that found no gain as a revision may still gain
    // as a skill of its own, so the owner may keep it apart from the log.
    #[test]
    fn a_no_gain_variant_may_be_kept_apart_and_measured_again() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let draft = stores
            .add_shaped_skill_draft(
                "k",
                "deploy",
                "Ship.",
                "1. Build.",
                evals(),
                crate::skill_drafts::DraftShape {
                    record: "{}",
                    trace: "[]",
                    variant_of: "deploy",
                    proposed_name: "ship-site",
                    merge_of: "",
                    scope: "",
                },
                10,
            )
            .unwrap();
        let run = stores.next_eval_run().unwrap().unwrap();
        assert!(stores.start_eval_run(run.id, 5, 200).unwrap());
        let ending = Ending {
            state: "no_gain",
            with_mean: Some(0),
            without_mean: Some(1000),
            note: None,
        };
        assert!(stores.finish_eval_run(run.id, ending, 12).unwrap());
        assert_eq!(
            stores.eval_runs(10).unwrap()[0].keeps_apart_as.as_deref(),
            Some("ship-site")
        );
        assert_eq!(
            stores.keep_skill_variant_apart(draft, &[], 13).unwrap(),
            crate::skill_drafts::KeepApart::Kept("ship-site".to_owned())
        );
        let waiting = stores.skill_drafts().unwrap();
        assert_eq!(waiting.len(), 1, "it waits again");
        assert_eq!(waiting[0].name, "ship-site");
        let again = stores.draft_eval_run(draft).unwrap().unwrap();
        assert_eq!(again.state, "queued");
        assert_eq!(again.keeps_apart_as, None);
    }

    #[test]
    fn a_no_gain_closes_the_draft_into_the_log() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let draft = stores
            .add_skill_draft("k", "deploy", "Ship.", "1. Build.", evals(), 10)
            .unwrap();
        let run = stores.next_eval_run().unwrap().unwrap();
        assert!(stores.start_eval_run(run.id, 5, 200).unwrap());
        assert!(
            stores
                .record_skill_trial(run.id, &trial(0, Arm::Without, 1000, 11), &[])
                .unwrap()
        );
        let ending = Ending {
            state: "no_gain",
            with_mean: Some(0),
            without_mean: Some(1000),
            note: None,
        };
        assert!(stores.finish_eval_run(run.id, ending, 12).unwrap());
        assert_eq!(stores.skill_drafts().unwrap(), [], "the slot is free");
        let (found, status) = stores.skill_draft_any(draft).unwrap().unwrap();
        assert_eq!(status, "no_gain");
        assert_eq!(found.name, "deploy");
        assert_eq!(stores.eval_gate_counts().unwrap(), (1, 1));
        assert_eq!(stores.eval_runs(10).unwrap()[0].state, "no_gain");
        assert_eq!(stores.eval_run_trials(run.id).unwrap().len(), 1);
        // The owner may still accept it, and the skill keeps its evals.
        assert_eq!(
            stores.eval_runs(10).unwrap()[0].draft_status.as_deref(),
            Some("no_gain")
        );
        assert!(stores.accept_skill_draft(draft, 13).unwrap());
        // The run of an accepted draft says so, so a page counts it for the
        // skill and not a rejected revision.
        assert_eq!(
            stores.eval_runs(10).unwrap()[0].draft_status.as_deref(),
            Some("accepted")
        );
        let kept = stores.kept_skill_evals().unwrap();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].name, "deploy");
        assert_eq!(kept[0].evals, CASES);
    }

    #[test]
    fn a_gain_leaves_the_draft_for_the_owner() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let draft = stores
            .add_skill_draft("k", "deploy", "Ship.", "1. Build.", evals(), 10)
            .unwrap();
        let run = stores.next_eval_run().unwrap().unwrap();
        assert!(stores.start_eval_run(run.id, 5, 200).unwrap());
        assert!(stores.finish_eval_run(run.id, gain(), 12).unwrap());
        assert_eq!(stores.skill_drafts().unwrap().len(), 1);
        let ended = stores.draft_eval_run(draft).unwrap().unwrap();
        assert_eq!(ended.state, "gain");
        assert_eq!(ended.with_mean, Some(1000));
        assert_eq!(ended.finished_ms, Some(12));
        assert_eq!(stores.next_eval_run().unwrap(), None);
    }

    #[test]
    fn a_paused_run_keeps_its_trials_and_a_restart_requeues() {
        let stores = SqliteStores::open_in_memory().unwrap();
        stores
            .add_skill_draft("k", "deploy", "Ship.", "1. Build.", evals(), 10)
            .unwrap();
        let run = stores.next_eval_run().unwrap().unwrap();
        assert!(stores.start_eval_run(run.id, 5, 200).unwrap());
        stores
            .record_skill_trial(run.id, &trial(0, Arm::With, 1000, 11), &[])
            .unwrap();
        assert!(stores.pause_eval_run(run.id, "the daily cap").unwrap());
        let waiting = stores.next_eval_run().unwrap().unwrap();
        assert_eq!(waiting.note.as_deref(), Some("the daily cap"));
        assert!(stores.start_eval_run(run.id, 5, 200).unwrap());
        assert_eq!(stores.requeue_running_eval_runs().unwrap(), 1);
        assert_eq!(stores.eval_run_trials(run.id).unwrap().len(), 1);
    }

    /// ADR `skills-consolidate-before-accept`, step 4: a kept skill names
    /// the model and the cases that last showed its gain.
    #[test]
    fn a_gain_validates_the_kept_skill_on_its_model() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let finish = |model: &str, ending: Ending<'_>, at: i64| {
            let run = stores.next_eval_run().unwrap().unwrap();
            assert!(stores.start_eval_run(run.id, 5, 200).unwrap());
            stores.set_eval_run_model(run.id, model, "t1").unwrap();
            assert!(stores.finish_eval_run(run.id, ending, at).unwrap());
        };
        let validated = || {
            stores.kept_skill_evals().unwrap()[0]
                .validated
                .as_ref()
                .map(|validated| (validated.model.clone(), validated.at_ms))
        };
        let draft = stores
            .add_skill_draft("k", "deploy", "Ship.", "1. Build.", evals(), 10)
            .unwrap();
        finish("m1", gain(), 11);
        assert!(stores.accept_skill_draft(draft, 12).unwrap());
        assert_eq!(validated(), Some((String::from("m1"), 11)));
        let kept = &stores.kept_skill_evals().unwrap()[0];
        assert_eq!(kept.validated.as_ref().unwrap().evals, kept.evals);
        assert_eq!(kept.validated.as_ref().unwrap().text, "t1");

        // A re-run on a new model that shows the gain validates it there.
        stores
            .queue_skill_reruns(Some("deploy"), "model changed", 20)
            .unwrap();
        finish("m2", gain(), 21);
        assert_eq!(validated(), Some((String::from("m2"), 21)));
        // One that does not keeps the old validation, so the skill reads
        // as not validated on the new model.
        stores
            .queue_skill_reruns(Some("deploy"), "model changed", 30)
            .unwrap();
        let no_gain = Ending {
            state: "no_gain",
            ..gain()
        };
        finish("m3", no_gain, 31);
        assert_eq!(validated(), Some((String::from("m2"), 21)));

        // A revision accepted with no gain of its own drops the validation
        // of the text that it replaces.
        let revision = stores
            .add_skill_draft("r", "deploy", "Ship.", "1. Build. 2. Test.", evals(), 40)
            .unwrap();
        let run = stores.next_eval_run().unwrap().unwrap();
        assert!(stores.start_eval_run(run.id, 5, 200).unwrap());
        assert!(stores.finish_eval_run(run.id, gain(), 41).unwrap());
        assert!(stores.accept_skill_draft(revision, 42).unwrap());
        assert_eq!(validated(), None, "a gain with no model validates nothing");

        // A new text of the owner drops the validation and keeps the evals.
        stores
            .queue_skill_reruns(Some("deploy"), "model changed", 50)
            .unwrap();
        finish("m4", gain(), 51);
        assert_eq!(validated(), Some((String::from("m4"), 51)));
        assert!(stores.forget_skill_validation("deploy").unwrap());
        assert_eq!(validated(), None);
        assert!(!stores.forget_skill_validation("deploy").unwrap());
        assert_eq!(stores.kept_skill_evals().unwrap().len(), 1);
    }

    /// A gain of an older revision of a draft, or one that a later no-gain
    /// follows, never validates the text that the owner accepts.
    #[test]
    fn only_the_last_verdict_of_the_current_text_validates() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let finish = |model: &str, ending: Ending<'_>, at: i64| {
            let run = stores.next_eval_run().unwrap().unwrap();
            assert!(stores.start_eval_run(run.id, 5, 200).unwrap());
            stores.set_eval_run_model(run.id, model, "t1").unwrap();
            assert!(stores.finish_eval_run(run.id, ending, at).unwrap());
        };
        let validated = || {
            stores.kept_skill_evals().unwrap()[0]
                .validated
                .as_ref()
                .map(|validated| validated.model.clone())
        };
        let no_gain = || Ending {
            state: "no_gain",
            ..gain()
        };
        let draft = stores
            .add_skill_draft("k1", "deploy", "Ship.", "1. Build.", evals(), 10)
            .unwrap();
        finish("m1", gain(), 11);
        // The revision keeps the id of the draft, and its run shows no gain.
        let revised = stores
            .add_skill_draft("k2", "deploy", "Ship.", "1. Build. 2. Ship.", evals(), 20)
            .unwrap();
        assert_eq!(revised, draft);
        finish("m1", no_gain(), 21);
        assert!(stores.accept_skill_draft(draft, 22).unwrap());
        assert_eq!(validated(), None);

        // A revision whose run has not ended yet is not validated by the
        // gain of the text before it.
        let other = stores
            .add_skill_draft("k3", "digest", "Sum.", "1. Read.", evals(), 30)
            .unwrap();
        finish("m1", gain(), 31);
        stores
            .add_skill_draft("k4", "digest", "Sum.", "1. Read. 2. Sum.", evals(), 40)
            .unwrap();
        assert!(stores.accept_skill_draft(other, 41).unwrap());
        let digest = stores
            .kept_skill_evals()
            .unwrap()
            .into_iter()
            .find(|kept| kept.name == "digest")
            .unwrap();
        assert!(digest.validated.is_none());
    }

    #[test]
    fn a_model_change_restarts_only_the_runs_that_have_trials() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let measured = stores
            .add_skill_draft("k", "deploy", "Ship.", "1. Build.", evals(), 10)
            .unwrap();
        stores
            .add_skill_draft("j", "digest", "Sum up.", "1. Read.", evals(), 10)
            .unwrap();
        let run = stores.next_eval_run().unwrap().unwrap();
        assert!(stores.start_eval_run(run.id, 5, 200).unwrap());
        stores
            .record_skill_trial(run.id, &trial(0, Arm::With, 1000, 11), &[])
            .unwrap();
        assert!(stores.pause_eval_run(run.id, "the daily cap").unwrap());

        assert_eq!(
            stores.restart_open_eval_runs("model changed", 20).unwrap(),
            1
        );
        // The old run ends with its trial, which the daily cap still counts.
        assert_eq!(
            stores.eval_run(run.id).unwrap().unwrap().state,
            "superseded"
        );
        assert_eq!(stores.skill_trials_since(0).unwrap(), 1);
        // A fresh run of the same draft waits, with no trials.
        let fresh = stores.draft_eval_run(measured).unwrap().unwrap();
        assert_ne!(fresh.id, run.id);
        assert_eq!(
            (fresh.state.as_str(), fresh.reason.as_str()),
            ("queued", "model changed")
        );
        assert_eq!(stores.eval_run_trials(fresh.id).unwrap(), []);
        assert_eq!(fresh.draft_status.as_deref(), Some("draft"));
        // A run with no trials yet needs no restart.
        assert_eq!(
            stores.restart_open_eval_runs("model changed", 21).unwrap(),
            0
        );
    }

    #[test]
    fn a_run_with_the_evals_off_ends_off() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let draft = stores
            .add_skill_draft("k", "deploy", "Ship.", "1. Build.", evals(), 10)
            .unwrap();
        let run = stores.next_eval_run().unwrap().unwrap();
        assert!(stores.skip_eval_run(run.id, 11).unwrap());
        assert!(!stores.skip_eval_run(run.id, 12).unwrap());
        assert_eq!(stores.draft_eval_run(draft).unwrap().unwrap().state, "off");
        assert_eq!(stores.skill_drafts().unwrap().len(), 1);
    }

    #[test]
    fn a_decline_supersedes_the_open_run() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let draft = stores
            .add_skill_draft("k", "deploy", "Ship.", "1. Build.", evals(), 10)
            .unwrap();
        assert!(stores.close_skill_draft(draft, false).unwrap());
        assert_eq!(stores.next_eval_run().unwrap(), None);
    }

    #[test]
    fn a_rerun_queues_each_kept_skill_once() {
        let stores = SqliteStores::open_in_memory().unwrap();
        for (key, name) in [("a", "deploy"), ("b", "triage")] {
            let draft = stores
                .add_skill_draft(key, name, "d.", "b.", evals(), 10)
                .unwrap();
            assert!(stores.accept_skill_draft(draft, 11).unwrap());
        }
        assert_eq!(stores.next_eval_run().unwrap(), None);
        assert_eq!(
            stores
                .queue_skill_reruns(None, "model changed", 20)
                .unwrap(),
            2
        );
        assert_eq!(
            stores
                .queue_skill_reruns(Some("deploy"), "owner", 21)
                .unwrap(),
            0,
            "a skill whose run is open gets no second one"
        );
        let run = stores.next_eval_run().unwrap().unwrap();
        assert_eq!(run.subject, SKILL);
        assert_eq!(run.draft, None);
        assert_eq!(run.reason, "model changed");
        // A skill re-run that finds no gain marks the skill only.
        assert!(stores.start_eval_run(run.id, 5, 200).unwrap());
        let ending = Ending {
            state: "no_gain",
            with_mean: Some(0),
            without_mean: Some(1000),
            note: None,
        };
        assert!(stores.finish_eval_run(run.id, ending, 22).unwrap());
        assert_eq!(stores.eval_gate_counts().unwrap(), (0, 0));
    }

    #[test]
    fn the_spend_of_the_trials_sums_by_model_and_the_cap_counts_trials() {
        let stores = SqliteStores::open_in_memory().unwrap();
        stores
            .add_skill_draft("k", "deploy", "Ship.", "1. Build.", evals(), 10)
            .unwrap();
        let run = stores.next_eval_run().unwrap().unwrap();
        assert!(stores.start_eval_run(run.id, 5, 200).unwrap());
        let used = TrialUsage {
            model: String::from("m"),
            calls: 2,
            input_tokens: 10,
            output_tokens: 5,
            cost_usd_micros: 300,
            unpriced: 0,
        };
        for at in [100, 200] {
            stores
                .record_skill_trial(
                    run.id,
                    &trial(0, Arm::With, 1000, at),
                    std::slice::from_ref(&used),
                )
                .unwrap();
        }
        assert_eq!(stores.skill_trials_since(150).unwrap(), 1);
        let spend = stores
            .off_ledger_spend(&[crate::off_ledger::SKILL_EVALS], 0)
            .unwrap();
        assert_eq!(spend.len(), 1);
        assert_eq!(spend[0].1.calls, 4);
        assert_eq!(spend[0].1.cost_usd_micros, 600);
        assert_eq!(
            stores
                .off_ledger_spend(&[crate::off_ledger::SKILL_EVALS], 150)
                .unwrap()[0]
                .1
                .calls,
            2
        );
        // The diary reads the same rows in slots.
        assert_eq!(
            stores
                .off_ledger_slots(&[crate::off_ledger::SKILL_EVALS], 0, 100)
                .unwrap(),
            [(100, 2, 300, 0), (200, 2, 300, 0)]
        );
        assert_eq!(
            stores
                .off_ledger_slots(&[crate::off_ledger::SKILL_EVALS], 150, 100)
                .unwrap(),
            [(200, 2, 300, 0)]
        );
    }

    #[test]
    fn the_meta_keeps_one_value_per_key() {
        let stores = SqliteStores::open_in_memory().unwrap();
        assert_eq!(stores.skill_evals_meta("model").unwrap(), None);
        stores.set_skill_evals_meta("model", "a").unwrap();
        stores.set_skill_evals_meta("model", "b").unwrap();
        assert_eq!(
            stores.skill_evals_meta("model").unwrap().as_deref(),
            Some("b")
        );
    }

    #[test]
    fn an_unmeasured_draft_runs_its_evals_again() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let draft = stores
            .add_skill_draft("k", "deploy", "Ship.", "1. Build.", evals(), 10)
            .unwrap();
        // The first run is open, so no second one queues.
        assert!(!stores.rerun_draft_evals(draft, "owner", 11).unwrap());
        let run = stores.next_eval_run().unwrap().unwrap();
        assert!(stores.start_eval_run(run.id, 5, 200).unwrap());
        let ending = Ending {
            state: "unmeasured",
            with_mean: None,
            without_mean: None,
            note: Some("no trial answered"),
        };
        assert!(stores.finish_eval_run(run.id, ending, 12).unwrap());
        assert!(stores.rerun_draft_evals(draft, "owner", 13).unwrap());
        let again = stores.draft_eval_run(draft).unwrap().unwrap();
        assert_ne!(again.id, run.id);
        assert_eq!(
            (again.state.as_str(), again.reason.as_str()),
            ("queued", "owner")
        );
        assert_eq!(again.evals, CASES);
        // A draft with no cases, or no draft, gets none.
        let bare = stores
            .add_skill_draft(
                "j",
                "digest",
                "Sum up.",
                "1. Read.",
                DraftEvals {
                    null_hypothesis: "",
                    evals: "[]",
                },
                14,
            )
            .unwrap();
        assert!(!stores.rerun_draft_evals(bare, "owner", 15).unwrap());
        assert!(!stores.rerun_draft_evals(999, "owner", 15).unwrap());
    }

    #[test]
    fn a_retired_skill_forgets_its_evals_and_its_open_runs() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let draft = stores
            .add_skill_draft("k", "deploy", "Ship.", "1. Build.", evals(), 10)
            .unwrap();
        let run = stores.next_eval_run().unwrap().unwrap();
        assert!(stores.start_eval_run(run.id, 5, 200).unwrap());
        assert!(stores.finish_eval_run(run.id, gain(), 11).unwrap());
        assert!(stores.accept_skill_draft(draft, 12).unwrap());
        assert_eq!(stores.queue_skill_reruns(None, "owner", 13).unwrap(), 1);

        assert!(stores.forget_skill_evals("deploy", 14).unwrap());
        assert_eq!(stores.kept_skill_evals().unwrap(), []);
        assert_eq!(stores.next_eval_run().unwrap(), None);
        assert_eq!(stores.queue_skill_reruns(None, "owner", 15).unwrap(), 0);
        assert!(!stores.forget_skill_evals("deploy", 16).unwrap());
    }

    /// Ends the next run that waits with `ending`.
    fn end_next(stores: &SqliteStores, ending: Ending<'_>, now_ms: i64) -> i64 {
        let run = stores.next_eval_run().unwrap().unwrap();
        assert!(stores.start_eval_run(run.id, 5, 200).unwrap());
        assert!(stores.finish_eval_run(run.id, ending, now_ms).unwrap());
        run.id
    }

    #[test]
    fn the_prune_keeps_the_verdicts_that_still_stand() {
        let stores = SqliteStores::open_in_memory().unwrap();
        // A kept skill whose verdict went bad, and a draft that waits.
        let kept = stores
            .add_skill_draft("k", "deploy", "Ship.", "1. Build.", evals(), 10)
            .unwrap();
        end_next(&stores, gain(), 11);
        assert!(stores.accept_skill_draft(kept, 12).unwrap());
        stores
            .queue_skill_reruns(Some("deploy"), "owner", 13)
            .unwrap();
        let no_gain = Ending {
            state: "no_gain",
            with_mean: Some(0),
            without_mean: Some(1000),
            note: None,
        };
        let verdict = end_next(&stores, no_gain, 14);
        let waiting = stores
            .add_skill_draft("j", "digest", "Sum up.", "1. Read.", evals(), 15)
            .unwrap();
        let waits = end_next(&stores, gain(), 16);
        // Another kept skill fills the log past its bound.
        let other = stores
            .add_skill_draft("o", "triage", "Sort.", "1. Sort.", evals(), 17)
            .unwrap();
        end_next(&stores, gain(), 18);
        assert!(stores.accept_skill_draft(other, 19).unwrap());
        for at in 0..=MAX_LOGGED_RUNS {
            stores
                .queue_skill_reruns(Some("triage"), "owner", 20 + at)
                .unwrap();
            end_next(&stores, gain(), 20 + at);
        }
        assert_eq!(
            stores.draft_eval_run(waiting).unwrap().map(|run| run.id),
            Some(waits),
            "the draft that waits keeps its verdict"
        );
        let standing = stores.kept_skill_runs().unwrap();
        let deploy = standing.iter().find(|run| run.name == "deploy").unwrap();
        assert_eq!((deploy.id, deploy.state.as_str()), (verdict, "no_gain"));
        // The log stays bounded otherwise. It keeps the newest runs and two
        // older ones that stand: the newest deploy run and the digest
        // draft. The runs of accepted drafts go, since each skill keeps
        // one standing run, however often the owner accepts a revision.
        let finished: i64 = stores
            .read(|conn| {
                Ok(conn.query_row(
                    "SELECT COUNT(*) FROM skill_eval_runs WHERE finished_ms IS NOT NULL",
                    [],
                    |row| row.get(0),
                )?)
            })
            .unwrap();
        assert_eq!(finished, MAX_LOGGED_RUNS + 2);
    }

    #[test]
    fn a_kept_skill_without_a_run_of_its_own_has_its_accepted_draft_run() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let draft = stores
            .add_skill_draft("k", "deploy", "Ship.", "1. Build.", evals(), 10)
            .unwrap();
        let accepted = end_next(&stores, gain(), 11);
        assert_eq!(stores.kept_skill_runs().unwrap(), [], "not kept yet");
        assert!(stores.accept_skill_draft(draft, 12).unwrap());
        let runs = stores.kept_skill_runs().unwrap();
        assert_eq!(
            runs.iter().map(|run| run.id).collect::<Vec<_>>(),
            [accepted]
        );
        stores
            .queue_skill_reruns(Some("deploy"), "owner", 13)
            .unwrap();
        let own = end_next(&stores, gain(), 14);
        let runs = stores.kept_skill_runs().unwrap();
        assert_eq!(runs.iter().map(|run| run.id).collect::<Vec<_>>(), [own]);
    }

    #[test]
    fn a_run_with_trials_on_another_basis_starts_again() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let draft = stores
            .add_skill_draft("k", "deploy", "Ship.", "1. Build.", evals(), 10)
            .unwrap();
        let run = stores.next_eval_run().unwrap().unwrap();
        assert!(
            !stores
                .pin_eval_run_basis(run.id, "a", "basis changed", 11)
                .unwrap(),
            "not running"
        );
        assert!(stores.start_eval_run(run.id, 5, 200).unwrap());
        assert!(
            stores
                .pin_eval_run_basis(run.id, "a", "basis changed", 11)
                .unwrap()
        );
        // No trial yet, so a new basis just takes its place.
        assert!(
            stores
                .pin_eval_run_basis(run.id, "b", "basis changed", 12)
                .unwrap()
        );
        stores
            .record_skill_trial(run.id, &trial(0, Arm::With, 1000, 13), &[])
            .unwrap();
        assert!(
            stores
                .pin_eval_run_basis(run.id, "b", "basis changed", 14)
                .unwrap()
        );
        // A trial ran on "b", so "c" starts the run again.
        assert!(
            !stores
                .pin_eval_run_basis(run.id, "c", "basis changed", 15)
                .unwrap()
        );
        assert_eq!(
            stores.eval_run(run.id).unwrap().unwrap().state,
            "superseded"
        );
        assert_eq!(
            stores.skill_trials_since(0).unwrap(),
            1,
            "its trial still counts"
        );
        let fresh = stores.draft_eval_run(draft).unwrap().unwrap();
        assert_ne!(fresh.id, run.id);
        assert_eq!(
            (fresh.state.as_str(), fresh.reason.as_str()),
            ("queued", "basis changed")
        );
        assert_eq!(stores.eval_run_trials(fresh.id).unwrap(), []);
    }
}
