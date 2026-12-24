//! The merges that the owner asks for across agents (ADR
//! `skills-consolidate-before-accept`).
//!
//! zerg finds a cluster of skills across the owner's agents and sends
//! `propose_merge` to one agent with the source texts, records and kept
//! cases. lg keeps the ask here. `list_plans` lists each open ask in
//! `merges_due`, and the assistant writes the merged draft with
//! `propose_skill`. A decline of that draft closes the ask, so it is not
//! asked of the assistant again. A retry of the owner call with the same
//! key keeps one ask, also after the owner accepted its merge.

use autumn_harvest_agent::AgentError;
use rusqlite::{OptionalExtension, params};

use super::SqliteStores;

/// An ask that waits for a merged draft, or whose draft waits.
pub const OPEN: &str = "open";

/// An ask whose merged draft the owner declined.
pub const DECLINED: &str = "declined";

/// An ask whose merged draft the owner accepted.
pub const ACCEPTED: &str = "accepted";

/// The most asks that no longer wait that the store keeps.
pub const MAX_CLOSED: i64 = 20;

/// What joins the key of a closed ask and its number, once the key is
/// free. The caller refuses an owner key with a control character, so no
/// owner key equals a freed one.
const FREED: &str = "\u{1f}";

/// One merge that the owner asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutsideMerge {
    /// Its number.
    pub id: i64,
    /// The key of the owner call.
    pub key: String,
    /// The sources as JSON, as the owner call sent them.
    pub sources: String,
    /// The digest of the sources.
    pub digest: String,
    /// [`OPEN`], [`DECLINED`] or [`ACCEPTED`].
    pub state: String,
    /// When it came, in Unix milliseconds.
    pub created_ms: i64,
}

fn merge_of(row: &rusqlite::Row<'_>) -> rusqlite::Result<OutsideMerge> {
    Ok(OutsideMerge {
        id: row.get(0)?,
        key: row.get(1)?,
        sources: row.get(2)?,
        digest: row.get(3)?,
        state: row.get(4)?,
        created_ms: row.get(5)?,
    })
}

const COLUMNS: &str = "id, key, sources, digest, state, created_ms";

/// The newest accepted ask of `key` or `digest`.
fn accepted_of(
    conn: &rusqlite::Connection,
    key: &str,
    digest: &str,
) -> rusqlite::Result<Option<OutsideMerge>> {
    conn.query_row(
        &format!(
            "SELECT {COLUMNS} FROM outside_merges WHERE (key = ?1 OR digest = ?2) \
             AND state = 'accepted' ORDER BY id DESC LIMIT 1"
        ),
        params![key, digest],
        merge_of,
    )
    .optional()
}

impl SqliteStores {
    /// Keeps the ask of the owner call `key` and returns its number. A
    /// retry of the call returns the open ask that the first one kept. An
    /// open ask of the same `digest` stands for this one too.
    ///
    /// An accepted ask of the key or the digest also stands, since its merge
    /// is done and no draft could answer a second ask. `undone` names an
    /// accepted ask whose merge the owner took back, which stands no more.
    /// A declined or undone ask frees its key, so the owner may ask again.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn add_outside_merge(
        &self,
        key: &str,
        sources: &str,
        digest: &str,
        undone: Option<i64>,
        now_ms: i64,
    ) -> Result<i64, AgentError> {
        self.write(|tx| {
            let found: Option<i64> = tx
                .query_row(
                    "SELECT id FROM outside_merges WHERE (key = ?1 OR digest = ?2) \
                     AND state = 'open' ORDER BY id LIMIT 1",
                    params![key, digest],
                    |row| row.get(0),
                )
                .optional()?;
            if let Some(id) = found {
                return Ok(id);
            }
            let accepted = accepted_of(tx, key, digest)?.map(|ask| ask.id);
            if let Some(id) = accepted.filter(|id| undone != Some(*id)) {
                return Ok(id);
            }
            tx.execute(
                "UPDATE outside_merges SET key = key || ?2 || id \
                 WHERE key = ?1 AND state <> 'open'",
                params![key, FREED],
            )?;
            tx.execute(
                "INSERT INTO outside_merges (key, sources, digest, state, created_ms) \
                 VALUES (?1, ?2, ?3, 'open', ?4)",
                params![key, sources, digest, now_ms],
            )?;
            let id = tx.last_insert_rowid();
            tx.execute(
                "DELETE FROM outside_merges WHERE state <> 'open' AND id NOT IN \
                 (SELECT id FROM outside_merges WHERE state <> 'open' \
                  ORDER BY id DESC LIMIT ?1)",
                params![MAX_CLOSED],
            )?;
            Ok(id)
        })
    }

    /// The newest accepted ask of the owner call `key` or of the same
    /// `digest`, if the store keeps one.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn accepted_outside_merge(
        &self,
        key: &str,
        digest: &str,
    ) -> Result<Option<OutsideMerge>, AgentError> {
        self.read(|conn| Ok(accepted_of(conn, key, digest)?))
    }

    /// The ask `id`, if the store keeps it.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn outside_merge(&self, id: i64) -> Result<Option<OutsideMerge>, AgentError> {
        self.read(|conn| {
            Ok(conn
                .query_row(
                    &format!("SELECT {COLUMNS} FROM outside_merges WHERE id = ?1"),
                    params![id],
                    merge_of,
                )
                .optional()?)
        })
    }

    /// The open asks, oldest first.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn open_outside_merges(&self) -> Result<Vec<OutsideMerge>, AgentError> {
        self.read(|conn| {
            let mut statement = conn.prepare(&format!(
                "SELECT {COLUMNS} FROM outside_merges WHERE state = 'open' ORDER BY id"
            ))?;
            let rows = statement.query_map([], merge_of)?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// Closes the open ask `id` as `state`. Returns whether it was open.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn close_outside_merge(&self, id: i64, state: &str) -> Result<bool, AgentError> {
        self.write(|tx| {
            let changed = tx.execute(
                "UPDATE outside_merges SET state = ?2 WHERE id = ?1 AND state = 'open'",
                params![id, state],
            )?;
            Ok(changed == 1)
        })
    }
}

#[cfg(test)]
mod tests;
