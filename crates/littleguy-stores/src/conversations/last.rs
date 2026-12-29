//! The last turns of an agent whose op key starts with one of two
//! prefixes, such as the messages that the owner wrote on the web and in
//! zerg (ADR `sql-profiling`).
//!
//! One walk reads the ops newest first and stops at the cap. A find for
//! each prefix answers the same turns, but the find for a prefix that the
//! agent never got walks the whole history and finds nothing. It also
//! names the conversation of each clear, which no caller of this read
//! needs.

use autumn_harvest_agent::AgentError;
use rusqlite::params;

use super::{Agent, OP_SIGNAL, like, read_error};
use crate::runtime_reads::RuntimeFile;

/// The turns of an agent with either prefix, newest first.
const LAST: &str = "\
    SELECT s.signal_seq, s.received_at, coalesce(json_extract(s.payload_json, '$.op.text'), '') \
    FROM harvest_signals AS s CROSS JOIN harvest_executions AS e ON e.exec_id = s.exec_id \
    WHERE s.name = ?3 AND e.workflow_name = ?1 AND e.workflow_id = ?2 \
      AND (s.idempotency_key LIKE ?4 ESCAPE '\\' OR s.idempotency_key LIKE ?5 ESCAPE '\\') \
      AND json_extract(s.payload_json, '$.op.type') = 'user_message' \
    ORDER BY s.signal_seq DESC \
    /* scan: the walk goes from the newest op back and stops at the cap */";

/// One turn, with what the caller made of its text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LastTurn<T> {
    /// The `signal_seq` of the turn.
    pub seq: i64,
    /// When the turn arrived, in epoch milliseconds.
    pub at_ms: i64,
    /// What the caller kept of its text.
    pub kept: T,
}

/// The last `cap` turns of `agent` in `db` that `keep` keeps, newest first.
/// A turn has the key prefix of `agent` or `other_prefix`. A file with no
/// run has none.
///
/// # Errors
///
/// Returns a `Tool` error when the file cannot be read.
pub fn last_turns<T>(
    db: &(impl RuntimeFile + ?Sized),
    agent: Agent<'_>,
    other_prefix: &str,
    cap: usize,
    mut keep: impl FnMut(&str) -> Option<T>,
) -> Result<Vec<LastTurn<T>>, AgentError> {
    if !db.path().exists() || cap == 0 {
        return Ok(Vec::new());
    }
    db.read(read_error, |conn| {
        let mut statement = conn.prepare_cached(LAST).map_err(|e| read_error(&e))?;
        let mut rows = statement
            .query(params![
                agent.workflow,
                agent.id,
                OP_SIGNAL,
                like(agent.key_prefix),
                like(other_prefix)
            ])
            .map_err(|e| read_error(&e))?;
        let mut turns = Vec::new();
        while turns.len() < cap
            && let Some(row) = rows.next().map_err(|e| read_error(&e))?
        {
            let text: String = row.get(2).map_err(|e| read_error(&e))?;
            if let Some(kept) = keep(&text) {
                turns.push(LastTurn {
                    seq: row.get(0).map_err(|e| read_error(&e))?,
                    at_ms: row.get(1).map_err(|e| read_error(&e))?,
                    kept,
                });
            }
        }
        Ok(turns)
    })
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::super::find::find;
    use super::super::tests::{AGENT, clear, database, op, say};
    use super::*;

    /// The read before the one walk: a find for each prefix, and the newest
    /// `cap` turns of both.
    fn two_finds(
        db: &Path,
        cap: usize,
        keep: impl Fn(&str) -> Option<String>,
    ) -> Vec<LastTurn<String>> {
        let mut turns = Vec::new();
        for key_prefix in ["cli-", "zerg-"] {
            let agent = Agent {
                key_prefix,
                ..AGENT
            };
            let found = find(db, agent, "", cap, &keep).unwrap();
            turns.extend(found.hits.into_iter().map(|(place, kept)| LastTurn {
                seq: place.seq,
                at_ms: place.at_ms,
                kept,
            }));
        }
        turns.sort_unstable_by_key(|turn| std::cmp::Reverse(turn.seq));
        turns.truncate(cap);
        turns
    }

    /// Adds the op of `pick` at `at`: a turn of either prefix, one that the
    /// caller drops, one with no text or no key, one of another source or
    /// another agent, a clear, a turn that is a clear too, or another
    /// control op.
    fn add(conn: &rusqlite::Connection, pick: u8, at: i64) {
        let text = format!("tea {at}");
        match pick {
            0 | 1 => say(conn, &format!("cli-{at}"), &text, at),
            2 => say(conn, &format!("zerg-{at}"), &text, at),
            3 => say(conn, &format!("ZERG-{at}"), &text, at),
            4 => say(conn, &format!("zerg-{at}"), "from a colleague", at),
            5 => say(conn, &format!("slack:{at}"), &text, at),
            6 => clear(conn, &format!("new-conversation:{at}"), at),
            7 => op(
                conn,
                &format!("zerg-{at}"),
                &serde_json::json!({
                    "type": "user_message",
                    "action": "clear_transcript",
                    "text": "tea and a clear",
                }),
                at,
            ),
            8 => op(
                conn,
                &format!("cli-{at}"),
                &serde_json::json!({"type": "control", "action": "set_heartbeat"}),
                at,
            ),
            9 => op(
                conn,
                &format!("cli-{at}"),
                &serde_json::json!({"type": "user_message"}),
                at,
            ),
            10 => {
                say(conn, &format!("cli-{at}"), &text, at);
                conn.execute(
                    "UPDATE harvest_signals SET idempotency_key = NULL \
                     WHERE signal_seq = last_insert_rowid()",
                    [],
                )
                .unwrap();
            }
            _ => {
                say(conn, &format!("cli-{at}"), &text, at);
                conn.execute(
                    "UPDATE harvest_signals SET exec_id = 'other' \
                     WHERE signal_seq = last_insert_rowid()",
                    [],
                )
                .unwrap();
            }
        }
    }

    proptest::proptest! {
        #[test]
        fn one_walk_answers_as_a_find_for_each_prefix(
            picks in proptest::collection::vec(0_u8..12, 0..40),
            cap in 0_usize..6,
        ) {
            let dir = tempfile::tempdir().unwrap();
            let (db, conn) = database(dir.path());
            conn.execute(
                "INSERT INTO harvest_executions \
                 (exec_id, workflow_name, workflow_id, input_json, state) \
                 VALUES ('other', 'agent', 'assistant/other', '{}', 'RUNNING')",
                [],
            )
            .unwrap();
            // One commit for all of them: a sync for each row is slow.
            let tx = conn.unchecked_transaction().unwrap();
            for (at, pick) in (1_i64..).zip(&picks) {
                add(&tx, *pick, at);
            }
            tx.commit().unwrap();
            let keep = |text: &str| (!text.contains("colleague")).then(|| text.to_owned());
            let walked = last_turns(&db, AGENT, "zerg-", cap, keep).unwrap();
            proptest::prop_assert_eq!(walked, two_finds(&db, cap, keep));
        }
    }

    #[test]
    fn the_newest_turns_of_both_prefixes_come_first() {
        let dir = tempfile::tempdir().unwrap();
        let (db, conn) = database(dir.path());
        say(&conn, "cli-1", "one", 10);
        say(&conn, "zerg-2", "two", 20);
        say(&conn, "slack:3", "three", 30);
        clear(&conn, "new-conversation:4", 40);
        say(&conn, "cli-5", "five", 50);
        let texts = |cap| -> Vec<(i64, String)> {
            last_turns(&db, AGENT, "zerg-", cap, |text| Some(text.to_owned()))
                .unwrap()
                .into_iter()
                .map(|turn| (turn.at_ms, turn.kept))
                .collect()
        };
        assert_eq!(texts(2), [(50, "five".into()), (20, "two".into())]);
        assert_eq!(texts(3).len(), 3);
        assert_eq!(texts(9).len(), 3, "a chat service is another source");
        assert_eq!(texts(0), []);
    }

    #[test]
    fn a_missing_file_has_no_last_turn() {
        let dir = tempfile::tempdir().unwrap();
        let none = dir.path().join("none.db");
        assert_eq!(
            last_turns(&none, AGENT, "zerg-", 5, |_| Some(())),
            Ok(vec![])
        );
    }
}
