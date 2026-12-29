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
//! Each read is read only, as the run log is. The daemon keeps one
//! connection for them ([`crate::runtime_reads`]).

use std::collections::{BTreeSet, HashMap};

use autumn_harvest_agent::{AgentError, ErrorKind};
use rusqlite::{Connection, OptionalExtension, params};

use crate::runtime_reads::RuntimeFile;

#[cfg(feature = "history-find")]
pub mod find;
#[cfg(feature = "history-find")]
pub mod last;
pub mod times;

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
    /// How many ops of the agent failed before this one, when the history
    /// holds the state before it.
    pub failures_before: Option<u64>,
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

/// A list of keys that does not encode as a JSON parameter.
fn json_error(error: &serde_json::Error) -> AgentError {
    AgentError::new(
        ErrorKind::Tool,
        format!("the keys of a read do not encode: {error}"),
    )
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
/// before it. `{turn}` is 1 for a turn of the prefix. The reads before the
/// bounded ones used it, and the tests check them against it.
#[cfg(test)]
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

/// The conversations of `agent`, newest first.
///
/// The clears bound the parts, and they are few. The read finds the
/// clears in one walk by `signal_seq`, and each clear starts a range that
/// ends before the next one. The range of the live part has no end. Then
/// it counts the turns of each range by `signal_seq`. A clear belongs to
/// the part that it starts, so a turn that also clears starts its part.
/// So the read walks the ops twice and sorts only the clears and the
/// turns. An earlier read numbered every op of the history with a window
/// function, so it sorted every op twice: 131 VM steps for each op at
/// 3,200 turns, against 47 now (ADR sql-profiling).
///
/// `+s.name` keeps the range read on `signal_seq`. Without it, the planner
/// builds an automatic index on `name` for each range. The signals lead
/// both walks, so the read also passes the signals of other runs, as the
/// find does. The read follows
/// `WITH clears AS (SELECT s.signal_seq AS seq {CLEARS})`.
const LISTING: &str = "\
    bounds AS ( \
      SELECT coalesce(lag(seq) OVER (ORDER BY seq), 0) AS lo, seq AS hi FROM clears \
      UNION ALL \
      SELECT coalesce(max(seq), 0), NULL FROM clears \
    ), \
    parts AS ( \
      SELECT b.lo, b.hi IS NULL AS live, \
             min(s.signal_seq) AS id, \
             min(s.received_at) AS started_ms, \
             max(s.received_at) AS last_ms, \
             count(*) AS turns \
      FROM bounds AS b \
      CROSS JOIN harvest_signals AS s \
      CROSS JOIN harvest_executions AS e ON e.exec_id = s.exec_id \
      WHERE s.signal_seq >= b.lo AND s.signal_seq < coalesce(b.hi, 9223372036854775807) \
        AND +s.name = ?4 AND e.workflow_name = ?1 AND e.workflow_id = ?2 \
        AND json_extract(s.payload_json, '$.op.type') = 'user_message' \
        AND s.idempotency_key LIKE ?3 ESCAPE '\\' \
      GROUP BY b.lo \
    ) \
    SELECT p.id, p.started_ms, p.last_ms, p.turns, \
           coalesce(json_extract(s.payload_json, '$.op.text'), ''), p.live \
    FROM parts AS p JOIN harvest_signals AS s ON s.signal_seq = p.id \
    ORDER BY p.id DESC \
    /* scan: the listing names every conversation, so it reads each op */";

/// The conversations of `agent` in `db`, newest first. A file with no run
/// has none.
///
/// # Errors
///
/// Returns a `Tool` error when the file cannot be read.
pub fn conversations(
    db: &(impl RuntimeFile + ?Sized),
    agent: Agent<'_>,
) -> Result<Listing, AgentError> {
    if !db.path().exists() {
        return Ok(Listing {
            conversations: Vec::new(),
            partial: false,
        });
    }
    db.read(read_error, |conn| listing(conn, agent))
}

/// The conversations of `agent` over `conn`. The connection keeps each
/// statement for the next read.
fn listing(conn: &Connection, agent: Agent<'_>) -> Result<Listing, AgentError> {
    let sql =
        format!("WITH clears AS MATERIALIZED (SELECT s.signal_seq AS seq {CLEARS}), {LISTING}");
    let mut statement = conn.prepare_cached(&sql).map_err(|e| read_error(&e))?;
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
        .prepare_cached(
            "SELECT coalesce(json_array_length(input_json, '$.state.transcript'), 0) > 0 \
             FROM harvest_executions WHERE workflow_name = ?1 AND workflow_id = ?2 \
             ORDER BY rowid LIMIT 1",
        )
        .map_err(|e| read_error(&e))?
        .query_row(params![agent.workflow, agent.id], |row| row.get(0))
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

/// Whether the conversation of `agent` that goes on holds a turn of its
/// prefix. A file with no run holds none.
///
/// The search for the last clear walks back from the newest signal and
/// stops there, and the second walk starts at it. So the read grows with
/// the conversation and not with the history. The plan names the first walk
/// a scan, because no bound tells where it stops.
///
/// # Errors
///
/// Returns a `Tool` error when the file cannot be read.
pub fn joined(db: &(impl RuntimeFile + ?Sized), agent: Agent<'_>) -> Result<bool, AgentError> {
    if !db.path().exists() {
        return Ok(false);
    }
    let sql = format!(
        "SELECT EXISTS (SELECT 1 \
         FROM harvest_signals AS s \
         CROSS JOIN harvest_executions AS e ON e.exec_id = s.exec_id \
         WHERE s.signal_seq >= coalesce( \
             (SELECT s.signal_seq {CLEARS} \
              ORDER BY s.signal_seq DESC LIMIT 1), \
             -9223372036854775808) \
         AND +s.name = ?4 AND e.workflow_name = ?1 AND e.workflow_id = ?2 \
         AND json_extract(s.payload_json, '$.op.type') = 'user_message' \
         AND s.idempotency_key LIKE ?3 ESCAPE '\\') \
         /* scan: from the newest signal back to the last clear, where it stops */"
    );
    db.read(read_error, |conn| {
        conn.prepare_cached(&sql)
            .map_err(|e| read_error(&e))?
            .query_row(
                params![agent.workflow, agent.id, like(agent.key_prefix), OP_SIGNAL],
                |row| row.get(0),
            )
            .map_err(|e| read_error(&e))
    })
}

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
    let mut statement = conn.prepare_cached(&sql).map_err(|e| read_error(&e))?;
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
    db: &(impl RuntimeFile + ?Sized),
    agent: Agent<'_>,
    id: i64,
) -> Result<Option<Vec<PastOp>>, AgentError> {
    if !db.path().exists() {
        return Ok(None);
    }
    db.read(read_error, |conn| past_ops(conn, agent, id))
}

/// The turns of conversation `id` of `agent` over `conn`.
fn past_ops(
    conn: &Connection,
    agent: Agent<'_>,
    id: i64,
) -> Result<Option<Vec<PastOp>>, AgentError> {
    part_turns(conn, agent, id)?
        .map(|turns| with_states(conn, agent, turns))
        .transpose()
}

/// `turns` of `agent`, each with the state after its op.
fn with_states(
    conn: &Connection,
    agent: Agent<'_>,
    turns: Vec<PartTurn>,
) -> Result<Vec<PastOp>, AgentError> {
    let runs = snapshots(
        conn,
        turns.iter().map(|turn| turn.2.as_str()),
        agent.snapshot,
    )?;
    // The snapshots around each turn: its run and their seqs.
    let around: Vec<Option<(&str, (i64, i64))>> = turns
        .iter()
        .map(|(_, _, exec, key)| {
            let around = runs.get(exec.as_str())?.around(key.as_deref()?)?;
            Some((exec.as_str(), around))
        })
        .collect();
    let known = || around.iter().flatten().copied();
    let failures: HashMap<_, i64> = values_at(
        conn,
        known().map(|(exec, (before, _))| (exec, before)),
        "$.data.value.state.failures",
    )?;
    let states: HashMap<_, String> = values_at(
        conn,
        known().map(|(exec, (_, after))| (exec, after)),
        "$.data.value.state",
    )?;
    let states: Vec<(Option<u64>, Option<String>)> = around
        .iter()
        .map(|at| {
            at.map_or((None, None), |(exec, (before, after))| {
                (
                    failures
                        .get(&(exec, before))
                        .and_then(|count| u64::try_from(*count).ok()),
                    states.get(&(exec, after)).cloned(),
                )
            })
        })
        .collect();
    let ops = turns
        .into_iter()
        .zip(states)
        .map(|((seq, text, _, _), (failures_before, after))| PastOp {
            seq,
            text,
            failures_before,
            after,
        })
        .collect();
    Ok(ops)
}

/// The message id of each turn in `seqs`, by its `signal_seq`. A turn with
/// no id has no entry.
///
/// # Errors
///
/// Returns a `Tool` error when the file cannot be read.
#[cfg(feature = "session-cases")]
pub fn message_ids(
    db: &(impl RuntimeFile + ?Sized),
    seqs: &[i64],
) -> Result<HashMap<i64, String>, AgentError> {
    if !db.path().exists() || seqs.is_empty() {
        return Ok(HashMap::new());
    }
    let seqs = serde_json::to_string(seqs).map_err(|e| json_error(&e))?;
    db.read(read_error, |conn| {
        conn.prepare_cached(
            "SELECT s.signal_seq, s.idempotency_key FROM json_each(?1) AS j \
             CROSS JOIN harvest_signals AS s ON s.signal_seq = j.value \
             WHERE s.idempotency_key IS NOT NULL",
        )
        .map_err(|e| read_error(&e))?
        .query_map(params![seqs], |row| Ok((row.get(0)?, row.get(1)?)))
        .map_err(|e| read_error(&e))?
        .collect::<Result<_, _>>()
        .map_err(|e| read_error(&e))
    })
}

/// One turn, and the turn that came after it in the same conversation.
#[cfg(feature = "session-cases")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exchange {
    /// The turn, with the state after its op.
    pub op: PastOp,
    /// The message id and the text of the next turn.
    pub next: (String, String),
}

/// The turn of `agent` with the message id `key`, and the turn after it.
/// `None` when no turn has the id, or when a clear or nothing follows it.
///
/// `agent` names which turns count, so an empty prefix finds the next turn
/// of any sender.
///
/// # Errors
///
/// Returns a `Tool` error when the file cannot be read.
#[cfg(feature = "session-cases")]
pub fn exchange(
    db: &(impl RuntimeFile + ?Sized),
    agent: Agent<'_>,
    key: &str,
) -> Result<Option<Exchange>, AgentError> {
    if !db.path().exists() {
        return Ok(None);
    }
    db.read(read_error, |conn| {
        let turn: Option<PartTurn> = conn
            .prepare_cached(
                "SELECT s.signal_seq, coalesce(json_extract(s.payload_json, '$.op.text'), ''), \
                        s.exec_id, s.idempotency_key \
                 FROM harvest_signals AS s \
                 CROSS JOIN harvest_executions AS e ON e.exec_id = s.exec_id \
                 WHERE s.name = ?3 AND s.idempotency_key = ?4 \
                 AND e.workflow_name = ?1 AND e.workflow_id = ?2 \
                 AND json_extract(s.payload_json, '$.op.type') = 'user_message' \
                 ORDER BY s.signal_seq DESC LIMIT 1 \
                 /* scan: from the newest signal back to the message, where it stops */",
            )
            .map_err(|e| read_error(&e))?
            .query_row(params![agent.workflow, agent.id, OP_SIGNAL, key], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })
            .optional()
            .map_err(|e| read_error(&e))?;
        let Some(turn) = turn else {
            return Ok(None);
        };
        // The next op that is a turn or a clear. A clear ends the
        // conversation, also when it carries a message.
        let next: Option<(String, Option<String>)> = conn
            .prepare_cached(
                "SELECT s.idempotency_key, \
                        CASE WHEN coalesce(json_extract(s.payload_json, '$.op.action'), '') \
                                  <> 'clear_transcript' \
                             THEN coalesce(json_extract(s.payload_json, '$.op.text'), '') END \
                 FROM harvest_signals AS s \
                 CROSS JOIN harvest_executions AS e ON e.exec_id = s.exec_id \
                 WHERE s.signal_seq > ?5 AND s.name = ?3 \
                 AND e.workflow_name = ?1 AND e.workflow_id = ?2 \
                 AND ((json_extract(s.payload_json, '$.op.type') = 'user_message' \
                       AND s.idempotency_key LIKE ?4 ESCAPE '\\') \
                      OR coalesce(json_extract(s.payload_json, '$.op.action'), '') \
                         = 'clear_transcript') \
                 ORDER BY s.signal_seq LIMIT 1",
            )
            .map_err(|e| read_error(&e))?
            .query_row(
                params![
                    agent.workflow,
                    agent.id,
                    OP_SIGNAL,
                    like(agent.key_prefix),
                    turn.0
                ],
                |row| {
                    Ok((
                        row.get::<_, Option<String>>(0)?.unwrap_or_default(),
                        row.get(1)?,
                    ))
                },
            )
            .optional()
            .map_err(|e| read_error(&e))?;
        let Some((next_key, Some(next_text))) = next else {
            return Ok(None);
        };
        let op = with_states(conn, agent, vec![turn])?.pop();
        Ok(op.map(|op| Exchange {
            op,
            next: (next_key, next_text),
        }))
    })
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
    /// after the snapshot that opens the run. With it, the seq of the
    /// snapshot before that one.
    fn around(&self, key: &str) -> Option<(i64, i64)> {
        let got = *self.got.get(key)?;
        let opening = *self.states.first()?;
        let bound = got.max(opening);
        let at = self.states.partition_point(|&seq| seq <= bound);
        let after = *self.states.get(at)?;
        let before = *self.states.get(at.checked_sub(1)?)?;
        Some((before, after))
    }
}

/// The arrivals and the state snapshots of the runs `execs`, by run.
///
/// One statement reads each event of each run once, in seq order within
/// its run. The engine runs each op in its own run, so a read per run made
/// the open of a conversation run one statement per turn. The earlier
/// query matched each turn against each event of its run, so a long run
/// made each page quadratic in its events (ADR sql-profiling).
fn snapshots<'a>(
    conn: &Connection,
    execs: impl IntoIterator<Item = &'a str>,
    snapshot: &str,
) -> Result<HashMap<String, Snapshots>, AgentError> {
    let execs: BTreeSet<&str> = execs.into_iter().collect();
    let execs = serde_json::to_string(&execs).map_err(|e| json_error(&e))?;
    let mut statement = conn
        .prepare_cached(
            "SELECT exec_id, seq, json_extract(event_json, '$.type'), \
                    json_extract(event_json, '$.data.name'), \
                    json_extract(event_json, '$.data.payload.op.message_id') \
             FROM harvest_events WHERE exec_id IN (SELECT value FROM json_each(?1)) \
             ORDER BY exec_id, seq",
        )
        .map_err(|e| read_error(&e))?;
    let rows = statement
        .query_map(params![execs], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, Option<String>>(4)?,
            ))
        })
        .map_err(|e| read_error(&e))?;
    let mut runs: HashMap<String, Snapshots> = HashMap::new();
    for row in rows {
        let (exec, seq, kind, name, key) = row.map_err(|e| read_error(&e))?;
        let read = runs.entry(exec).or_default();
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
    Ok(runs)
}

/// The value at the JSON path `path` of each snapshot in `at`, by its run
/// and its seq. A snapshot with no value there has no entry.
///
/// One statement reads them all. Each pair finds its event by the primary
/// key of the events.
fn values_at<'a, T: rusqlite::types::FromSql>(
    conn: &Connection,
    at: impl IntoIterator<Item = (&'a str, i64)>,
    path: &str,
) -> Result<HashMap<(&'a str, i64), T>, AgentError> {
    let at: Vec<(&str, i64)> = at
        .into_iter()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    if at.is_empty() {
        return Ok(HashMap::new());
    }
    let pairs = serde_json::to_string(&at).map_err(|e| json_error(&e))?;
    let mut statement = conn
        .prepare_cached(
            "SELECT j.key, json_extract(e.event_json, ?2) \
             FROM json_each(?1) AS j \
             CROSS JOIN harvest_events AS e \
             ON e.exec_id = json_extract(j.value, '$[0]') \
             AND e.seq = json_extract(j.value, '$[1]')",
        )
        .map_err(|e| read_error(&e))?;
    let rows = statement
        .query_map(params![pairs, path], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, Option<T>>(1)?))
        })
        .map_err(|e| read_error(&e))?;
    let mut values = HashMap::new();
    for row in rows {
        let (index, value) = row.map_err(|e| read_error(&e))?;
        let pair = usize::try_from(index).ok().and_then(|index| at.get(index));
        if let (Some(&pair), Some(value)) = (pair, value) {
            values.insert(pair, value);
        }
    }
    Ok(values)
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::*;

    pub(super) const AGENT: Agent<'static> = Agent {
        workflow: "agent",
        id: "assistant/mark",
        key_prefix: "cli-",
        snapshot: "harvest.entity.state",
    };

    pub(super) fn database(dir: &Path) -> (PathBuf, Connection) {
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
    pub(super) fn op(conn: &Connection, key: &str, op: &serde_json::Value, at: i64) {
        let payload = serde_json::json!({"kind": "op", "op": op});
        conn.execute(
            "INSERT INTO harvest_signals \
             (exec_id, name, payload_json, delivered, received_at, idempotency_key) \
             VALUES ('r1', 'harvest.entity.op', ?1, 1, ?2, ?3)",
            params![payload.to_string(), at, key],
        )
        .unwrap();
    }

    pub(super) fn say(conn: &Connection, key: &str, text: &str, at: i64) {
        op(
            conn,
            key,
            &serde_json::json!({"type": "user_message", "text": text, "message_id": key}),
            at,
        );
    }

    pub(super) fn clear(conn: &Connection, key: &str, at: i64) {
        op(
            conn,
            key,
            &serde_json::json!({"type": "control", "action": "clear_transcript"}),
            at,
        );
    }

    /// Makes the change `pick` at `at`: a turn of the owner, a turn of
    /// another source, a clear, a purge of the oldest op, a checkpoint of
    /// the WAL, or a new index, which changes the schema.
    fn change(conn: &Connection, pick: u8, at: i64) {
        match pick {
            0 | 1 => say(conn, &format!("cli-{at}"), &format!("tea {at}"), at),
            2 => say(conn, &format!("slack:{at}"), "tea", at),
            3 => clear(conn, &format!("new-conversation:{at}"), at),
            4 => {
                conn.execute(
                    "DELETE FROM harvest_signals \
                     WHERE signal_seq = (SELECT min(signal_seq) FROM harvest_signals)",
                    [],
                )
                .unwrap();
            }
            5 => conn
                .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
                .unwrap(),
            _ => conn
                .execute_batch(&format!(
                    "CREATE INDEX extra_{at} ON harvest_timers (exec_id)"
                ))
                .unwrap(),
        }
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(12))]

        /// The kept connection answers what a new connection answers,
        /// after each change of the writer.
        #[test]
        fn a_kept_connection_reads_what_a_new_one_reads(
            picks in proptest::collection::vec(0u8..7, 1..12),
        ) {
            let dir = tempfile::tempdir().unwrap();
            let (db, conn) = database(dir.path());
            let kept = crate::runtime_reads::RuntimeReads::new(&db);
            for (at, pick) in (1..).zip(picks) {
                change(&conn, pick, at);
                let listing = conversations(&db, AGENT).unwrap();
                proptest::prop_assert_eq!(&conversations(&kept, AGENT).unwrap(), &listing);
                proptest::prop_assert_eq!(
                    times::since(&kept, AGENT, 3).unwrap(),
                    times::since(&db, AGENT, 3).unwrap()
                );
                for found in &listing.conversations {
                    proptest::prop_assert_eq!(
                        conversation(&kept, AGENT, found.id).unwrap(),
                        conversation(&db, AGENT, found.id).unwrap()
                    );
                }
                #[cfg(feature = "history-find")]
                {
                    let tea = |text: &str| text.contains("tea").then(|| text.to_owned());
                    proptest::prop_assert_eq!(
                        find::find(&kept, AGENT, "tea", 3, tea).unwrap(),
                        find::find(&db, AGENT, "tea", 3, tea).unwrap()
                    );
                }
            }
        }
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

    /// Issue #516: only a turn after the last clear counts, and the prefix
    /// is no pattern.
    #[test]
    fn a_thread_joined_only_the_conversation_that_holds_its_turn() {
        let dir = tempfile::tempdir().unwrap();
        let (db, conn) = database(dir.path());
        let joined = |key_prefix| {
            let thread = Agent {
                key_prefix,
                ..AGENT
            };
            joined(&db, thread).unwrap()
        };
        assert!(!joined("cli-acp-a-"), "no turn at all");
        say(&conn, "cli-acp-a-0", "one", 10);
        assert!(joined("cli-acp-a-"), "no clear yet");
        clear(&conn, "new-conversation:1", 20);
        assert!(!joined("cli-acp-a-"), "a clear ended its conversation");
        say(&conn, "cli-acp-b-0", "two", 30);
        assert!(joined("cli-acp-b-"));
        assert!(!joined("cli-acp-a-"));
        assert!(!joined("cli-acp-_-"), "`_` is no wildcard");
        // A thread that ran the clear itself goes on in the next one.
        say(&conn, "cli-acp-a-1", "three", 40);
        assert!(joined("cli-acp-a-"));
        let missing = dir.path().join("none.db");
        assert!(!super::joined(&missing, AGENT).unwrap());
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

    #[cfg(feature = "session-cases")]
    #[test]
    fn an_exchange_is_a_turn_and_the_next_one_of_its_conversation() {
        let dir = tempfile::tempdir().unwrap();
        let (db, conn) = database(dir.path());
        say(&conn, "cli-1", "write it", 1);
        say(&conn, "slack:2", "and this", 2);
        say(&conn, "cli-3", "too long", 3);
        clear(&conn, "new-conversation:4", 4);
        say(&conn, "cli-5", "last", 5);
        let any = Agent {
            key_prefix: "",
            ..AGENT
        };
        let next = |agent, key| {
            exchange(&db, agent, key)
                .unwrap()
                .map(|found| (found.op.text, found.next.0, found.next.1))
        };
        let text = String::from;
        assert_eq!(
            next(AGENT, "cli-1"),
            Some((text("write it"), text("cli-3"), text("too long")))
        );
        assert_eq!(
            next(any, "cli-1"),
            Some((text("write it"), text("slack:2"), text("and this")))
        );
        // A clear, or nothing, comes next.
        assert_eq!(next(AGENT, "cli-3"), None);
        assert_eq!(next(AGENT, "cli-5"), None);
        assert_eq!(next(AGENT, "cli-9"), None);
        let seqs: Vec<i64> = conversations(&db, AGENT)
            .unwrap()
            .conversations
            .iter()
            .map(|found| found.id)
            .collect();
        let mut ids: Vec<String> = message_ids(&db, &seqs).unwrap().into_values().collect();
        ids.sort();
        assert_eq!(ids, ["cli-1", "cli-5"]);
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

    /// The listing before the read by ranges: it numbered every op of
    /// the history by the clears before it, and grouped the ops by that
    /// number. The read by ranges must answer the same.
    fn listing_reference(conn: &Connection, agent: Agent<'_>) -> Vec<Conversation> {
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
        let mut statement = conn.prepare(&sql).unwrap();
        statement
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
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    }

    /// Checks the listing by ranges against the reference for `kinds`.
    fn same_listing(kinds: &[Kind]) {
        let dir = tempfile::tempdir().unwrap();
        let (db, conn) = database(dir.path());
        generated(&conn, kinds);
        // A time that does not follow `signal_seq`, so the first and the
        // last time of a part are a minimum and a maximum.
        conn.execute(
            "UPDATE harvest_signals SET received_at = (signal_seq * 7) % 11",
            [],
        )
        .unwrap();
        assert_eq!(
            conversations(&db, AGENT).unwrap().conversations,
            listing_reference(&conn, AGENT),
            "{kinds:?}"
        );
    }

    #[test]
    fn the_listing_by_ranges_matches_the_numbered_history_at_each_edge() {
        use Kind::*;
        // No signal, no clear, only clears, a clear first and last, two
        // clears in a row, a turn that also clears, a live part with no
        // turn, the clears of another agent and of another signal name.
        for kinds in [
            vec![],
            vec![Turn, Turn],
            vec![Clear, Clear],
            vec![Clear, Turn, OtherSource, Turn, Clear],
            vec![Turn, Clear, Clear, Turn, NoKey, Turn],
            vec![Turn, TurnAndClear, Turn, Clear, TurnAndClear],
            vec![TurnAndClear, TurnAndClear, Clear, TurnAndClear],
            vec![Turn, Clear, OtherSource, Control],
            vec![Turn, OtherAgentClear, Turn, OtherName, Turn, OtherAgentTurn],
            vec![OtherAgentTurn, OtherAgentClear, OtherName, Control],
        ] {
            same_listing(&kinds);
        }
    }

    proptest::proptest! {
        #[test]
        fn the_listing_by_ranges_matches_the_numbered_history(
            picks in proptest::collection::vec(0_u8..9, 0..60)
        ) {
            use Kind::*;
            let all = [
                Turn, OtherSource, NoKey, Clear, Control, TurnAndClear,
                OtherAgentTurn, OtherAgentClear, OtherName,
            ];
            let kinds: Vec<Kind> = picks.iter().map(|&i| all[usize::from(i)]).collect();
            same_listing(&kinds);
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

    /// The states of `turns` as the open read them before the batch: one
    /// read of the events per run, and one read of the state per turn.
    fn per_turn(conn: &Connection, turns: &[PartTurn]) -> Vec<Option<String>> {
        let mut out = Vec::new();
        for (_, _, exec, key) in turns {
            let mut statement = conn
                .prepare(
                    "SELECT seq, json_extract(event_json, '$.type'), \
                            json_extract(event_json, '$.data.name'), \
                            json_extract(event_json, '$.data.payload.op.message_id') \
                     FROM harvest_events WHERE exec_id = ?1 ORDER BY seq",
                )
                .unwrap();
            let mut run = Snapshots::default();
            let rows = statement
                .query_map(params![exec], |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, Option<String>>(1)?,
                        row.get::<_, Option<String>>(2)?,
                        row.get::<_, Option<String>>(3)?,
                    ))
                })
                .unwrap();
            for row in rows {
                let (seq, kind, name, got) = row.unwrap();
                match kind.as_deref() {
                    Some("SignalReceived") => {
                        if let Some(got) = got {
                            run.got.entry(got).or_insert(seq);
                        }
                    }
                    Some("SideEffectRecorded") if name.as_deref() == Some(AGENT.snapshot) => {
                        run.states.push(seq);
                    }
                    _ => {}
                }
            }
            let state = key
                .as_deref()
                .and_then(|key| run.around(key).map(|(_, after)| after))
                .and_then(|at| {
                    conn.query_row(
                        "SELECT json_extract(event_json, '$.data.value.state') FROM harvest_events \
                     WHERE exec_id = ?1 AND seq = ?2",
                        params![exec, at],
                        |row| row.get::<_, Option<String>>(0),
                    )
                    .optional()
                    .unwrap()
                    .flatten()
                });
            out.push(state);
        }
        out
    }

    /// Writes turns in the runs `runs` names, and the events of each run,
    /// and checks the open against the read per turn.
    fn same_states(runs: &[u8], events: &[(u8, u8, u8)]) {
        let dir = tempfile::tempdir().unwrap();
        let (db, conn) = database(dir.path());
        for run in 0..4 {
            conn.execute(
                "INSERT OR IGNORE INTO harvest_executions \
                 (exec_id, workflow_name, workflow_id, input_json, state) \
                 VALUES (?1, 'agent', 'assistant/mark', '{}', 'COMPLETED')",
                params![format!("r{run}")],
            )
            .unwrap();
        }
        for (n, run) in runs.iter().enumerate() {
            let key = format!("cli-{n}");
            say(&conn, &key, &format!("turn {n}"), i64::try_from(n).unwrap());
            conn.execute(
                "UPDATE harvest_signals SET exec_id = ?1 WHERE idempotency_key = ?2",
                params![format!("r{run}"), key],
            )
            .unwrap();
        }
        let mut seq = 0;
        for &(run, kind, turn) in events {
            seq += 1;
            let exec = format!("r{}", run % 4);
            let key = format!("cli-{}", usize::from(turn) % runs.len().max(1));
            match kind % 5 {
                0 => got(&conn, &exec, seq, &key),
                1 => snapshot(&conn, &exec, seq, seq),
                // A snapshot with no state.
                2 => event(
                    &conn,
                    &exec,
                    seq,
                    &serde_json::json!({"type": "SideEffectRecorded", "data": {"name": AGENT.snapshot}}),
                ),
                3 => event(
                    &conn,
                    &exec,
                    seq,
                    &serde_json::json!({"type": "SideEffectRecorded", "data": {"name": "other"}}),
                ),
                _ => event(
                    &conn,
                    &exec,
                    seq,
                    &serde_json::json!({"type": "TimerFired"}),
                ),
            }
        }
        let Some(first) = conversations(&db, AGENT)
            .unwrap()
            .conversations
            .first()
            .map(|c| c.id)
        else {
            assert_eq!(runs, &[] as &[u8]);
            return;
        };
        let turns = part_turns(&conn, AGENT, first).unwrap().unwrap();
        let read: Vec<Option<String>> = conversation(&db, AGENT, first)
            .unwrap()
            .unwrap()
            .into_iter()
            .map(|op| op.after)
            .collect();
        assert_eq!(
            read,
            per_turn(&conn, &turns),
            "runs {runs:?}, events {events:?}"
        );
    }

    proptest::proptest! {
        #[test]
        fn the_batched_open_shows_the_states_of_the_read_per_turn(
            runs in proptest::collection::vec(0_u8..4, 0..12),
            events in proptest::collection::vec((0_u8..4, 0_u8..5, 0_u8..12), 0..40)
        ) {
            same_states(&runs, &events);
        }
    }
}
