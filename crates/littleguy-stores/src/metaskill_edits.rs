//! The edits of the metaskill that the agent proposed (ADR
//! `a-metaskill-writes-the-skill`, step 3).
//!
//! An edit replaces the text of one section. It keeps the whole edited
//! metaskill, and the digest of the metaskill that it edits. Each new edit
//! queues an eval run with the subject [`METASKILL`]. The run takes the
//! name [`run_name`] of the edit, so each copy of a run keeps its edit.
//! The run measures the edit against the metaskill in use, and its verdict
//! comes from `littleguy_core::metaskill_gate`.
//!
//! The states of an edit are `draft` while it waits, then `accepted`,
//! `declined`, `no_gain`, `stale` or `replaced`. A `no_gain` edit is only
//! a mark: the owner may still accept it. An edit is `stale` when the
//! metaskill changed under it, and `replaced` when a newer edit of the
//! same section came.

use autumn_harvest_agent::AgentError;
use rusqlite::{OptionalExtension, Transaction, params};

use super::{Failure, SqliteStores};

/// The subject of the eval run of an edit.
pub const METASKILL: &str = "metaskill";

/// The most edits that the log keeps. An older edit that no longer waits
/// goes when an edit is added.
pub const MAX_EDITS: i64 = 200;

/// The state of an edit that waits for the owner.
pub const WAITING: &str = "draft";

/// The name of the eval run of the edit `id`. A skill name never holds a
/// `:`, so it never names a skill.
#[must_use]
pub fn run_name(id: i64) -> String {
    format!("metaskill:{id}")
}

/// The edit of an eval run named `name`, when it names one.
#[must_use]
pub fn edit_of_run(name: &str) -> Option<i64> {
    name.strip_prefix("metaskill:")?.parse().ok()
}

/// An edit to keep.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewEdit<'a> {
    /// The key of the call that proposed it. A retry with the same key
    /// reads the kept edit.
    pub key: &'a str,
    /// The heading of its section.
    pub section: &'a str,
    /// The new text of the section.
    pub body: &'a str,
    /// The whole metaskill after the edit.
    pub text: &'a str,
    /// The digest of the metaskill that it edits.
    pub base: &'a str,
    /// What the agent did before, and what concretely changes.
    pub null_hypothesis: &'a str,
    /// The eval cases that the agent wrote, as JSON.
    pub evals: &'a str,
    /// The cases of its run, as JSON: its own, then the kept ones.
    pub run_evals: &'a str,
    /// When it came.
    pub at_ms: i64,
}

/// One edit, with the verdict of its newest run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edit {
    /// Its number.
    pub id: i64,
    /// The heading of its section.
    pub section: String,
    /// The new text of the section.
    pub body: String,
    /// The whole metaskill after the edit.
    pub text: String,
    /// The digest of the metaskill that it edits.
    pub base: String,
    /// What the agent did before, and what concretely changes.
    pub null_hypothesis: String,
    /// The eval cases that the agent wrote, as JSON.
    pub evals: String,
    /// `draft`, `accepted`, `declined`, `no_gain`, `stale` or `replaced`.
    pub status: String,
    /// When it came.
    pub created_ms: i64,
    /// When the owner or a newer edit ended it.
    pub decided_ms: Option<i64>,
    /// The state of its newest run that was not superseded, or `None`
    /// before one.
    pub run_state: Option<String>,
    /// The mean of the trials with the edit.
    pub with_mean: Option<u32>,
    /// The mean of the trials without it.
    pub without_mean: Option<u32>,
    /// The note of the run: the counts of the cases, or why it did not
    /// measure.
    pub note: Option<String>,
}

const EDIT_COLUMNS: &str = "e.id, e.section, e.body, e.text, e.base, e.null_hypothesis, \
     e.evals, e.status, e.created_ms, e.decided_ms, r.state, r.with_mean, r.without_mean, r.note";

/// The newest run of each edit that was not superseded.
const NEWEST_RUN: &str = "LEFT JOIN skill_eval_runs r ON r.id = \
     (SELECT MAX(x.id) FROM skill_eval_runs x WHERE x.subject = 'metaskill' \
      AND x.name = 'metaskill:' || e.id AND x.state <> 'superseded')";

fn edit_of(row: &rusqlite::Row<'_>) -> rusqlite::Result<Edit> {
    Ok(Edit {
        id: row.get(0)?,
        section: row.get(1)?,
        body: row.get(2)?,
        text: row.get(3)?,
        base: row.get(4)?,
        null_hypothesis: row.get(5)?,
        evals: row.get(6)?,
        status: row.get(7)?,
        created_ms: row.get(8)?,
        decided_ms: row.get(9)?,
        run_state: row.get(10)?,
        with_mean: row.get(11)?,
        without_mean: row.get(12)?,
        note: row.get(13)?,
    })
}

/// Ends the open runs of the edit `id`, so a late trial never counts.
fn supersede_runs(tx: &Transaction<'_>, id: i64, now_ms: i64) -> Result<(), Failure> {
    tx.execute(
        "UPDATE skill_eval_runs SET state = 'superseded', finished_ms = ?3 \
         WHERE subject = ?1 AND name = ?2 AND state IN ('queued', 'running')",
        params![METASKILL, run_name(id), now_ms],
    )?;
    Ok(())
}

/// Ends the edits that `select` names and the owner may still accept,
/// `draft` and `no_gain` alike, with `status`.
fn end_waiting(
    tx: &Transaction<'_>,
    select: &str,
    args: &[&dyn rusqlite::ToSql],
    status: &str,
    now_ms: i64,
) -> Result<u32, Failure> {
    let ids: Vec<i64> = {
        let mut statement = tx.prepare(&format!(
            "SELECT id FROM metaskill_edits WHERE status IN ('draft', 'no_gain') AND {select}"
        ))?;
        statement
            .query_map(args, |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?
    };
    for &id in &ids {
        tx.execute(
            "UPDATE metaskill_edits SET status = ?2, decided_ms = ?3 WHERE id = ?1",
            params![id, status, now_ms],
        )?;
        supersede_runs(tx, id, now_ms)?;
    }
    Ok(u32::try_from(ids.len()).unwrap_or(u32::MAX))
}

impl SqliteStores {
    /// Keeps `edit`, queues its eval run, and returns its number. A waiting
    /// edit of the same section is `replaced`. The log keeps the newest
    /// [`MAX_EDITS`] edits that no longer wait.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn add_metaskill_edit(&self, edit: &NewEdit<'_>) -> Result<i64, AgentError> {
        self.write(|tx| {
            end_waiting(tx, "section = ?1", &[&edit.section], "replaced", edit.at_ms)?;
            tx.execute(
                "INSERT INTO metaskill_edits (key, section, body, text, base, null_hypothesis, \
                 evals, created_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    edit.key,
                    edit.section,
                    edit.body,
                    edit.text,
                    edit.base,
                    edit.null_hypothesis,
                    edit.evals,
                    edit.at_ms
                ],
            )?;
            let id = tx.last_insert_rowid();
            tx.execute(
                "INSERT INTO skill_eval_runs (subject, name, reason, evals, created_ms) \
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    METASKILL,
                    run_name(id),
                    crate::skill_evals::DRAFTED,
                    edit.run_evals,
                    edit.at_ms
                ],
            )?;
            tx.execute(
                "DELETE FROM metaskill_edits WHERE status NOT IN ('draft', 'no_gain') \
                 AND id NOT IN (SELECT id FROM metaskill_edits \
                  WHERE status NOT IN ('draft', 'no_gain') ORDER BY id DESC LIMIT ?1)",
                params![MAX_EDITS],
            )?;
            Ok(id)
        })
    }

    /// The edit that the call `key` proposed, if one did.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn metaskill_edit_by_key(&self, key: &str) -> Result<Option<Edit>, AgentError> {
        self.read(|conn| {
            Ok(conn
                .query_row(
                    &format!(
                        "SELECT {EDIT_COLUMNS} FROM metaskill_edits e {NEWEST_RUN} \
                         WHERE e.key = ?1 ORDER BY e.id DESC LIMIT 1"
                    ),
                    params![key],
                    edit_of,
                )
                .optional()?)
        })
    }

    /// The edit `id`.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn metaskill_edit(&self, id: i64) -> Result<Option<Edit>, AgentError> {
        self.read(|conn| {
            Ok(conn
                .query_row(
                    &format!(
                        "SELECT {EDIT_COLUMNS} FROM metaskill_edits e {NEWEST_RUN} WHERE e.id = ?1"
                    ),
                    params![id],
                    edit_of,
                )
                .optional()?)
        })
    }

    /// The newest `limit` edits, the newest first.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn metaskill_edits(&self, limit: i64) -> Result<Vec<Edit>, AgentError> {
        self.read(|conn| {
            let mut statement = conn.prepare(&format!(
                "SELECT {EDIT_COLUMNS} FROM metaskill_edits e {NEWEST_RUN} \
                 ORDER BY e.id DESC LIMIT ?1"
            ))?;
            let rows = statement.query_map(params![limit], edit_of)?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// Ends the edit `id` as `accepted` or `declined`, from `draft` or
    /// `no_gain`, and ends its open runs. Returns whether it waited.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn decide_metaskill_edit(
        &self,
        id: i64,
        accepted: bool,
        now_ms: i64,
    ) -> Result<bool, AgentError> {
        self.write(|tx| {
            let status = if accepted { "accepted" } else { "declined" };
            let ended = tx.execute(
                "UPDATE metaskill_edits SET status = ?2, decided_ms = ?3 \
                 WHERE id = ?1 AND status IN ('draft', 'no_gain')",
                params![id, status, now_ms],
            )? == 1;
            if ended {
                supersede_runs(tx, id, now_ms)?;
            }
            Ok(ended)
        })
    }

    /// Ends each waiting edit of a metaskill other than `digest` as
    /// `stale`, with its open runs: the section that it edits may have
    /// changed. Returns how many.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn stale_metaskill_edits(&self, digest: &str, now_ms: i64) -> Result<u32, AgentError> {
        self.write(|tx| end_waiting(tx, "base <> ?1", &[&digest], "stale", now_ms))
    }
}

#[cfg(test)]
mod tests;
