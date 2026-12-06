//! The replies of the camel reply routes, by message id (ADR 0054).
//!
//! A reply route waits for the answer of the assistant. The message id of
//! the op is its idempotency key, so a redelivered exchange runs no op. It
//! gets the reply that this store keeps. The first reply of an id stays.
//!
//! The store also records the run of each op, before the op runs. A start
//! holds the newest read-only runs again, so a crash in an op keeps its run
//! read-only. A redelivery after a crash finds the answer of its own run.

use autumn_harvest_agent::AgentError;
use rusqlite::{OptionalExtension, params};

use super::SqliteStores;

/// The most replies that the store keeps. Older replies go.
pub const MAX_CAMEL_REPLIES: i64 = 4_096;

/// The most runs that the store keeps. Older runs go.
pub const MAX_CAMEL_RUNS: i64 = 4_096;

/// The reply to one camel message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeptReply {
    /// Whether the op answered. With `false`, `text` says why it did not.
    pub ok: bool,
    /// The answer, or why there is none.
    pub text: String,
}

impl SqliteStores {
    /// The kept reply to `message_id`, if any.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn camel_reply(&self, message_id: &str) -> Result<Option<KeptReply>, AgentError> {
        self.read(|conn| {
            Ok(conn
                .query_row(
                    "SELECT ok, text FROM camel_replies WHERE message_id = ?1",
                    params![message_id],
                    |row| {
                        Ok(KeptReply {
                            ok: row.get(0)?,
                            text: row.get(1)?,
                        })
                    },
                )
                .optional()?)
        })
    }

    /// Keeps `reply` for `message_id`. The first reply of an id stays, so a
    /// redelivery always gets the same one.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn keep_camel_reply(
        &self,
        message_id: &str,
        reply: &KeptReply,
        now_ms: i64,
    ) -> Result<(), AgentError> {
        self.write(|tx| {
            tx.execute(
                "INSERT INTO camel_replies (message_id, ok, text, at_ms) VALUES (?1, ?2, ?3, ?4) \
                 ON CONFLICT (message_id) DO NOTHING",
                params![message_id, reply.ok, reply.text, now_ms],
            )?;
            prune(tx, "camel_replies", MAX_CAMEL_REPLIES)
        })
    }

    /// Records that the op of `message_id` takes the run `run_id`, before
    /// the op runs. With `held`, the run may only read.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn record_camel_run(
        &self,
        message_id: &str,
        run_id: &str,
        held: bool,
        now_ms: i64,
    ) -> Result<(), AgentError> {
        self.write(|tx| {
            tx.execute(
                "INSERT INTO camel_runs (run_id, message_id, held, at_ms) VALUES (?1, ?2, ?3, ?4) \
                 ON CONFLICT (run_id) DO UPDATE SET held = MAX(camel_runs.held, excluded.held)",
                params![run_id, message_id, held, now_ms],
            )?;
            prune(tx, "camel_runs", MAX_CAMEL_RUNS)
        })
    }

    /// Removes `run_id`, which no op took.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn release_camel_run(&self, run_id: &str) -> Result<(), AgentError> {
        self.write(|tx| {
            tx.execute("DELETE FROM camel_runs WHERE run_id = ?1", params![run_id])?;
            Ok(())
        })
    }

    /// The run that the op of `message_id` took: the first run recorded
    /// for it.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn camel_run_of(&self, message_id: &str) -> Result<Option<String>, AgentError> {
        self.read(|conn| {
            Ok(conn
                .query_row(
                    "SELECT run_id FROM camel_runs WHERE message_id = ?1 ORDER BY id LIMIT 1",
                    params![message_id],
                    |row| row.get(0),
                )
                .optional()?)
        })
    }

    /// The newest `limit` held run ids, newest first.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn held_camel_runs(&self, limit: u32) -> Result<Vec<String>, AgentError> {
        self.read(|conn| {
            let mut statement = conn.prepare(
                "SELECT run_id FROM camel_runs WHERE held = 1 ORDER BY id DESC LIMIT ?1",
            )?;
            let rows = statement.query_map(params![limit], |row| row.get(0))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }
}

/// Keeps the newest `keep` rows of `table`. The ids grow, so each row at
/// or below the id of row `keep + 1`, newest first, goes. The read and the
/// delete use the id order, so neither reads the whole table.
fn prune(tx: &rusqlite::Transaction<'_>, table: &str, keep: i64) -> Result<(), super::Failure> {
    tx.execute(
        &format!(
            "DELETE FROM {table} WHERE id <= \
             (SELECT id FROM {table} ORDER BY id DESC LIMIT 1 OFFSET ?1) \
             /* scan: the newest keep + 1 rows, in id order */"
        ),
        params![keep],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(text: &str) -> KeptReply {
        KeptReply {
            ok: true,
            text: text.to_owned(),
        }
    }

    #[test]
    fn the_first_reply_of_an_id_stays() {
        let stores = SqliteStores::open_in_memory().unwrap();
        assert_eq!(stores.camel_reply("camel:ask:1").unwrap(), None);
        stores
            .keep_camel_reply("camel:ask:1", &said("first"), 1)
            .unwrap();
        stores
            .keep_camel_reply("camel:ask:1", &said("second"), 2)
            .unwrap();
        assert_eq!(
            stores.camel_reply("camel:ask:1").unwrap(),
            Some(said("first"))
        );
        let failed = KeptReply {
            ok: false,
            text: String::from("the op failed"),
        };
        stores.keep_camel_reply("camel:ask:2", &failed, 3).unwrap();
        assert_eq!(stores.camel_reply("camel:ask:2").unwrap(), Some(failed));
    }

    #[test]
    fn a_start_reads_each_held_run_and_a_release_removes_one() {
        let stores = SqliteStores::open_in_memory().unwrap();
        stores
            .record_camel_run("camel:ask:1", "life:s4", true, 1)
            .unwrap();
        stores
            .record_camel_run("camel:ask:2", "life:s5", true, 2)
            .unwrap();
        stores
            .record_camel_run("camel:ask:3", "life:s6", false, 3)
            .unwrap();
        stores
            .record_camel_run("camel:ask:1", "life:s7", true, 4)
            .unwrap();
        assert_eq!(
            stores.held_camel_runs(10).unwrap(),
            ["life:s7", "life:s5", "life:s4"],
            "a run that may act is not held"
        );
        assert_eq!(stores.held_camel_runs(1).unwrap(), ["life:s7"]);
        assert_eq!(
            stores.camel_run_of("camel:ask:1").unwrap().as_deref(),
            Some("life:s4"),
            "the op took the first run of its message"
        );
        stores.release_camel_run("life:s5").unwrap();
        assert_eq!(stores.camel_run_of("camel:ask:2").unwrap(), None);
        assert_eq!(stores.held_camel_runs(10).unwrap(), ["life:s7", "life:s4"]);
        // A learned run that the op took already stays held.
        stores
            .record_camel_run("camel:ask:3", "life:s6", true, 5)
            .unwrap();
        stores
            .record_camel_run("camel:ask:3", "life:s6", false, 6)
            .unwrap();
        assert_eq!(
            stores.held_camel_runs(10).unwrap(),
            ["life:s7", "life:s6", "life:s4"]
        );
    }

    #[test]
    fn the_store_keeps_its_size() {
        let stores = SqliteStores::open_in_memory().unwrap();
        for n in 0..=MAX_CAMEL_REPLIES {
            stores
                .keep_camel_reply(&format!("camel:ask:{n}"), &said("x"), n)
                .unwrap();
            // A repeated keep takes no row from the bound.
            stores
                .keep_camel_reply(&format!("camel:ask:{n}"), &said("y"), n)
                .unwrap();
        }
        assert_eq!(
            stores.camel_reply("camel:ask:0").unwrap(),
            None,
            "the oldest went"
        );
        assert!(stores.camel_reply("camel:ask:1").unwrap().is_some());
        for n in 0..=MAX_CAMEL_RUNS {
            stores
                .record_camel_run("camel:ask:1", &format!("life:s{n}"), true, n)
                .unwrap();
        }
        let held = stores.held_camel_runs(u32::MAX).unwrap();
        assert_eq!(held.len(), usize::try_from(MAX_CAMEL_RUNS).unwrap());
        assert!(!held.contains(&String::from("life:s0")), "the oldest went");
    }
}
