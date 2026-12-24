//! Find the turns of the past conversations that hold some words (ADR
//! `the-owner-finds-a-past-conversation`).
//!
//! SQLite sifts the turns by the probe, a run of ASCII, with `instr` over
//! `lower`, and the caller decides each row that is left. So SQLite never
//! needs the rule of the phrase, and a row that the caller refuses costs
//! one call.
//!
//! The read walks the ops newest first, in `signal_seq` order, and stops
//! once it knows the answer. A hit waits for the id of its conversation
//! until the walk reaches the clear before it, since the id is the first
//! turn after that clear, and that clear names it. So a phrase of many
//! turns reads only the newest stretch of the history, not each op of it
//! (ADR `sql-profiling`).
//!
//! SQLite hands back only the clears and the turns that hold the probe. A
//! turn that misses the probe never reaches the caller, so a phrase that
//! few turns hold costs about 23 VM steps for each op, not 38.

use autumn_harvest_agent::AgentError;
use rusqlite::{Connection, OptionalExtension, params};

use super::{Agent, OP_SIGNAL, like, read_error};
use crate::runtime_reads::RuntimeFile;

/// The ops of an agent that the caller needs, newest first: each clear,
/// and each turn that holds the probe. So SQLite hands back no turn that
/// misses the probe. The walk stops at the cap, so it reads the rows in
/// key order and sorts nothing.
///
/// Each row holds its text when it is a turn that holds the probe. A clear
/// also holds the first turn of the conversation that it opens, its id, or
/// 0 when that conversation has no turn. That column is NULL exactly for
/// the rows that are no clear. The look for that turn stops at the next
/// clear, so a run of conversations with no turn costs each clear one
/// conversation, not the rest of the history. SQLite reuses no expression of a row,
/// so each test of the action is one more call: a row that the `WHERE`
/// keeps and that is no clear can only be a turn that holds the probe, so
/// its text needs no second sift.
const WALK: &str = "\
    SELECT s.signal_seq, s.received_at, \
           CASE WHEN coalesce(json_extract(s.payload_json, '$.op.action'), '') \
                     = 'clear_transcript' \
                THEN CASE WHEN json_extract(s.payload_json, '$.op.type') = 'user_message' \
                               AND s.idempotency_key LIKE ?3 ESCAPE '\\' \
                               AND instr(lower(coalesce(json_extract(s.payload_json, \
                                                                    '$.op.text'), '')), \
                                         lower(?5)) > 0 \
                          THEN coalesce(json_extract(s.payload_json, '$.op.text'), '') END \
                ELSE coalesce(json_extract(s.payload_json, '$.op.text'), '') END AS text, \
           CASE WHEN coalesce(json_extract(s.payload_json, '$.op.action'), '') \
                     = 'clear_transcript' \
                THEN coalesce((SELECT CASE WHEN t.signal_seq = s.signal_seq \
                                                OR coalesce(json_extract(t.payload_json, \
                                                                         '$.op.action'), '') \
                                                   <> 'clear_transcript' \
                                           THEN t.signal_seq ELSE 0 END \
                               FROM harvest_signals AS t \
                               CROSS JOIN harvest_executions AS f ON f.exec_id = t.exec_id \
                               WHERE t.signal_seq >= s.signal_seq AND t.name = ?4 \
                                 AND f.workflow_name = ?1 AND f.workflow_id = ?2 \
                                 AND ((json_extract(t.payload_json, '$.op.type') = 'user_message' \
                                       AND t.idempotency_key LIKE ?3 ESCAPE '\\') \
                                      OR (t.signal_seq > s.signal_seq \
                                          AND coalesce(json_extract(t.payload_json, \
                                                                    '$.op.action'), '') \
                                              = 'clear_transcript')) \
                               ORDER BY t.signal_seq LIMIT 1), 0) END AS first \
    FROM harvest_signals AS s CROSS JOIN harvest_executions AS e ON e.exec_id = s.exec_id \
    WHERE s.name = ?4 AND e.workflow_name = ?1 AND e.workflow_id = ?2 \
      AND ((json_extract(s.payload_json, '$.op.type') = 'user_message' \
            AND s.idempotency_key LIKE ?3 ESCAPE '\\' \
            AND instr(lower(coalesce(json_extract(s.payload_json, '$.op.text'), '')), \
                      lower(?5)) > 0) \
           OR coalesce(json_extract(s.payload_json, '$.op.action'), '') = 'clear_transcript') \
    ORDER BY s.signal_seq DESC \
    /* scan: a find walks the ops newest first and stops at the cap */";

/// The first turn of an agent: the id of the oldest conversation, which no
/// clear opens. The walk reads it only when a hit of that conversation
/// waits for its id.
const FIRST: &str = "\
    SELECT s.signal_seq \
    FROM harvest_signals AS s CROSS JOIN harvest_executions AS e ON e.exec_id = s.exec_id \
    WHERE s.name = ?3 AND e.workflow_name = ?1 AND e.workflow_id = ?2 \
      AND json_extract(s.payload_json, '$.op.type') = 'user_message' \
      AND s.idempotency_key LIKE ?4 ESCAPE '\\' \
    ORDER BY s.signal_seq LIMIT 1 \
    /* scan: the walk stops at the first turn, near the start of the history */";

/// Where a turn sits in the history.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Place {
    /// The `signal_seq` of the turn.
    pub seq: i64,
    /// When the turn arrived, in epoch milliseconds.
    pub at_ms: i64,
    /// The id of its conversation: the `signal_seq` of its first turn.
    pub conversation: i64,
    /// Whether its conversation goes on now: no clear follows it.
    pub live: bool,
}

/// The turns that a find kept, newest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found<T> {
    /// Each turn, with what the caller made of its text.
    pub hits: Vec<(Place, T)>,
    /// Whether more turns would pass after the cap.
    pub more: bool,
}

/// The turns of `agent` in `db` whose text holds `probe` (ASCII letters in
/// either case) and that `keep` turns into a hit, newest first, at most
/// `cap`. A file with no run has none.
///
/// An empty probe keeps each turn for `keep`.
///
/// # Errors
///
/// Returns a `Tool` error when the file cannot be read.
pub fn find<T>(
    db: &(impl RuntimeFile + ?Sized),
    agent: Agent<'_>,
    probe: &str,
    cap: usize,
    keep: impl FnMut(&str) -> Option<T>,
) -> Result<Found<T>, AgentError> {
    if !db.path().exists() || cap == 0 {
        return Ok(Found {
            hits: Vec::new(),
            more: false,
        });
    }
    db.read(read_error, |conn| walk(conn, agent, probe, cap, keep))
}

/// The turns that a find keeps over `conn`. The connection keeps each
/// statement for the next read.
fn walk<T>(
    conn: &Connection,
    agent: Agent<'_>,
    probe: &str,
    cap: usize,
    mut keep: impl FnMut(&str) -> Option<T>,
) -> Result<Found<T>, AgentError> {
    let mut found = Found {
        hits: Vec::new(),
        more: false,
    };
    let mut statement = conn.prepare_cached(WALK).map_err(|e| read_error(&e))?;
    let mut rows = statement
        .query(params![
            agent.workflow,
            agent.id,
            like(agent.key_prefix),
            OP_SIGNAL,
            probe
        ])
        .map_err(|e| read_error(&e))?;
    // The hits from `waiting` on lack the id of their conversation.
    let mut waiting = 0;
    let mut live = true;
    while let Some(row) = rows.next().map_err(|e| read_error(&e))? {
        let seq: i64 = row.get(0).map_err(|e| read_error(&e))?;
        let text: Option<String> = row.get(2).map_err(|e| read_error(&e))?;
        // NULL for an op that is no clear, 0 for a clear with no turn after.
        let first: Option<i64> = row.get(3).map_err(|e| read_error(&e))?;
        if !found.more
            && let Some(hit) = text.as_deref().and_then(&mut keep)
        {
            if found.hits.len() == cap {
                found.more = true;
            } else {
                let at_ms = row.get(1).map_err(|e| read_error(&e))?;
                let place = Place {
                    seq,
                    at_ms,
                    conversation: seq,
                    live,
                };
                found.hits.push((place, hit));
            }
        }
        // A clear opens the conversation that the walk has just read, so it
        // counts after the turn of its own row.
        if let Some(first) = first {
            name(&mut found.hits[waiting..], (first > 0).then_some(first));
            waiting = found.hits.len();
            live = false;
            if found.more {
                break;
            }
        }
    }
    drop(rows);
    if waiting < found.hits.len() {
        let first = conn
            .prepare_cached(FIRST)
            .map_err(|e| read_error(&e))?
            .query_row(
                params![agent.workflow, agent.id, OP_SIGNAL, like(agent.key_prefix)],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| read_error(&e))?;
        name(&mut found.hits[waiting..], first);
    }
    Ok(found)
}

/// Gives each hit of `hits` the conversation that starts at `first`. A hit
/// is a turn, so its conversation has a first turn.
fn name<T>(hits: &mut [(Place, T)], first: Option<i64>) {
    if let Some(first) = first {
        for (place, _) in hits {
            place.conversation = first;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::super::tests::{AGENT, clear, database, op, say};
    use super::super::{Agent, MARKED};
    use super::*;

    /// The find before the walk: it numbered every op, then sorted the
    /// turns that hold the probe. The walk must answer the same.
    fn oracle(db: &Path, agent: Agent<'_>, probe: &str, cap: usize) -> Found<String> {
        let conn = rusqlite::Connection::open(db).unwrap();
        let sql = format!(
            "{MARKED}, \
             firsts AS ( \
               SELECT part, min(signal_seq) FILTER (WHERE turn) AS id FROM marked GROUP BY part \
             ), \
             texts AS ( \
               SELECT signal_seq, received_at, part, \
                      coalesce(json_extract(payload_json, '$.op.text'), '') AS text \
               FROM marked WHERE turn \
             ) \
             SELECT t.signal_seq, t.received_at, f.id, \
                    t.part = (SELECT max(part) FROM marked), t.text \
             FROM texts AS t JOIN firsts AS f ON f.part = t.part \
             WHERE instr(lower(t.text), lower(?5)) > 0 \
             ORDER BY t.signal_seq DESC"
        );
        let mut statement = conn.prepare(&sql).unwrap();
        let mut rows = statement
            .query(params![
                agent.workflow,
                agent.id,
                like(agent.key_prefix),
                OP_SIGNAL,
                probe
            ])
            .unwrap();
        let mut found = Found {
            hits: Vec::new(),
            more: false,
        };
        while let Some(row) = rows.next().unwrap() {
            let text: String = row.get(4).unwrap();
            if !text.contains("tea") {
                continue;
            }
            if found.hits.len() == cap {
                found.more = true;
                break;
            }
            let place = Place {
                seq: row.get(0).unwrap(),
                at_ms: row.get(1).unwrap(),
                conversation: row.get(2).unwrap(),
                live: row.get(3).unwrap(),
            };
            found.hits.push((place, text));
        }
        found
    }

    /// Adds the op of `pick` at `at`: a turn with or without tea, a turn
    /// of another source, a clear, a turn that is a clear too, or another
    /// control op.
    fn add(conn: &rusqlite::Connection, pick: u8, at: i64) {
        let key = format!("cli-{at}");
        match pick {
            0 | 1 => say(conn, &key, &format!("tea {at}"), at),
            2 => say(conn, &key, &format!("TEA, or Tealeaf {at}"), at),
            3 => say(conn, &key, "coffee", at),
            4 => say(conn, &format!("slack:{at}"), "tea from slack", at),
            5 => clear(conn, &format!("new-conversation:{at}"), at),
            6 => op(
                conn,
                &key,
                &serde_json::json!({
                    "type": "user_message",
                    "action": "clear_transcript",
                    "text": "tea and a clear",
                }),
                at,
            ),
            7 => op(
                conn,
                &format!("heartbeat:{at}"),
                &serde_json::json!({"type": "control", "action": "set_heartbeat"}),
                at,
            ),
            _ => op(conn, &key, &serde_json::json!({"type": "user_message"}), at),
        }
    }

    proptest::proptest! {
        #[test]
        fn the_walk_answers_as_the_sorted_read(
            picks in proptest::collection::vec(0_u8..9, 0..40),
            cap in 0_usize..6,
        ) {
            let dir = tempfile::tempdir().unwrap();
            let (db, conn) = database(dir.path());
            for (at, pick) in (1_i64..).zip(&picks) {
                add(&conn, *pick, at);
            }
            let keep = |text: &str| text.contains("tea").then(|| text.to_owned());
            let walked = find(&db, AGENT, "tea", cap, keep).unwrap();
            let sorted = if cap == 0 {
                Found { hits: Vec::new(), more: false }
            } else {
                oracle(&db, AGENT, "tea", cap)
            };
            proptest::prop_assert_eq!(walked, sorted);
        }
    }

    proptest::proptest! {
        /// A clear that is a turn without the probe hands back no text,
        /// and a row that the walk keeps is a clear or a turn that holds
        /// the probe. So the filtered walk answers as the sorted read too.
        #[test]
        fn the_filtered_walk_answers_as_the_sorted_read(
            picks in proptest::collection::vec(0_u8..11, 0..40),
            cap in 1_usize..6,
        ) {
            let dir = tempfile::tempdir().unwrap();
            let (db, conn) = database(dir.path());
            for (at, pick) in (1_i64..).zip(&picks) {
                match pick {
                    9 => op(
                        &conn,
                        &format!("cli-{at}"),
                        &serde_json::json!({
                            "type": "user_message",
                            "action": "clear_transcript",
                            "text": "coffee and a clear",
                        }),
                        at,
                    ),
                    10 => op(
                        &conn,
                        &format!("cli-{at}"),
                        &serde_json::json!({"type": "user_message", "text": "a TEA"}),
                        at,
                    ),
                    _ => add(&conn, *pick, at),
                }
            }
            let keep = |text: &str| text.contains("tea").then(|| text.to_owned());
            let walked = find(&db, AGENT, "tea", cap, keep).unwrap();
            proptest::prop_assert_eq!(walked, oracle(&db, AGENT, "tea", cap));
        }
    }

    /// The text itself, when it holds `word` in any ASCII case.
    fn holds(word: &str) -> impl FnMut(&str) -> Option<String> {
        let word = word.to_ascii_lowercase();
        move |text: &str| {
            text.to_ascii_lowercase()
                .contains(&word)
                .then(|| text.to_owned())
        }
    }

    #[test]
    fn a_find_names_the_conversation_of_each_turn_newest_first() {
        let dir = tempfile::tempdir().unwrap();
        let (db, conn) = database(dir.path());
        say(&conn, "cli-1", "book the dentist", 10);
        say(&conn, "cli-2", "and a table", 20);
        clear(&conn, "web-clear-1", 30);
        say(&conn, "cli-3", "what did the Dentist say", 40);
        say(&conn, "slack-1", "dentist from slack", 50);
        let first = conn.last_insert_rowid() - 4;
        let found = find(&db, AGENT, "dentist", 10, holds("dentist")).unwrap();
        let texts: Vec<&str> = found.hits.iter().map(|(_, text)| text.as_str()).collect();
        assert_eq!(
            texts,
            ["what did the Dentist say", "book the dentist"],
            "a turn of another source is no turn here"
        );
        let (newest, _) = found.hits[0];
        assert_eq!(newest.conversation, newest.seq, "it opens its conversation");
        assert!(newest.live);
        assert_eq!(newest.at_ms, 40);
        let (oldest, _) = found.hits[1];
        assert_eq!(oldest.seq, first);
        assert_eq!(oldest.conversation, first);
        assert!(!oldest.live);
        assert!(!found.more);
    }

    #[test]
    fn a_later_turn_names_the_first_turn_of_its_conversation() {
        let dir = tempfile::tempdir().unwrap();
        let (db, conn) = database(dir.path());
        say(&conn, "cli-1", "hello", 10);
        let first = conn.last_insert_rowid();
        say(&conn, "cli-2", "the passport number", 20);
        let found = find(&db, AGENT, "passport", 10, holds("passport")).unwrap();
        assert_eq!(found.hits.len(), 1);
        assert_eq!(found.hits[0].0.conversation, first);
        assert_ne!(found.hits[0].0.seq, first);
    }

    #[test]
    fn the_caller_decides_each_row_and_the_cap_says_more() {
        let dir = tempfile::tempdir().unwrap();
        let (db, conn) = database(dir.path());
        for n in 0..5 {
            say(&conn, &format!("cli-{n}"), &format!("tea {n}"), n);
        }
        let found = find(&db, AGENT, "tea", 2, holds("tea")).unwrap();
        let texts: Vec<&str> = found.hits.iter().map(|(_, text)| text.as_str()).collect();
        assert_eq!(texts, ["tea 4", "tea 3"]);
        assert!(found.more);
        let none = find(&db, AGENT, "tea", 2, |_: &str| None::<()>).unwrap();
        assert!(
            none.hits.is_empty() && !none.more,
            "the caller refused each row"
        );
        let exact = find(&db, AGENT, "tea", 5, holds("tea")).unwrap();
        assert_eq!(exact.hits.len(), 5);
        assert!(!exact.more, "the cap holds every hit");
    }

    #[test]
    fn an_empty_probe_keeps_each_turn_for_the_caller() {
        let dir = tempfile::tempdir().unwrap();
        let (db, conn) = database(dir.path());
        say(&conn, "cli-1", "book the dentist", 10);
        say(&conn, "cli-2", "and a table", 20);
        say(&conn, "cli-3", "the Dentist again", 30);
        let empty = find(&db, AGENT, "", 10, holds("dentist")).unwrap();
        let probed = find(&db, AGENT, "dentist", 10, holds("dentist")).unwrap();
        assert_eq!(empty.hits.len(), 2);
        assert_eq!(empty, probed);
    }

    #[test]
    fn a_missing_file_finds_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let found = find(&dir.path().join("none.db"), AGENT, "x", 5, holds("x")).unwrap();
        assert_eq!(found.hits, Vec::new());
    }
}
