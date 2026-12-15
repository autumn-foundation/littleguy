//! The answers of approvals that did not go out yet (issue #191, ADR
//! `a-lost-answer-goes-out-again`).
//!
//! The daemon keeps the answer of an approval here before it sends it. The
//! row holds the time of the next try before each send. A send that works
//! deletes the row. Each tick sends the rows that are due.

use autumn_harvest_agent::AgentError;
use rusqlite::{OptionalExtension, Row, params};

use super::SqliteStores;

/// The most answers that the store keeps. A new answer deletes the oldest.
pub const MAX_KEPT_ANSWERS: i64 = 100;

/// The most answers that one read of the due answers gives.
pub const MAX_DUE: i64 = 16;

/// One answer that waits for a send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeptAnswer {
    /// The approval of the answer.
    pub approval: i64,
    /// The chat service, by its name.
    pub service: String,
    /// The chat channel id that the answer goes to, such as a DM channel.
    pub channel: String,
    /// The answer.
    pub text: String,
    /// The number of sends so far.
    pub tries: u32,
}

fn answer(row: &Row<'_>) -> rusqlite::Result<KeptAnswer> {
    Ok(KeptAnswer {
        approval: row.get(0)?,
        service: row.get(1)?,
        channel: row.get(2)?,
        text: row.get(3)?,
        tries: row.get(4)?,
    })
}

impl SqliteStores {
    /// Keeps `answer`, due at `next_ms`. It replaces a kept answer of the
    /// same approval, and deletes the oldest answers over
    /// [`MAX_KEPT_ANSWERS`].
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot write.
    pub fn keep_answer(&self, answer: &KeptAnswer, next_ms: i64) -> Result<(), AgentError> {
        self.write(|tx| {
            tx.execute(
                "INSERT OR REPLACE INTO kept_answers \
                 (approval, service, channel, text, tries, next_ms) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    answer.approval,
                    answer.service,
                    answer.channel,
                    answer.text,
                    answer.tries,
                    next_ms
                ],
            )?;
            tx.execute(
                "DELETE FROM kept_answers WHERE approval NOT IN \
                 (SELECT approval FROM kept_answers ORDER BY approval DESC LIMIT ?1)",
                params![MAX_KEPT_ANSWERS],
            )?;
            Ok(())
        })
    }

    /// The answers that are due at `now_ms`, oldest first, at most
    /// [`MAX_DUE`].
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot read.
    pub fn due_answers(&self, now_ms: i64) -> Result<Vec<KeptAnswer>, AgentError> {
        self.read(|conn| {
            let mut statement = conn.prepare(
                "SELECT approval, service, channel, text, tries FROM kept_answers \
                 WHERE next_ms <= ?1 ORDER BY approval LIMIT ?2",
            )?;
            let rows = statement.query_map(params![now_ms, MAX_DUE], answer)?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// The earliest next try of a kept answer, in epoch milliseconds.
    /// `None` when the store keeps no answer.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot read.
    pub fn next_answer_ms(&self) -> Result<Option<i64>, AgentError> {
        self.read(|conn| {
            Ok(conn
                .query_row("SELECT MIN(next_ms) FROM kept_answers", [], |row| {
                    row.get::<_, Option<i64>>(0)
                })
                .optional()?
                .flatten())
        })
    }

    /// Records the `tries` of the answer of `approval`, and its next try at
    /// `next_ms`.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot write.
    pub fn set_answer_try(
        &self,
        approval: i64,
        tries: u32,
        next_ms: i64,
    ) -> Result<(), AgentError> {
        self.write(|tx| {
            tx.execute(
                "UPDATE kept_answers SET tries = ?2, next_ms = ?3 WHERE approval = ?1",
                params![approval, tries, next_ms],
            )?;
            Ok(())
        })
    }

    /// Deletes the answer of `approval`: it went out, or the tries stopped.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot write.
    pub fn drop_answer(&self, approval: i64) -> Result<(), AgentError> {
        self.write(|tx| {
            tx.execute(
                "DELETE FROM kept_answers WHERE approval = ?1",
                params![approval],
            )?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kept(approval: i64, text: &str) -> KeptAnswer {
        KeptAnswer {
            approval,
            service: String::from("slack"),
            channel: String::from("D1"),
            text: text.to_owned(),
            tries: 0,
        }
    }

    #[test]
    fn a_kept_answer_is_due_at_once_and_a_drop_removes_it() {
        let stores = SqliteStores::open_in_memory().unwrap();
        stores.keep_answer(&kept(7, "ran: hi"), 1_000).unwrap();
        assert_eq!(stores.due_answers(1_000).unwrap(), vec![kept(7, "ran: hi")]);
        assert_eq!(stores.next_answer_ms().unwrap(), Some(1_000));
        stores.drop_answer(7).unwrap();
        assert_eq!(stores.due_answers(i64::MAX).unwrap(), vec![]);
        assert_eq!(stores.next_answer_ms().unwrap(), None);
    }

    #[test]
    fn an_answer_waits_for_its_next_try() {
        let stores = SqliteStores::open_in_memory().unwrap();
        stores.keep_answer(&kept(7, "ran: hi"), 1_000).unwrap();
        stores.set_answer_try(7, 1, 6_000).unwrap();
        assert_eq!(stores.due_answers(5_999).unwrap(), vec![]);
        assert_eq!(stores.next_answer_ms().unwrap(), Some(6_000));
        let due = stores.due_answers(6_000).unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].tries, 1);
    }

    #[test]
    fn a_second_keep_of_an_approval_replaces_the_first() {
        let stores = SqliteStores::open_in_memory().unwrap();
        stores.keep_answer(&kept(7, "old"), 1_000).unwrap();
        stores.set_answer_try(7, 3, 9_000).unwrap();
        stores.keep_answer(&kept(7, "new"), 2_000).unwrap();
        assert_eq!(stores.due_answers(2_000).unwrap(), vec![kept(7, "new")]);
    }

    #[test]
    fn the_due_answers_come_oldest_first_and_bounded() {
        let stores = SqliteStores::open_in_memory().unwrap();
        for approval in (1..=MAX_DUE + 2).rev() {
            stores
                .keep_answer(&kept(approval, "answer"), 1_000)
                .unwrap();
        }
        let due = stores.due_answers(1_000).unwrap();
        let approvals: Vec<i64> = due.iter().map(|answer| answer.approval).collect();
        assert_eq!(approvals, (1..=MAX_DUE).collect::<Vec<_>>());
    }

    #[test]
    fn the_store_keeps_the_newest_answers_only() {
        let stores = SqliteStores::open_in_memory().unwrap();
        for approval in 1..=MAX_KEPT_ANSWERS + 1 {
            stores
                .keep_answer(&kept(approval, "answer"), approval)
                .unwrap();
        }
        let count: i64 = stores
            .read(|conn| {
                Ok(conn.query_row("SELECT COUNT(*) FROM kept_answers", [], |row| row.get(0))?)
            })
            .unwrap();
        assert_eq!(count, MAX_KEPT_ANSWERS);
        // The store deleted the oldest approval.
        assert_eq!(stores.next_answer_ms().unwrap(), Some(2));
    }

    #[test]
    fn a_drop_or_a_failure_of_an_unknown_approval_changes_nothing() {
        let stores = SqliteStores::open_in_memory().unwrap();
        stores.drop_answer(9).unwrap();
        stores.set_answer_try(9, 1, 6_000).unwrap();
        assert_eq!(stores.due_answers(i64::MAX).unwrap(), vec![]);
    }
}
