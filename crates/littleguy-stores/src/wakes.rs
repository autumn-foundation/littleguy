//! The wakes that the assistant books for itself (ADR 0023).
//!
//! A wake says "look at this again at that time". The daemon aims the
//! engine timer at the next pending wake. The tick of a wake starts with a
//! fixed prompt, and the text of the wake stays here, where the assistant
//! reads it with `list_plans`. So a text that the model wrote never becomes
//! a user message.
//!
//! Three bounds keep a loop of wakes small: [`MAX_PENDING`] wakes at once,
//! [`MAX_AHEAD`] into the future, and [`MAX_CHAIN`] booked since the last
//! message of a person. `wake_marks` keeps the time of that message, so a
//! restart keeps the chain. A cancelled wake is not in the chain, and a
//! due wake does not cancel.

use autumn_harvest_agent::{AgentError, ErrorKind};
use rusqlite::{OptionalExtension, params};

use super::SqliteStores;

/// The most wakes that wait at once.
pub const MAX_PENDING: i64 = 20;

/// The most wakes that the assistant books since the last message of a
/// person, as the engine caps a chain of follow-ups. A cancelled wake does
/// not count.
pub const MAX_CHAIN: i64 = 10;

/// The furthest ahead that a wake may be, in milliseconds: seven days.
pub const MAX_AHEAD_MS: i64 = 7 * 24 * 60 * 60 * 1000;

/// The nearest that a wake may be, in milliseconds: one minute, the
/// engine minimum.
pub const MIN_AHEAD_MS: i64 = 60 * 1000;

/// The furthest ahead, for messages.
pub const MAX_AHEAD: &str = "seven days";

/// One wake that waits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingWake {
    /// Its number.
    pub id: i64,
    /// When it is due, in epoch milliseconds.
    pub at_ms: i64,
    /// What to look at.
    pub about: String,
}

fn refuse(message: impl Into<String>) -> AgentError {
    AgentError::new(ErrorKind::Tool, message)
}

impl SqliteStores {
    /// Books a wake at `at_ms` for the call `key`. Returns its id.
    /// `since_person_ms` is the time of the last message of a person.
    ///
    /// # Errors
    ///
    /// Returns a `Tool` error for an empty text, a time too near or
    /// too far, or a full list or chain. Returns an error when the store
    /// fails.
    pub fn add_wake(
        &self,
        key: &str,
        at_ms: i64,
        about: &str,
        now_ms: i64,
        since_person_ms: i64,
    ) -> Result<i64, AgentError> {
        let about = about.trim();
        if about.is_empty() {
            return Err(refuse("say what to look at"));
        }
        if at_ms < now_ms.saturating_add(MIN_AHEAD_MS) {
            return Err(refuse("a wake is at least one minute ahead"));
        }
        if at_ms > now_ms.saturating_add(MAX_AHEAD_MS) {
            return Err(refuse(format!("a wake is at most {MAX_AHEAD} ahead")));
        }
        self.write(|tx| {
            if let Some(id) = tx
                .query_row("SELECT id FROM wakes WHERE key = ?1", params![key], |row| {
                    row.get(0)
                })
                .optional()?
            {
                return Ok(Ok(id));
            }
            let pending: i64 = tx.query_row(
                "SELECT COUNT(*) FROM wakes WHERE status = 'pending'",
                [],
                |row| row.get(0),
            )?;
            if pending >= MAX_PENDING {
                return Ok(Err(refuse(format!(
                    "{MAX_PENDING} wakes wait already. Cancel one first"
                ))));
            }
            // A cancelled wake never runs, so it is not in the chain.
            let chained: i64 = tx.query_row(
                "SELECT COUNT(*) FROM wakes WHERE created_ms > ?1 AND status != 'cancelled'",
                params![since_person_ms],
                |row| row.get(0),
            )?;
            if chained >= MAX_CHAIN {
                return Ok(Err(refuse(format!(
                    "you booked {MAX_CHAIN} wakes since the owner last wrote. That is the \
                     limit of one chain. The next message of the owner starts a new chain"
                ))));
            }
            tx.execute(
                "INSERT INTO wakes (at_ms, about, created_ms, key) VALUES (?1, ?2, ?3, ?4)",
                params![at_ms, about, now_ms, key],
            )?;
            Ok(Ok(tx.last_insert_rowid()))
        })?
    }

    /// Books a wake that is due now, from the fleet control plane: a wake
    /// that the assistant booked there with `fleet_wake_me` (zerg ADR 0001).
    /// `note` is untrusted text. It stays in the store, as each wake text
    /// does, and `list_plans` labels it untrusted. `key` names the wake of
    /// the control plane, so a retry books one wake. Returns its id.
    ///
    /// The control plane bounds its own book, so no chain counts here. The
    /// pending bound still holds.
    ///
    /// # Errors
    ///
    /// Returns a `Tool` error for an empty note or a full list. Returns an
    /// error when the store fails.
    pub fn add_due_wake(&self, key: &str, note: &str, now_ms: i64) -> Result<i64, AgentError> {
        let note = note.trim();
        if note.is_empty() {
            return Err(refuse("a fleet wake needs its note"));
        }
        self.write(|tx| {
            if let Some(id) = tx
                .query_row("SELECT id FROM wakes WHERE key = ?1", params![key], |row| {
                    row.get(0)
                })
                .optional()?
            {
                return Ok(Ok(id));
            }
            let pending: i64 = tx.query_row(
                "SELECT COUNT(*) FROM wakes WHERE status = 'pending'",
                [],
                |row| row.get(0),
            )?;
            if pending >= MAX_PENDING {
                return Ok(Err(refuse(format!("{MAX_PENDING} wakes wait already"))));
            }
            tx.execute(
                "INSERT INTO wakes (at_ms, about, created_ms, key) VALUES (?1, ?2, ?1, ?3)",
                params![now_ms, note, key],
            )?;
            Ok(Ok(tx.last_insert_rowid()))
        })?
    }

    /// Keeps `at_ms` as the time that a person last wrote. A chain of
    /// wakes counts from there, also after a restart.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot write.
    pub fn mark_person(&self, at_ms: i64) -> Result<(), AgentError> {
        self.write(|tx| {
            tx.execute(
                "INSERT INTO wake_marks (id, person_ms) VALUES (1, ?1) \
                 ON CONFLICT (id) DO UPDATE SET person_ms = excluded.person_ms",
                params![at_ms],
            )?;
            Ok(())
        })
    }

    /// The time that a person last wrote, or `None` before the first mark.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn person_mark(&self) -> Result<Option<i64>, AgentError> {
        self.read(|conn| {
            Ok(conn
                .query_row("SELECT person_ms FROM wake_marks WHERE id = 1", [], |row| {
                    row.get(0)
                })
                .optional()?)
        })
    }

    /// Cancels the pending wake `id`, when it is not due at `now_ms`.
    /// Returns whether it cancelled.
    ///
    /// A due wake ran or runs now, so it stays in the chain. Else a tick
    /// cancels its own wake, and the chain never ends.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn cancel_wake(&self, id: i64, now_ms: i64) -> Result<bool, AgentError> {
        self.write(|tx| {
            Ok(tx.execute(
                "UPDATE wakes SET status = 'cancelled' \
                 WHERE id = ?1 AND status = 'pending' AND at_ms > ?2",
                params![id, now_ms],
            )? == 1)
        })
    }

    /// Marks every pending wake due at or before `until_ms` as done: a tick
    /// ran after it. Returns how many.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn finish_wakes(&self, until_ms: i64) -> Result<usize, AgentError> {
        self.write(|tx| {
            Ok(tx.execute(
                "UPDATE wakes SET status = 'done' WHERE status = 'pending' AND at_ms <= ?1",
                params![until_ms],
            )?)
        })
    }

    /// The pending wakes, the first due first.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn pending_wakes(&self) -> Result<Vec<PendingWake>, AgentError> {
        self.read(|conn| {
            let mut statement = conn.prepare(
                "SELECT id, at_ms, about FROM wakes WHERE status = 'pending' ORDER BY at_ms, id",
            )?;
            let rows = statement.query_map([], |row| {
                Ok(PendingWake {
                    id: row.get(0)?,
                    at_ms: row.get(1)?,
                    about: row.get(2)?,
                })
            })?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE: i64 = 60 * 1000;

    fn stores() -> SqliteStores {
        SqliteStores::open_in_memory().unwrap()
    }

    fn refused<T: std::fmt::Debug>(result: Result<T, AgentError>) {
        assert_eq!(result.unwrap_err().kind(), ErrorKind::Tool);
    }

    #[test]
    fn a_fleet_wake_is_due_at_once_and_books_once() {
        let stores = stores();
        let id = stores
            .add_due_wake("fleet:7", "check the deploy", 5 * MINUTE)
            .unwrap();
        assert_eq!(
            stores.add_due_wake("fleet:7", "again", 6 * MINUTE).unwrap(),
            id
        );
        let pending = stores.pending_wakes().unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].at_ms, 5 * MINUTE);
        assert_eq!(pending[0].about, "check the deploy");
        refused(stores.add_due_wake("fleet:8", "  ", 0));
        for n in 1..MAX_PENDING {
            stores.add_due_wake(&format!("fleet:p{n}"), "x", n).unwrap();
        }
        refused(stores.add_due_wake("fleet:full", "x", 0));
        // The tick after it ends it, as any wake.
        assert_eq!(
            stores.finish_wakes(5 * MINUTE).unwrap(),
            usize::try_from(MAX_PENDING).unwrap()
        );
    }

    #[test]
    fn a_wake_waits_until_a_tick_runs_after_it() {
        let stores = stores();
        let later = stores
            .add_wake("b", 30 * MINUTE, "check the deploy", 0, 0)
            .unwrap();
        let sooner = stores.add_wake("a", 10 * MINUTE, "check CI", 0, 0).unwrap();
        let ids: Vec<i64> = stores
            .pending_wakes()
            .unwrap()
            .iter()
            .map(|wake| wake.id)
            .collect();
        assert_eq!(ids, [sooner, later], "the first due first");
        assert_eq!(stores.finish_wakes(10 * MINUTE).unwrap(), 1);
        assert_eq!(stores.pending_wakes().unwrap()[0].id, later);
        assert!(stores.cancel_wake(later, 10 * MINUTE).unwrap());
        assert!(!stores.cancel_wake(later, 10 * MINUTE).unwrap());
        assert_eq!(stores.pending_wakes().unwrap(), []);
    }

    #[test]
    fn a_retried_call_books_one_wake() {
        let stores = stores();
        let first = stores.add_wake("k", 5 * MINUTE, "x", 0, 0).unwrap();
        assert_eq!(stores.add_wake("k", 5 * MINUTE, "x", 0, 0).unwrap(), first);
        assert_eq!(stores.pending_wakes().unwrap().len(), 1);
    }

    #[test]
    fn bad_times_texts_and_full_lists_are_refused() {
        let stores = stores();
        refused(stores.add_wake("a", MINUTE - 1, "x", 0, 0));
        refused(stores.add_wake("b", MAX_AHEAD_MS + 1, "x", 0, 0));
        refused(stores.add_wake("c", 5 * MINUTE, "  ", 0, 0));
        // A long text is no bound. A fresh store keeps the list empty.
        self::stores()
            .add_wake("d", 5 * MINUTE, &"x".repeat(100_000), 0, 0)
            .unwrap();
        for n in 0..MAX_PENDING {
            // Each comes after a message of a person, so no chain forms.
            stores
                .add_wake(&format!("p{n}"), 5 * MINUTE, "x", n, n)
                .unwrap();
        }
        refused(stores.add_wake("over", 5 * MINUTE, "x", 100, 100));
    }

    #[test]
    fn a_chain_stops_until_a_person_writes() {
        let stores = stores();
        for n in 0..MAX_CHAIN {
            stores
                .add_wake(&format!("c{n}"), (n + 2) * MINUTE, "x", n + 1, 0)
                .unwrap();
            stores.finish_wakes((n + 2) * MINUTE).unwrap();
        }
        refused(stores.add_wake("more", 99 * MINUTE, "x", 50, 0));
        // A message from a person starts a new chain.
        stores.add_wake("more", 99 * MINUTE, "x", 50, 40).unwrap();
    }
    #[test]
    fn a_cancelled_wake_is_not_in_the_chain() {
        // #132: a cancelled wake never runs, so it uses no slot.
        let stores = stores();
        for n in 0..MAX_CHAIN {
            stores
                .add_wake(&format!("c{n}"), 99 * MINUTE, "x", n + 1, 0)
                .unwrap();
        }
        refused(stores.add_wake("more", 99 * MINUTE, "x", 50, 0));
        assert!(stores.cancel_wake(1, 50).unwrap());
        stores.add_wake("more", 99 * MINUTE, "x", 50, 0).unwrap();
    }

    #[test]
    fn a_tick_cannot_cancel_its_own_wake_to_leave_the_chain() {
        // Review of #132: a due wake ran or runs now, so it stays in the
        // chain. Else each tick cancels its own wake and books the next.
        let stores = stores();
        for n in 0..MAX_CHAIN {
            let at = (n + 2) * MINUTE;
            let id = stores
                .add_wake(&format!("c{n}"), at, "x", n * MINUTE + 1, 0)
                .unwrap();
            assert!(!stores.cancel_wake(id, at).unwrap(), "a due wake stays");
            stores.finish_wakes(at).unwrap();
        }
        refused(stores.add_wake("more", 99 * MINUTE, "x", 50 * MINUTE, 0));
    }

    #[test]
    fn the_chain_refusal_says_what_starts_a_new_chain() {
        // #132: the model can tell the owner what to do.
        let stores = stores();
        for n in 0..MAX_CHAIN {
            stores
                .add_wake(&format!("c{n}"), 99 * MINUTE, "x", n + 1, 0)
                .unwrap();
        }
        let error = stores
            .add_wake("more", 99 * MINUTE, "x", 50, 0)
            .unwrap_err();
        assert!(
            error
                .message()
                .contains("The next message of the owner starts a new chain"),
            "{error}"
        );
    }

    #[test]
    fn the_person_mark_survives_a_restart() {
        // #131: the mark is in the file, not only in the daemon.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("memory.db");
        let stores = SqliteStores::open(&path).unwrap();
        assert_eq!(stores.person_mark().unwrap(), None);
        stores.mark_person(5 * MINUTE).unwrap();
        stores.mark_person(7 * MINUTE).unwrap();
        drop(stores);
        let stores = SqliteStores::open(&path).unwrap();
        assert_eq!(stores.person_mark().unwrap(), Some(7 * MINUTE));
    }
}
