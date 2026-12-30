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
//! message of a person. A cancelled wake is not in the chain, and a due
//! wake does not cancel. The wake at the end of a background job is not in
//! the chain: it ends work, so the assistant always hears of it. The store keeps the id of the last wake before
//! that message. Thus the chain does not start again after a restart, and a
//! change of the clock does not change the chain.

use autumn_harvest_agent::{AgentError, ErrorKind};
use littleguy_core::wake_undo::{Held, Step, put_back, room, take_back};
use rusqlite::{Connection, OptionalExtension, Transaction, params};

use super::kept_jobs::END_KEY;
use super::{Failure, SqliteStores};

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

/// What a cancel did, or why it cancelled nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cancel {
    /// This call cancelled the wake.
    Cancelled,
    /// The wake is due, so its tick runs now or next.
    Due,
    /// A tick ran after the wake.
    Ran,
    /// An earlier call cancelled the wake, or the owner took it back.
    Before,
    /// No wake has this id.
    Unknown,
}

fn refuse(message: impl Into<String>) -> AgentError {
    AgentError::new(ErrorKind::Tool, message)
}

/// Writes the id of the last wake as the mark of the person.
const MARK: &str = "INSERT INTO wake_chain (id, last_wake) \
                    VALUES (1, (SELECT COALESCE(MAX(id), 0) FROM wakes)) \
                    ON CONFLICT (id) DO UPDATE SET last_wake = excluded.last_wake";

/// The mark of the person, from `conn`.
fn person_mark_in(conn: &Connection) -> rusqlite::Result<Option<i64>> {
    conn.query_row("SELECT last_wake FROM wake_chain WHERE id = 1", [], |row| {
        row.get(0)
    })
    .optional()
}

/// Returns the mark from which the chain counts. With no mark, this
/// function writes the id of the last wake as the mark. Thus the next wake
/// is the first of the chain. A file of an older version has no mark, so
/// its old wakes do not count.
fn chain_start(tx: &Transaction<'_>) -> Result<i64, Failure> {
    if let Some(mark) = person_mark_in(tx)? {
        return Ok(mark);
    }
    tx.execute(MARK, [])?;
    Ok(person_mark_in(tx)?.unwrap_or_default())
}

/// How many wakes wait.
fn pending_count(tx: &Transaction<'_>) -> rusqlite::Result<i64> {
    tx.query_row(
        "SELECT COUNT(*) FROM wakes WHERE status = 'pending'",
        [],
        |row| row.get(0),
    )
}

/// The start of the key of a report from a side thread.
#[cfg(feature = "subthreads")]
pub const REPORT_KEY: &str = "thread:";

/// How many wakes of the chain since `mark` count. The report of a side
/// thread is not a wake that the assistant booked, so it takes no place. The
/// end of a background job takes none either.
fn chained_count(tx: &Transaction<'_>, mark: i64) -> rusqlite::Result<i64> {
    tx.query_row(
        "SELECT COUNT(*) FROM wakes WHERE id > ?1 AND status != 'cancelled' \
         AND (key IS NULL OR (key NOT LIKE 'thread:%' AND key NOT LIKE 'job-end:%'))",
        params![mark],
        |row| row.get(0),
    )
}

/// What a row with `status` holds. Each status that no version wrote
/// reads as done, so no undo touches it.
fn held_of(status: Option<&str>) -> Held {
    match status {
        Some("pending") => Held::Pending,
        Some("cancelled") => Held::Cancelled,
        Some(_) => Held::Done,
        None => Held::Gone,
    }
}

impl SqliteStores {
    /// Books a wake at `at_ms` for the call `key`. Returns its id. A
    /// retried call gets the id of its wake back before any check.
    /// The chain counts from the mark that [`Self::mark_person`] writes. A
    /// restart does not change this mark (#131).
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
    ) -> Result<i64, AgentError> {
        let about = about.trim();
        self.write(|tx| {
            // A retried call booked its wake already, so it answers before
            // the checks: its time can be nearer than a minute by now.
            if let Some(id) = tx
                .query_row("SELECT id FROM wakes WHERE key = ?1", params![key], |row| {
                    row.get(0)
                })
                .optional()?
            {
                return Ok(Ok(id));
            }
            if about.is_empty() {
                return Ok(Err(refuse("say what to look at")));
            }
            if at_ms < now_ms.saturating_add(MIN_AHEAD_MS) {
                return Ok(Err(refuse("a wake is at least one minute ahead")));
            }
            if at_ms > now_ms.saturating_add(MAX_AHEAD_MS) {
                return Ok(Err(refuse(format!("a wake is at most {MAX_AHEAD} ahead"))));
            }
            if pending_count(tx)? >= MAX_PENDING {
                return Ok(Err(refuse(format!(
                    "{MAX_PENDING} wakes wait already. Cancel one first"
                ))));
            }
            let mark = chain_start(tx)?;
            if !key.starts_with(END_KEY) && chained_count(tx, mark)? >= MAX_CHAIN {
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
            if pending_count(tx)? >= MAX_PENDING {
                return Ok(Err(refuse(format!("{MAX_PENDING} wakes wait already"))));
            }
            tx.execute(
                "INSERT INTO wakes (at_ms, about, created_ms, key) VALUES (?1, ?2, ?1, ?3)",
                params![now_ms, note, key],
            )?;
            Ok(Ok(tx.last_insert_rowid()))
        })?
    }

    /// Writes the mark of a person: the id of the last wake. A new chain
    /// starts after it.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot write.
    pub fn mark_person(&self) -> Result<(), AgentError> {
        self.write(|tx| {
            tx.execute(MARK, [])?;
            Ok(())
        })
    }

    /// The mark of the person: the id of the last wake before a person
    /// last wrote. `None` before the first mark.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot read.
    pub fn person_mark(&self) -> Result<Option<i64>, AgentError> {
        self.read(|conn| Ok(person_mark_in(conn)?))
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

    /// Cancels the wake `id` for the call `key`, as [`Self::cancel_wake`]
    /// does, and keeps the key. It says why it cancelled nothing. A retried
    /// call finds its own cancel, so it gives the same answer. Only [`Self::undo_cancel`] of this call books
    /// the wake again.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn cancel_wake_for(&self, key: &str, id: i64, now_ms: i64) -> Result<Cancel, AgentError> {
        self.write(|tx| {
            let row: Option<(String, i64, bool)> = tx
                .query_row(
                    "SELECT status, at_ms, cancelled_by IS ?2 FROM wakes WHERE id = ?1",
                    params![id, key],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()?;
            let Some((status, at_ms, mine)) = row else {
                return Ok(Cancel::Unknown);
            };
            if mine {
                return Ok(Cancel::Cancelled);
            }
            Ok(match held_of(Some(&status)) {
                Held::Pending if at_ms > now_ms => {
                    tx.execute(
                        "UPDATE wakes SET status = 'cancelled', cancelled_by = ?2 WHERE id = ?1",
                        params![id, key],
                    )?;
                    Cancel::Cancelled
                }
                Held::Pending => Cancel::Due,
                Held::Cancelled => Cancel::Before,
                Held::Done => Cancel::Ran,
                Held::Gone => Cancel::Unknown,
            })
        })
    }

    /// Takes back the wake `id` that the call `key` booked: it cancels the
    /// wake while no tick ran after it. The wake never runs, so it leaves
    /// the chain.
    ///
    /// Unlike [`Self::cancel_wake`], it also takes a due wake that still
    /// waits. Only the owner asks for an undo, so no tick can use it to
    /// leave its own chain. An op holds the assistant, so a wake that came
    /// due since did not run yet.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn undo_booking(&self, key: &str, id: i64) -> Result<Step, AgentError> {
        self.write(|tx| {
            let status: Option<String> = tx
                .query_row(
                    "SELECT status FROM wakes WHERE id = ?1 AND key = ?2",
                    params![id, key],
                    |row| row.get(0),
                )
                .optional()?;
            let step = take_back(held_of(status.as_deref()));
            if step == Step::Apply {
                tx.execute(
                    "UPDATE wakes SET status = 'cancelled' WHERE id = ?1",
                    params![id],
                )?;
            }
            Ok(step)
        })
    }

    /// Takes back the cancel of the wake `id` by the call `key`: the wake
    /// waits again at its time. A wake whose time passed since runs at the
    /// next tick, as one that came due while the daemon was down.
    ///
    /// The bounds of [`Self::add_wake`] hold: with no room among the wakes
    /// that wait or in the chain, the wake stays cancelled.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn undo_cancel(&self, key: &str, id: i64) -> Result<Step, AgentError> {
        self.write(|tx| {
            let row: Option<(String, bool)> = tx
                .query_row(
                    "SELECT status, cancelled_by IS ?2 FROM wakes WHERE id = ?1",
                    params![id, key],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;
            let mark = chain_start(tx)?;
            let has_room = room(
                pending_count(tx)?,
                MAX_PENDING,
                id > mark,
                chained_count(tx, mark)?,
                MAX_CHAIN,
            );
            let held = held_of(row.as_ref().map(|(status, _)| status.as_str()));
            let mine = row.is_some_and(|(_, mine)| mine);
            let step = put_back(held, mine, has_room);
            if step == Step::Apply {
                tx.execute(
                    "UPDATE wakes SET status = 'pending', cancelled_by = NULL WHERE id = ?1",
                    params![id],
                )?;
            }
            Ok(step)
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

    /// Whether a wake that is due at or before `until_ms` still waits. This
    /// is the precheck of each follow-up tick, and it reads the wakes that
    /// [`Self::finish_wakes`] ends after that tick.
    ///
    /// A failed read answers `true`, so the tick runs and no wake is lost.
    #[must_use]
    pub fn wake_waits(&self, until_ms: i64) -> bool {
        self.read(|conn| {
            Ok(conn.query_row(
                "SELECT EXISTS (SELECT 1 FROM wakes WHERE status = 'pending' AND at_ms <= ?1)",
                params![until_ms],
                |row| row.get(0),
            )?)
        })
        .unwrap_or(true)
    }

    /// The id and the time of the wake that the call `key` booked, if
    /// any. A retried call answers with them (issue #474).
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn wake_by_key(&self, key: &str) -> Result<Option<(i64, i64)>, AgentError> {
        self.read(|conn| {
            Ok(conn
                .query_row(
                    "SELECT id, at_ms FROM wakes WHERE key = ?1",
                    params![key],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?)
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

    /// The cancelled wakes with a time after `after_ms` and no later than
    /// `until_ms`, the first due first, at most `max`. A calendar that
    /// holds one of them must drop it (issue #353).
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn cancelled_wakes(
        &self,
        after_ms: i64,
        until_ms: i64,
        max: usize,
    ) -> Result<Vec<PendingWake>, AgentError> {
        let max = i64::try_from(max).unwrap_or(i64::MAX);
        self.read(|conn| {
            let mut statement = conn.prepare(
                "SELECT id, at_ms, about FROM wakes \
                 WHERE status = 'cancelled' AND at_ms > ?1 AND at_ms <= ?2 \
                 ORDER BY at_ms, id LIMIT ?3",
            )?;
            let rows = statement.query_map(params![after_ms, until_ms, max], |row| {
                Ok(PendingWake {
                    id: row.get(0)?,
                    at_ms: row.get(1)?,
                    about: row.get(2)?,
                })
            })?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// The id of the calendar of this store: 32 random hex digits. It
    /// keeps the events of two daemons apart in one calendar (issue #353).
    ///
    /// The first call makes the id, and the store keeps it. The id lives
    /// beside the wakes, as a new store counts its wakes from 1 again. A
    /// new id then keeps the new wakes off the old events. The id is not
    /// made at the open: an import copies into empty tables only.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn calendar_id(&self) -> Result<String, AgentError> {
        if let Some(id) = self.read(|conn| Ok(calendar_id_in(conn)?))? {
            return Ok(id);
        }
        self.write(|tx| {
            // Another call may make the id first. Then its id stays.
            tx.execute(
                "INSERT OR IGNORE INTO calendar_ids (id, calendar) \
                 VALUES (1, lower(hex(randomblob(16))))",
                [],
            )?;
            Ok(calendar_id_in(tx)?.unwrap_or_default())
        })
    }
}

/// The id of the calendar, from `conn`.
fn calendar_id_in(conn: &Connection) -> rusqlite::Result<Option<String>> {
    conn.query_row(
        "SELECT calendar FROM calendar_ids WHERE id = 1",
        [],
        |row| row.get(0),
    )
    .optional()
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

    fn chain_full<T: std::fmt::Debug>(result: Result<T, AgentError>) {
        let error = result.unwrap_err();
        assert!(
            error.message().contains("since the owner last wrote"),
            "{error}"
        );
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
            .add_wake("b", 30 * MINUTE, "check the deploy", 0)
            .unwrap();
        let sooner = stores.add_wake("a", 10 * MINUTE, "check CI", 0).unwrap();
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

    /// Issue #353: a calendar drops a wake that the assistant cancelled.
    #[test]
    fn the_cancelled_wakes_of_a_window_are_listed() {
        let stores = stores();
        let mut ids = Vec::new();
        for (key, at) in [("a", 10), ("b", 20), ("c", 30), ("d", 40)] {
            ids.push(stores.add_wake(key, at * MINUTE, key, 0).unwrap());
        }
        for id in &ids[..3] {
            assert!(stores.cancel_wake(*id, 0).unwrap());
        }
        let listed = |after: i64, until: i64, max| -> Vec<i64> {
            let wakes = stores
                .cancelled_wakes(after * MINUTE, until * MINUTE, max)
                .unwrap();
            wakes.iter().map(|wake| wake.id).collect()
        };
        assert_eq!(listed(0, 60, 9), ids[..3], "a pending wake is not in it");
        assert_eq!(listed(10, 20, 9), [ids[1]], "after 10 and up to 20");
        assert_eq!(listed(0, 60, 2), ids[..2]);
    }

    /// Issue #353: each store has a calendar id of its own, and keeps it.
    #[test]
    fn each_store_keeps_a_calendar_id_of_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("memory.db");
        let first = SqliteStores::open(&path).unwrap().calendar_id().unwrap();
        assert_eq!(first.len(), 32);
        assert!(first.bytes().all(|byte| byte.is_ascii_hexdigit()));
        let again = SqliteStores::open(&path).unwrap();
        assert_eq!(again.calendar_id().unwrap(), first);
        // The id moves with the wakes into another file.
        let moved = stores();
        assert!(moved.import(&path).unwrap());
        assert_eq!(moved.calendar_id().unwrap(), first);
        assert!(moved.holds(&path).unwrap());
        assert_ne!(stores().calendar_id().unwrap(), first);
    }

    #[test]
    fn a_retried_call_books_one_wake() {
        let stores = stores();
        let first = stores.add_wake("k", 5 * MINUTE, "x", 0).unwrap();
        assert_eq!(stores.add_wake("k", 5 * MINUTE, "x", 0).unwrap(), first);
        assert_eq!(stores.pending_wakes().unwrap().len(), 1);
    }

    // A restart can start a call again later, when its time is nearer than
    // a minute (issue #474). The key answers first.
    #[test]
    fn a_retried_call_finds_its_wake_after_its_time_draws_near() {
        let stores = stores();
        let first = stores.add_wake("k", 5 * MINUTE, "x", 0).unwrap();
        assert_eq!(
            stores
                .add_wake("k", 5 * MINUTE, "x", 4 * MINUTE + 30_000)
                .unwrap(),
            first
        );
        assert_eq!(stores.pending_wakes().unwrap().len(), 1);
    }

    #[test]
    fn bad_times_texts_and_full_lists_are_refused() {
        let stores = stores();
        refused(stores.add_wake("a", MINUTE - 1, "x", 0));
        refused(stores.add_wake("b", MAX_AHEAD_MS + 1, "x", 0));
        refused(stores.add_wake("c", 5 * MINUTE, "  ", 0));
        // A long text is no bound. A fresh store keeps the list empty.
        self::stores()
            .add_wake("d", 5 * MINUTE, &"x".repeat(100_000), 0)
            .unwrap();
        for n in 0..MAX_PENDING {
            // A person writes before each, so no chain forms.
            stores.mark_person().unwrap();
            stores
                .add_wake(&format!("p{n}"), 5 * MINUTE, "x", n)
                .unwrap();
        }
        stores.mark_person().unwrap();
        refused(stores.add_wake("over", 5 * MINUTE, "x", 100));
    }

    #[test]
    fn a_chain_stops_until_a_person_writes() {
        let stores = stores();
        stores.mark_person().unwrap();
        for n in 0..MAX_CHAIN {
            stores
                .add_wake(&format!("c{n}"), (n + 2) * MINUTE, "x", n + 1)
                .unwrap();
            stores.finish_wakes((n + 2) * MINUTE).unwrap();
        }
        chain_full(stores.add_wake("more", 99 * MINUTE, "x", 50));
        // A message from a person starts a new chain.
        stores.mark_person().unwrap();
        stores.add_wake("more", 99 * MINUTE, "x", 50).unwrap();
    }

    // Regression: after ten wakes, the end of a job told nobody.
    #[test]
    fn the_end_of_a_job_always_books_a_wake() {
        let stores = stores();
        for n in 0..MAX_CHAIN + 2 {
            let id = stores
                .add_wake(&format!("{END_KEY}{n}"), 60 * MINUTE, "x", n)
                .unwrap();
            // It ran, so it is not pending.
            stores.finish_wakes(60 * MINUTE).unwrap();
            assert!(id > 0);
        }
        // They leave the whole chain to the assistant.
        for n in 0..MAX_CHAIN {
            stores
                .add_wake(&format!("own{n}"), 60 * MINUTE, "x", n)
                .unwrap();
        }
        chain_full(stores.add_wake("more", 99 * MINUTE, "x", 50));
        stores
            .add_wake(&format!("{END_KEY}last"), 60 * MINUTE, "x", 50)
            .unwrap();
    }

    /// Books one wake per message of a person, as in #131.
    fn one_wake_per_message(stores: &SqliteStores, count: i64) {
        for n in 0..count {
            stores.mark_person().unwrap();
            stores
                .add_wake(&format!("m{n}"), (n + 60) * MINUTE, "x", n * MINUTE + 1)
                .unwrap();
        }
    }

    #[test]
    fn a_restart_keeps_the_mark_of_the_person() {
        // Regression for #131: a restart counted every wake ever booked.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("memory.db");
        let stores = SqliteStores::open(&path).unwrap();
        one_wake_per_message(&stores, MAX_CHAIN);
        drop(stores);
        let stores = SqliteStores::open(&path).unwrap();
        // The last message came before the last wake.
        assert_eq!(stores.person_mark().unwrap(), Some(MAX_CHAIN - 1));
        stores
            .add_wake("tick", 99 * MINUTE, "x", 20 * MINUTE)
            .unwrap();
    }

    #[test]
    fn a_restart_does_not_start_a_new_chain() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("memory.db");
        let stores = SqliteStores::open(&path).unwrap();
        stores.mark_person().unwrap();
        for n in 0..MAX_CHAIN {
            stores
                .add_wake(&format!("c{n}"), 99 * MINUTE, "x", n + 1)
                .unwrap();
        }
        drop(stores);
        let stores = SqliteStores::open(&path).unwrap();
        chain_full(stores.add_wake("more", 99 * MINUTE, "x", 50));
    }

    #[test]
    fn with_no_mark_the_chain_starts_at_the_next_wake() {
        // A file of an older version has wakes, but no mark.
        let stores = stores();
        one_wake_per_message(&stores, MAX_CHAIN);
        stores
            .write(|tx| Ok(tx.execute("DELETE FROM wake_chain", [])?))
            .unwrap();
        assert_eq!(stores.person_mark().unwrap(), None);
        // Finish the old wakes, so the pending bound does not refuse first.
        stores.finish_wakes(70 * MINUTE).unwrap();
        let at = 30 * MINUTE;
        for n in 0..MAX_CHAIN {
            stores
                .add_wake(&format!("new{n}"), 99 * MINUTE, "x", at + n)
                .unwrap();
        }
        assert_eq!(stores.person_mark().unwrap(), Some(MAX_CHAIN));
        // The first wake after the upgrade counts, so the chain is full.
        chain_full(stores.add_wake("over", 99 * MINUTE, "x", at + MAX_CHAIN));
    }

    #[test]
    fn a_new_mark_replaces_the_old_one() {
        let stores = stores();
        assert_eq!(stores.person_mark().unwrap(), None);
        stores.mark_person().unwrap();
        assert_eq!(stores.person_mark().unwrap(), Some(0));
        let id = stores.add_wake("k", 5 * MINUTE, "x", 0).unwrap();
        stores.mark_person().unwrap();
        assert_eq!(stores.person_mark().unwrap(), Some(id));
    }

    #[test]
    fn a_clock_that_goes_back_does_not_open_the_chain() {
        let stores = stores();
        stores.mark_person().unwrap();
        // Each wake has an earlier time than the one before it.
        for n in 0..MAX_CHAIN {
            let now = (MAX_CHAIN - n) * MINUTE;
            stores
                .add_wake(&format!("c{n}"), now + 5 * MINUTE, "x", now)
                .unwrap();
        }
        chain_full(stores.add_wake("more", 5 * MINUTE, "x", 0));
    }
    #[test]
    fn a_cancelled_wake_is_not_in_the_chain() {
        // #132: a cancelled wake never runs, so it uses no place.
        let stores = stores();
        stores.mark_person().unwrap();
        let mut first = None;
        for n in 0..MAX_CHAIN {
            let id = stores
                .add_wake(&format!("c{n}"), 99 * MINUTE, "x", n + 1)
                .unwrap();
            first.get_or_insert(id);
        }
        chain_full(stores.add_wake("more", 99 * MINUTE, "x", 50));
        assert!(stores.cancel_wake(first.unwrap(), 50).unwrap());
        stores.add_wake("more", 99 * MINUTE, "x", 50).unwrap();
    }

    #[test]
    fn an_undo_of_a_booking_cancels_a_wake_that_did_not_run() {
        let stores = stores();
        let id = stores.add_wake("b1", 5 * MINUTE, "x", 0).unwrap();
        assert_eq!(
            stores.undo_booking("other", id).unwrap(),
            Step::AlreadyRestored,
            "another call booked no such wake"
        );
        assert_eq!(stores.pending_wakes().unwrap().len(), 1);
        assert_eq!(stores.undo_booking("b1", id).unwrap(), Step::Apply);
        assert_eq!(stores.pending_wakes().unwrap(), []);
        assert_eq!(
            stores.undo_booking("b1", id).unwrap(),
            Step::AlreadyRestored
        );
        // A tick ran after this one, so nothing takes it back.
        let ran = stores.add_wake("b2", 5 * MINUTE, "x", 0).unwrap();
        stores.finish_wakes(5 * MINUTE).unwrap();
        assert_eq!(stores.undo_booking("b2", ran).unwrap(), Step::Conflict);
    }

    #[test]
    fn an_undo_of_a_cancel_makes_the_wake_wait_again_once() {
        let stores = stores();
        let id = stores.add_wake("b1", 5 * MINUTE, "x", 0).unwrap();
        let before = stores.pending_wakes().unwrap();
        assert_eq!(
            stores.cancel_wake_for("c1", id, 0).unwrap(),
            Cancel::Cancelled
        );
        // A retry finds its own cancel, also once the time came. Another
        // call cancels nothing.
        assert_eq!(
            stores.cancel_wake_for("c1", id, 9 * MINUTE).unwrap(),
            Cancel::Cancelled
        );
        assert_eq!(stores.cancel_wake_for("c2", id, 0).unwrap(), Cancel::Before);
        assert_eq!(stores.undo_cancel("c2", id).unwrap(), Step::Conflict);
        assert_eq!(stores.pending_wakes().unwrap(), []);
        assert_eq!(stores.undo_cancel("c1", id).unwrap(), Step::Apply);
        assert_eq!(stores.pending_wakes().unwrap(), before);
        assert_eq!(stores.undo_cancel("c1", id).unwrap(), Step::AlreadyRestored);
        // A later cancel stays, whatever an old undo asks.
        assert_eq!(
            stores.cancel_wake_for("c3", id, 0).unwrap(),
            Cancel::Cancelled
        );
        assert_eq!(stores.undo_cancel("c1", id).unwrap(), Step::Conflict);
        assert_eq!(stores.undo_cancel("c1", 99).unwrap(), Step::Conflict);
    }

    #[test]
    fn an_undo_of_a_cancel_passes_no_bound() {
        // The chain: a cancelled wake gave its place to another one.
        let chain = stores();
        chain.mark_person().unwrap();
        let first = chain.add_wake("c0", 99 * MINUTE, "x", 0).unwrap();
        for n in 1..MAX_CHAIN {
            chain
                .add_wake(&format!("c{n}"), 99 * MINUTE, "x", n)
                .unwrap();
        }
        assert_eq!(
            chain.cancel_wake_for("k", first, 0).unwrap(),
            Cancel::Cancelled
        );
        chain.add_wake("more", 99 * MINUTE, "x", 20).unwrap();
        assert_eq!(chain.undo_cancel("k", first).unwrap(), Step::Conflict);
        // A message of the owner starts a new chain, so the place is free.
        chain.mark_person().unwrap();
        assert_eq!(chain.undo_cancel("k", first).unwrap(), Step::Apply);

        // The list: fleet wakes took each place.
        let list = stores();
        let id = list.add_wake("b", 99 * MINUTE, "x", 0).unwrap();
        assert_eq!(list.cancel_wake_for("k", id, 0).unwrap(), Cancel::Cancelled);
        for n in 0..MAX_PENDING {
            list.add_due_wake(&format!("f{n}"), "x", 0).unwrap();
        }
        assert_eq!(list.undo_cancel("k", id).unwrap(), Step::Conflict);
        list.finish_wakes(0).unwrap();
        list.mark_person().unwrap();
        assert_eq!(list.undo_cancel("k", id).unwrap(), Step::Apply);
    }

    /// A file of schema 39 has no `cancelled_by`. Its cancelled wakes stay
    /// cancelled, and a new cancel can be undone.
    #[test]
    fn an_older_file_gets_the_key_of_a_cancel() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("memory.db");
        let stores = SqliteStores::open(&path).unwrap();
        let old = stores.add_wake("a", 5 * MINUTE, "x", 0).unwrap();
        let live = stores.add_wake("b", 5 * MINUTE, "y", 0).unwrap();
        assert!(stores.cancel_wake(old, 0).unwrap());
        drop(stores);
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch("ALTER TABLE wakes DROP COLUMN cancelled_by; PRAGMA user_version = 39")
            .unwrap();
        drop(conn);
        let stores = SqliteStores::open(&path).unwrap();
        assert_eq!(stores.undo_cancel("k", old).unwrap(), Step::Conflict);
        assert_eq!(
            stores.cancel_wake_for("k", live, 0).unwrap(),
            Cancel::Cancelled
        );
        assert_eq!(stores.undo_cancel("k", live).unwrap(), Step::Apply);
    }

    #[test]
    fn a_tick_cannot_cancel_its_own_wake_to_leave_the_chain() {
        // Review of #132: a due wake ran or runs now, so it stays in the
        // chain. Else each tick cancels its own wake and books the next.
        let stores = stores();
        stores.mark_person().unwrap();
        for n in 0..MAX_CHAIN {
            let at = (n + 2) * MINUTE;
            let id = stores
                .add_wake(&format!("c{n}"), at, "x", n * MINUTE + 1)
                .unwrap();
            assert!(!stores.cancel_wake(id, at).unwrap(), "a due wake stays");
            stores.finish_wakes(at).unwrap();
        }
        chain_full(stores.add_wake("more", 99 * MINUTE, "x", 50 * MINUTE));
    }

    #[test]
    fn the_chain_refusal_says_what_starts_a_new_chain() {
        // #132: the model can tell the owner what to do.
        let stores = stores();
        stores.mark_person().unwrap();
        for n in 0..MAX_CHAIN {
            stores
                .add_wake(&format!("c{n}"), 99 * MINUTE, "x", n + 1)
                .unwrap();
        }
        let error = stores.add_wake("more", 99 * MINUTE, "x", 50).unwrap_err();
        assert!(
            error
                .message()
                .contains("The next message of the owner starts a new chain"),
            "{error}"
        );
    }

    #[test]
    fn a_cancel_says_why_it_cancelled_nothing() {
        let stores = stores();
        let id = stores.add_wake("b1", 5 * MINUTE, "x", 0).unwrap();
        let cancel = |id, now| stores.cancel_wake_for("c", id, now).unwrap();
        assert_eq!(cancel(id + 1, 0), Cancel::Unknown);
        assert_eq!(cancel(id, 5 * MINUTE), Cancel::Due);
        stores.finish_wakes(5 * MINUTE).unwrap();
        assert_eq!(cancel(id, 0), Cancel::Ran);
        let gone = stores.add_wake("b2", 5 * MINUTE, "x", 0).unwrap();
        stores.undo_booking("b2", gone).unwrap();
        assert_eq!(cancel(gone, 0), Cancel::Before);
    }

    /// Issue #688: the precheck of a follow-up reads the wakes that its tick
    /// ends, and no later one.
    #[test]
    fn a_wake_waits_until_its_tick_ends_it_or_an_undo_takes_it() {
        let stores = stores();
        assert!(!stores.wake_waits(i64::MAX));
        let id = stores.add_wake("b1", 5 * MINUTE, "x", 0).unwrap();
        assert!(!stores.wake_waits(5 * MINUTE - 1));
        assert!(stores.wake_waits(5 * MINUTE));
        stores.undo_booking("b1", id).unwrap();
        assert!(!stores.wake_waits(5 * MINUTE));
        stores.add_wake("b2", 5 * MINUTE, "x", 0).unwrap();
        stores.finish_wakes(5 * MINUTE).unwrap();
        assert!(!stores.wake_waits(5 * MINUTE));
    }
}
