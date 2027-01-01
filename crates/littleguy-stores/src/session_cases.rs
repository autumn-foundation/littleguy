//! The session cases of the skills (ADR `skill-cases-come-from-real-work`).
//!
//! A session case is an eval case that littleguy made from a real message
//! of the owner, with the words that it came from. It belongs to a draft
//! or to a kept skill:
//!
//! - An accept moves the cases of the draft to its skill, in the write that
//!   accepts it.
//! - A merge moves the cases of its sources to the merged skill.
//! - A retire deletes the cases of the skill.
//!
//! A case that the owner drops leaves its message id and no words, so the
//! same message never gives that skill another case.

use std::collections::HashMap;

use autumn_harvest_agent::AgentError;
use littleguy_core::prompt_gate::Side;
use littleguy_core::session_case::{Kind, MAX_KEPT, keeps_side, side};
use littleguy_core::skill_gate::Check;
use littleguy_core::{MessageId, SessionCaseId};
use rusqlite::{Connection, OptionalExtension, Row, Transaction, params};

use super::{Failure, SqliteStores};

/// What a session case tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaseOf<'a> {
    /// The kept skill of this name.
    Skill(&'a str),
    /// The skill draft of this number.
    Draft(i64),
}

impl<'a> CaseOf<'a> {
    /// The `skill` and the `draft` column of its rows.
    const fn columns(self) -> (&'a str, i64) {
        match self {
            Self::Skill(name) => (name, 0),
            Self::Draft(id) => ("", id),
        }
    }
}

/// A case that passed its rules and may join.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewSessionCase {
    /// The id of the message that gave the task.
    pub message: MessageId,
    /// The id of the next message of the owner.
    pub next: MessageId,
    /// What the owner said of the reply.
    pub kind: Kind,
    /// One message to the agent.
    pub task: String,
    /// The checks of the answer.
    pub checks: Vec<Check>,
    /// The words that corrected the reply.
    pub quote: Option<String>,
}

/// A session case that joined.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionCase {
    /// Its number.
    pub id: SessionCaseId,
    /// The case.
    pub case: NewSessionCase,
    /// Its side. It never changes.
    pub side: Side,
    /// When it joined, in epoch milliseconds.
    pub created_ms: i64,
}

/// A live session case and the skill that it tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnedCase {
    /// The name of the kept skill, or of the skill that the draft writes.
    pub skill: String,
    /// The draft, for a case of a draft.
    pub draft: Option<i64>,
    /// The case.
    pub case: SessionCase,
}

/// What an edit of a session case did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edited {
    /// The case holds the new text.
    Done,
    /// No live case has the number.
    Unknown,
    /// A case on the other side has one of the check texts, so the edit
    /// would let the two sides share it.
    OtherSide,
}

/// The rows of one owner that hold a case, newest first.
const LIVE: &str = "SELECT id, message, next, kind, task, checks, quote, side, created_ms \
     FROM session_cases WHERE skill = ?1 AND draft = ?2 AND dropped = 0 ORDER BY id DESC";

/// The case of `row`, or `None` for a message id that does not read, and
/// for a kind or a side that this build does not know.
fn case_of(row: &Row<'_>) -> Result<Option<SessionCase>, Failure> {
    let (kind, side): (String, String) = (row.get(3)?, row.get(7)?);
    let checks: String = row.get(5)?;
    let checks = serde_json::from_str(&checks).map_err(Failure::Json)?;
    let (Some(kind), Some(side)) = (Kind::from_label(&kind), Side::from_label(&side)) else {
        return Ok(None);
    };
    let (message, next): (String, String) = (row.get(1)?, row.get(2)?);
    let (Ok(message), Ok(next)) = (MessageId::new(message), MessageId::new(next)) else {
        return Ok(None);
    };
    Ok(Some(SessionCase {
        id: SessionCaseId::new(row.get(0)?),
        case: NewSessionCase {
            message,
            next,
            kind,
            task: row.get(4)?,
            checks,
            quote: row.get(6)?,
        },
        side,
        created_ms: row.get(8)?,
    }))
}

/// The live cases of `of`, newest first.
fn live(conn: &Connection, of: CaseOf<'_>) -> Result<Vec<SessionCase>, Failure> {
    let (skill, draft) = of.columns();
    let mut statement = conn.prepare(LIVE)?;
    let mut rows = statement.query(params![skill, draft])?;
    let mut cases = Vec::new();
    while let Some(row) = rows.next()? {
        cases.extend(case_of(row)?);
    }
    Ok(cases)
}

/// The side and the checks of each of `cases`, as the rules read them.
fn sides(cases: &[SessionCase]) -> Vec<(Side, Vec<Check>)> {
    cases
        .iter()
        .map(|found| (found.side, found.case.checks.clone()))
        .collect()
}

/// Deletes the oldest live cases of `of` past [`MAX_KEPT`].
fn trim(tx: &Transaction<'_>, of: CaseOf<'_>) -> Result<(), Failure> {
    let (skill, draft) = of.columns();
    tx.execute(
        "DELETE FROM session_cases WHERE id IN \
         (SELECT id FROM session_cases WHERE skill = ?1 AND draft = ?2 AND dropped = 0 \
          ORDER BY id DESC LIMIT -1 OFFSET ?3)",
        params![skill, draft, i64::try_from(MAX_KEPT).unwrap_or(i64::MAX)],
    )?;
    Ok(())
}

/// Moves the cases of `from` to `to`. A case goes when `to` has a row of
/// its message, or a case with its check text on the other side.
fn move_cases(tx: &Transaction<'_>, from: CaseOf<'_>, to: CaseOf<'_>) -> Result<(), Failure> {
    if from == to {
        return Ok(());
    }
    let mut kept = sides(&live(tx, to)?);
    let ((old_skill, old_draft), (skill, draft)) = (from.columns(), to.columns());
    tx.execute(
        "DELETE FROM session_cases WHERE skill = ?1 AND draft = ?2 AND message IN \
         (SELECT message FROM session_cases WHERE skill = ?3 AND draft = ?4)",
        params![old_skill, old_draft, skill, draft],
    )?;
    for case in live(tx, from)? {
        if keeps_side(case.side, &case.case.checks, &kept) {
            kept.push((case.side, case.case.checks));
        } else {
            tx.execute(
                "DELETE FROM session_cases WHERE id = ?1",
                params![case.id.get()],
            )?;
        }
    }
    tx.execute(
        "UPDATE session_cases SET skill = ?3, draft = ?4 WHERE skill = ?1 AND draft = ?2",
        params![old_skill, old_draft, skill, draft],
    )?;
    // The older look stays, so no message between the two goes unread.
    tx.execute(
        "INSERT INTO session_looks (skill, draft, at_ms) \
         SELECT ?3, ?4, at_ms FROM session_looks WHERE skill = ?1 AND draft = ?2 \
         ON CONFLICT (skill, draft) DO UPDATE SET at_ms = min(at_ms, excluded.at_ms)",
        params![old_skill, old_draft, skill, draft],
    )?;
    tx.execute(
        "DELETE FROM session_looks WHERE skill = ?1 AND draft = ?2",
        params![old_skill, old_draft],
    )?;
    trim(tx, to)
}

/// Moves the cases of the draft `id` to the skill that its accept wrote.
pub(crate) fn accept(tx: &Transaction<'_>, id: i64) -> Result<(), Failure> {
    let name: Option<String> = tx
        .query_row(
            "SELECT name FROM skill_drafts WHERE id = ?1",
            params![id],
            |row| row.get(0),
        )
        .optional()?;
    name.map_or(Ok(()), |name| {
        move_cases(tx, CaseOf::Draft(id), CaseOf::Skill(&name))
    })
}

/// Deletes the cases and the look of each draft that no owner can accept
/// any more.
pub(crate) fn sweep(tx: &Transaction<'_>) -> Result<(), Failure> {
    for table in ["session_cases", "session_looks"] {
        tx.execute(
            &format!(
                "DELETE FROM {table} WHERE draft > 0 AND NOT EXISTS \
                 (SELECT 1 FROM skill_drafts d WHERE d.id = {table}.draft \
                  AND d.status IN ('draft', 'no_gain'))"
            ),
            [],
        )?;
    }
    Ok(())
}

impl SqliteStores {
    /// Adds `case` to the cases of `of` on its fixed side, and keeps the
    /// newest [`MAX_KEPT`]. Returns its side, or `None` when it does not
    /// join: a case of the same message is there or was dropped, or its
    /// check texts are on both sides.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn join_session_case(
        &self,
        of: CaseOf<'_>,
        case: &NewSessionCase,
        now_ms: i64,
    ) -> Result<Option<Side>, AgentError> {
        self.write(|tx| {
            sweep(tx)?;
            let Some(side) = side(case.message.as_str(), &case.checks, &sides(&live(tx, of)?))
            else {
                return Ok(None);
            };
            let (skill, draft) = of.columns();
            let checks = serde_json::to_string(&case.checks).map_err(Failure::Json)?;
            let joined = tx.execute(
                "INSERT INTO session_cases \
                 (skill, draft, message, next, kind, task, checks, quote, side, created_ms) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10) \
                 ON CONFLICT (skill, draft, message) DO NOTHING",
                params![
                    skill,
                    draft,
                    case.message.as_str(),
                    case.next.as_str(),
                    case.kind.label(),
                    case.task,
                    checks,
                    case.quote,
                    side.label(),
                    now_ms
                ],
            )? == 1;
            trim(tx, of)?;
            Ok(joined.then_some(side))
        })
    }

    /// The live cases of `of`, newest first.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn session_cases(&self, of: CaseOf<'_>) -> Result<Vec<SessionCase>, AgentError> {
        self.read(|conn| live(conn, of))
    }

    /// The ids of the messages that gave `of` a case, dropped ones too.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn session_case_messages(&self, of: CaseOf<'_>) -> Result<Vec<MessageId>, AgentError> {
        let (skill, draft) = of.columns();
        self.read(|conn| {
            let mut statement = conn.prepare(
                "SELECT message FROM session_cases WHERE skill = ?1 AND draft = ?2 ORDER BY id",
            )?;
            let rows = statement.query_map(params![skill, draft], |row| row.get(0))?;
            let ids = rows.collect::<rusqlite::Result<Vec<String>>>()?;
            Ok(ids
                .into_iter()
                .filter_map(|id| MessageId::new(id).ok())
                .collect())
        })
    }

    /// When littleguy last looked for cases of `of` in the past messages, in
    /// epoch milliseconds. `None` before the first look.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn session_look(&self, of: CaseOf<'_>) -> Result<Option<i64>, AgentError> {
        let (skill, draft) = of.columns();
        self.read(|conn| {
            Ok(conn
                .query_row(
                    "SELECT at_ms FROM session_looks WHERE skill = ?1 AND draft = ?2",
                    params![skill, draft],
                    |row| row.get(0),
                )
                .optional()?)
        })
    }

    /// When the last look for cases of each kept skill ran, by the name of
    /// the skill. A skill with no look has no entry.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn skill_looks(&self) -> Result<HashMap<String, i64>, AgentError> {
        self.read(|conn| {
            let mut statement =
                conn.prepare("SELECT skill, at_ms FROM session_looks WHERE draft = 0")?;
            let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// Records a look for cases of `of` at `now_ms`.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn note_session_look(&self, of: CaseOf<'_>, now_ms: i64) -> Result<(), AgentError> {
        let (skill, draft) = of.columns();
        self.write(|tx| {
            tx.execute(
                "INSERT INTO session_looks (skill, draft, at_ms) VALUES (?1, ?2, ?3) \
                 ON CONFLICT (skill, draft) DO UPDATE SET at_ms = excluded.at_ms",
                params![skill, draft, now_ms],
            )?;
            Ok(())
        })
    }

    /// Every live case with its skill, in the order of the skills, and
    /// newest first inside each.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn all_session_cases(&self) -> Result<Vec<OwnedCase>, AgentError> {
        self.read(|conn| {
            let mut statement = conn.prepare(
                "SELECT c.id, c.message, c.next, c.kind, c.task, c.checks, c.quote, c.side, \
                        c.created_ms, coalesce(d.name, c.skill), c.draft \
                 FROM session_cases c LEFT JOIN skill_drafts d ON d.id = c.draft \
                 WHERE c.dropped = 0 ORDER BY 10, c.draft, c.id DESC \
                 /* scan: the owner reads every case, at most 20 for each skill */",
            )?;
            let mut rows = statement.query([])?;
            let mut cases = Vec::new();
            while let Some(row) = rows.next()? {
                if let Some(case) = case_of(row)? {
                    cases.push(OwnedCase {
                        skill: row.get(9)?,
                        draft: Some(row.get(10)?).filter(|draft| *draft > 0),
                        case,
                    });
                }
            }
            Ok(cases)
        })
    }

    /// Gives the case `id` another task and other checks for the owner. It
    /// keeps its side, its message and its quote.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn edit_session_case(
        &self,
        id: SessionCaseId,
        task: &str,
        checks: &[Check],
    ) -> Result<Edited, AgentError> {
        self.write(|tx| {
            let owner: Option<(String, i64)> = tx
                .query_row(
                    "SELECT skill, draft FROM session_cases WHERE id = ?1 AND dropped = 0",
                    params![id.get()],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;
            let Some((skill, draft)) = owner else {
                return Ok(Edited::Unknown);
            };
            let of = if draft > 0 {
                CaseOf::Draft(draft)
            } else {
                CaseOf::Skill(&skill)
            };
            let (own, others): (Vec<_>, Vec<_>) =
                live(tx, of)?.into_iter().partition(|found| found.id == id);
            let Some(own) = own.first() else {
                return Ok(Edited::Unknown);
            };
            if !keeps_side(own.side, checks, &sides(&others)) {
                return Ok(Edited::OtherSide);
            }
            let checks = serde_json::to_string(checks).map_err(Failure::Json)?;
            tx.execute(
                "UPDATE session_cases SET task = ?2, checks = ?3 WHERE id = ?1",
                params![id.get(), task, checks],
            )?;
            Ok(Edited::Done)
        })
    }

    /// Drops the case `id` for the owner. Its words go, and its message id
    /// stays, so the message gives no other case. Returns whether a live
    /// case had the number.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn drop_session_case(&self, id: SessionCaseId) -> Result<bool, AgentError> {
        self.write(|tx| {
            Ok(tx.execute(
                "UPDATE session_cases SET dropped = 1, task = '', checks = '[]', quote = NULL \
                 WHERE id = ?1 AND dropped = 0",
                params![id.get()],
            )? == 1)
        })
    }

    /// Deletes the cases of the retired skill `name`, dropped ones too.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn forget_session_cases(&self, name: &str) -> Result<(), AgentError> {
        self.write(|tx| {
            tx.execute(
                "DELETE FROM session_cases WHERE skill = ?1 AND draft = 0",
                params![name],
            )?;
            tx.execute(
                "DELETE FROM session_looks WHERE skill = ?1 AND draft = 0",
                params![name],
            )?;
            Ok(())
        })
    }

    /// Moves the cases of the kept skill `source` to the skill `into` that
    /// absorbed it.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn merge_session_cases(&self, source: &str, into: &str) -> Result<(), AgentError> {
        self.write(|tx| move_cases(tx, CaseOf::Skill(source), CaseOf::Skill(into)))
    }
}

#[cfg(test)]
mod tests;
