//! What the main chat asks of its side threads (ADR
//! `a-littleguy-has-side-threads`), and what wakes one (ADR
//! `a-thread-with-its-own-sprite`).
//!
//! A message of the main chat to a thread is a row here before any turn
//! runs. The daemon runs the rows of a thread one after another, and a
//! restart goes on with the rows that wait. So the tool call that writes
//! one never waits for the turn, and no message gets lost.
//!
//! The row of the thread holds the state of its turn: who watches it,
//! whether it owes the main chat a report, and whether it stops.

use autumn_harvest_agent::AgentError;
use littleguy_core::SubthreadId;
use littleguy_core::subthread::{Marks, Phase, joined, may_write};
use rusqlite::{Connection, OptionalExtension, Transaction, params};

use super::SqliteStores;
use super::subthreads::{COLUMNS, Opener, Subthread, find, phase_text, subthread};

/// How long the same message to one thread counts as a loop.
pub const REPEAT_MS: i64 = 60 * 60 * 1_000;

/// What a message of the main chat says first in a thread of the owner. The
/// owner reads the chat of that thread, and did not write these words.
pub const PASSED_ON: &str = "The main chat passes this on for the owner:\n\n";

/// One message from the main chat that waits for its turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ask {
    /// Its row.
    pub id: i64,
    /// The key of the call that sent it. It is the message id of the turn.
    pub key: String,
    /// The message.
    pub text: String,
    /// Whether a person watched the run that sent it.
    pub attended: bool,
}

/// Who asks, and how.
#[derive(Debug, Clone, Copy)]
pub struct Asker<'a> {
    /// The key of the call. A retried call finds its first message.
    pub key: &'a str,
    /// Whether a person watched the run of the call.
    pub attended: bool,
    /// The marks of the main chat at the call.
    pub marks: Marks,
    /// The time now, in epoch milliseconds.
    pub now_ms: i64,
}

/// What a message to a thread did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Asked {
    /// It waits for its turn in this thread.
    Waits(Subthread),
    /// This thread has the same message already.
    Repeat(Subthread),
    /// The owner opened the thread, and this call may not touch it.
    OfOwner(Subthread),
    /// The thread is archived.
    Archived(Subthread),
    /// No thread has the number.
    Unknown,
}

/// The state of the turn of a thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Turn {
    /// Whether a person watches it.
    pub attended: bool,
    /// Whether the main chat gets a report at its end.
    pub owes: bool,
    /// Failed ops before this turn, unknown for turns before schema 56.
    pub failures_before: Option<u64>,
    /// Completed segments when the turn was prepared, unknown before schema 58.
    pub segments_before: Option<u64>,
    /// Whether the main chat stopped it.
    pub stopping: bool,
    /// The marks that the thread started with.
    pub marks: Marks,
}

fn marks_in(conn: &Connection, id: SubthreadId) -> rusqlite::Result<Marks> {
    conn.query_row(
        "SELECT outside, colleague FROM subthreads WHERE id = ?1",
        params![id.get()],
        |row| {
            Ok(Marks {
                outside: row.get(0)?,
                colleague: row.get(1)?,
            })
        },
    )
}

/// The thread of the message that the call `key` sent before.
fn asked_before(conn: &Connection, key: &str) -> rusqlite::Result<Option<Subthread>> {
    let thread: Option<u32> = conn
        .query_row(
            "SELECT thread FROM subthread_asks WHERE key = ?1",
            params![key],
            |row| row.get(0),
        )
        .optional()?;
    let Some(id) = thread.and_then(|number| SubthreadId::new(number).ok()) else {
        return Ok(None);
    };
    find(conn, id)
}

fn put(
    tx: &Transaction<'_>,
    id: SubthreadId,
    text: &str,
    asker: &Asker<'_>,
) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO subthread_asks (key, thread, text, attended, at_ms) \
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![asker.key, id.get(), text, asker.attended, asker.now_ms],
    )?;
    Ok(())
}

impl SqliteStores {
    /// Opens a side thread of the assistant with the message `brief`. The
    /// thread takes the marks of the main chat. The same brief opens no
    /// second thread while the first one is not archived.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot write.
    pub fn open_asked(
        &self,
        title: Option<&str>,
        brief: &str,
        asker: &Asker<'_>,
    ) -> Result<Asked, AgentError> {
        self.write(|tx| {
            if let Some(thread) = asked_before(tx, asker.key)? {
                return Ok(Asked::Waits(thread));
            }
            // The brief is the message with the key of its thread.
            let mut statement = tx.prepare(&format!(
                "SELECT {COLUMNS} FROM subthreads WHERE opener = ?1 AND phase != ?2 \
                 AND key IN (SELECT key FROM subthread_asks \
                             WHERE thread = subthreads.id AND text = ?3)"
            ))?;
            let same = statement
                .query_row(
                    params![
                        Opener::Assistant.as_str(),
                        phase_text(Phase::Archived),
                        brief
                    ],
                    subthread,
                )
                .optional()?;
            if let Some(thread) = same {
                return Ok(Asked::Repeat(thread));
            }
            tx.execute(
                "INSERT INTO subthreads \
                 (key, title, opener, phase, created_ms, active_ms, outside, colleague) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?5, ?6, ?7)",
                params![
                    asker.key,
                    title,
                    Opener::Assistant.as_str(),
                    phase_text(Phase::Idle),
                    asker.now_ms,
                    asker.marks.outside,
                    asker.marks.colleague,
                ],
            )?;
            let thread = tx.query_row(
                &format!("SELECT {COLUMNS} FROM subthreads WHERE id = last_insert_rowid()"),
                [],
                subthread,
            )?;
            put(tx, thread.id, brief, asker)?;
            Ok(Asked::Waits(thread))
        })
    }

    /// Sends `text` from the main chat to the thread `id`. The thread keeps
    /// the marks of the message. The same text again within [`REPEAT_MS`] is
    /// a loop, and it is refused.
    ///
    /// In a thread that the owner opened, [`may_write`] decides, and the
    /// message starts with [`PASSED_ON`].
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot write.
    pub fn ask_subthread(
        &self,
        id: SubthreadId,
        text: &str,
        asker: &Asker<'_>,
    ) -> Result<Asked, AgentError> {
        self.write(|tx| {
            if let Some(thread) = asked_before(tx, asker.key)? {
                return Ok(Asked::Waits(thread));
            }
            let Some(thread) = find(tx, id)? else {
                return Ok(Asked::Unknown);
            };
            let of_owner = thread.opener == Opener::Owner;
            if !may_write(of_owner, asker.attended, asker.marks.colleague) {
                return Ok(Asked::OfOwner(thread));
            }
            let passed_on = of_owner.then(|| format!("{PASSED_ON}{text}"));
            let text = passed_on.as_deref().unwrap_or(text);
            if thread.phase == Phase::Archived {
                return Ok(Asked::Archived(thread));
            }
            let repeated: bool = tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM subthread_asks \
                 WHERE thread = ?1 AND at_ms > ?2 AND text = ?3 AND state != 'stopped')",
                params![id.get(), asker.now_ms.saturating_sub(REPEAT_MS), text],
                |row| row.get(0),
            )?;
            if repeated {
                return Ok(Asked::Repeat(thread));
            }
            let marks = joined(asker.marks, marks_in(tx, id)?);
            tx.execute(
                "UPDATE subthreads SET outside = ?2, colleague = ?3 WHERE id = ?1",
                params![id.get(), marks.outside, marks.colleague],
            )?;
            put(tx, id, text, asker)?;
            Ok(Asked::Waits(thread))
        })
    }

    /// Wakes the thread `id` with `text`, which `lg` wrote. Nobody watches
    /// that turn. A second wake with the same `key` changes nothing. Returns
    /// the row, or `None` when no such thread takes a message.
    ///
    /// The owner opened most threads that work on their own. So this works
    /// on a thread of either opener, and no person has to watch, as
    /// [`Self::ask_subthread`] needs there.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot write.
    pub fn wake_subthread(
        &self,
        id: SubthreadId,
        key: &str,
        text: &str,
        now_ms: i64,
    ) -> Result<Option<i64>, AgentError> {
        self.write(|tx| {
            if !find(tx, id)?.is_some_and(|thread| thread.phase != Phase::Archived) {
                return Ok(None);
            }
            tx.execute(
                "INSERT INTO subthread_asks (key, thread, text, attended, at_ms) \
                 VALUES (?1, ?2, ?3, 0, ?4) ON CONFLICT (key) DO NOTHING",
                params![key, id.get(), text, now_ms],
            )?;
            Ok(tx
                .query_row(
                    "SELECT id FROM subthread_asks WHERE key = ?1",
                    params![key],
                    |row| row.get(0),
                )
                .optional()?)
        })
    }

    /// Takes back the message `ask`, when it still waits.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot write.
    pub fn drop_ask(&self, ask: i64) -> Result<(), AgentError> {
        self.write(|tx| {
            tx.execute(
                "UPDATE subthread_asks SET state = 'stopped' WHERE id = ?1 AND state = 'waits'",
                params![ask],
            )?;
            Ok(())
        })
    }

    /// The first message that waits for a turn of the thread `id`.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot read.
    pub fn next_ask(&self, id: SubthreadId) -> Result<Option<Ask>, AgentError> {
        self.read(|conn| {
            Ok(conn
                .query_row(
                    "SELECT id, key, text, attended FROM subthread_asks \
                     WHERE thread = ?1 AND state = 'waits' ORDER BY id LIMIT 1",
                    params![id.get()],
                    |row| {
                        Ok(Ask {
                            id: row.get(0)?,
                            key: row.get(1)?,
                            text: row.get(2)?,
                            attended: row.get(3)?,
                        })
                    },
                )
                .optional()?)
        })
    }

    /// Ends the message `ask`: its turn took it.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot write.
    pub fn end_ask(&self, ask: i64) -> Result<(), AgentError> {
        self.write(|tx| {
            tx.execute(
                "UPDATE subthread_asks SET state = 'done' WHERE id = ?1",
                params![ask],
            )?;
            Ok(())
        })
    }

    /// The threads with work for the daemon: a message that waits, or a
    /// report that no wake brought yet.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot read.
    pub fn subthreads_with_work(&self) -> Result<Vec<SubthreadId>, AgentError> {
        self.read(|conn| {
            let mut statement = conn.prepare(
                "SELECT id FROM subthreads WHERE phase != 'archived' AND (owes OR id IN \
                 (SELECT thread FROM subthread_asks WHERE state = 'waits'))",
            )?;
            let rows = statement.query_map([], |row| row.get::<_, u32>(0))?;
            let ids: Vec<u32> = rows.collect::<rusqlite::Result<_>>()?;
            Ok(ids
                .into_iter()
                .filter_map(|id| SubthreadId::new(id).ok())
                .collect())
        })
    }

    /// The state of the turn of the thread `id`.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot read.
    pub fn turn_of(&self, id: SubthreadId) -> Result<Option<Turn>, AgentError> {
        self.read(|conn| {
            let turn = conn
                .query_row(
                    "SELECT attended, owes, stopping, failures_before, segments_before FROM subthreads WHERE id = ?1",
                    params![id.get()],
                    |row| {
                        let before: Option<i64> = row.get(3)?;
                        let failures = before.and_then(|n| u64::try_from(n).ok());
                        let segments: Option<i64> = row.get(4)?;
                        let segments = segments.and_then(|n| u64::try_from(n).ok());
                        Ok((row.get(0)?, row.get(1)?, row.get(2)?, failures, segments))
                    },
                )
                .optional()?;
            let Some((attended, owes, stopping, failures_before, segments_before)) = turn else {
                return Ok(None);
            };
            Ok(Some(Turn {
                attended,
                owes,
                stopping,
                failures_before,
                segments_before,
                marks: marks_in(conn, id)?,
            }))
        })
    }

    /// Starts a turn of the thread `id`: whether a person watches it, and
    /// whether it owes the main chat a report. Keep the failure count for
    /// reads and reports, even across a restart.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot write.
    pub fn begin_turn(
        &self,
        id: SubthreadId,
        attended: bool,
        owes: bool,
        failures_before: u64,
        segments_before: u64,
    ) -> Result<(), AgentError> {
        self.write(|tx| {
            tx.execute(
                "UPDATE subthreads SET attended = ?2, owes = ?3, stopping = 0, \
                 failures_before = ?4, segments_before = ?5 WHERE id = ?1",
                params![
                    id.get(),
                    attended,
                    owes,
                    i64::try_from(failures_before).unwrap_or(i64::MAX),
                    i64::try_from(segments_before).unwrap_or(i64::MAX)
                ],
            )?;
            Ok(())
        })
    }

    /// Notes that the main chat has the report of the thread `id`.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot write.
    pub fn reported(&self, id: SubthreadId) -> Result<(), AgentError> {
        self.write(|tx| {
            tx.execute(
                "UPDATE subthreads SET owes = 0 WHERE id = ?1",
                params![id.get()],
            )?;
            Ok(())
        })
    }

    /// Stops the thread `id` for the main chat: no message that waits runs,
    /// the turn ends early, and it owes no report. The main chat stops only
    /// a thread that the assistant opened.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot write.
    pub fn stop_asked(&self, id: SubthreadId) -> Result<Asked, AgentError> {
        self.write(|tx| {
            let Some(thread) = find(tx, id)? else {
                return Ok(Asked::Unknown);
            };
            if thread.opener == Opener::Owner {
                return Ok(Asked::OfOwner(thread));
            }
            let runs = matches!(thread.phase, Phase::Working | Phase::Waiting);
            tx.execute(
                "UPDATE subthread_asks SET state = 'stopped' WHERE thread = ?1 AND state = 'waits'",
                params![id.get()],
            )?;
            tx.execute(
                "UPDATE subthreads SET stopping = ?2, owes = 0 WHERE id = ?1",
                params![id.get(), runs],
            )?;
            Ok(Asked::Waits(thread))
        })
    }

    /// Notes that the stop of the thread `id` is done.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot write.
    pub fn stopped(&self, id: SubthreadId) -> Result<(), AgentError> {
        self.write(|tx| {
            tx.execute(
                "UPDATE subthreads SET stopping = 0 WHERE id = ?1",
                params![id.get()],
            )?;
            Ok(())
        })
    }

    /// The text that names the files of the last merge of the thread `id`.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot read.
    pub fn merge_base(&self, id: SubthreadId) -> Result<Option<String>, AgentError> {
        self.read(|conn| {
            Ok(conn
                .query_row(
                    "SELECT base FROM subthreads WHERE id = ?1",
                    params![id.get()],
                    |row| row.get(0),
                )
                .optional()?
                .flatten())
        })
    }

    /// Keeps `base` as the text that names the files of the last merge of
    /// the thread `id`.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot write.
    pub fn set_merge_base(&self, id: SubthreadId, base: &str) -> Result<(), AgentError> {
        self.write(|tx| {
            tx.execute(
                "UPDATE subthreads SET base = ?2 WHERE id = ?1",
                params![id.get(), base],
            )?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use littleguy_core::subthread::Event;

    use super::*;

    const CLEAN: Marks = Marks {
        outside: false,
        colleague: false,
    };

    const fn asker(key: &str, now_ms: i64) -> Asker<'_> {
        Asker {
            key,
            attended: true,
            marks: CLEAN,
            now_ms,
        }
    }

    fn stores() -> SqliteStores {
        SqliteStores::open_in_memory().unwrap()
    }

    fn opened(stores: &SqliteStores, key: &str, brief: &str) -> Subthread {
        match stores.open_asked(None, brief, &asker(key, 1)).unwrap() {
            Asked::Waits(thread) => thread,
            other => panic!("a new brief opens a thread: {other:?}"),
        }
    }

    #[test]
    fn the_messages_of_a_thread_run_in_order_and_once() {
        let stores = stores();
        let thread = opened(&stores, "c1", "fix the docs");
        assert_eq!(thread.opener, Opener::Assistant);
        assert_eq!(opened(&stores, "c1", "fix the docs"), thread, "a retry");
        for _ in 0..2 {
            assert_eq!(
                stores
                    .ask_subthread(thread.id, "and the site", &asker("c2", 2))
                    .unwrap(),
                Asked::Waits(thread.clone())
            );
        }
        assert_eq!(stores.subthreads_with_work().unwrap(), [thread.id]);
        let first = stores.next_ask(thread.id).unwrap().unwrap();
        assert_eq!(
            (first.text.as_str(), first.attended),
            ("fix the docs", true)
        );
        stores.end_ask(first.id).unwrap();
        let second = stores.next_ask(thread.id).unwrap().unwrap();
        assert_eq!(
            (second.key.as_str(), second.text.as_str()),
            ("c2", "and the site")
        );
        stores.end_ask(second.id).unwrap();
        assert_eq!(stores.next_ask(thread.id).unwrap(), None);
        assert_eq!(stores.subthreads_with_work().unwrap(), []);
    }

    #[test]
    fn an_idle_thread_with_a_queued_message_refuses_archive() {
        use crate::subthreads::Moved;

        let stores = stores();
        let id = opened(&stores, "c1", "fix the docs").id;
        let first = stores.next_ask(id).unwrap().unwrap();
        stores.end_ask(first.id).unwrap();
        stores
            .ask_subthread(id, "and the site", &asker("c2", 2))
            .unwrap();

        // The worker has not started the next turn yet.
        let archive = || stores.move_subthread(id, Event::Archive, 3).unwrap();
        assert!(matches!(archive(), Moved::Refused(t) if t.phase == Phase::Idle));
        assert_eq!(stores.subthreads_with_work().unwrap(), [id]);
        let next = stores.next_ask(id).unwrap().unwrap();
        assert_eq!(next.text, "and the site");
        stores.end_ask(next.id).unwrap();
        assert!(matches!(archive(), Moved::Done(t) if t.phase == Phase::Archived));
    }

    #[test]
    fn a_wake_reaches_a_thread_of_the_owner_once_until_it_is_archived() {
        let stores = stores();
        let owned = stores
            .open_subthread("k", None, Opener::Owner, (None, None), 1)
            .unwrap();
        let ask = stores.wake_subthread(owned.id, "job-1", "a job ended", 2);
        let ask = ask.unwrap().unwrap();
        let again = stores.wake_subthread(owned.id, "job-1", "a job ended", 3);
        assert_eq!(again.unwrap(), Some(ask), "a retry books no second one");
        let next = stores.next_ask(owned.id).unwrap().unwrap();
        assert_eq!((next.id, next.attended), (ask, false));
        // A turn that saw the end takes the wake back.
        stores.drop_ask(ask).unwrap();
        assert_eq!(stores.next_ask(owned.id).unwrap(), None);
        stores.move_subthread(owned.id, Event::Archive, 4).unwrap();
        let late = stores.wake_subthread(owned.id, "job-2", "a job ended", 5);
        assert_eq!(late.unwrap(), None);
        let gone = SubthreadId::new(99).unwrap();
        assert_eq!(stores.wake_subthread(gone, "job-3", "x", 6).unwrap(), None);
    }

    #[test]
    fn a_repeated_brief_or_message_is_a_loop() {
        let stores = stores();
        let one = opened(&stores, "c1", "fix the docs");
        let again = stores
            .open_asked(None, "fix the docs", &asker("c2", 9))
            .unwrap();
        assert_eq!(again, Asked::Repeat(one.clone()));
        // A later message with that text is not the brief of its thread.
        let two = opened(&stores, "c3", "fix the site");
        stores
            .ask_subthread(two.id, "once more", &asker("c4", 10))
            .unwrap();
        opened(&stores, "c5", "once more");
        assert_eq!(
            stores
                .ask_subthread(two.id, "once more", &asker("c6", 11))
                .unwrap(),
            Asked::Repeat(two.clone())
        );
        assert_eq!(
            stores
                .ask_subthread(two.id, "once more", &asker("c7", 11 + REPEAT_MS))
                .unwrap(),
            Asked::Waits(two)
        );
        // An archived thread is out of the way.
        let brief = stores.next_ask(one.id).unwrap().unwrap();
        stores.end_ask(brief.id).unwrap();
        stores.move_subthread(one.id, Event::Archive, 12).unwrap();
        assert!(matches!(
            stores.ask_subthread(one.id, "x", &asker("c8", 13)).unwrap(),
            Asked::Archived(_)
        ));
        assert_ne!(opened(&stores, "c9", "fix the docs").id, one.id);
    }

    #[test]
    fn the_main_chat_writes_to_the_owner_threads_only_while_the_owner_watches() {
        let stores = stores();
        let owned = stores
            .open_subthread("k", None, Opener::Owner, (None, None), 1)
            .unwrap();
        let heartbeat = Asker {
            attended: false,
            ..asker("c0", 2)
        };
        let colleague = Asker {
            marks: Marks {
                outside: false,
                colleague: true,
            },
            ..asker("c0", 2)
        };
        for refused in [heartbeat, colleague] {
            let answer = stores.ask_subthread(owned.id, "x", &refused).unwrap();
            assert!(matches!(answer, Asked::OfOwner(_)), "{answer:?}");
        }
        assert_eq!(stores.next_ask(owned.id).unwrap(), None);
        assert_eq!(stores.turn_of(owned.id).unwrap().unwrap().marks, CLEAN);
        let sent = stores.ask_subthread(owned.id, "x", &asker("c1", 2));
        assert_eq!(sent.unwrap(), Asked::Waits(owned.clone()));
        let ask = stores.next_ask(owned.id).unwrap().unwrap();
        assert_eq!(ask.text, format!("{PASSED_ON}x"));
        let again = stores.ask_subthread(owned.id, "x", &asker("c3", 3));
        assert_eq!(again.unwrap(), Asked::Repeat(owned.clone()), "a loop");
        // The stop and the archive stay with the owner.
        assert!(matches!(
            stores.stop_asked(owned.id).unwrap(),
            Asked::OfOwner(_)
        ));
        let gone = SubthreadId::new(99).unwrap();
        assert_eq!(
            stores.ask_subthread(gone, "x", &asker("c2", 2)).unwrap(),
            Asked::Unknown
        );
        assert_eq!(stores.stop_asked(gone).unwrap(), Asked::Unknown);
        assert_eq!(stores.turn_of(gone).unwrap(), None);
    }

    #[test]
    fn a_thread_keeps_each_mark_of_a_message() {
        let stores = stores();
        let clean = opened(&stores, "c1", "one");
        let marked = Asker {
            marks: Marks {
                outside: true,
                colleague: false,
            },
            ..asker("c2", 2)
        };
        let outside = |id| stores.turn_of(id).unwrap().unwrap().marks.outside;
        assert!(!outside(clean.id));
        stores.ask_subthread(clean.id, "x", &marked).unwrap();
        assert!(outside(clean.id));
        stores
            .ask_subthread(clean.id, "y", &asker("c3", 3))
            .unwrap();
        assert!(outside(clean.id), "a clean message takes no mark away");
        let open = Asker {
            key: "c4",
            ..marked
        };
        let Asked::Waits(second) = stores.open_asked(None, "two", &open).unwrap() else {
            panic!("a marked chat opens a marked thread");
        };
        assert!(outside(second.id));
    }

    #[test]
    fn a_stop_allows_a_new_send_of_only_the_dropped_message() {
        let stores = stores();
        let thread = opened(&stores, "c1", "one");
        let id = thread.id;
        let first = stores.next_ask(id).unwrap().unwrap();
        stores.end_ask(first.id).unwrap();
        stores.ask_subthread(id, "two", &asker("c2", 2)).unwrap();
        assert_eq!(stores.next_ask(id).unwrap().unwrap().key, "c2");
        stores.stop_asked(id).unwrap();

        stores.ask_subthread(id, "two", &asker("c2", 2)).unwrap();
        assert_eq!(stores.next_ask(id).unwrap(), None, "a replay stays dropped");
        assert_eq!(
            stores.ask_subthread(id, "one", &asker("c3", 3)).unwrap(),
            Asked::Repeat(thread.clone())
        );
        assert_eq!(
            stores.ask_subthread(id, "two", &asker("c4", 4)).unwrap(),
            Asked::Waits(thread)
        );
        assert_eq!(stores.next_ask(id).unwrap().unwrap().key, "c4");
    }

    #[test]
    fn a_stop_drops_the_messages_and_the_report() {
        let stores = stores();
        let id = opened(&stores, "c1", "one").id;
        stores.stop_asked(id).unwrap();
        assert_eq!(stores.next_ask(id).unwrap(), None);
        assert!(
            !stores.turn_of(id).unwrap().unwrap().stopping,
            "nothing runs"
        );
        stores.begin_turn(id, false, true, 3, 7).unwrap();
        stores.move_subthread(id, Event::Start, 2).unwrap();
        let turn = stores.turn_of(id).unwrap().unwrap();
        assert_eq!(turn.failures_before, Some(3));
        assert_eq!(turn.segments_before, Some(7));
        assert!(!turn.attended && turn.owes && !turn.stopping);
        stores.stop_asked(id).unwrap();
        let turn = stores.turn_of(id).unwrap().unwrap();
        assert!(!turn.owes && turn.stopping);
        stores.stopped(id).unwrap();
        assert!(!stores.turn_of(id).unwrap().unwrap().stopping);
    }

    #[cfg(feature = "followups")]
    #[test]
    fn a_report_takes_no_place_in_the_chain_of_wakes() {
        let stores = stores();
        for n in 0..12 {
            let key = format!("{}1:{n}", crate::wakes::REPORT_KEY);
            stores.add_due_wake(&key, "done", 1).unwrap();
        }
        stores.add_wake("c1", 600_000, "look again", 0).unwrap();
    }
}
