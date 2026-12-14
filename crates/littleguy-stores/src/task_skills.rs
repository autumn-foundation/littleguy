//! The task skills that the metaskill wrote (ADR
//! `a-metaskill-writes-the-skill`).
//!
//! A task skill is read in one turn and then dropped. Its row stays as
//! evidence for the metaskill: the digest of the task, the version of the
//! metaskill, the text, the outcome of the turn and the cost of the call.
//! No run loads a row again.

use autumn_harvest_agent::AgentError;
use rusqlite::{OptionalExtension, params};

use super::SqliteStores;
use crate::skill_evals::TrialUsage;

/// A task skill that the gate asked for, before the op.
pub const FROM_GATE: &str = "gate";

/// A task skill that the assistant asked for with `write_task_skill`.
pub const FROM_TOOL: &str = "tool";

/// A task skill of an eval trial of the metaskill, which writes one for
/// each op.
pub const FROM_TRIAL: &str = "trial";

/// The most rows that the log keeps. An older row goes when a row is
/// added.
pub const MAX_TASK_SKILLS: i64 = 1_000;

/// The usage of one writing call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WriteUsage {
    /// The input tokens.
    pub input_tokens: u64,
    /// The output tokens.
    pub output_tokens: u64,
    /// The cost in micro dollars, or `None` with no price.
    pub cost_usd_micros: Option<u64>,
}

/// A task skill to keep.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewTaskSkill<'a> {
    /// The key of the call or the op that asked for it. A retry with the
    /// same key reads the kept row and writes no new skill.
    pub key: &'a str,
    /// [`FROM_GATE`] or [`FROM_TOOL`].
    pub source: &'a str,
    /// The digest of the task.
    pub task_digest: &'a str,
    /// The digest of the metaskill that wrote it, which names its version.
    pub metaskill: &'a str,
    /// The text of the skill.
    pub text: &'a str,
    /// The model of the call.
    pub model: &'a str,
    /// The usage of the call, when the model reported it.
    pub usage: Option<WriteUsage>,
    /// When it was written.
    pub at_ms: i64,
}

/// The keys of the task skills of one message op.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpKeys<'a> {
    /// The key of the task skill that the gate asked for.
    pub gate: &'a str,
    /// The run of the op. A call key starts with it, so a tick before or
    /// after the op keeps its own rows. `None` takes each row, for an op
    /// whose run is not known before it starts.
    pub run: Option<&'a str>,
}

/// One kept task skill.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskSkill {
    /// Its number.
    pub id: i64,
    /// [`FROM_GATE`] or [`FROM_TOOL`].
    pub source: String,
    /// The digest of the task.
    pub task_digest: String,
    /// The digest of the metaskill that wrote it.
    pub metaskill: String,
    /// The text of the skill.
    pub text: String,
    /// The outcome of its turn, or `None` until the turn ends. A tick
    /// leaves it `None`.
    pub outcome: Option<String>,
    /// The model of the call.
    pub model: String,
    /// The cost in micro dollars, or `None` with no price.
    pub cost_usd_micros: Option<u64>,
    /// When it was written.
    pub at_ms: i64,
}

/// `n` as a column value.
fn int(n: u64) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

impl SqliteStores {
    /// Keeps `skill` and returns its number. The log keeps the newest
    /// [`MAX_TASK_SKILLS`].
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn add_task_skill(&self, skill: &NewTaskSkill<'_>) -> Result<i64, AgentError> {
        self.write(|tx| {
            let usage = skill.usage;
            tx.execute(
                "INSERT INTO task_skills (source, task_digest, metaskill, text, model, \
                 input_tokens, output_tokens, cost_usd_micros, at_ms, key) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    skill.source,
                    skill.task_digest,
                    skill.metaskill,
                    skill.text,
                    skill.model,
                    usage.map(|usage| int(usage.input_tokens)),
                    usage.map(|usage| int(usage.output_tokens)),
                    usage.and_then(|usage| usage.cost_usd_micros).map(int),
                    skill.at_ms,
                    skill.key,
                ],
            )?;
            let id = tx.last_insert_rowid();
            tx.execute(
                "DELETE FROM task_skills WHERE id <= ?1 - ?2",
                params![id, MAX_TASK_SKILLS],
            )?;
            Ok(id)
        })
    }

    /// The text of the task skill of `key`, when one was kept.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn task_skill_by_key(&self, key: &str) -> Result<Option<String>, AgentError> {
        self.read(|conn| {
            Ok(conn
                .query_row(
                    "SELECT text FROM task_skills WHERE key = ?1 ORDER BY id DESC LIMIT 1",
                    params![key],
                    |row| row.get(0),
                )
                .optional()?)
        })
    }

    /// The number of the newest task skill, or 0 with none. An op reads it
    /// before it starts, so it settles only its own rows.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn last_task_skill(&self) -> Result<i64, AgentError> {
        self.read(|conn| {
            Ok(
                conn.query_row("SELECT COALESCE(MAX(id), 0) FROM task_skills", [], |row| {
                    row.get(0)
                })?,
            )
        })
    }

    /// Sets `outcome` on each task skill of `op` after `after` that has
    /// none, and returns how many it set.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn settle_task_skills(
        &self,
        after: i64,
        op: &OpKeys<'_>,
        outcome: &str,
    ) -> Result<usize, AgentError> {
        self.write(|tx| {
            Ok(tx.execute(
                "UPDATE task_skills SET outcome = ?2 WHERE id > ?1 AND outcome IS NULL \
                 AND (?4 IS NULL OR key = ?3 OR substr(key, 1, length(?4)) = ?4)",
                params![after, outcome, op.gate, op.run.map(|run| format!("{run}:"))],
            )?)
        })
    }

    /// The newest `limit` task skills, newest first.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn task_skills(&self, limit: u32) -> Result<Vec<TaskSkill>, AgentError> {
        self.read(|conn| {
            let mut statement = conn.prepare(
                "SELECT id, source, task_digest, metaskill, text, outcome, model, \
                 cost_usd_micros, at_ms FROM task_skills ORDER BY id DESC LIMIT ?1",
            )?;
            let rows = statement.query_map(params![limit], |row| {
                Ok(TaskSkill {
                    id: row.get(0)?,
                    source: row.get(1)?,
                    task_digest: row.get(2)?,
                    metaskill: row.get(3)?,
                    text: row.get(4)?,
                    outcome: row.get(5)?,
                    model: row.get(6)?,
                    cost_usd_micros: row
                        .get::<_, Option<i64>>(7)?
                        .map(|n| u64::try_from(n).unwrap_or(0)),
                    at_ms: row.get(8)?,
                })
            })?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// The writing calls since `since_ms`, one row per model, the most
    /// expensive first. The `spend` answer adds them as `(task skills)`.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn task_skill_spend(&self, since_ms: i64) -> Result<Vec<TrialUsage>, AgentError> {
        self.read(|conn| {
            let mut statement = conn.prepare(
                "SELECT model, COUNT(*), SUM(COALESCE(input_tokens, 0)), \
                 SUM(COALESCE(output_tokens, 0)), SUM(COALESCE(cost_usd_micros, 0)), \
                 SUM(cost_usd_micros IS NULL) FROM task_skills \
                 WHERE at_ms >= ?1 GROUP BY model ORDER BY 5 DESC, model",
            )?;
            let rows = statement.query_map(params![since_ms], |row| {
                let n = |i: usize| row.get::<_, i64>(i).map(|n| u64::try_from(n).unwrap_or(0));
                Ok(TrialUsage {
                    model: row.get(0)?,
                    calls: n(1)?,
                    input_tokens: n(2)?,
                    output_tokens: n(3)?,
                    cost_usd_micros: n(4)?,
                    unpriced: n(5)?,
                })
            })?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }
}

#[cfg(test)]
mod tests;
