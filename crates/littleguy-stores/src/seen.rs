//! The seen mark of the web chat: the point in the conversation that the
//! owner saw last.
//!
//! A turn has no time, so the mark is the count of turns that the page
//! showed, and the print of the last one (`littleguy_core::unread`). The
//! file keeps one mark. A new mark replaces the old one.

use autumn_harvest_agent::AgentError;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

use super::SqliteStores;

/// The point in the conversation that the owner saw last.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeenMark {
    /// The count of turns that the page showed.
    pub turns: u64,
    /// The print of the last turn that the page showed. 0 with no turn.
    pub last: u64,
}

impl SqliteStores {
    /// Keeps `mark` as the point that the owner saw last.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot write.
    pub fn mark_seen(&self, mark: SeenMark) -> Result<(), AgentError> {
        self.write(|tx| {
            tx.execute(
                "INSERT INTO seen_marks (id, turns, last) VALUES (1, ?1, ?2) \
                 ON CONFLICT (id) DO UPDATE SET turns = excluded.turns, last = excluded.last",
                params![mark.turns.cast_signed(), mark.last.cast_signed()],
            )?;
            Ok(())
        })
    }

    /// The point that the owner saw last, or `None` before the first mark.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn seen_mark(&self) -> Result<Option<SeenMark>, AgentError> {
        self.read(|conn| {
            let row = conn
                .query_row(
                    "SELECT turns, last FROM seen_marks WHERE id = 1",
                    [],
                    |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
                )
                .optional()?;
            Ok(row.map(|(turns, last)| SeenMark {
                turns: turns.cast_unsigned(),
                last: last.cast_unsigned(),
            }))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_store_has_no_mark() {
        let stores = SqliteStores::open_in_memory().unwrap();
        assert_eq!(stores.seen_mark().unwrap(), None);
    }

    #[test]
    fn a_new_mark_replaces_the_old_one() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let first = SeenMark { turns: 3, last: 7 };
        stores.mark_seen(first).unwrap();
        assert_eq!(stores.seen_mark().unwrap(), Some(first));
        // A print uses all 64 bits.
        let second = SeenMark {
            turns: 0,
            last: u64::MAX,
        };
        stores.mark_seen(second).unwrap();
        assert_eq!(stores.seen_mark().unwrap(), Some(second));
    }

    #[test]
    fn the_mark_lives_across_an_open() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("memory.db");
        let mark = SeenMark { turns: 9, last: 1 };
        SqliteStores::open(&path).unwrap().mark_seen(mark).unwrap();
        assert_eq!(
            SqliteStores::open(&path).unwrap().seen_mark().unwrap(),
            Some(mark)
        );
    }
}
