//! The notes of the assistant (ADR 0029).
//!
//! A note is text under a name, such as `ui-punchlist`. The assistant keeps
//! what it learns here, beside its ideas and goals in `memory.db`. A tick
//! may write a note: the workspace is read-only on a tick, but this store
//! is the assistant's own, as its ideas are.

use autumn_harvest_agent::{AgentError, ErrorKind};
use rusqlite::{OptionalExtension, params};

use super::SqliteStores;

/// A refusal that the model reads.
fn refuse(message: impl Into<String>) -> AgentError {
    AgentError::new(ErrorKind::Tool, message)
}

/// One note.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    /// The name.
    pub name: String,
    /// The text.
    pub text: String,
    /// When it last changed, in epoch milliseconds.
    pub updated_ms: i64,
}

/// `name`, trimmed, when it is a name: one line, not empty, with no bidi
/// control (issue 141). The store bounds neither a name, nor a note, nor
/// the count of notes (ADR 0034).
fn checked(name: &str) -> Result<&str, AgentError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(refuse("a note name is not empty"));
    }
    if !littleguy_core::note_name::is_name_text(name) {
        return Err(refuse(
            "a note name is one line, with no control character and no bidi control, \
             such as U+202E",
        ));
    }
    Ok(name)
}

impl SqliteStores {
    /// Writes the note `name`, in place of one with that name. Returns
    /// whether the note is new.
    ///
    /// # Errors
    ///
    /// Returns a `Tool` error for a bad name. Returns an error when the
    /// store fails.
    pub fn write_note(&self, name: &str, text: &str, now_ms: i64) -> Result<bool, AgentError> {
        let name = checked(name)?;
        self.write(|tx| {
            let exists: bool = tx
                .query_row("SELECT 1 FROM notes WHERE name = ?1", params![name], |_| {
                    Ok(())
                })
                .optional()?
                .is_some();
            put(tx, name, text, now_ms)?;
            raise(tx, name)?;
            Ok(!exists)
        })
    }

    /// The note `name`, if there is one.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn note(&self, name: &str) -> Result<Option<Note>, AgentError> {
        let name = name.trim().to_owned();
        self.read(|conn| {
            conn.query_row(
                "SELECT name, text, updated_ms FROM notes WHERE name = ?1",
                params![name],
                |row| {
                    Ok(Note {
                        name: row.get(0)?,
                        text: row.get(1)?,
                        updated_ms: row.get(2)?,
                    })
                },
            )
            .optional()
            .map_err(Into::into)
        })
    }

    /// Every note, by name.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn notes(&self) -> Result<Vec<Note>, AgentError> {
        self.read(|conn| {
            let mut statement =
                conn.prepare("SELECT name, text, updated_ms FROM notes ORDER BY name")?;
            let rows = statement.query_map([], |row| {
                Ok(Note {
                    name: row.get(0)?,
                    text: row.get(1)?,
                    updated_ms: row.get(2)?,
                })
            })?;
            Ok(rows.collect::<Result<_, _>>()?)
        })
    }

    /// Deletes the note `name`. Returns whether there was one.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn delete_note(&self, name: &str) -> Result<bool, AgentError> {
        let name = name.trim().to_owned();
        self.write(|tx| {
            let deleted = tx.execute("DELETE FROM notes WHERE name = ?1", params![name])? > 0;
            if deleted {
                raise(tx, &name)?;
            }
            Ok(deleted)
        })
    }

    /// The version of the note `name`: its write counter, which each write
    /// and each delete raises. A name that no write touched is at 0 (ADR
    /// `a-note-takes-back-its-own-write`).
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn note_version(&self, name: &str) -> Result<i64, AgentError> {
        let name = name.trim().to_owned();
        self.read(|conn| Ok(version_of(conn, &name)?))
    }

    /// The version whose text the version `version` of the note `name`
    /// holds. An undo raises the version, and it brings back the text of an
    /// older one. So the undo of the write before it can still tell that
    /// nobody else changed the note (ADR `the-owner-undoes-a-step`).
    ///
    /// A version that no undo left is itself. The answer is always below an
    /// undo that it followed, so the walk ends.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn note_settled(&self, name: &str, version: i64) -> Result<i64, AgentError> {
        let name = name.trim().to_owned();
        self.read(|conn| {
            let mut statement = conn.prepare(
                "SELECT before FROM note_priors \
                 WHERE name = ?1 AND undone = ?2 AND before < ?2",
            )?;
            let mut at = version;
            while let Some(before) = statement
                .query_row(params![name, at], |row| row.get(0))
                .optional()?
            {
                at = before;
            }
            Ok(at)
        })
    }

    /// One write or delete of a note that lands only at a version, and
    /// keeps the prior text under the key of the call. A write that finds
    /// another version changes nothing (ADR
    /// `a-note-takes-back-its-own-write`).
    ///
    /// The check and the write run in one transaction, so no other write
    /// lands between them. Each call also drops the priors whose undo
    /// window closed.
    ///
    /// # Errors
    ///
    /// Returns a `Tool` error for a bad name. Returns an error when the
    /// store fails.
    pub fn change_note_if(&self, change: &GuardedChange<'_>) -> Result<Guarded, AgentError> {
        let name = match change.text {
            Some(_) => checked(change.name)?,
            None => change.name.trim(),
        };
        self.write(|tx| {
            tx.execute(
                "DELETE FROM note_priors WHERE until_ms < ?1",
                params![change.now_ms],
            )?;
            let cut_in = cut_in(tx, name, change.cut_in, change.now_ms)?;
            let found = version_of(tx, name)?;
            if found != change.expect {
                return Ok(Guarded::Moved { found, cut_in });
            }
            let prior = text_of(tx, name)?;
            match change.text {
                Some(text) => put(tx, name, text, change.now_ms)?,
                None => {
                    tx.execute("DELETE FROM notes WHERE name = ?1", params![name])?;
                }
            }
            let version = raise(tx, name)?;
            tx.execute(
                "INSERT INTO note_priors (key, name, text, until_ms, before) \
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![change.key, name, prior, change.until_ms, found],
            )?;
            Ok(Guarded::Landed {
                version,
                existed: prior.is_some(),
                cut_in,
            })
        })
    }

    /// The prior of the write under `key`, while its undo window is open.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn note_prior(&self, key: &str) -> Result<Option<NotePrior>, AgentError> {
        let key = key.to_owned();
        self.read(|conn| {
            conn.query_row(
                "SELECT name, text, undone FROM note_priors WHERE key = ?1",
                params![key],
                |row| {
                    Ok(NotePrior {
                        name: row.get(0)?,
                        text: row.get(1)?,
                        undone: row.get(2)?,
                    })
                },
            )
            .optional()
            .map_err(Into::into)
        })
    }

    /// One undo of the write under `restore.key`, guarded by a version: it
    /// puts the prior text back, or only raises the version. A guard that
    /// finds another version changes nothing.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn restore_note_if(&self, restore: &GuardedRestore<'_>) -> Result<Guarded, AgentError> {
        let name = restore.name.trim();
        self.write(|tx| {
            let cut_in = cut_in(tx, name, restore.cut_in, restore.now_ms)?;
            let found = version_of(tx, name)?;
            if found != restore.expect {
                return Ok(Guarded::Moved { found, cut_in });
            }
            let existed = text_of(tx, name)?.is_some();
            if restore.put_back {
                // A missing row is a prior that a prune took after the
                // undo read it. A row with no text is a note that was
                // absent before the write. Only the second deletes.
                let prior: Option<Option<String>> = tx
                    .query_row(
                        "SELECT text FROM note_priors WHERE key = ?1",
                        params![restore.key],
                        |row| row.get(0),
                    )
                    .optional()?;
                match prior {
                    None => return Ok(Guarded::Gone { cut_in }),
                    Some(Some(text)) => put(tx, name, &text, restore.now_ms)?,
                    Some(None) => {
                        tx.execute("DELETE FROM notes WHERE name = ?1", params![name])?;
                    }
                }
            }
            let version = raise(tx, name)?;
            if restore.put_back {
                tx.execute(
                    "UPDATE note_priors SET undone = ?2 WHERE key = ?1",
                    params![restore.key, version],
                )?;
            }
            Ok(Guarded::Landed {
                version,
                existed,
                cut_in,
            })
        })
    }
}

/// One guarded write or delete of a note
/// ([`SqliteStores::change_note_if`]).
#[derive(Debug, Clone, Copy)]
pub struct GuardedChange<'a> {
    /// The note.
    pub name: &'a str,
    /// The whole new text, or `None` to delete the note.
    pub text: Option<&'a str>,
    /// The version that the note must be at.
    pub expect: i64,
    /// The key of the call, which names the prior.
    pub key: &'a str,
    /// Now, in epoch milliseconds.
    pub now_ms: i64,
    /// When the undo window of the prior closes, in epoch milliseconds.
    pub until_ms: i64,
    /// A text that another writer puts in the note inside the transaction,
    /// before the check. Only the conformance case of the `note` tool sets
    /// it, to prove that the check and the write are one step.
    pub cut_in: Option<&'a str>,
}

/// One guarded undo of a note write ([`SqliteStores::restore_note_if`]).
#[derive(Debug, Clone, Copy)]
pub struct GuardedRestore<'a> {
    /// The note.
    pub name: &'a str,
    /// The key of the write to take back.
    pub key: &'a str,
    /// The version that the note must be at.
    pub expect: i64,
    /// Whether to put the prior text back. `false` only raises the
    /// version, so a write that did not land yet fails for good.
    pub put_back: bool,
    /// Now, in epoch milliseconds.
    pub now_ms: i64,
    /// As in [`GuardedChange::cut_in`].
    pub cut_in: Option<&'a str>,
}

/// What a guarded change found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Guarded {
    /// The change landed and left the note at `version`. `existed` says
    /// whether the note was there before it.
    Landed {
        /// The version after the change.
        version: i64,
        /// Whether the note existed before the change.
        existed: bool,
        /// The version after the cut-in write, when one ran.
        cut_in: Option<i64>,
    },
    /// The note was at `found`, not at the guard. Nothing changed.
    Moved {
        /// The version that the change found.
        found: i64,
        /// The version after the cut-in write, when one ran.
        cut_in: Option<i64>,
    },
    /// The prior of the undo is gone: its window closed. Nothing changed.
    Gone {
        /// The version after the cut-in write, when one ran.
        cut_in: Option<i64>,
    },
}

/// The prior of one guarded write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotePrior {
    /// The note.
    pub name: String,
    /// Its text before the write, or `None` when it did not exist.
    pub text: Option<String>,
    /// The version that the undo of the write left, once it ran.
    pub undone: Option<i64>,
}

/// Puts `text` under `name`.
fn put(
    tx: &rusqlite::Transaction<'_>,
    name: &str,
    text: &str,
    now_ms: i64,
) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO notes (name, text, updated_ms) VALUES (?1, ?2, ?3) \
         ON CONFLICT(name) DO UPDATE SET text = ?2, updated_ms = ?3",
        params![name, text, now_ms],
    )?;
    Ok(())
}

/// Raises the version of `name` and returns it.
fn raise(tx: &rusqlite::Transaction<'_>, name: &str) -> rusqlite::Result<i64> {
    tx.query_row(
        "INSERT INTO note_marks (name, version) VALUES (?1, 1) \
         ON CONFLICT(name) DO UPDATE SET version = version + 1 RETURNING version",
        params![name],
        |row| row.get(0),
    )
}

/// The version of `name`, or 0 when no write touched it.
fn version_of(conn: &rusqlite::Connection, name: &str) -> rusqlite::Result<i64> {
    Ok(conn
        .query_row(
            "SELECT version FROM note_marks WHERE name = ?1",
            params![name],
            |row| row.get(0),
        )
        .optional()?
        .unwrap_or(0))
}

/// The text of `name`, or `None` when there is no such note.
fn text_of(conn: &rusqlite::Connection, name: &str) -> rusqlite::Result<Option<String>> {
    conn.query_row(
        "SELECT text FROM notes WHERE name = ?1",
        params![name],
        |row| row.get(0),
    )
    .optional()
}

/// The write of another writer, when `text` holds one. Returns the version
/// after it.
fn cut_in(
    tx: &rusqlite::Transaction<'_>,
    name: &str,
    text: Option<&str>,
    now_ms: i64,
) -> rusqlite::Result<Option<i64>> {
    let Some(text) = text else {
        return Ok(None);
    };
    put(tx, name, text, now_ms)?;
    raise(tx, name).map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_note_is_written_replaced_listed_and_deleted() {
        let stores = SqliteStores::open_in_memory().unwrap();
        assert!(stores.write_note("ui-punchlist", "1. Tabs.", 1).unwrap());
        assert!(
            !stores
                .write_note(" ui-punchlist ", "1. Tabs.\n2. Counts.", 2)
                .unwrap()
        );
        let note = stores.note("ui-punchlist").unwrap().unwrap();
        assert_eq!(note.text, "1. Tabs.\n2. Counts.");
        assert_eq!(note.updated_ms, 2);
        stores.write_note("a-first", "x", 3).unwrap();
        let names: Vec<String> = stores
            .notes()
            .unwrap()
            .into_iter()
            .map(|n| n.name)
            .collect();
        assert_eq!(names, ["a-first", "ui-punchlist"]);
        assert!(stores.delete_note("a-first").unwrap());
        assert!(!stores.delete_note("a-first").unwrap());
        assert_eq!(stores.note("a-first").unwrap(), None);
    }

    /// ADR `a-note-takes-back-its-own-write`: each write and each delete
    /// raises the version, and a delete keeps it, so a version never comes
    /// back.
    #[test]
    fn each_write_and_delete_raises_the_version_for_good() {
        let stores = SqliteStores::open_in_memory().unwrap();
        assert_eq!(stores.note_version("todo").unwrap(), 0);
        stores.write_note("todo", "a", 1).unwrap();
        assert_eq!(stores.note_version(" todo ").unwrap(), 1);
        stores.write_note("todo", "b", 2).unwrap();
        assert_eq!(stores.note_version("todo").unwrap(), 2);
        assert!(stores.delete_note("todo").unwrap());
        assert_eq!(stores.note_version("todo").unwrap(), 3);
        // A delete of nothing changes nothing.
        assert!(!stores.delete_note("todo").unwrap());
        assert_eq!(stores.note_version("todo").unwrap(), 3);
        stores.write_note("todo", "c", 3).unwrap();
        assert_eq!(stores.note_version("todo").unwrap(), 4);
    }

    fn change<'a>(
        name: &'a str,
        text: Option<&'a str>,
        expect: i64,
        key: &'a str,
    ) -> GuardedChange<'a> {
        GuardedChange {
            name,
            text,
            expect,
            key,
            now_ms: 10,
            until_ms: 100,
            cut_in: None,
        }
    }

    #[test]
    fn a_guarded_change_lands_only_at_its_version_and_keeps_the_prior() {
        let stores = SqliteStores::open_in_memory().unwrap();
        stores.write_note("todo", "old", 1).unwrap();
        let landed = stores
            .change_note_if(&change("todo", Some("new"), 1, "k1"))
            .unwrap();
        assert_eq!(
            landed,
            Guarded::Landed {
                version: 2,
                existed: true,
                cut_in: None
            }
        );
        assert_eq!(stores.note("todo").unwrap().unwrap().text, "new");
        let prior = stores.note_prior("k1").unwrap().unwrap();
        assert_eq!(prior.name, "todo");
        assert_eq!(prior.text.as_deref(), Some("old"));
        assert_eq!(prior.undone, None);
        // The same guard again finds the version moved and writes nothing.
        let moved = stores
            .change_note_if(&change("todo", Some("late"), 1, "k2"))
            .unwrap();
        assert_eq!(
            moved,
            Guarded::Moved {
                found: 2,
                cut_in: None
            }
        );
        assert_eq!(stores.note("todo").unwrap().unwrap().text, "new");
        assert_eq!(stores.note_prior("k2").unwrap(), None);
    }

    #[test]
    fn a_write_that_cuts_in_lands_before_the_check() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let mut raced = change("todo", Some("mine"), 0, "k1");
        raced.cut_in = Some("theirs");
        let moved = stores.change_note_if(&raced).unwrap();
        assert_eq!(
            moved,
            Guarded::Moved {
                found: 1,
                cut_in: Some(1)
            }
        );
        assert_eq!(stores.note("todo").unwrap().unwrap().text, "theirs");
    }

    #[test]
    fn a_guarded_restore_puts_the_prior_back_or_deletes_a_new_note() {
        let stores = SqliteStores::open_in_memory().unwrap();
        stores
            .change_note_if(&change("fresh", Some("x"), 0, "k1"))
            .unwrap();
        let restore = GuardedRestore {
            name: "fresh",
            key: "k1",
            expect: 1,
            put_back: true,
            now_ms: 20,
            cut_in: None,
        };
        let landed = stores.restore_note_if(&restore).unwrap();
        assert!(
            matches!(landed, Guarded::Landed { version: 2, .. }),
            "{landed:?}"
        );
        assert_eq!(stores.note("fresh").unwrap(), None);
        assert_eq!(stores.note_prior("k1").unwrap().unwrap().undone, Some(2));
        // A bump only raises the version.
        let bump = GuardedRestore {
            put_back: false,
            expect: 2,
            key: "none",
            ..restore
        };
        stores.restore_note_if(&bump).unwrap();
        assert_eq!(stores.note_version("fresh").unwrap(), 3);
        assert_eq!(stores.note("fresh").unwrap(), None);
    }

    /// A prior that a prune took after the undo read it restores nothing.
    /// It never reads as a note that was absent, so the note stays.
    #[test]
    fn a_restore_whose_prior_went_changes_nothing() {
        let stores = SqliteStores::open_in_memory().unwrap();
        stores.write_note("todo", "old", 1).unwrap();
        stores
            .change_note_if(&change("todo", Some("new"), 1, "k1"))
            .unwrap();
        let mut prune = change("other", Some("x"), 0, "k2");
        prune.now_ms = 101;
        stores.change_note_if(&prune).unwrap();
        let restore = GuardedRestore {
            name: "todo",
            key: "k1",
            expect: 2,
            put_back: true,
            now_ms: 102,
            cut_in: None,
        };
        let gone = stores.restore_note_if(&restore).unwrap();
        assert_eq!(gone, Guarded::Gone { cut_in: None });
        assert_eq!(stores.note("todo").unwrap().unwrap().text, "new");
        assert_eq!(stores.note_version("todo").unwrap(), 2);
    }

    /// Two writes of one note, taken back newest first. Each undo settles
    /// on the version before its write.
    #[test]
    fn an_undone_version_settles_on_the_text_that_it_brought_back() {
        let stores = SqliteStores::open_in_memory().unwrap();
        stores.write_note("todo", "old", 1).unwrap();
        for (expect, key) in [(1, "k1"), (2, "k2")] {
            stores
                .change_note_if(&change("todo", Some(key), expect, key))
                .unwrap();
        }
        assert_eq!(stores.note_settled("todo", 3).unwrap(), 3);
        for (key, expect, settled) in [("k2", 3, 2), ("k1", 4, 1)] {
            let restore = GuardedRestore {
                name: "todo",
                key,
                expect,
                put_back: true,
                now_ms: 20,
                cut_in: None,
            };
            stores.restore_note_if(&restore).unwrap();
            let now = stores.note_version("todo").unwrap();
            assert_eq!(now, expect + 1);
            assert_eq!(stores.note_settled("todo", now).unwrap(), settled);
        }
        assert_eq!(stores.note("todo").unwrap().unwrap().text, "old");
        assert_eq!(stores.note_settled("other", 5).unwrap(), 5);
        // A write after the undo is a version of its own.
        stores.write_note("todo", "theirs", 30).unwrap();
        assert_eq!(stores.note_settled("todo", 6).unwrap(), 6);
    }

    #[test]
    fn a_prior_goes_when_its_window_closes() {
        let stores = SqliteStores::open_in_memory().unwrap();
        stores
            .change_note_if(&change("a", Some("x"), 0, "k1"))
            .unwrap();
        let mut later = change("b", Some("y"), 0, "k2");
        later.now_ms = 101;
        later.until_ms = 200;
        stores.change_note_if(&later).unwrap();
        assert_eq!(stores.note_prior("k1").unwrap(), None);
        assert!(stores.note_prior("k2").unwrap().is_some());
    }

    #[test]
    fn a_bad_name_is_refused() {
        let stores = SqliteStores::open_in_memory().unwrap();
        for name in [
            "",
            "   ",
            "two\nlines",
            "a\u{2028}b",
            "\u{202e}txt.live",
            "a\u{2067}b\u{2069}",
            "a\u{200f}",
            "a\u{61c}",
        ] {
            assert!(stores.write_note(name, "x", 1).is_err(), "{name:?}");
        }
        assert_eq!(stores.notes().unwrap(), []);
    }

    #[test]
    fn a_right_to_left_or_emoji_name_is_kept() {
        let stores = SqliteStores::open_in_memory().unwrap();
        for name in ["مرحبا", "👨\u{200d}👩\u{200d}👧", "a/b/../c"] {
            assert!(stores.write_note(name, "x", 1).unwrap(), "{name:?}");
            assert_eq!(stores.note(name).unwrap().unwrap().name, name);
        }
    }

    /// A name from before issue 141 stays readable and deletable. A write
    /// to it is refused, so the assistant moves the text to a new name.
    #[test]
    fn an_older_bidi_name_is_read_and_deleted() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let name = "\u{202e}txt.live";
        stores
            .write(|tx| {
                tx.execute(
                    "INSERT INTO notes (name, text, updated_ms) VALUES (?1, 'x', 1)",
                    params![name],
                )?;
                Ok(())
            })
            .unwrap();
        assert_eq!(stores.note(name).unwrap().unwrap().text, "x");
        assert!(stores.write_note(name, "y", 2).is_err());
        assert!(stores.delete_note(name).unwrap());
    }

    #[test]
    fn the_store_bounds_no_note_and_no_count() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let long = "x".repeat(1_000_000);
        assert!(stores.write_note("big", &long, 1).unwrap());
        assert_eq!(stores.note("big").unwrap().unwrap().text.len(), 1_000_000);
        let name = "n".repeat(500);
        assert!(stores.write_note(&name, "x", 1).unwrap());
        for n in 0..1001 {
            stores.write_note(&format!("note-{n}"), "x", 1).unwrap();
        }
        assert_eq!(stores.notes().unwrap().len(), 1003);
    }
}
