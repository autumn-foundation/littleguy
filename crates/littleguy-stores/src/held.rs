//! Memory edits that wait for the owner (ADR `outside-text-is-held-apart`).
//!
//! A write to the `memory` or the `user` block from a conversation that
//! read outside text does not change the block. It waits here until the
//! owner keeps or drops it. The mark of each op end lives here too, by its
//! episode id, so a consolidation pass knows whether it read outside text.

use autumn_harvest_agent::AgentError;
use littleguy_core::held::same_text;
use rusqlite::{Connection, OptionalExtension, params};

use super::SqliteStores;

/// The days after which a held edit that nobody answers ends.
pub const EXPIRE_DAYS: i64 = 30;

/// The days for which the mark of an episode stays. A pass reads the
/// episodes of the last days, so an older mark has no reader.
pub const MARK_DAYS: i64 = 90;

/// One day in epoch milliseconds.
const DAY_MS: i64 = 86_400_000;

/// The edit that a held entry would make.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HeldEdit {
    /// Add `text` to the block.
    Add {
        /// The new entry.
        text: String,
    },
    /// Put `text` in place of `old`.
    Replace {
        /// The entry that the edit replaces.
        old: String,
        /// The new entry.
        text: String,
    },
    /// Take `old` out of the block.
    Remove {
        /// The entry that the edit removes.
        old: String,
    },
}

impl HeldEdit {
    /// The name of the edit, as the table keeps it.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Add { .. } => "add",
            Self::Replace { .. } => "replace",
            Self::Remove { .. } => "remove",
        }
    }

    /// The new text of the edit, or the removed entry of a remove.
    #[must_use]
    pub fn text(&self) -> &str {
        match self {
            Self::Add { text } | Self::Replace { text, .. } => text,
            Self::Remove { old } => old,
        }
    }

    /// The entry that the edit replaces or removes.
    #[must_use]
    pub fn old(&self) -> Option<&str> {
        match self {
            Self::Add { .. } => None,
            Self::Replace { old, .. } | Self::Remove { old } => Some(old),
        }
    }

    fn from_row(name: &str, old: Option<String>, text: String) -> rusqlite::Result<Self> {
        match (name, old) {
            ("add", None) => Ok(Self::Add { text }),
            ("replace", Some(old)) => Ok(Self::Replace { old, text }),
            ("remove", Some(old)) => Ok(Self::Remove { old }),
            (other, _) => Err(rusqlite::Error::InvalidColumnType(
                0,
                format!("held edit {other}"),
                rusqlite::types::Type::Text,
            )),
        }
    }
}

/// Who wrote a held edit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeldSource {
    /// The `memory` tool, in a conversation that read outside text.
    Tool,
    /// The nightly pass, from an episode that read outside text.
    Pass,
}

impl HeldSource {
    /// The name of the source, as the table keeps it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Tool => "tool",
            Self::Pass => "pass",
        }
    }

    fn parse(name: &str) -> Self {
        if name == "pass" {
            Self::Pass
        } else {
            Self::Tool
        }
    }
}

/// What came of a held edit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeldState {
    /// It waits for the owner.
    Waiting,
    /// The owner kept it, and the edit applied.
    Kept,
    /// The owner dropped it.
    Dropped,
    /// Nobody answered in [`EXPIRE_DAYS`].
    Expired,
    /// A newer held edit of the same entry took its place.
    Superseded,
    /// A keep found the entry that it changes gone from the block.
    Stale,
}

impl HeldState {
    /// The name of the state, as the table keeps it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Waiting => "waiting",
            Self::Kept => "kept",
            Self::Dropped => "dropped",
            Self::Expired => "expired",
            Self::Superseded => "superseded",
            Self::Stale => "stale",
        }
    }

    fn parse(name: &str) -> Self {
        match name {
            "kept" => Self::Kept,
            "dropped" => Self::Dropped,
            "expired" => Self::Expired,
            "superseded" => Self::Superseded,
            "stale" => Self::Stale,
            _ => Self::Waiting,
        }
    }
}

/// A held edit to record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewHeld {
    /// The memory scope of the block.
    pub scope: String,
    /// The label of the block, `memory` or `user`.
    pub block: String,
    /// The edit.
    pub edit: HeldEdit,
    /// The flow labels of the write.
    pub labels: Vec<String>,
    /// Who wrote it.
    pub source: HeldSource,
    /// The edit key of the write. One write holds one edit at most.
    pub key: String,
    /// When the write came, in epoch milliseconds.
    pub at_ms: i64,
}

/// One held edit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldEntry {
    /// The id that the owner keeps or drops it by.
    pub id: i64,
    /// The memory scope of the block.
    pub scope: String,
    /// The label of the block.
    pub block: String,
    /// The edit.
    pub edit: HeldEdit,
    /// The flow labels of the write.
    pub labels: Vec<String>,
    /// Who wrote it.
    pub source: HeldSource,
    /// The edit key of the write.
    pub key: String,
    /// When the write came, in epoch milliseconds.
    pub at_ms: i64,
    /// What came of it.
    pub state: HeldState,
    /// When the owner or the expiry decided it.
    pub decided_ms: Option<i64>,
    /// The block state of the last keep attempt, unless the store refused
    /// it. A retry uses it again (`littleguy_core::edit_attempt`).
    pub attempt: Option<u64>,
}

/// How the held edits of a time went.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct HeldStats {
    /// The edits that wait now.
    pub waiting: u32,
    /// The edits that the owner kept.
    pub kept: u32,
    /// The edits that the owner dropped.
    pub dropped: u32,
    /// The edits that nobody answered.
    pub expired: u32,
    /// The edits that a newer edit of the same entry replaced. A daemon
    /// from before this count leaves it out, so it reads as 0.
    #[serde(default)]
    pub superseded: u32,
    /// The edits whose entry was gone when the owner kept them. A daemon
    /// from before this count leaves it out, so it reads as 0.
    #[serde(default)]
    pub stale: u32,
}

const COLUMNS: &str = "id, scope, block, op, old, text, labels, source, edit_key, at_ms, state, \
     decided_ms, attempt";

fn entry(row: &rusqlite::Row<'_>) -> rusqlite::Result<HeldEntry> {
    let op: String = row.get(3)?;
    let labels: String = row.get(6)?;
    let source: String = row.get(7)?;
    let state: String = row.get(10)?;
    Ok(HeldEntry {
        id: row.get(0)?,
        scope: row.get(1)?,
        block: row.get(2)?,
        edit: HeldEdit::from_row(&op, row.get(4)?, row.get(5)?)?,
        labels: serde_json::from_str(&labels).unwrap_or_default(),
        source: HeldSource::parse(&source),
        key: row.get(8)?,
        at_ms: row.get(9)?,
        state: HeldState::parse(&state),
        decided_ms: row.get(11)?,
        attempt: row.get::<_, Option<i64>>(12)?.map(i64::cast_unsigned),
    })
}

/// Ends each older waiting copy of `held`, the new row `id`, as superseded.
fn end_copies(tx: &Connection, id: i64, held: &NewHeld) -> rusqlite::Result<()> {
    let mut statement = tx.prepare_cached(
        "SELECT id, text FROM held_entries WHERE state = 'waiting' AND id <> ?1 \
         AND scope = ?2 AND block = ?3 AND op = ?4 AND old IS ?5",
    )?;
    let waiting = statement
        .query_map(
            params![
                id,
                held.scope,
                held.block,
                held.edit.name(),
                held.edit.old()
            ],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
        )?
        .collect::<Result<Vec<_>, _>>()?;
    for (older, text) in waiting {
        let copy = match &held.edit {
            HeldEdit::Add { text: new } => text == *new,
            HeldEdit::Replace { text: new, .. } => same_text(&text, new),
            HeldEdit::Remove { .. } => true,
        };
        if copy {
            tx.execute(
                "UPDATE held_entries SET state = 'superseded', decided_ms = ?2 WHERE id = ?1",
                params![older, held.at_ms],
            )?;
        }
    }
    Ok(())
}

impl SqliteStores {
    /// Records whether the op of `episode` ended with outside text in its
    /// conversation. A second record of one episode keeps the mark set.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn mark_episode(&self, episode: &str, outside: bool, at_ms: i64) -> Result<(), AgentError> {
        self.write(|tx| {
            tx.execute(
                "INSERT INTO episode_marks (episode, outside, at_ms) VALUES (?1, ?2, ?3) \
                 ON CONFLICT (episode) DO UPDATE SET outside = MAX(outside, excluded.outside)",
                params![episode, outside, at_ms],
            )?;
            Ok(())
        })
    }

    /// Whether any of `episodes` carries the outside mark. An episode with
    /// no mark, from before marks or from a store that lost it, counts as
    /// marked.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn any_marked(&self, episodes: &[String]) -> Result<bool, AgentError> {
        self.read(|conn| {
            let mut statement =
                conn.prepare_cached("SELECT outside FROM episode_marks WHERE episode = ?1")?;
            for episode in episodes {
                let outside: Option<bool> = statement
                    .query_row(params![episode], |row| row.get(0))
                    .optional()?;
                if outside != Some(false) {
                    return Ok(true);
                }
            }
            Ok(false)
        })
    }

    /// Records `held`, once for its scope and edit key. Returns its id.
    ///
    /// A new edit takes the place of each older waiting copy of the same
    /// change: the same scope, block and kind of edit, the same old entry,
    /// and a new text that says the same (`littleguy_core::held::same_text`).
    /// An add takes the place of an add with the same text. Each nightly
    /// pass can hold the same change again. Without this, a keep of one copy
    /// leaves the others to fail.
    ///
    /// Two different edits of one entry both wait. Otherwise a later edit
    /// from a page ends a change that the owner did not decide yet, and
    /// nothing tells the owner (issue 573).
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn hold(&self, held: &NewHeld) -> Result<i64, AgentError> {
        let labels = serde_json::to_string(&held.labels).unwrap_or_else(|_| String::from("[]"));
        self.write(|tx| {
            let inserted = tx.execute(
                "INSERT INTO held_entries \
                 (scope, block, op, old, text, labels, source, edit_key, at_ms, state) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'waiting') \
                 ON CONFLICT (scope, edit_key) DO NOTHING",
                params![
                    held.scope,
                    held.block,
                    held.edit.name(),
                    held.edit.old(),
                    match &held.edit {
                        HeldEdit::Remove { .. } => "",
                        edit => edit.text(),
                    },
                    labels,
                    held.source.name(),
                    held.key,
                    held.at_ms
                ],
            )?;
            let id: i64 = tx.query_row(
                "SELECT id FROM held_entries WHERE scope = ?1 AND edit_key = ?2",
                params![held.scope, held.key],
                |row| row.get(0),
            )?;
            // A replay of the same key inserts nothing, so it ends nothing.
            if inserted > 0 {
                end_copies(tx, id, held)?;
            }
            Ok(id)
        })
    }

    /// The held edits that wait for the owner, oldest first.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn held_waiting(&self) -> Result<Vec<HeldEntry>, AgentError> {
        self.read(|conn| {
            let mut statement = conn.prepare_cached(&format!(
                "SELECT {COLUMNS} FROM held_entries WHERE state = 'waiting' ORDER BY id"
            ))?;
            let rows = statement.query_map([], entry)?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        })
    }

    /// How many held edits wait for the owner.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn held_count(&self) -> Result<u32, AgentError> {
        self.read(|conn| {
            Ok(conn.query_row(
                "SELECT COUNT(*) FROM held_entries WHERE state = 'waiting'",
                [],
                |row| row.get(0),
            )?)
        })
    }

    /// The held edit `id`, in any state.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn held_entry(&self, id: i64) -> Result<Option<HeldEntry>, AgentError> {
        self.read(|conn| {
            Ok(conn
                .query_row(
                    &format!("SELECT {COLUMNS} FROM held_entries WHERE id = ?1"),
                    params![id],
                    entry,
                )
                .optional()?)
        })
    }

    /// Saves `attempt`, the block state of a keep, on the held edit `id`
    /// while it waits. `None` clears the attempt. Returns false when the
    /// edit is decided or not there.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn save_held_attempt(&self, id: i64, attempt: Option<u64>) -> Result<bool, AgentError> {
        self.write(|tx| {
            Ok(tx.execute(
                "UPDATE held_entries SET attempt = ?2 WHERE id = ?1 AND state = 'waiting'",
                params![id, attempt.map(u64::cast_signed)],
            )? > 0)
        })
    }

    /// Ends the held edit `id` with `state`, when it still waits. Returns
    /// whether it waited.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn decide_held(&self, id: i64, state: HeldState, now_ms: i64) -> Result<bool, AgentError> {
        self.write(|tx| {
            Ok(tx.execute(
                "UPDATE held_entries SET state = ?2, decided_ms = ?3 \
                 WHERE id = ?1 AND state = 'waiting'",
                params![id, state.name(), now_ms],
            )? > 0)
        })
    }

    /// Ends each held edit that waited [`EXPIRE_DAYS`], and forgets the
    /// episode marks older than [`MARK_DAYS`]. Returns the held edits that
    /// it ended.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn expire_held(&self, now_ms: i64) -> Result<Vec<HeldEntry>, AgentError> {
        self.write(|tx| {
            let mut statement = tx.prepare_cached(&format!(
                "UPDATE held_entries SET state = 'expired', decided_ms = ?2 \
                 WHERE state = 'waiting' AND at_ms < ?1 RETURNING {COLUMNS}"
            ))?;
            let ended = statement
                .query_map(params![now_ms - EXPIRE_DAYS * DAY_MS, now_ms], entry)?
                .collect::<Result<Vec<_>, _>>()?;
            drop(statement);
            tx.execute(
                "DELETE FROM episode_marks WHERE at_ms < ?1",
                params![now_ms - MARK_DAYS * DAY_MS],
            )?;
            Ok(ended)
        })
    }

    /// How the held edits that came at or after `since_ms` went.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn held_stats(&self, since_ms: i64) -> Result<HeldStats, AgentError> {
        self.read(|conn| {
            let mut stats = HeldStats::default();
            let mut statement = conn.prepare_cached(
                "SELECT state, COUNT(*) FROM held_entries WHERE at_ms >= ?1 GROUP BY state",
            )?;
            let rows = statement.query_map(params![since_ms], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, u32>(1)?))
            })?;
            for row in rows {
                let (name, count) = row?;
                match HeldState::parse(&name) {
                    HeldState::Waiting => stats.waiting = count,
                    HeldState::Kept => stats.kept = count,
                    HeldState::Dropped => stats.dropped = count,
                    HeldState::Expired => stats.expired = count,
                    HeldState::Superseded => stats.superseded = count,
                    HeldState::Stale => stats.stale = count,
                }
            }
            Ok(stats)
        })
    }
}

#[cfg(test)]
mod tests;
