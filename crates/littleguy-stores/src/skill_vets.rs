//! The vets of skills and scripts (ADR `a-skill-is-vetted-for-its-use`).
//!
//! Each vet keeps the verdict of one text for one declared use: the
//! operations that the rules listed, the answer of the model to each one,
//! and the verdict of `littleguy_core::vet_verdict`. A vet names its
//! digest, so a revision of a draft needs a vet of its own. A vet stays
//! after its draft closes, as the label set that a change of the vet
//! prompt is measured on.

use autumn_harvest_agent::AgentError;
use rusqlite::{OptionalExtension, params};

use super::SqliteStores;
use crate::skill_evals::TrialUsage;

/// The vet of a skill.
pub const SKILL: &str = "skill";

/// The vet of a script.
pub const SCRIPT: &str = "script";

/// The subject of a dry-run vet of a kept skill. No listing reads it as a
/// vet of the skill. It only counts in the spend.
pub const SKILL_DRY_RUN: &str = "skill-dry-run";

/// The subject of a dry-run vet of a kept script.
pub const SCRIPT_DRY_RUN: &str = "script-dry-run";

/// The verdict that keeps a draft waiting.
pub const FLAG: &str = "flag";

/// The most vets that the log keeps. An older one goes when a vet is
/// added, unless its draft still waits.
pub const MAX_VETS: i64 = 1_000;

/// The text that a skill or a script keeps now, as a vet names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeptText<'a> {
    /// The digest of its declared use and its text.
    pub digest: &'a str,
    /// The accepted draft that the text came from, when the store records
    /// it. A script records it. A skill and an add do not.
    pub draft: Option<i64>,
}

/// A vet to keep.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewVet<'a> {
    /// [`SKILL`] or [`SCRIPT`].
    pub subject: &'a str,
    /// The name of the skill or the script.
    pub name: &'a str,
    /// The draft, or `None` for a text that the owner or zerg added.
    pub draft: Option<i64>,
    /// The digest of the declared use and the text.
    pub digest: &'a str,
    /// `clear`, `note` or `flag`.
    pub verdict: &'a str,
    /// Each operation with its answer, as JSON.
    pub ops: &'a str,
    /// Why the vet flagged with no answer, such as a failed call.
    pub note: Option<&'a str>,
    /// The version of the vet prompt.
    pub prompt: &'a str,
    /// The model of the call, or empty with no call.
    pub model: &'a str,
    /// The tokens and the cost of the call.
    pub usage: Option<VetUsage>,
    /// When the vet ended, in epoch milliseconds.
    pub at_ms: i64,
}

/// The tokens and the cost of one vet call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VetUsage {
    /// The input tokens.
    pub input_tokens: u64,
    /// The output tokens.
    pub output_tokens: u64,
    /// The cost in micro dollars, or `None` with no price.
    pub cost_usd_micros: Option<u64>,
}

/// One kept vet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Vet {
    /// Its number.
    pub id: i64,
    /// [`SKILL`] or [`SCRIPT`].
    pub subject: String,
    /// The name of the skill or the script.
    pub name: String,
    /// The draft, for a vet of a draft.
    pub draft: Option<i64>,
    /// The digest of the declared use and the text.
    pub digest: String,
    /// `clear`, `note` or `flag`.
    pub verdict: String,
    /// Each operation with its answer, as JSON.
    pub ops: String,
    /// Why the vet flagged with no answer.
    pub note: Option<String>,
    /// The version of the vet prompt.
    pub prompt: String,
    /// The model of the call.
    pub model: String,
    /// When the vet ended.
    pub at_ms: i64,
    /// What the owner did after it: `cleared` for a flag that the owner
    /// accepted, `declined` for a clear that the owner declined.
    pub owner: Option<String>,
}

pub(crate) const COLUMNS: &str =
    "id, subject, name, draft, digest, verdict, ops, note, prompt, model, at_ms, owner";

pub(crate) fn vet_of(row: &rusqlite::Row<'_>) -> rusqlite::Result<Vet> {
    Ok(Vet {
        id: row.get(0)?,
        subject: row.get(1)?,
        name: row.get(2)?,
        draft: row.get(3)?,
        digest: row.get(4)?,
        verdict: row.get(5)?,
        ops: row.get(6)?,
        note: row.get(7)?,
        prompt: row.get(8)?,
        model: row.get(9)?,
        at_ms: row.get(10)?,
        owner: row.get(11)?,
    })
}

/// A text that the owner or zerg added, which waits for its vet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueuedVet {
    /// Its number.
    pub id: i64,
    /// [`SKILL`] or [`SCRIPT`].
    pub subject: String,
    /// The name of the skill or the script.
    pub name: String,
    /// The declared use.
    pub declared_use: String,
    /// The text to vet.
    pub text: String,
}

/// The most texts that wait for a vet. An add past it drops the oldest,
/// which an owner can vet again later.
pub const MAX_QUEUED: i64 = 100;

/// The owner labels of one version of the vet prompt (ADR
/// `a-skill-is-vetted-for-its-use`). Each draft counts once, by its newest
/// vet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VetLabels {
    /// The version of the vet prompt.
    pub prompt: String,
    /// The drafts whose vet flagged.
    pub flags: u32,
    /// The flagged drafts that the owner accepted all the same: false
    /// positives, the context failure.
    pub cleared: u32,
    /// The drafts whose vet cleared or noted.
    pub passed: u32,
    /// The passed drafts that the owner declined: possible misses, the
    /// dismissal failure.
    pub declined: u32,
}

/// A count as an SQLite integer.
fn int(n: u64) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

impl SqliteStores {
    /// Keeps `vet` and returns its number. The log keeps the newest
    /// [`MAX_VETS`], and every vet of a draft that still waits.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn add_vet(&self, vet: &NewVet<'_>) -> Result<i64, AgentError> {
        self.write(|tx| insert_vet(tx, vet))
    }

    /// Keeps the dry-run vet `vet`, whose subject is [`SKILL_DRY_RUN`] or
    /// [`SCRIPT_DRY_RUN`], in place of the last one of its name. So a dry
    /// run keeps one row per kept item, and never pushes a kept vet out
    /// of the store. The newest dry run of each item counts in the spend.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn add_dry_run_vet(&self, vet: &NewVet<'_>) -> Result<i64, AgentError> {
        self.write(|tx| {
            tx.execute(
                "DELETE FROM skill_vets WHERE subject = ?1 AND name = ?2",
                params![vet.subject, vet.name],
            )?;
            insert_vet(tx, vet)
        })
    }

    /// The newest vet of the draft `draft` of `subject`.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn draft_vet(&self, subject: &str, draft: i64) -> Result<Option<Vet>, AgentError> {
        self.read(|conn| {
            Ok(conn
                .query_row(
                    &format!(
                        "SELECT {COLUMNS} FROM skill_vets WHERE subject = ?1 AND draft = ?2 \
                         ORDER BY id DESC LIMIT 1"
                    ),
                    params![subject, draft],
                    vet_of,
                )
                .optional()?)
        })
    }

    /// The vet of the kept text `kept` of the skill or script `name` of
    /// `subject`. A kept text that came from a known draft takes the vet
    /// of that draft. Any other kept text takes the newest vet of its own
    /// digest, from an add or an accepted draft. A vet of other text is
    /// never a vet of the kept text, however new it is.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn kept_vet(
        &self,
        subject: &str,
        name: &str,
        kept: &KeptText<'_>,
    ) -> Result<Option<Vet>, AgentError> {
        self.read(|conn| {
            if let Some(draft) = kept.draft {
                return Ok(conn
                    .query_row(
                        &format!(
                            "SELECT {COLUMNS} FROM skill_vets WHERE subject = ?1 AND name = ?2 \
                             AND draft = ?3 ORDER BY id DESC LIMIT 1"
                        ),
                        params![subject, name, draft],
                        vet_of,
                    )
                    .optional()?);
            }
            Ok(conn
                .query_row(
                    &format!(
                        "SELECT {COLUMNS} FROM skill_vets v WHERE subject = ?1 AND name = ?2 \
                         AND digest = ?3 AND (draft IS NULL \
                           OR (subject = 'skill' AND EXISTS (SELECT 1 FROM skill_drafts d \
                             WHERE d.id = v.draft AND d.status = 'accepted')) \
                           OR (subject = 'script' AND EXISTS (SELECT 1 FROM script_drafts s \
                             WHERE s.id = v.draft AND s.status = 'accepted'))) \
                         ORDER BY id DESC LIMIT 1"
                    ),
                    params![subject, name, kept.digest],
                    vet_of,
                )
                .optional()?)
        })
    }

    /// The newest vet of an accepted skill draft `name`. A kept skill that
    /// the assistant wrote takes it when no vet holds its digest, since an
    /// accept fills the script docs of its body (ADR
    /// `skills-consolidate-before-accept`).
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn accepted_skill_vet(&self, name: &str) -> Result<Option<Vet>, AgentError> {
        self.read(|conn| {
            Ok(conn
                .query_row(
                    &format!(
                        "SELECT {COLUMNS} FROM skill_vets v WHERE subject = ?1 AND name = ?2 \
                         AND EXISTS (SELECT 1 FROM skill_drafts d \
                           WHERE d.id = v.draft AND d.status = 'accepted') \
                         ORDER BY id DESC LIMIT 1"
                    ),
                    params![SKILL, name],
                    vet_of,
                )
                .optional()?)
        })
    }

    /// Puts a text that the owner or zerg added in the vet queue. The vet
    /// never refuses it. It only keeps a verdict to show. A newer text of
    /// the same name replaces a queued one.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn queue_vet(
        &self,
        subject: &str,
        name: &str,
        declared_use: &str,
        text: &str,
        now_ms: i64,
    ) -> Result<(), AgentError> {
        self.write(|tx| {
            tx.execute(
                "DELETE FROM vet_queue WHERE subject = ?1 AND name = ?2",
                params![subject, name],
            )?;
            tx.execute(
                "INSERT INTO vet_queue (subject, name, use_text, text, queued_ms) \
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![subject, name, declared_use, text, now_ms],
            )?;
            tx.execute(
                "DELETE FROM vet_queue WHERE id <= (SELECT id FROM vet_queue \
                 ORDER BY id DESC LIMIT 1 OFFSET ?1)",
                params![MAX_QUEUED],
            )?;
            Ok(())
        })
    }

    /// The oldest text that waits for its vet.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn next_queued_vet(&self) -> Result<Option<QueuedVet>, AgentError> {
        self.read(|conn| {
            Ok(conn
                .query_row(
                    "SELECT id, subject, name, use_text, text FROM vet_queue \
                     ORDER BY id LIMIT 1",
                    [],
                    |row| {
                        Ok(QueuedVet {
                            id: row.get(0)?,
                            subject: row.get(1)?,
                            name: row.get(2)?,
                            declared_use: row.get(3)?,
                            text: row.get(4)?,
                        })
                    },
                )
                .optional()?)
        })
    }

    /// Keeps the vet of the queued text `id`, then takes the text out of
    /// the queue. A stop between the two vets the text once more. Returns
    /// the number of the vet.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn finish_queued_vet(&self, id: i64, vet: &NewVet<'_>) -> Result<i64, AgentError> {
        let kept = self.add_vet(vet)?;
        self.write(|tx| {
            tx.execute("DELETE FROM vet_queue WHERE id = ?1", params![id])?;
            Ok(())
        })?;
        Ok(kept)
    }

    /// Records what the owner did after the vet `id`: `cleared` or
    /// `declined`. Returns whether it changed.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn label_vet(&self, id: i64, owner: &str) -> Result<bool, AgentError> {
        self.write(|tx| {
            Ok(tx.execute(
                "UPDATE skill_vets SET owner = ?2 WHERE id = ?1",
                params![id, owner],
            )? == 1)
        })
    }

    /// The owner labels of each version of the vet prompt, the newest
    /// version first.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn vet_labels(&self) -> Result<Vec<VetLabels>, AgentError> {
        self.read(|conn| {
            let mut statement = conn.prepare(
                "SELECT prompt, SUM(verdict = 'flag'), \
                 SUM(verdict = 'flag' AND COALESCE(owner, '') = 'cleared'), SUM(verdict <> 'flag'), \
                 SUM(verdict <> 'flag' AND COALESCE(owner, '') = 'declined') FROM skill_vets \
                 WHERE id IN (SELECT MAX(id) FROM skill_vets WHERE draft IS NOT NULL \
                   GROUP BY subject, draft) \
                 GROUP BY prompt ORDER BY MAX(id) DESC",
            )?;
            let rows = statement.query_map([], |row| {
                let n = |i: usize| row.get::<_, i64>(i).map(|n| u32::try_from(n).unwrap_or(0));
                Ok(VetLabels {
                    prompt: row.get(0)?,
                    flags: n(1)?,
                    cleared: n(2)?,
                    passed: n(3)?,
                    declined: n(4)?,
                })
            })?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// The vet calls since `since_ms`, one row per model, the most
    /// expensive first. The `spend` answer adds them as `(skill vet)`.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn vet_spend(&self, since_ms: i64) -> Result<Vec<TrialUsage>, AgentError> {
        self.read(|conn| {
            let mut statement = conn.prepare(
                "SELECT model, COUNT(*), SUM(COALESCE(input_tokens, 0)), \
                 SUM(COALESCE(output_tokens, 0)), SUM(COALESCE(cost_usd_micros, 0)), \
                 SUM(cost_usd_micros IS NULL) FROM skill_vets \
                 WHERE at_ms >= ?1 AND model <> '' GROUP BY model ORDER BY 5 DESC, model",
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

/// Inserts `vet` in `tx` and returns its number. The log keeps the newest
/// [`MAX_VETS`], and every vet of a draft that still waits. The dry-run
/// rows stand outside that budget: they never count in it, and the prune
/// never deletes one. A dry run keeps one row per kept item instead.
fn insert_vet(tx: &rusqlite::Transaction<'_>, vet: &NewVet<'_>) -> Result<i64, crate::Failure> {
    let usage = vet.usage;
    tx.execute(
        "INSERT INTO skill_vets (subject, name, draft, digest, verdict, ops, note, \
         prompt, model, input_tokens, output_tokens, cost_usd_micros, at_ms) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
        params![
            vet.subject,
            vet.name,
            vet.draft,
            vet.digest,
            vet.verdict,
            vet.ops,
            vet.note,
            vet.prompt,
            vet.model,
            usage.map(|usage| int(usage.input_tokens)),
            usage.map(|usage| int(usage.output_tokens)),
            usage.and_then(|usage| usage.cost_usd_micros).map(int),
            vet.at_ms
        ],
    )?;
    let id = tx.last_insert_rowid();
    tx.execute(
        "DELETE FROM skill_vets WHERE id <= (SELECT id FROM skill_vets \
         WHERE subject NOT IN (?2, ?3) ORDER BY id DESC LIMIT 1 OFFSET ?1) \
         AND subject NOT IN (?2, ?3) \
         AND NOT EXISTS (SELECT 1 FROM skill_drafts d WHERE d.id = skill_vets.draft \
           AND skill_vets.subject = 'skill' AND d.status IN ('draft', 'no_gain')) \
         AND NOT EXISTS (SELECT 1 FROM script_drafts s WHERE s.id = skill_vets.draft \
           AND skill_vets.subject = 'script' AND s.status = 'draft')",
        params![MAX_VETS, SKILL_DRY_RUN, SCRIPT_DRY_RUN],
    )?;
    Ok(id)
}

#[cfg(test)]
mod tests;
