//! The replies of the camel reply routes, by message id (ADR 0052).
//!
//! A reply route waits for the answer of the assistant. The message id of
//! the op is its idempotency key, so a redelivered exchange runs no op. It
//! gets the reply that this store keeps. The first reply of an id stays.
//!
//! A read-only op holds its run id here too. A start reads the newest held
//! ids, so a crash in the op keeps its run read-only.

use autumn_harvest_agent::AgentError;
use rusqlite::{OptionalExtension, params};

use super::SqliteStores;

/// The most rows that the store keeps. Older rows go.
pub const MAX_CAMEL_REPLIES: i64 = 4_096;

/// The reply to one camel message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeptReply {
    /// Whether the op answered. `false` holds why it did not.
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
                    "SELECT ok, text FROM camel_replies \
                     WHERE message_id = ?1 AND text IS NOT NULL",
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

    /// Holds `run_id` as the read-only run of `message_id`, before its op
    /// runs. A message with a reply keeps its row as it is.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn hold_camel_run(
        &self,
        message_id: &str,
        run_id: &str,
        now_ms: i64,
    ) -> Result<(), AgentError> {
        self.write(|tx| {
            tx.execute(
                "INSERT INTO camel_replies (message_id, run_id, at_ms) VALUES (?1, ?2, ?3) \
                 ON CONFLICT (message_id) DO UPDATE SET run_id = excluded.run_id \
                 WHERE camel_replies.text IS NULL",
                params![message_id, run_id, now_ms],
            )?;
            prune(tx)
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
                 ON CONFLICT (message_id) DO UPDATE SET ok = excluded.ok, text = excluded.text \
                 WHERE camel_replies.text IS NULL",
                params![message_id, reply.ok, reply.text, now_ms],
            )?;
            prune(tx)
        })
    }

    /// The newest `limit` held read-only run ids, newest first.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub fn held_camel_runs(&self, limit: u32) -> Result<Vec<String>, AgentError> {
        self.read(|conn| {
            let mut statement = conn.prepare(
                "SELECT run_id FROM camel_replies WHERE run_id IS NOT NULL \
                 ORDER BY id DESC LIMIT ?1",
            )?;
            let rows = statement.query_map(params![limit], |row| row.get(0))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }
}

/// Keeps the newest [`MAX_CAMEL_REPLIES`] rows.
fn prune(tx: &rusqlite::Transaction<'_>) -> Result<(), super::Failure> {
    tx.execute(
        "DELETE FROM camel_replies WHERE id <= (SELECT MAX(id) FROM camel_replies) - ?1",
        params![MAX_CAMEL_REPLIES],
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
    fn a_held_run_waits_for_its_reply_and_a_start_reads_it() {
        let stores = SqliteStores::open_in_memory().unwrap();
        stores.hold_camel_run("camel:ask:1", "life:s4", 1).unwrap();
        assert_eq!(
            stores.camel_reply("camel:ask:1").unwrap(),
            None,
            "no reply yet"
        );
        stores.hold_camel_run("camel:ask:2", "life:s5", 2).unwrap();
        stores
            .keep_camel_reply("camel:ask:1", &said("done"), 3)
            .unwrap();
        assert_eq!(
            stores.camel_reply("camel:ask:1").unwrap(),
            Some(said("done"))
        );
        assert_eq!(
            stores.held_camel_runs(10).unwrap(),
            ["life:s5", "life:s4"],
            "a reply keeps the run id"
        );
        stores.hold_camel_run("camel:ask:1", "life:s9", 4).unwrap();
        assert_eq!(
            stores.held_camel_runs(1).unwrap(),
            ["life:s5"],
            "a replied message keeps its run"
        );
    }

    #[test]
    fn the_store_keeps_its_size() {
        let stores = SqliteStores::open_in_memory().unwrap();
        for n in 0..=MAX_CAMEL_REPLIES {
            stores
                .keep_camel_reply(&format!("camel:ask:{n}"), &said("x"), n)
                .unwrap();
        }
        assert_eq!(
            stores.camel_reply("camel:ask:0").unwrap(),
            None,
            "the oldest went"
        );
        assert!(stores.camel_reply("camel:ask:1").unwrap().is_some());
    }
}
