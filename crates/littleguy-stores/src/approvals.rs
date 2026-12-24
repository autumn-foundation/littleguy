//! The tool calls that wait for a person.
//!
//! The engine sends one notice when a gated call starts to wait. The notice
//! holds the signal of the wait, the tool and the arguments. The daemon
//! keeps each notice as a record, and shows the record to the approver. An
//! approval sends the recorded arguments back. So the approver approves
//! exactly the call that they read.
//!
//! A record has four steps. A notice adds it. The daemon sets the
//! requester when it sees the wait. A decision sets the verdict. The end of
//! the wait closes the record.
//!
//! A record keeps the run of its wait. Each op is its own run, so a record
//! of an earlier op never stands in for a wait of a later op.

use autumn_harvest_agent::AgentError;
use rusqlite::{OptionalExtension, Row, params};
use serde_json::Value;

use super::{Failure, SqliteStores, decode, encode};

/// The most records that the store keeps. A record older than that is
/// closed, so it is safe to forget.
pub const MAX_APPROVALS: i64 = 1_000;

/// A decision on one call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Run the call.
    Approved,
    /// Do not run the call.
    Denied,
}

impl Verdict {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Approved => "approved",
            Self::Denied => "denied",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        match text {
            "approved" => Some(Self::Approved),
            "denied" => Some(Self::Denied),
            _ => None,
        }
    }
}

/// One tool call that needs an approval.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalRecord {
    /// The number that a person uses to decide.
    pub id: i64,
    /// The tool name.
    pub tool: String,
    /// The arguments of the call.
    pub arguments: Value,
    /// Whether the engine cut the arguments. Such a call can only be
    /// denied.
    pub truncated: bool,
    /// Why the policy asks.
    pub reason: String,
    /// The signal of the wait. A later wait on the same signal takes it
    /// from an older record.
    pub signal: Option<String>,
    /// The run of the wait. A record from before store version 34 has
    /// none.
    pub execution: Option<String>,
    /// Who asked for the work, as the daemon wrote it.
    pub requester: Option<String>,
    /// The decision, once a person makes it.
    pub verdict: Option<Verdict>,
    /// Whether the wait ended.
    pub closed: bool,
}

/// One engine notice of a call that waits.
#[derive(Debug, Clone, Copy)]
pub struct Notice<'a> {
    /// The key of the wait. A retried notice has the same key.
    pub key: &'a str,
    /// The run that waits.
    pub execution: &'a str,
    /// The signal that releases the call.
    pub signal: &'a str,
    /// The tool name.
    pub tool: &'a str,
    /// The arguments of the call.
    pub arguments: &'a Value,
    /// Whether the engine cut the arguments.
    pub truncated: bool,
    /// Why the policy asks.
    pub reason: &'a str,
}

const COLUMNS: &str =
    "id, tool, arguments, truncated, reason, signal, requester, verdict, closed, execution";

fn record(row: &Row<'_>) -> rusqlite::Result<(ApprovalRecord, String)> {
    let verdict: Option<String> = row.get(7)?;
    Ok((
        ApprovalRecord {
            id: row.get(0)?,
            tool: row.get(1)?,
            arguments: Value::Null,
            truncated: row.get(3)?,
            reason: row.get(4)?,
            signal: row.get(5)?,
            execution: row.get(9)?,
            requester: row.get(6)?,
            verdict: verdict.as_deref().and_then(Verdict::parse),
            closed: row.get(8)?,
        },
        row.get(2)?,
    ))
}

/// Decodes the arguments of a row read by [`record`].
fn finish((mut found, arguments): (ApprovalRecord, String)) -> Result<ApprovalRecord, Failure> {
    found.arguments = decode(&arguments)?;
    Ok(found)
}

impl SqliteStores {
    /// Keeps the engine notice `notice`. Returns the number of its record.
    ///
    /// A notice with a known key changes nothing, so a retry keeps one
    /// record. A new notice takes its signal from each other record. An
    /// open record that loses its signal stays open, so the daemon sends
    /// its answer. Nobody can decide it.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot write.
    pub fn record_notice(&self, notice: &Notice<'_>) -> Result<i64, AgentError> {
        self.write(|tx| {
            let known = tx
                .query_row(
                    "SELECT id FROM approvals WHERE notice = ?1",
                    params![notice.key],
                    |row| row.get(0),
                )
                .optional()?;
            if let Some(id) = known {
                return Ok(id);
            }
            let stale: i64 = tx.query_row(
                "SELECT COUNT(*) FROM approvals WHERE signal = ?1 AND closed = 0",
                params![notice.signal],
                |row| row.get(0),
            )?;
            if stale > 0 {
                tracing::warn!(
                    signal = notice.signal,
                    "a new wait took the signal of an open request"
                );
            }
            tx.execute(
                "UPDATE approvals SET signal = NULL WHERE signal = ?1",
                params![notice.signal],
            )?;
            tx.execute(
                "INSERT INTO approvals \
                 (notice, execution, tool, arguments, truncated, reason, signal) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    notice.key,
                    notice.execution,
                    notice.tool,
                    encode(notice.arguments)?,
                    notice.truncated,
                    notice.reason,
                    notice.signal,
                ],
            )?;
            let id = tx.last_insert_rowid();
            tx.execute(
                "DELETE FROM approvals WHERE id <= ?1 - ?2 AND closed = 1",
                params![id, MAX_APPROVALS],
            )?;
            Ok(id)
        })
    }

    /// The open record of the wait on `signal` in the run `execution`. It
    /// takes `requester` when it has none. Returns `None` when no notice of
    /// that run came for the wait.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot write or a record does not
    /// decode.
    pub fn claim_wait(
        &self,
        signal: &str,
        execution: &str,
        requester: Option<&str>,
    ) -> Result<Option<ApprovalRecord>, AgentError> {
        const MATCH: &str = "signal = ?1 AND closed = 0 AND (execution IS NULL OR execution = ?2)";
        self.write(|tx| {
            tx.execute(
                &format!("UPDATE approvals SET requester = ?3 WHERE {MATCH} AND requester IS NULL"),
                params![signal, execution, requester],
            )?;
            tx.query_row(
                &format!("SELECT {COLUMNS} FROM approvals WHERE {MATCH}"),
                params![signal, execution],
                record,
            )
            .optional()?
            .map(finish)
            .transpose()
        })
    }

    /// The record with the number `id`.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot read or the record does not
    /// decode.
    pub fn approval(&self, id: i64) -> Result<Option<ApprovalRecord>, AgentError> {
        self.read(|conn| {
            conn.query_row(
                &format!("SELECT {COLUMNS} FROM approvals WHERE id = ?1"),
                params![id],
                record,
            )
            .optional()?
            .map(finish)
            .transpose()
        })
    }

    /// The records whose wait has not ended, oldest first. Each has a
    /// signal, so a person can decide it.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot read or a record does not
    /// decode.
    pub fn open_approvals(&self) -> Result<Vec<ApprovalRecord>, AgentError> {
        self.records("signal IS NOT NULL AND closed = 0")
    }

    /// The records that have not closed, oldest first. A record that lost
    /// its signal to a new wait is one of them, so its answer still goes
    /// out.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot read or a record does not
    /// decode.
    pub fn unclosed_approvals(&self) -> Result<Vec<ApprovalRecord>, AgentError> {
        self.records("closed = 0")
    }

    /// The records that `filter` selects, oldest first.
    fn records(&self, filter: &str) -> Result<Vec<ApprovalRecord>, AgentError> {
        self.read(|conn| {
            let mut statement = conn.prepare(&format!(
                "SELECT {COLUMNS} FROM approvals WHERE {filter} ORDER BY id"
            ))?;
            let rows = statement.query_map([], record)?;
            rows.map(|row| finish(row?)).collect()
        })
    }

    /// Sets the verdict of the open record `id`. Returns `false` when the
    /// record has a verdict already, is closed, or has no signal. So one
    /// call gets one decision.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot write.
    pub fn set_verdict(&self, id: i64, verdict: Verdict) -> Result<bool, AgentError> {
        self.write(|tx| {
            let changed = tx.execute(
                "UPDATE approvals SET verdict = ?1 WHERE id = ?2 AND verdict IS NULL \
                 AND closed = 0 AND signal IS NOT NULL",
                params![verdict.as_str(), id],
            )?;
            Ok(changed == 1)
        })
    }

    /// Sets the reason of the open record `id`, such as when a reviewer
    /// leaves the call to a person and says why.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot write.
    pub fn note_approval(&self, id: i64, reason: &str) -> Result<(), AgentError> {
        self.write(|tx| {
            tx.execute(
                "UPDATE approvals SET reason = ?1 WHERE id = ?2 AND closed = 0",
                params![reason, id],
            )?;
            Ok(())
        })
    }

    /// Keeps `goal`, the goal of the run that waits on the record `id`.
    /// The first goal stays.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot write.
    pub fn keep_approval_goal(&self, id: i64, goal: &str) -> Result<(), AgentError> {
        self.write(|tx| {
            tx.execute(
                "UPDATE approvals SET goal = ?1 WHERE id = ?2 AND goal IS NULL",
                params![goal, id],
            )?;
            Ok(())
        })
    }

    /// The goal of the run that waits on the record `id`, when one is kept.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot read.
    pub fn approval_goal(&self, id: i64) -> Result<Option<String>, AgentError> {
        self.read(|conn| {
            Ok(conn
                .query_row(
                    "SELECT goal FROM approvals WHERE id = ?1",
                    params![id],
                    |row| row.get(0),
                )
                .optional()?
                .flatten())
        })
    }

    /// Records that the wait of `id` ended.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot write.
    pub fn close_approval(&self, id: i64) -> Result<(), AgentError> {
        self.write(|tx| {
            tx.execute("UPDATE approvals SET closed = 1 WHERE id = ?1", params![id])?;
            Ok(())
        })
    }
}
