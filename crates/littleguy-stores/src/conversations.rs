//! The past conversations of an agent, read from the runtime database.
//!
//! The engine keeps each op as a signal row of its run, and the row stays
//! until the purge of the run. So the history needs no store of its own.
//!
//! - **The boundary.** A conversation is the stretch of op signals between
//!   two clears of the transcript, in `signal_seq` order. A clear is the op
//!   whose payload has `op.action = "clear_transcript"`.
//! - **The turns.** A turn is a user message whose op key starts with the
//!   prefix that the caller names. Messages of another source, such as a
//!   chat service, set no boundary of their own and count as no turn.
//! - **The id.** The id of a conversation is the `signal_seq` of its first
//!   turn. It never changes, and no later row reuses it.
//!
//! Each read opens the file read only, as the run log does.

use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use autumn_harvest_agent::{AgentError, ErrorKind};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};

use crate::sql_profile::{DbName, Profiled};

/// How long a read waits for a lock before it fails.
const BUSY_TIMEOUT: Duration = Duration::from_secs(2);

/// The name of the signal that carries an entity op.
const OP_SIGNAL: &str = "harvest.entity.op";

/// One past conversation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conversation {
    /// The `signal_seq` of its first turn.
    pub id: i64,
    /// When its first turn arrived, in epoch milliseconds.
    pub started_ms: i64,
    /// When its last turn arrived, in epoch milliseconds.
    pub last_ms: i64,
    /// Its turns.
    pub turns: i64,
    /// The text of its first turn.
    pub first_text: String,
    /// Whether it is the conversation that goes on now: no clear follows it.
    pub live: bool,
}

/// The conversations of an agent, newest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listing {
    /// The conversations.
    pub conversations: Vec<Conversation>,
    /// Whether the oldest one began before the oldest run that the file
    /// keeps, so its first turns are gone.
    pub partial: bool,
}

/// One turn of a past conversation, and the state after its op.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PastOp {
    /// The `signal_seq` of the turn.
    pub seq: i64,
    /// The text of the user message.
    pub text: String,
    /// The JSON of the state that the engine recorded after the op, when
    /// the history holds it.
    pub after: Option<String>,
}

/// Which agent to read: its workflow, its id and the prefix of the op keys
/// that count as turns.
#[derive(Debug, Clone, Copy)]
pub struct Agent<'a> {
    /// The workflow name, such as `agent`.
    pub workflow: &'a str,
    /// The workflow id of the agent.
    pub id: &'a str,
    /// The prefix of the op keys of the turns to show.
    pub key_prefix: &'a str,
    /// The name of the state snapshot side effect.
    pub snapshot: &'a str,
}

/// A read error as a store error.
fn read_error(error: &rusqlite::Error) -> AgentError {
    AgentError::new(
        ErrorKind::Tool,
        format!("the runtime database cannot be read: {error}"),
    )
}

/// A connection to `db` that cannot write. The SQL profile records it
/// under the caller (ADR sql-profiling).
#[track_caller]
fn open(db: &Path) -> Result<Profiled, AgentError> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(db, flags).map_err(|e| read_error(&e))?;
    let conn = Profiled::new(conn, DbName::Runtime).map_err(|e| read_error(&e))?;
    conn.busy_timeout(BUSY_TIMEOUT)
        .map_err(|e| read_error(&e))?;
    conn.pragma_update(None, "query_only", true)
        .map_err(|e| read_error(&e))?;
    Ok(conn)
}

/// The `LIKE` pattern of the keys that start with `prefix`.
fn like(prefix: &str) -> String {
    let escaped = prefix
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    format!("{escaped}%")
}

/// The op signals of `agent`, each with its part: the number of clears
/// before it. `{turn}` is 1 for a turn of the prefix.
const MARKED: &str = "\
    WITH ops AS ( \
      SELECT s.signal_seq, s.received_at, s.payload_json, \
             (json_extract(s.payload_json, '$.op.type') = 'user_message' \
              AND s.idempotency_key LIKE ?3 ESCAPE '\\') AS turn, \
             coalesce(json_extract(s.payload_json, '$.op.action'), '') = 'clear_transcript' \
               AS clear \
      FROM harvest_signals AS s \
      JOIN harvest_executions AS e ON e.exec_id = s.exec_id \
      WHERE s.name = ?4 AND e.workflow_name = ?1 AND e.workflow_id = ?2 \
    ), \
    marked AS ( \
      SELECT *, sum(clear) OVER (ORDER BY signal_seq) AS part FROM ops \
    )";

/// The conversations of `agent` in `db`, newest first. A file with no run
/// has none.
///
/// # Errors
///
/// Returns a `Tool` error when the file cannot be read.
pub fn conversations(db: &Path, agent: Agent<'_>) -> Result<Listing, AgentError> {
    if !db.exists() {
        return Ok(Listing {
            conversations: Vec::new(),
            partial: false,
        });
    }
    let conn = open(db)?;
    let sql = format!(
        "{MARKED}, \
         parts AS ( \
           SELECT part, \
                  min(signal_seq) FILTER (WHERE turn) AS id, \
                  min(received_at) FILTER (WHERE turn) AS started_ms, \
                  max(received_at) FILTER (WHERE turn) AS last_ms, \
                  count(*) FILTER (WHERE turn) AS turns \
           FROM marked GROUP BY part \
         ) \
         SELECT p.id, p.started_ms, p.last_ms, p.turns, \
                coalesce(json_extract(s.payload_json, '$.op.text'), ''), \
                p.part = (SELECT max(part) FROM marked) \
         FROM parts AS p JOIN harvest_signals AS s ON s.signal_seq = p.id \
         WHERE p.turns > 0 \
         ORDER BY p.id DESC"
    );
    let mut statement = conn.prepare(&sql).map_err(|e| read_error(&e))?;
    let rows = statement
        .query_map(
            params![agent.workflow, agent.id, like(agent.key_prefix), OP_SIGNAL],
            |row| {
                Ok(Conversation {
                    id: row.get(0)?,
                    started_ms: row.get(1)?,
                    last_ms: row.get(2)?,
                    turns: row.get(3)?,
                    first_text: row.get(4)?,
                    live: row.get(5)?,
                })
            },
        )
        .map_err(|e| read_error(&e))?;
    let conversations = rows
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| read_error(&e))?;
    // The oldest run that the file keeps started with turns that it does
    // not hold: a purge took the runs before it.
    let partial: bool = conn
        .query_row(
            "SELECT coalesce(json_array_length(input_json, '$.state.transcript'), 0) > 0 \
             FROM harvest_executions WHERE workflow_name = ?1 AND workflow_id = ?2 \
             ORDER BY rowid LIMIT 1",
            params![agent.workflow, agent.id],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| read_error(&e))?
        .unwrap_or(false);
    Ok(Listing {
        conversations,
        partial,
    })
}

/// The op signals of `agent` that clear the transcript.
///
/// The signals lead and each looks up its run, so a walk by `signal_seq`
/// stops at the first clear. `CROSS JOIN` keeps that order.
const CLEARS: &str = "\
    FROM harvest_signals AS s \
    CROSS JOIN harvest_executions AS e ON e.exec_id = s.exec_id \
    WHERE s.name = ?4 AND e.workflow_name = ?1 AND e.workflow_id = ?2 \
    AND coalesce(json_extract(s.payload_json, '$.op.action'), '') = 'clear_transcript'";

/// One turn of a part: its `signal_seq`, its text, its run and its key.
type PartTurn = (i64, String, String, Option<String>);

/// The turns of the part that holds the op signal `id`, oldest first.
/// `None` when `id` is not the first turn of its part.
///
/// A part is the stretch from the last clear at or before `id` up to the
/// first clear after it. Each bound walks the signals from `id` and stops
/// at the first clear, and the turns are a range of `signal_seq` in its
/// order, with no sort. So the read grows with the conversation and not
/// with the history. An earlier
/// query numbered every op of the history to find the part, twice for
/// each open (ADR sql-profiling).
fn part_turns(
    conn: &Connection,
    agent: Agent<'_>,
    id: i64,
) -> Result<Option<Vec<PartTurn>>, AgentError> {
    let sql = format!(
        "SELECT s.signal_seq, coalesce(json_extract(s.payload_json, '$.op.text'), ''), \
                s.exec_id, s.idempotency_key \
         FROM harvest_signals AS s \
         CROSS JOIN harvest_executions AS e ON e.exec_id = s.exec_id \
         WHERE s.signal_seq >= coalesce( \
             (SELECT s.signal_seq {CLEARS} AND s.signal_seq <= ?5 \
              ORDER BY s.signal_seq DESC LIMIT 1), \
             -9223372036854775808) \
         AND s.signal_seq < coalesce( \
             (SELECT s.signal_seq {CLEARS} AND s.signal_seq > ?5 \
              ORDER BY s.signal_seq LIMIT 1), \
             9223372036854775807) \
         AND s.name = ?4 AND e.workflow_name = ?1 AND e.workflow_id = ?2 \
         AND json_extract(s.payload_json, '$.op.type') = 'user_message' \
         AND s.idempotency_key LIKE ?3 ESCAPE '\\' \
         ORDER BY s.signal_seq"
    );
    let mut statement = conn.prepare(&sql).map_err(|e| read_error(&e))?;
    let turns = statement
        .query_map(
            params![
                agent.workflow,
                agent.id,
                like(agent.key_prefix),
                OP_SIGNAL,
                id
            ],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .map_err(|e| read_error(&e))?
        .collect::<Result<Vec<PartTurn>, _>>()
        .map_err(|e| read_error(&e))?;
    // The id must be the first turn of its part.
    Ok((turns.first().map(|turn| turn.0) == Some(id)).then_some(turns))
}

/// The turns of conversation `id` of `agent` in `db`, oldest first, each
/// with the state after its op. `None` when no conversation has the id.
///
/// The state after an op is the first snapshot in its run after the
/// signal of the op arrived. The snapshot that opens a run does not count:
/// a signal that starts a run arrives before it, and it holds the state
/// before the op. An op that a run carried to the next one in its
/// checkpoint has no signal event there, so it shows with no state.
///
/// # Errors
///
/// Returns a `Tool` error when the file cannot be read.
pub fn conversation(
    db: &Path,
    agent: Agent<'_>,
    id: i64,
) -> Result<Option<Vec<PastOp>>, AgentError> {
    if !db.exists() {
        return Ok(None);
    }
    let conn = open(db)?;
    let Some(turns) = part_turns(&conn, agent, id)? else {
        return Ok(None);
    };
    let mut runs: HashMap<String, Snapshots> = HashMap::new();
    let mut ops = Vec::with_capacity(turns.len());
    for (seq, text, exec, key) in turns {
        if !runs.contains_key(&exec) {
            let read = snapshots(&conn, &exec, agent.snapshot)?;
            runs.insert(exec.clone(), read);
        }
        let after = match (runs.get(&exec), key) {
            (Some(run), Some(key)) => match run.after(&key) {
                Some(at) => state_at(&conn, &exec, at)?,
                None => None,
            },
            _ => None,
        };
        ops.push(PastOp { seq, text, after });
    }
    Ok(Some(ops))
}

/// The arrivals and the state snapshots of one run, by event seq.
#[derive(Debug, Default)]
struct Snapshots {
    /// The first arrival of each op, by its message id.
    got: HashMap<String, i64>,
    /// The seq of each state snapshot, in order. The first one opens the
    /// run.
    states: Vec<i64>,
}

impl Snapshots {
    /// The seq of the first snapshot after the op with `key` arrived, and
    /// after the snapshot that opens the run.
    fn after(&self, key: &str) -> Option<i64> {
        let got = *self.got.get(key)?;
        let opening = *self.states.first()?;
        let bound = got.max(opening);
        let at = self.states.partition_point(|&seq| seq <= bound);
        self.states.get(at).copied()
    }
}

/// The arrivals and the state snapshots of the run `exec`.
///
/// One pass reads each event of the run once. The earlier query matched
/// each turn against each event of its run, so a long run made each page
/// quadratic in its events (ADR sql-profiling).
fn snapshots(conn: &Connection, exec: &str, snapshot: &str) -> Result<Snapshots, AgentError> {
    let mut statement = conn
        .prepare(
            "SELECT seq, json_extract(event_json, '$.type'), \
                    json_extract(event_json, '$.data.name'), \
                    json_extract(event_json, '$.data.payload.op.message_id') \
             FROM harvest_events WHERE exec_id = ?1 ORDER BY seq",
        )
        .map_err(|e| read_error(&e))?;
    let rows = statement
        .query_map(params![exec], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, Option<String>>(3)?,
            ))
        })
        .map_err(|e| read_error(&e))?;
    let mut read = Snapshots::default();
    for row in rows {
        let (seq, kind, name, key) = row.map_err(|e| read_error(&e))?;
        match kind.as_deref() {
            Some("SignalReceived") => {
                if let Some(key) = key {
                    read.got.entry(key).or_insert(seq);
                }
            }
            Some("SideEffectRecorded") if name.as_deref() == Some(snapshot) => {
                read.states.push(seq);
            }
            _ => {}
        }
    }
    Ok(read)
}

/// The JSON of the state of the snapshot at `seq` of the run `exec`.
fn state_at(conn: &Connection, exec: &str, seq: i64) -> Result<Option<String>, AgentError> {
    conn.query_row(
        "SELECT json_extract(event_json, '$.data.value.state') FROM harvest_events \
         WHERE exec_id = ?1 AND seq = ?2",
        params![exec, seq],
        |row| row.get(0),
    )
    .optional()
    .map(Option::flatten)
    .map_err(|e| read_error(&e))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    const AGENT: Agent<'static> = Agent {
        workflow: "agent",
        id: "assistant/mark",
        key_prefix: "cli-",
        snapshot: "harvest.entity.state",
    };

    fn database(dir: &Path) -> (PathBuf, Connection) {
        let db = dir.join("lg.db");
        drop(autumn_harvest_sqlite::SqliteRuntime::open(&db).unwrap());
        let conn = Connection::open(&db).unwrap();
        conn.execute(
            "INSERT INTO harvest_executions (exec_id, workflow_name, workflow_id, input_json, state) \
             VALUES ('r1', 'agent', 'assistant/mark', '{}', 'RUNNING')",
            [],
        )
        .unwrap();
        (db, conn)
    }

    /// Adds an op signal with `key` and `op`, at `at` ms.
    fn op(conn: &Connection, key: &str, op: &serde_json::Value, at: i64) {
        let payload = serde_json::json!({"kind": "op", "op": op});
        conn.execute(
            "INSERT INTO harvest_signals \
             (exec_id, name, payload_json, delivered, received_at, idempotency_key) \
             VALUES ('r1', 'harvest.entity.op', ?1, 1, ?2, ?3)",
            params![payload.to_string(), at, key],
        )
        .unwrap();
    }

    fn say(conn: &Connection, key: &str, text: &str, at: i64) {
        op(
            conn,
            key,
            &serde_json::json!({"type": "user_message", "text": text, "message_id": key}),
            at,
        );
    }

    fn clear(conn: &Connection, key: &str, at: i64) {
        op(
            conn,
            key,
            &serde_json::json!({"type": "control", "action": "clear_transcript"}),
            at,
        );
    }

    #[test]
    fn a_clear_splits_the_turns_and_other_sources_count_as_none() {
        let dir = tempfile::tempdir().unwrap();
        let (db, conn) = database(dir.path());
        // A control op that is no clear must not split, also before any
        // clear (a sum over no clear is NULL, not 0).
        op(
            &conn,
            "heartbeat:1",
            &serde_json::json!({"type": "control", "action": "set_heartbeat"}),
            5,
        );
        say(&conn, "cli-1", "first", 10);
        say(&conn, "slack:D1:1.0", "from slack", 15);
        say(&conn, "cli-2", "second", 20);
        clear(&conn, "new-conversation:2", 30);
        say(&conn, "discord:9", "only discord", 35);
        clear(&conn, "new-conversation:3", 40);
        say(&conn, "cli-3", "third", 50);
        let listing = conversations(&db, AGENT).unwrap();
        let shape: Vec<(i64, i64, &str, bool)> = listing
            .conversations
            .iter()
            .map(|c| (c.turns, c.started_ms, c.first_text.as_str(), c.live))
            .collect();
        assert_eq!(shape, [(1, 50, "third", true), (2, 10, "first", false)]);
        assert_eq!(listing.conversations[1].last_ms, 20);
        assert!(!listing.partial);

        let old = listing.conversations[1].id;
        let ops = conversation(&db, AGENT, old).unwrap().unwrap();
        let texts: Vec<&str> = ops.iter().map(|op| op.text.as_str()).collect();
        assert_eq!(texts, ["first", "second"]);
        assert_eq!(ops[0].after, None, "no history, no state");
        // Only the first turn of a conversation is its id.
        assert_eq!(conversation(&db, AGENT, ops[1].seq).unwrap(), None);
        assert_eq!(conversation(&db, AGENT, 999).unwrap(), None);
    }

    /// Adds the event `event` at `seq` of the run `exec`.
    fn event(conn: &Connection, exec: &str, seq: i64, event: &serde_json::Value) {
        conn.execute(
            "INSERT INTO harvest_events (exec_id, seq, event_json) VALUES (?1, ?2, ?3)",
            params![exec, seq, event.to_string()],
        )
        .unwrap();
    }

    /// The event of the arrival of the op with `key`.
    fn got(conn: &Connection, exec: &str, seq: i64, key: &str) {
        let payload = serde_json::json!({"kind": "op", "op": {"message_id": key}});
        event(
            conn,
            exec,
            seq,
            &serde_json::json!({"type": "SignalReceived", "data": {"payload": payload}}),
        );
    }

    /// A state snapshot with `n` as its state.
    fn snapshot(conn: &Connection, exec: &str, seq: i64, n: i64) {
        event(
            conn,
            exec,
            seq,
            &serde_json::json!({
                "type": "SideEffectRecorded",
                "data": {"name": AGENT.snapshot, "value": {"state": {"n": n}}},
            }),
        );
    }

    #[test]
    fn each_turn_shows_the_first_snapshot_after_its_op() {
        let dir = tempfile::tempdir().unwrap();
        let (db, conn) = database(dir.path());
        say(&conn, "cli-1", "one", 10);
        say(&conn, "cli-2", "two", 20);
        say(&conn, "cli-3", "three", 30);
        say(&conn, "cli-4", "carried", 40);
        // The snapshot that opens the run holds the state before any op.
        snapshot(&conn, "r1", 1, 0);
        got(&conn, "r1", 2, "cli-1");
        snapshot(&conn, "r1", 3, 1);
        got(&conn, "r1", 4, "cli-2");
        got(&conn, "r1", 5, "cli-3");
        // Another snapshot name is no state.
        event(
            &conn,
            "r1",
            6,
            &serde_json::json!({"type": "SideEffectRecorded", "data": {"name": "other"}}),
        );
        snapshot(&conn, "r1", 7, 3);
        // A second run: its first op arrives before its opening snapshot.
        conn.execute(
            "INSERT INTO harvest_executions (exec_id, workflow_name, workflow_id, input_json, state) \
             VALUES ('r2', 'agent', 'assistant/mark', '{}', 'RUNNING')",
            [],
        )
        .unwrap();
        say(&conn, "cli-5", "five", 50);
        conn.execute(
            "UPDATE harvest_signals SET exec_id = 'r2' WHERE idempotency_key = 'cli-5'",
            [],
        )
        .unwrap();
        got(&conn, "r2", 1, "cli-5");
        snapshot(&conn, "r2", 2, 4);
        snapshot(&conn, "r2", 3, 5);
        let id = conversations(&db, AGENT).unwrap().conversations[0].id;
        let ops = conversation(&db, AGENT, id).unwrap().unwrap();
        let shape: Vec<(&str, Option<&str>)> = ops
            .iter()
            .map(|op| (op.text.as_str(), op.after.as_deref()))
            .collect();
        assert_eq!(
            shape,
            [
                ("one", Some(r#"{"n":1}"#)),
                ("two", Some(r#"{"n":3}"#)),
                ("three", Some(r#"{"n":3}"#)),
                ("carried", None),
                ("five", Some(r#"{"n":5}"#)),
            ]
        );
    }

    #[test]
    fn a_purged_start_marks_the_oldest_conversation_partial() {
        let dir = tempfile::tempdir().unwrap();
        let (db, conn) = database(dir.path());
        conn.execute(
            "UPDATE harvest_executions SET input_json = \
             '{\"state\": {\"transcript\": [{\"role\": \"user\", \"content\": []}]}}'",
            [],
        )
        .unwrap();
        say(&conn, "cli-1", "late", 10);
        assert!(conversations(&db, AGENT).unwrap().partial);
    }

    #[test]
    fn a_missing_file_has_no_conversations() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("none.db");
        assert_eq!(conversations(&db, AGENT).unwrap().conversations, Vec::new());
        assert_eq!(conversation(&db, AGENT, 1).unwrap(), None);
    }

    #[test]
    fn a_prefix_is_matched_literally() {
        assert_eq!(like("cli-"), "cli-%");
        assert_eq!(like("a_b%"), "a\\_b\\%%");
    }

    /// The read of a part before the bounded one: it numbers every op of
    /// the history by the clears before it. The bounded read must answer
    /// the same for every id.
    fn reference(conn: &Connection, agent: Agent<'_>, id: i64) -> Option<Vec<PartTurn>> {
        let args = params![
            agent.workflow,
            agent.id,
            like(agent.key_prefix),
            OP_SIGNAL,
            id
        ];
        let sql = format!(
            "{MARKED} \
             SELECT signal_seq FROM marked \
             WHERE turn AND part = (SELECT part FROM marked WHERE signal_seq = ?5) \
             ORDER BY signal_seq LIMIT 1"
        );
        let first: Option<i64> = conn
            .query_row(&sql, args, |row| row.get(0))
            .optional()
            .unwrap();
        if first != Some(id) {
            return None;
        }
        let sql = format!(
            "{MARKED} \
             SELECT m.signal_seq, coalesce(json_extract(m.payload_json, '$.op.text'), ''), \
                    s.exec_id, s.idempotency_key \
             FROM marked AS m JOIN harvest_signals AS s ON s.signal_seq = m.signal_seq \
             WHERE m.turn AND m.part = (SELECT part FROM marked WHERE signal_seq = ?5) \
             ORDER BY m.signal_seq"
        );
        let mut statement = conn.prepare(&sql).unwrap();
        let turns = statement
            .query_map(args, |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })
            .unwrap()
            .collect::<Result<Vec<PartTurn>, _>>()
            .unwrap();
        Some(turns)
    }

    /// One signal of a generated history.
    #[derive(Debug, Clone, Copy)]
    enum Kind {
        /// A turn of the agent.
        Turn,
        /// A user message of another source: an op, no turn.
        OtherSource,
        /// A user message with no key.
        NoKey,
        /// A clear of the agent.
        Clear,
        /// A control op that is no clear.
        Control,
        /// A user message that also names the clear action.
        TurnAndClear,
        /// A turn of another agent.
        OtherAgentTurn,
        /// A clear of another agent.
        OtherAgentClear,
        /// A signal of another name with the shape of a clear.
        OtherName,
    }

    /// Writes `kinds` as signals, in order, from `signal_seq` 1 on.
    fn generated(conn: &Connection, kinds: &[Kind]) {
        conn.execute(
            "INSERT INTO harvest_executions (exec_id, workflow_name, workflow_id, input_json, state) \
             VALUES ('x1', 'agent', 'assistant/other', '{}', 'RUNNING')",
            [],
        )
        .unwrap();
        for (n, kind) in kinds.iter().enumerate() {
            let key = format!("cli-{n}");
            let text = format!("text {n}");
            let message =
                serde_json::json!({"type": "user_message", "text": text, "message_id": key});
            let clear = serde_json::json!({"type": "control", "action": "clear_transcript"});
            let (exec, name, op, key) = match kind {
                Kind::Turn => ("r1", OP_SIGNAL, message, Some(key)),
                Kind::OtherSource => ("r1", OP_SIGNAL, message, Some(format!("slack:{n}"))),
                Kind::NoKey => ("r1", OP_SIGNAL, message, None),
                Kind::Clear => ("r1", OP_SIGNAL, clear, Some(format!("new:{n}"))),
                Kind::Control => (
                    "r1",
                    OP_SIGNAL,
                    serde_json::json!({"type": "control", "action": "set_heartbeat"}),
                    Some(format!("beat:{n}")),
                ),
                Kind::TurnAndClear => (
                    "r1",
                    OP_SIGNAL,
                    serde_json::json!({"type": "user_message", "text": text, "action": "clear_transcript"}),
                    Some(key),
                ),
                Kind::OtherAgentTurn => ("x1", OP_SIGNAL, message, Some(key)),
                Kind::OtherAgentClear => ("x1", OP_SIGNAL, clear, Some(format!("new:{n}"))),
                Kind::OtherName => ("r1", "harvest.other", clear, Some(format!("other:{n}"))),
            };
            let payload = serde_json::json!({"kind": "op", "op": op});
            conn.execute(
                "INSERT INTO harvest_signals \
                 (exec_id, name, payload_json, delivered, received_at, idempotency_key) \
                 VALUES (?1, ?2, ?3, 1, ?4, ?5)",
                params![
                    exec,
                    name,
                    payload.to_string(),
                    i64::try_from(n).unwrap(),
                    key
                ],
            )
            .unwrap();
        }
    }

    /// Checks the bounded read against the reference for every id, one
    /// past each end too.
    fn same_for_every_id(kinds: &[Kind]) {
        let dir = tempfile::tempdir().unwrap();
        let (_db, conn) = database(dir.path());
        generated(&conn, kinds);
        let last = i64::try_from(kinds.len()).unwrap();
        for id in -1..=last + 1 {
            assert_eq!(
                part_turns(&conn, AGENT, id).unwrap(),
                reference(&conn, AGENT, id),
                "id {id} of {kinds:?}"
            );
        }
    }

    #[test]
    fn the_bounded_part_matches_the_numbered_history_at_each_edge() {
        use Kind::*;
        // No signal, no clear, only clears, a clear first and last, two
        // clears in a row, a turn that also clears, the clears of another
        // agent and of another signal name inside a part.
        for kinds in [
            vec![],
            vec![Turn, Turn],
            vec![Clear, Clear],
            vec![Clear, Turn, OtherSource, Turn, Clear],
            vec![Turn, Clear, Clear, Turn, NoKey, Turn],
            vec![Turn, TurnAndClear, Turn, Clear, TurnAndClear],
            vec![Turn, OtherAgentClear, Turn, OtherName, Turn, OtherAgentTurn],
            vec![
                Control,
                OtherSource,
                Clear,
                Control,
                Turn,
                Clear,
                OtherSource,
            ],
        ] {
            same_for_every_id(&kinds);
        }
    }

    proptest::proptest! {
        #[test]
        fn the_bounded_part_matches_the_numbered_history(
            picks in proptest::collection::vec(0_u8..9, 0..40)
        ) {
            use Kind::*;
            let all = [
                Turn, OtherSource, NoKey, Clear, Control, TurnAndClear,
                OtherAgentTurn, OtherAgentClear, OtherName,
            ];
            let kinds: Vec<Kind> = picks.iter().map(|&i| all[usize::from(i)]).collect();
            same_for_every_id(&kinds);
        }
    }
}
