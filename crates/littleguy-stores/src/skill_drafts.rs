//! The skills that the assistant drafts for itself (ADR 0024).
//!
//! A draft is a skill that waits for the owner. The owner accepts it, and
//! the daemon writes it as a `SKILL.md` in the skills folder, or declines
//! it. A skill is standing instructions to the assistant, so no tool of the
//! assistant can accept one.

use autumn_harvest_agent::{AgentError, ErrorKind, SkillText};
use rusqlite::{OptionalExtension, params};

use super::SqliteStores;

/// The most drafts that wait for the owner at once.
pub const MAX_DRAFTS: i64 = 20;

/// One skill that waits for the owner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillDraft {
    /// Its number.
    pub id: i64,
    /// The name that the model would load it by.
    pub name: String,
    /// When to load it.
    pub description: String,
    /// The know-how.
    pub body: String,
    /// When it was drafted, in epoch milliseconds.
    pub created_ms: i64,
    /// What the assistant did before the skill, and what changes with it
    /// (ADR `a-skill-proves-its-gain`).
    pub null_hypothesis: String,
    /// The eval cases, as JSON.
    pub evals: String,
    /// The structure of the skill as JSON, or empty for a draft from
    /// before ADR `skills-consolidate-before-accept`.
    pub record: String,
    /// The tool calls of the turn that drafted it, as a JSON list.
    pub trace: String,
    /// The kept skill that this draft is a variant of, or empty. A variant
    /// carries the name of that skill, so an accept revises it.
    pub variant_of: String,
    /// The name that the assistant gave a variant, before it became a
    /// revision.
    pub proposed_name: String,
    /// For a merge, the kept skills that it absorbs and its evidence as
    /// JSON, or empty.
    pub merge_of: String,
    /// [`INVARIANT`] or [`PROCEDURE`], or empty for a draft that did not
    /// say (ADR `a-metaskill-writes-the-skill`).
    pub scope: String,
}

/// The structure of a draft (ADR `skills-consolidate-before-accept`).
#[derive(Debug, Clone, Copy)]
pub struct DraftShape<'a> {
    /// The record, as JSON, or empty.
    pub record: &'a str,
    /// The tool calls of the drafting turn, as a JSON list.
    pub trace: &'a str,
    /// The kept skill that the draft is a variant of, or empty.
    pub variant_of: &'a str,
    /// The name that the assistant gave a variant, or empty.
    pub proposed_name: &'a str,
    /// For a merge, the kept skills that it absorbs as JSON, or empty.
    pub merge_of: &'a str,
    /// [`INVARIANT`] or [`PROCEDURE`], or empty when the draft did not say
    /// (ADR `a-metaskill-writes-the-skill`).
    pub scope: &'a str,
}

/// The scope of a skill that holds for every task of the agent.
pub const INVARIANT: &str = "invariant";

/// The scope of a skill that gives the steps of a kind of task.
pub const PROCEDURE: &str = "procedure";

impl DraftShape<'static> {
    /// No structure: a draft from an owner, a test or an old build.
    pub const NONE: Self = Self {
        record: "",
        trace: "[]",
        variant_of: "",
        proposed_name: "",
        merge_of: "",
        scope: "",
    };
}

/// The structure of a kept skill, by name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeptRecord {
    /// The name of the skill.
    pub name: String,
    /// The record, as JSON.
    pub record: String,
    /// The tool calls of the turn that drafted it, as a JSON list.
    pub trace: String,
    /// The description and the body that the record describes. The skills
    /// folder can hold another text by now, since the owner edits it there.
    /// `None` when a file from before version 41 does not say.
    pub text: Option<(String, String)>,
}

/// The columns of a draft, in the order that [`draft_of`] reads them.
pub(crate) const DRAFT_COLUMNS: &str = "id, name, description, body, created_ms, null_hypothesis, evals, \
                             record, trace, variant_of, proposed_name, merge_of, scope";

/// Reads a draft from a row of [`DRAFT_COLUMNS`].
pub(crate) fn draft_of(row: &rusqlite::Row<'_>) -> rusqlite::Result<SkillDraft> {
    Ok(SkillDraft {
        id: row.get(0)?,
        name: row.get(1)?,
        description: row.get(2)?,
        body: row.get(3)?,
        created_ms: row.get(4)?,
        null_hypothesis: row.get(5)?,
        evals: row.get(6)?,
        record: row.get(7)?,
        trace: row.get(8)?,
        variant_of: row.get(9)?,
        proposed_name: row.get(10)?,
        merge_of: row.get(11)?,
        scope: row.get(12)?,
    })
}

/// The evals that come with a draft (ADR `a-skill-proves-its-gain`).
#[derive(Debug, Clone, Copy)]
pub struct DraftEvals<'a> {
    /// What the assistant did before the skill, and what changes with it.
    pub null_hypothesis: &'a str,
    /// The eval cases, as JSON.
    pub evals: &'a str,
}

impl DraftEvals<'static> {
    /// No evals: a draft of a build or a test that has none. Its eval run
    /// ends `unmeasured`.
    pub const NONE: Self = Self {
        null_hypothesis: "",
        evals: "[]",
    };
}

fn refuse(message: impl Into<String>) -> AgentError {
    AgentError::new(ErrorKind::Tool, message)
}

impl SqliteStores {
    /// Stores a draft for the call `key`, with its evals, and queues an
    /// eval run for it. Returns its id.
    ///
    /// A revision replaces the text and the evals, and supersedes the eval
    /// run that waited or ran for the old text.
    ///
    /// # Errors
    ///
    /// Returns a `Tool` error for a skill that the engine refuses, or when
    /// [`MAX_DRAFTS`] wait. Returns an error when the store fails.
    pub fn add_skill_draft(
        &self,
        key: &str,
        name: &str,
        description: &str,
        body: &str,
        evals: DraftEvals<'_>,
        now_ms: i64,
    ) -> Result<i64, AgentError> {
        self.add_shaped_skill_draft(
            key,
            name,
            description,
            body,
            evals,
            DraftShape::NONE,
            now_ms,
        )
    }

    /// Stores a draft as [`Self::add_skill_draft`] does, with its structure
    /// (ADR `skills-consolidate-before-accept`). A revision replaces the
    /// structure too.
    ///
    /// # Errors
    ///
    /// As [`Self::add_skill_draft`].
    #[expect(
        clippy::too_many_arguments,
        reason = "each part of a draft is its own column; a struct would only rename them"
    )]
    pub fn add_shaped_skill_draft(
        &self,
        key: &str,
        name: &str,
        description: &str,
        body: &str,
        evals: DraftEvals<'_>,
        shape: DraftShape<'_>,
        now_ms: i64,
    ) -> Result<i64, AgentError> {
        let hypothesis = evals.null_hypothesis.trim();
        let (name, description, body) = (name.trim(), description.trim(), body.trim());
        autumn_harvest_agent::skill::check(name, &SkillText::new(description, body))
            .map_err(|reason| refuse(format!("the skill is not valid: {reason}")))?;
        // A variant may take its proposed name later, so that name must be
        // valid too.
        if !shape.proposed_name.is_empty() {
            autumn_harvest_agent::skill::check(
                shape.proposed_name.trim(),
                &SkillText::new(description, body),
            )
            .map_err(|reason| refuse(format!("the name is not valid: {reason}")))?;
        }
        self.write(|tx| {
            if let Some(id) = tx
                .query_row(
                    "SELECT id FROM skill_drafts WHERE key = ?1",
                    params![key],
                    |row| row.get(0),
                )
                .optional()?
            {
                return Ok(Ok(id));
            }
            // A draft with the name of a waiting draft revises it, so one
            // name waits once.
            if let Some(id) = tx
                .query_row(
                    "SELECT id FROM skill_drafts WHERE name = ?1 AND status = 'draft'",
                    params![name],
                    |row| row.get::<_, i64>(0),
                )
                .optional()?
            {
                tx.execute(
                    "UPDATE skill_drafts SET description = ?1, body = ?2, created_ms = ?3, \
                     key = ?4, null_hypothesis = ?6, evals = ?7, record = ?8, trace = ?9, \
                     variant_of = ?10, proposed_name = ?11, merge_of = ?12, scope = ?13 \
                     WHERE id = ?5",
                    params![
                        description,
                        body,
                        now_ms,
                        key,
                        id,
                        hypothesis,
                        evals.evals,
                        shape.record,
                        shape.trace,
                        shape.variant_of,
                        shape.proposed_name,
                        shape.merge_of,
                        shape.scope
                    ],
                )?;
                crate::skill_evals::queue_draft_run(tx, id, name, evals.evals, now_ms)?;
                // New text needs a new mark: the op that wrote it may have
                // read a page (ADR 0027). This runs in every build, so a
                // build without the council never leaves a stale mark for a
                // build with it.
                tx.execute(
                    "DELETE FROM council_marks WHERE kind = 'skill' AND item = ?1",
                    params![id],
                )?;
                return Ok(Ok(id));
            }
            let waiting: i64 = tx.query_row(
                "SELECT COUNT(*) FROM skill_drafts WHERE status = 'draft'",
                [],
                |row| row.get(0),
            )?;
            if waiting >= MAX_DRAFTS {
                return Ok(Err(refuse(format!(
                    "{MAX_DRAFTS} skill drafts wait for the owner. Wait until they decide"
                ))));
            }
            tx.execute(
                "INSERT INTO skill_drafts \
                 (name, description, body, created_ms, key, null_hypothesis, evals, \
                 record, trace, variant_of, proposed_name, merge_of, scope) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                params![
                    name,
                    description,
                    body,
                    now_ms,
                    key,
                    hypothesis,
                    evals.evals,
                    shape.record,
                    shape.trace,
                    shape.variant_of,
                    shape.proposed_name,
                    shape.merge_of,
                    shape.scope
                ],
            )?;
            let id = tx.last_insert_rowid();
            crate::skill_evals::queue_draft_run(tx, id, name, evals.evals, now_ms)?;
            Ok(Ok(id))
        })?
    }

    /// The scope of each kept skill whose accepted draft said one, by
    /// name (ADR `a-metaskill-writes-the-skill`). An accept clears the
    /// scope of each other accepted draft of its name, so the scope is the
    /// one of the draft that the file holds. A skill that the owner added,
    /// or that came before the scope, has none.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn skill_scopes(&self) -> Result<Vec<(String, String)>, AgentError> {
        self.read(|conn| {
            let mut statement = conn.prepare(
                "SELECT name, scope FROM skill_drafts \
                 WHERE status = 'accepted' AND scope <> '' ORDER BY name",
            )?;
            let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// The drafts that wait, oldest first.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn skill_drafts(&self) -> Result<Vec<SkillDraft>, AgentError> {
        self.read(|conn| {
            let mut statement = conn.prepare(&format!(
                "SELECT {DRAFT_COLUMNS} FROM skill_drafts WHERE status = 'draft' ORDER BY id"
            ))?;
            let rows = statement.query_map([], draft_of)?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// The draft `id`, if it waits or the gate closed it as `no_gain`. The
    /// owner may still accept a no-gain draft.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn skill_draft_any(&self, id: i64) -> Result<Option<(SkillDraft, String)>, AgentError> {
        self.read(|conn| {
            Ok(conn
                .query_row(
                    &format!(
                        "SELECT {DRAFT_COLUMNS}, status FROM skill_drafts \
                         WHERE id = ?1 AND status IN ('draft', 'no_gain')"
                    ),
                    params![id],
                    |row| Ok((draft_of(row)?, row.get(13)?)),
                )
                .optional()?)
        })
    }

    /// The merge drafts that the gate closed as `no_gain`, newest first, at
    /// most `limit`. The owner may still accept one, so its evidence stays
    /// in view.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn failed_skill_merges(&self, limit: i64) -> Result<Vec<SkillDraft>, AgentError> {
        self.read(|conn| {
            let mut statement = conn.prepare(&format!(
                "SELECT {DRAFT_COLUMNS} FROM skill_drafts \
                 WHERE status = 'no_gain' AND merge_of <> '' ORDER BY id DESC LIMIT ?1"
            ))?;
            let rows = statement.query_map(params![limit], draft_of)?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// The id of the draft that the tool call `key` stored, whatever its
    /// status. A retried call reads it before any check that depends on
    /// the drafts that wait now.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn skill_draft_by_key(&self, key: &str) -> Result<Option<SkillDraft>, AgentError> {
        self.read(|conn| {
            Ok(conn
                .query_row(
                    &format!("SELECT {DRAFT_COLUMNS} FROM skill_drafts WHERE key = ?1"),
                    params![key],
                    draft_of,
                )
                .optional()?)
        })
    }

    /// The newest accepted draft named `name`: the draft that a kept skill
    /// of the assistant or the council came from. Its declared use holds
    /// more than the kept text, so a vet of the kept text reads it.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn accepted_skill_draft(&self, name: &str) -> Result<Option<SkillDraft>, AgentError> {
        self.read(|conn| {
            Ok(conn
                .query_row(
                    &format!(
                        "SELECT {DRAFT_COLUMNS} FROM skill_drafts \
                         WHERE status = 'accepted' AND name = ?1 ORDER BY id DESC LIMIT 1"
                    ),
                    params![name],
                    draft_of,
                )
                .optional()?)
        })
    }

    /// Every accepted draft of `name`, newest id first. The owner may
    /// accept an older draft over a newer one, so the id does not say
    /// which one the skill file holds: the caller compares the text.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn accepted_skill_drafts(&self, name: &str) -> Result<Vec<SkillDraft>, AgentError> {
        self.read(|conn| {
            let mut statement = conn.prepare(&format!(
                "SELECT {DRAFT_COLUMNS} FROM skill_drafts \
                 WHERE status = 'accepted' AND name = ?1 ORDER BY id DESC"
            ))?;
            let rows = statement.query_map(params![name], draft_of)?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// The accepted merge drafts, newest first.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn accepted_skill_merges(&self) -> Result<Vec<SkillDraft>, AgentError> {
        self.read(|conn| {
            let mut statement = conn.prepare(&format!(
                "SELECT {DRAFT_COLUMNS} FROM skill_drafts \
                 WHERE status = 'accepted' AND merge_of <> '' ORDER BY id DESC"
            ))?;
            let rows = statement.query_map([], draft_of)?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// The draft `id`, if it waits.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn skill_draft(&self, id: i64) -> Result<Option<SkillDraft>, AgentError> {
        Ok(self
            .skill_drafts()?
            .into_iter()
            .find(|draft| draft.id == id))
    }

    /// Closes the waiting draft `id` as accepted or declined. Returns
    /// whether it waited.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn close_skill_draft(&self, id: i64, accepted: bool) -> Result<bool, AgentError> {
        let status = if accepted { "accepted" } else { "declined" };
        self.write(|tx| {
            let closed = tx.execute(
                "UPDATE skill_drafts SET status = ?2 WHERE id = ?1 AND status = 'draft'",
                params![id, status],
            )? == 1;
            if closed {
                crate::skill_evals::supersede_draft_runs(tx, id)?;
                #[cfg(feature = "session-cases")]
                crate::session_cases::sweep(tx)?;
            }
            Ok(closed)
        })
    }

    /// Declines the merge draft `id` that the gate closed as `no_gain`, so
    /// the owner can close a merge that showed no gain. Returns whether it
    /// closed. A draft that is no merge keeps its `no_gain` status.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn decline_failed_merge(&self, id: i64) -> Result<bool, AgentError> {
        self.write(|tx| {
            let closed = tx.execute(
                "UPDATE skill_drafts SET status = 'declined' \
                 WHERE id = ?1 AND status = 'no_gain' AND merge_of <> ''",
                params![id],
            )? == 1;
            if closed {
                crate::skill_evals::supersede_draft_runs(tx, id)?;
                #[cfg(feature = "session-cases")]
                crate::session_cases::sweep(tx)?;
            }
            Ok(closed)
        })
    }

    /// Accepts the draft `id` that waits or that the gate closed as
    /// `no_gain`, and keeps its evals under its name for a later re-run.
    /// Returns whether it closed.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn accept_skill_draft(&self, id: i64, now_ms: i64) -> Result<bool, AgentError> {
        self.write(|tx| {
            let closed = tx.execute(
                "UPDATE skill_drafts SET status = 'accepted' \
                 WHERE id = ?1 AND status IN ('draft', 'no_gain')",
                params![id],
            )? == 1;
            if closed {
                // Only the draft that the skill file holds now keeps a
                // scope. The owner may accept an older draft over a newer
                // one, so the order of the ids says nothing (ADR
                // `a-metaskill-writes-the-skill`).
                tx.execute(
                    "UPDATE skill_drafts SET scope = '' WHERE status = 'accepted' \
                     AND name = (SELECT name FROM skill_drafts WHERE id = ?1) \
                     AND id <> ?1 AND scope <> ''",
                    params![id],
                )?;
                crate::skill_evals::supersede_draft_runs(tx, id)?;
                // The newest verdict of the current text validates the kept
                // skill on its model, when it is a gain. A run of an older
                // revision or a later no-gain validates nothing. A draft
                // accepted without a gain keeps no validation, so a revision
                // drops the validation of the text that it replaces.
                tx.execute(
                    "INSERT INTO skill_evals (name, null_hypothesis, evals, kept_ms, \
                     validated_model, validated_evals, validated_ms, validated_text) \
                     SELECT d.name, d.null_hypothesis, d.evals, ?2, \
                     COALESCE(r.model, ''), COALESCE(r.evals, ''), r.finished_ms, \
                     COALESCE(r.text_digest, '') \
                     FROM skill_drafts d LEFT JOIN skill_eval_runs r ON r.id = \
                       (SELECT id FROM skill_eval_runs WHERE draft = d.id \
                        AND created_ms >= d.created_ms \
                        AND state NOT IN ('queued', 'running', 'superseded') \
                        ORDER BY id DESC LIMIT 1) \
                       AND r.state = 'gain' AND r.model IS NOT NULL \
                     WHERE d.id = ?1 AND d.evals <> '[]' \
                     ON CONFLICT (name) DO UPDATE SET null_hypothesis = excluded.null_hypothesis, \
                     evals = excluded.evals, kept_ms = excluded.kept_ms, \
                     validated_model = excluded.validated_model, \
                     validated_evals = excluded.validated_evals, \
                     validated_ms = excluded.validated_ms, \
                     validated_text = excluded.validated_text",
                    params![id, now_ms],
                )?;
                tx.execute(
                    "UPDATE skill_evals SET validated_model = '', validated_evals = '', \
                     validated_ms = NULL, validated_text = '' WHERE name = \
                     (SELECT name FROM skill_drafts WHERE id = ?1 AND evals = '[]')",
                    params![id],
                )?;
                // The kept skill keeps its structure, so a later draft is
                // compared with it (ADR `skills-consolidate-before-accept`).
                tx.execute(
                    "INSERT INTO skill_records \
                     (name, record, trace, kept_ms, description, body) \
                     SELECT name, record, trace, ?2, description, body FROM skill_drafts \
                     WHERE id = ?1 AND record <> '' \
                     ON CONFLICT (name) DO UPDATE SET record = excluded.record, \
                     trace = excluded.trace, kept_ms = excluded.kept_ms, \
                     description = excluded.description, body = excluded.body",
                    params![id, now_ms],
                )?;
                #[cfg(feature = "session-cases")]
                crate::session_cases::accept(tx, id)?;
            }
            Ok(closed)
        })
    }

    /// The structure of each kept skill that has one, by name. A record
    /// can describe an older text than the skills folder holds, so compare
    /// its [`KeptRecord::text`] before you use it.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn skill_records(&self) -> Result<Vec<KeptRecord>, AgentError> {
        self.read(|conn| {
            let mut statement = conn.prepare(
                "SELECT name, record, trace, description, body FROM skill_records ORDER BY name",
            )?;
            let rows = statement.query_map([], |row| {
                Ok(KeptRecord {
                    name: row.get(0)?,
                    record: row.get(1)?,
                    trace: row.get(2)?,
                    text: row
                        .get::<_, Option<String>>(3)?
                        .zip(row.get::<_, Option<String>>(4)?),
                })
            })?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// Keeps `record` as the structure of the kept skill `name`, when it has
    /// none: an owner add, a shared skill or a skill from before records
    /// (ADR `skills-consolidate-before-accept`). The assistant derives it
    /// from the text, outside the turn that used the skill, so it has no
    /// trace. `text` is the description and the body that it describes.
    ///
    /// A record that is kept stays, unless it is `stale`: the record that
    /// the caller read, of a text that the skill no longer has. An accept
    /// between that read and this write keeps its own record. Returns
    /// whether `record` was kept.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn fill_skill_record(
        &self,
        name: &str,
        record: &str,
        text: (&str, &str),
        stale: Option<&KeptRecord>,
        now_ms: i64,
    ) -> Result<bool, AgentError> {
        self.write(|tx| {
            if let Some(stale) = stale {
                let (description, body) = stale.text.clone().unzip();
                tx.execute(
                    "DELETE FROM skill_records WHERE name = ?1 AND record = ?2 \
                     AND description IS ?3 AND body IS ?4",
                    params![name, stale.record, description, body],
                )?;
            }
            Ok(tx.execute(
                "INSERT INTO skill_records \
                 (name, record, trace, kept_ms, description, body) \
                 VALUES (?1, ?2, '[]', ?3, ?4, ?5) ON CONFLICT (name) DO NOTHING",
                params![name, record, now_ms, text.0, text.1],
            )? > 0)
        })
    }

    /// Forgets the structure of the kept skill `name`, as a retire or an
    /// owner add does. Its scope goes too (ADR
    /// `a-metaskill-writes-the-skill`): a skill that the owner writes over
    /// it, or adds again later, has no scope. Returns whether it had a
    /// record.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn forget_skill_record(&self, name: &str) -> Result<bool, AgentError> {
        self.write(|tx| {
            tx.execute(
                "UPDATE skill_drafts SET scope = '' \
                 WHERE status = 'accepted' AND name = ?1 AND scope <> ''",
                params![name],
            )?;
            Ok(tx.execute("DELETE FROM skill_records WHERE name = ?1", params![name])? > 0)
        })
    }

    /// Drops the validation of the kept skill `name`, whose text changed
    /// with no eval of its own (ADR `skills-consolidate-before-accept`,
    /// step 4). Its evals stay, for a later re-run. Returns whether it had
    /// one.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn forget_skill_validation(&self, name: &str) -> Result<bool, AgentError> {
        self.write(|tx| {
            Ok(tx.execute(
                "UPDATE skill_evals SET validated_model = '', validated_evals = '', \
                 validated_ms = NULL, validated_text = '' WHERE name = ?1 AND validated_model <> ''",
                params![name],
            )? > 0)
        })
    }

    /// Records that the owner declined a merge of the cluster `digest`,
    /// with its `members`, so it is not proposed again until it changes.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn decline_skill_merge(
        &self,
        digest: &str,
        members: &str,
        now_ms: i64,
    ) -> Result<(), AgentError> {
        self.write(|tx| {
            tx.execute(
                "INSERT INTO skill_merge_declines (digest, members, declined_ms) \
                 VALUES (?1, ?2, ?3) ON CONFLICT (digest) DO NOTHING",
                params![digest, members, now_ms],
            )?;
            Ok(())
        })
    }

    /// The digests of the clusters whose merge the owner declined.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn declined_skill_merges(&self) -> Result<Vec<String>, AgentError> {
        self.read(|conn| {
            let mut statement =
                conn.prepare("SELECT digest FROM skill_merge_declines ORDER BY digest")?;
            let rows = statement.query_map([], |row| row.get(0))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// The owner keeps the variant `id` as a new skill: it takes back the
    /// name that the assistant gave it, waits again, and its evals run
    /// again. A variant that found no gain as a revision may still gain as
    /// a skill of its own, so it may be kept apart too.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn keep_skill_variant_apart(
        &self,
        id: i64,
        kept: &[&str],
        now_ms: i64,
    ) -> Result<KeepApart, AgentError> {
        self.write(|tx| {
            let Some((name, proposed, evals)) = tx
                .query_row(
                    "SELECT name, proposed_name, evals FROM skill_drafts \
                     WHERE id = ?1 AND status IN ('draft', 'no_gain') AND variant_of <> ''",
                    params![id],
                    |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, String>(2)?,
                        ))
                    },
                )
                .optional()?
            else {
                return Ok(KeepApart::NotAVariant);
            };
            let taken: bool = tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM skill_drafts \
                 WHERE name = ?1 AND status = 'draft' AND id <> ?2)",
                params![proposed, id],
                |row| row.get(0),
            )?;
            // A kept skill with that name would make the draft its revision,
            // and accepting it would replace that skill.
            if proposed.is_empty() || proposed == name || taken || kept.contains(&proposed.as_str())
            {
                return Ok(KeepApart::NameTaken(proposed));
            }
            tx.execute(
                "UPDATE skill_drafts SET name = ?2, variant_of = '', proposed_name = '', \
                 status = 'draft' WHERE id = ?1",
                params![id, proposed],
            )?;
            // A new skill asks another question than a revision: with it
            // against without it, not new text against old text. So the
            // evals run again.
            crate::skill_evals::queue_draft_run(tx, id, &proposed, &evals, now_ms)?;
            Ok(KeepApart::Kept(proposed))
        })
    }
}

/// What came of keeping a variant apart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeepApart {
    /// The draft is a new skill now, under this name.
    Kept(String),
    /// No waiting variant has that id.
    NotAVariant,
    /// Its own name is empty, is the name it revises, or a waiting draft
    /// has it.
    NameTaken(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shape<'a>(record: &'a str, variant_of: &'a str, proposed: &'a str) -> DraftShape<'a> {
        DraftShape {
            record,
            trace: "[\"fetch\"]",
            variant_of,
            proposed_name: proposed,
            merge_of: "",
            scope: "",
        }
    }

    #[test]
    fn an_accept_keeps_the_record_and_a_retire_forgets_it() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let id = stores
            .add_shaped_skill_draft(
                "k1",
                "deploy",
                "Ship the site.",
                "1. Build.",
                DraftEvals::NONE,
                shape("{\"r\":1}", "", ""),
                1,
            )
            .unwrap();
        let draft = stores.skill_draft(id).unwrap().unwrap();
        assert_eq!(draft.record, "{\"r\":1}");
        assert_eq!(draft.trace, "[\"fetch\"]");
        assert!(stores.accept_skill_draft(id, 2).unwrap());
        let kept = stores.skill_records().unwrap();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].name, "deploy");
        assert_eq!(kept[0].record, "{\"r\":1}");
        assert!(stores.forget_skill_record("deploy").unwrap());
        assert_eq!(stores.skill_records().unwrap(), Vec::<KeptRecord>::new());
    }

    /// ADR `skills-consolidate-before-accept`: a derived record fills a
    /// skill with none, with no trace, and never replaces a kept one.
    #[test]
    fn a_derived_record_fills_only_a_skill_with_none() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let id = stores
            .add_shaped_skill_draft(
                "k1",
                "deploy",
                "Ship the site.",
                "1. Build.",
                DraftEvals::NONE,
                shape("{\"r\":1}", "", ""),
                1,
            )
            .unwrap();
        assert!(stores.accept_skill_draft(id, 2).unwrap());
        let text = ("Tidy.", "1. Sort.");
        let fill = |name: &str, record: &str, stale: Option<&KeptRecord>| {
            stores
                .fill_skill_record(name, record, text, stale, 3)
                .unwrap()
        };
        assert!(!fill("deploy", "{\"r\":2}", None));
        assert!(fill("tidy", "{\"r\":3}", None));
        let kept: Vec<(String, String, String)> = stores
            .skill_records()
            .unwrap()
            .into_iter()
            .map(|kept| (kept.name, kept.record, kept.trace))
            .collect();
        assert_eq!(
            kept,
            [
                (
                    String::from("deploy"),
                    String::from("{\"r\":1}"),
                    String::from("[\"fetch\"]")
                ),
                (
                    String::from("tidy"),
                    String::from("{\"r\":3}"),
                    String::from("[]")
                ),
            ]
        );
    }

    /// Issue 566: a record names the text that it describes, and only a
    /// stale one that the caller read gives way.
    #[test]
    fn a_stale_record_gives_way_to_the_record_of_the_new_text() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let text = |body: &str| Some((String::from("Tidy."), String::from(body)));
        let fill = |record: &str, body: &str, stale: Option<&KeptRecord>| {
            stores
                .fill_skill_record("tidy", record, ("Tidy.", body), stale, 1)
                .unwrap()
        };
        assert!(fill("{\"r\":1}", "old", None));
        let old = stores.skill_records().unwrap().remove(0);
        assert_eq!(old.text, text("old"));
        assert!(fill("{\"r\":2}", "new", Some(&old)));
        // The record changed since a second caller read `old`, so it stays.
        assert!(!fill("{\"r\":3}", "newer", Some(&old)));
        let kept = stores.skill_records().unwrap();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].record, "{\"r\":2}");
        assert_eq!(kept[0].text, text("new"));
    }

    /// Issue 566: a file of version 40 takes the text of each record from
    /// its accepted draft. A derived record has no draft, so it names no
    /// text, and a fill replaces it.
    #[test]
    fn a_version_40_file_takes_the_text_of_a_record_from_its_draft() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("memory.db");
        {
            let stores = SqliteStores::open(&path).unwrap();
            let id = stores
                .add_shaped_skill_draft(
                    "k1",
                    "deploy",
                    "Ship the site.",
                    "1. Build.",
                    DraftEvals::NONE,
                    shape("{\"r\":1}", "", ""),
                    1,
                )
                .unwrap();
            assert!(stores.accept_skill_draft(id, 2).unwrap());
        }
        {
            let conn = rusqlite::Connection::open(&path).unwrap();
            conn.execute_batch(
                "ALTER TABLE skill_records DROP COLUMN description;
                 ALTER TABLE skill_records DROP COLUMN body;
                 INSERT INTO skill_records (name, record, trace, kept_ms)
                     VALUES ('tidy', '{}', '[]', 3);",
            )
            .unwrap();
            conn.pragma_update(None, "user_version", 40).unwrap();
        }
        let stores = SqliteStores::open(&path).unwrap();
        let kept = stores.skill_records().unwrap();
        assert_eq!(kept[0].name, "deploy");
        assert_eq!(
            kept[0].text,
            Some((String::from("Ship the site."), String::from("1. Build.")))
        );
        assert_eq!((kept[1].name.as_str(), &kept[1].text), ("tidy", &None));
        assert!(
            stores
                .fill_skill_record("tidy", "{}", ("Tidy.", "1. Sort."), Some(&kept[1]), 4)
                .unwrap()
        );
    }

    /// ADR `a-metaskill-writes-the-skill`, step 4: the scope of a name is
    /// the scope of its newest accepted draft, and a draft with none says
    /// nothing.
    #[test]
    fn the_scope_of_a_skill_is_the_scope_of_its_installed_draft() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let add = |key: &str, name: &str, scope: &'static str, at: i64| {
            let id = stores
                .add_shaped_skill_draft(
                    key,
                    name,
                    "Ship the site.",
                    "1. Build.",
                    DraftEvals::NONE,
                    DraftShape {
                        scope,
                        ..shape("{}", "", "")
                    },
                    at,
                )
                .unwrap();
            assert!(stores.accept_skill_draft(id, at).unwrap());
        };
        add("k1", "deploy", PROCEDURE, 1);
        add("k2", "deploy", INVARIANT, 2);
        add("k3", "tone", PROCEDURE, 3);
        add("k4", "tone", "", 4);
        add("k5", "plain", "", 5);
        // An older draft accepted over a newer one takes the name, and its
        // scope with it.
        let older = stores
            .add_shaped_skill_draft(
                "k6",
                "lint",
                "Lint it.",
                "1. Lint.",
                DraftEvals::NONE,
                DraftShape {
                    scope: PROCEDURE,
                    ..shape("{}", "", "")
                },
                6,
            )
            .unwrap();
        // Its evals showed no gain, so a newer draft of the name may come.
        stores
            .write(|tx| {
                Ok(tx.execute(
                    "UPDATE skill_drafts SET status = 'no_gain' WHERE id = ?1",
                    params![older],
                )?)
            })
            .unwrap();
        add("k7", "lint", INVARIANT, 7);
        assert!(stores.accept_skill_draft(older, 8).unwrap());
        assert_eq!(
            stores.skill_scopes().unwrap(),
            vec![
                (String::from("deploy"), String::from(INVARIANT)),
                (String::from("lint"), String::from(PROCEDURE))
            ]
        );
        // An owner add or a retire forgets the scope, so a skill that the
        // owner writes under the name is in both arms of a comparison.
        stores.forget_skill_record("deploy").unwrap();
        stores.forget_skill_record("lint").unwrap();
        assert_eq!(stores.skill_scopes().unwrap(), Vec::new());
    }

    #[test]
    fn a_draft_with_no_record_keeps_none() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let id = stores
            .add_skill_draft("k1", "deploy", "Ship.", "1. Build.", DraftEvals::NONE, 1)
            .unwrap();
        assert!(stores.accept_skill_draft(id, 2).unwrap());
        assert_eq!(stores.skill_records().unwrap(), Vec::<KeptRecord>::new());
    }

    #[test]
    fn a_variant_kept_apart_takes_its_own_name_and_runs_again() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let id = stores
            .add_shaped_skill_draft(
                "k1",
                "deploy",
                "Ship the site.",
                "1. Build.",
                DraftEvals::NONE,
                shape("{}", "deploy", "ship-site"),
                1,
            )
            .unwrap();
        assert_eq!(
            stores.keep_skill_variant_apart(id, &[], 2).unwrap(),
            KeepApart::Kept("ship-site".to_owned())
        );
        let draft = stores.skill_draft(id).unwrap().unwrap();
        assert_eq!(draft.name, "ship-site");
        assert_eq!(draft.variant_of, "");
        assert_eq!(
            stores.keep_skill_variant_apart(id, &[], 3).unwrap(),
            KeepApart::NotAVariant
        );
    }

    // Regression: a variant keeps a name that it may take later, so an
    // invalid one is refused before it is stored.
    #[test]
    fn a_variant_with_an_invalid_proposed_name_is_refused() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let error = stores
            .add_shaped_skill_draft(
                "k1",
                "deploy",
                "Ship the site.",
                "1. Build.",
                DraftEvals::NONE,
                shape("{}", "deploy", "Ship Site"),
                1,
            )
            .unwrap_err();
        assert!(error.to_string().contains("not valid"), "{error}");
        assert_eq!(stores.skill_drafts().unwrap().len(), 0);
    }

    // Regression (#312): a kept skill with the proposed name would make the
    // draft its revision, so the variant keeps waiting as it is.
    #[test]
    fn a_variant_stays_when_a_kept_skill_has_its_own_name() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let id = stores
            .add_shaped_skill_draft(
                "k1",
                "deploy",
                "Ship the site.",
                "1. Build.",
                DraftEvals::NONE,
                shape("{}", "deploy", "ship-site"),
                1,
            )
            .unwrap();
        assert_eq!(
            stores
                .keep_skill_variant_apart(id, &["deploy", "ship-site"], 2)
                .unwrap(),
            KeepApart::NameTaken("ship-site".to_owned())
        );
        assert_eq!(stores.skill_draft(id).unwrap().unwrap().name, "deploy");
    }

    #[test]
    fn a_variant_stays_when_its_own_name_waits() {
        let stores = SqliteStores::open_in_memory().unwrap();
        stores
            .add_skill_draft("k0", "ship-site", "Other.", "1. X.", DraftEvals::NONE, 1)
            .unwrap();
        let id = stores
            .add_shaped_skill_draft(
                "k1",
                "deploy",
                "Ship the site.",
                "1. Build.",
                DraftEvals::NONE,
                shape("{}", "deploy", "ship-site"),
                2,
            )
            .unwrap();
        assert_eq!(
            stores.keep_skill_variant_apart(id, &[], 3).unwrap(),
            KeepApart::NameTaken("ship-site".to_owned())
        );
        assert_eq!(stores.skill_draft(id).unwrap().unwrap().name, "deploy");
    }

    #[test]
    fn a_draft_with_the_name_of_a_waiting_draft_replaces_it() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let first = stores
            .add_skill_draft(
                "k1",
                "deploy",
                "Ship the site.",
                "1. Build.",
                crate::skill_drafts::DraftEvals::NONE,
                1,
            )
            .unwrap();
        let again = stores
            .add_skill_draft(
                "k2",
                "deploy",
                "Ship the site, then tag.",
                "1. Build.\n2. Tag.",
                crate::skill_drafts::DraftEvals::NONE,
                2,
            )
            .unwrap();
        assert_eq!(again, first, "the waiting draft is revised in place");
        let drafts = stores.skill_drafts().unwrap();
        assert_eq!(drafts.len(), 1);
        assert_eq!(drafts[0].description, "Ship the site, then tag.");
        // A retry of the second call finds its row.
        assert_eq!(
            stores
                .add_skill_draft(
                    "k2",
                    "deploy",
                    "Ship the site, then tag.",
                    "x",
                    crate::skill_drafts::DraftEvals::NONE,
                    3
                )
                .unwrap(),
            first
        );
    }

    #[test]
    fn a_draft_waits_once_and_closes_once() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let id = stores
            .add_skill_draft(
                "k",
                "deploy",
                "Ship the site.",
                "1. Build.",
                crate::skill_drafts::DraftEvals::NONE,
                1,
            )
            .unwrap();
        assert_eq!(
            stores
                .add_skill_draft(
                    "k",
                    "deploy",
                    "Ship the site.",
                    "1. Build.",
                    crate::skill_drafts::DraftEvals::NONE,
                    2
                )
                .unwrap(),
            id,
            "a retried call drafts once"
        );
        assert_eq!(stores.skill_draft(id).unwrap().unwrap().name, "deploy");
        assert!(stores.close_skill_draft(id, true).unwrap());
        assert!(!stores.close_skill_draft(id, false).unwrap());
        assert_eq!(stores.skill_drafts().unwrap(), []);
    }

    #[test]
    fn a_bad_skill_or_a_full_list_is_refused() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let refused = |result: Result<i64, AgentError>| {
            assert_eq!(result.unwrap_err().kind(), ErrorKind::Tool);
        };
        refused(stores.add_skill_draft(
            "a",
            "bad name!",
            "d",
            "b",
            crate::skill_drafts::DraftEvals::NONE,
            0,
        ));
        refused(stores.add_skill_draft(
            "b",
            "ok",
            "two\nlines",
            "b",
            crate::skill_drafts::DraftEvals::NONE,
            0,
        ));
        for n in 0..MAX_DRAFTS {
            stores
                .add_skill_draft(
                    &format!("d{n}"),
                    &format!("s{n}"),
                    "d",
                    "b",
                    crate::skill_drafts::DraftEvals::NONE,
                    0,
                )
                .unwrap();
        }
        refused(stores.add_skill_draft(
            "over",
            "more",
            "d",
            "b",
            crate::skill_drafts::DraftEvals::NONE,
            0,
        ));
    }
}
