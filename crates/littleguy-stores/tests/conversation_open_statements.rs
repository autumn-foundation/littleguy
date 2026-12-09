//! Opening one past conversation runs the same statements whatever its
//! length (ADR `sql-profiling`).
//!
//! The engine runs each op in its own run. An open that reads the events
//! of each run, and then the state of each turn, runs two statements per
//! turn: a conversation of 90 turns took 182 statements.
//!
//! This file holds one test. It reads the counters of the global SQL
//! profiler, so no other read of this binary may run beside it.

use std::path::{Path, PathBuf};

use littleguy_stores::conversations::{Agent, conversation, conversations};
use littleguy_stores::sql_profile::{DbName, global};
use rusqlite::{Connection, params};

const AGENT: Agent<'static> = Agent {
    workflow: "agent",
    id: "assistant/mark",
    key_prefix: "cli-",
    snapshot: "harvest.entity.state",
};

/// A runtime database with the schema of the engine.
fn database(dir: &Path) -> Result<(PathBuf, Connection), Box<dyn std::error::Error>> {
    let db = dir.join("lg.db");
    drop(autumn_harvest_sqlite::SqliteRuntime::open(&db)?);
    let conn = Connection::open(&db)?;
    Ok((db, conn))
}

/// Adds the event `event` at `seq` of the run `exec`.
fn event(
    conn: &Connection,
    exec: &str,
    seq: i64,
    event: &serde_json::Value,
) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO harvest_events (exec_id, seq, event_json) VALUES (?1, ?2, ?3)",
        params![exec, seq, event.to_string()],
    )?;
    Ok(())
}

/// A state snapshot with `n` as its state.
fn snapshot(conn: &Connection, exec: &str, seq: i64, n: i64) -> rusqlite::Result<()> {
    event(
        conn,
        exec,
        seq,
        &serde_json::json!({
            "type": "SideEffectRecorded",
            "data": {"name": AGENT.snapshot, "value": {"state": {"n": n}}},
        }),
    )
}

/// Adds op `n` with `key` in its own run, as the engine does: the run
/// opens with a snapshot, the op arrives, and a snapshot follows it.
fn op(conn: &Connection, n: i64, key: &str, op: &serde_json::Value) -> rusqlite::Result<()> {
    let exec = format!("r{n}");
    conn.execute(
        "INSERT INTO harvest_executions (exec_id, workflow_name, workflow_id, input_json, state) \
         VALUES (?1, 'agent', 'assistant/mark', '{}', 'COMPLETED')",
        params![exec],
    )?;
    let payload = serde_json::json!({"kind": "op", "op": op});
    conn.execute(
        "INSERT INTO harvest_signals \
         (exec_id, name, payload_json, delivered, received_at, idempotency_key) \
         VALUES (?1, 'harvest.entity.op', ?2, 1, ?3, ?4)",
        params![exec, payload.to_string(), n, key],
    )?;
    snapshot(conn, &exec, 1, n - 1)?;
    event(
        conn,
        &exec,
        2,
        &serde_json::json!({"type": "SignalReceived", "data": {"payload": payload}}),
    )?;
    snapshot(conn, &exec, 3, n)
}

/// Adds one conversation of `turns` turns from op `from` on, and a clear.
fn history(conn: &Connection, from: i64, turns: i64) -> rusqlite::Result<i64> {
    let mut n = from;
    for _ in 0..turns {
        n += 1;
        let key = format!("cli-{n}");
        op(
            conn,
            n,
            &key,
            &serde_json::json!({"type": "user_message", "text": "hi", "message_id": key}),
        )?;
    }
    n += 1;
    op(
        conn,
        n,
        &format!("new-conversation:{n}"),
        &serde_json::json!({"type": "control", "action": "clear_transcript"}),
    )?;
    Ok(n)
}

/// The statements and the turns with a state of opening a conversation of
/// `turns` turns.
fn open(turns: i64) -> Result<(u64, usize), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let (db, conn) = database(dir.path())?;
    history(&conn, 0, turns)?;
    let id = conversations(&db, AGENT)?
        .conversations
        .first()
        .map(|c| c.id)
        .ok_or("no conversation")?;
    global().reset();
    let ops = conversation(&db, AGENT, id)?.ok_or("the conversation did not open")?;
    let statements = global()
        .snapshot()
        .statements
        .iter()
        .filter(|stat| stat.db == DbName::Runtime)
        .map(|stat| stat.runs)
        .sum();
    let states = ops.iter().filter(|op| op.after.is_some()).count();
    Ok((statements, states))
}

#[test]
fn opening_a_conversation_runs_the_same_statements_for_any_length() {
    let (short, short_states) = open(3).unwrap();
    let (long, long_states) = open(90).unwrap();
    // Each turn shows the state after its op.
    assert_eq!((short_states, long_states), (3, 90));
    assert_eq!(
        short, long,
        "opening 3 turns ran {short} statements, and 90 turns ran {long}"
    );
}
