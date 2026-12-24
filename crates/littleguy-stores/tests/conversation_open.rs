//! The work of opening one past conversation, and of finding a thread in
//! the conversation that goes on, does not grow with the
//! history (ADR `sql-profiling`).
//!
//! This file holds one test. It reads the counters of the global SQL
//! profiler, so no other read of this binary may run beside it.

use std::path::{Path, PathBuf};

use littleguy_stores::conversations::{Agent, conversation, conversations, joined};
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

/// Adds one op of the agent in its own run, as the engine does.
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
    Ok(())
}

/// Adds `count` conversations of `turns` turns each, from op `from` on.
fn history(conn: &Connection, from: i64, count: i64, turns: i64) -> rusqlite::Result<i64> {
    let mut n = from;
    for _ in 0..count {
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
    }
    Ok(n)
}

/// The VM steps of the runtime reads that `read` runs.
fn vm_steps(read: impl FnOnce()) -> u64 {
    global().reset();
    read();
    global()
        .snapshot()
        .statements
        .iter()
        .filter(|stat| stat.db == DbName::Runtime)
        .map(|stat| stat.counters.vm_steps)
        .sum()
}

/// The VM steps of opening the oldest conversation, of three turns, when
/// `later` conversations of ten turns follow it.
fn open_oldest(later: i64) -> Result<u64, Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let (db, conn) = database(dir.path())?;
    let end = history(&conn, 0, 1, 3)?;
    history(&conn, end, later, 10)?;
    let oldest = conversations(&db, AGENT)?
        .conversations
        .last()
        .map(|c| c.id)
        .ok_or("no conversation")?;
    let mut shown = 0;
    let steps = vm_steps(|| {
        shown = conversation(&db, AGENT, oldest)
            .ok()
            .flatten()
            .map_or(0, |ops| ops.len());
    });
    assert_eq!(shown, 3, "the oldest conversation shows its three turns");
    Ok(steps)
}

/// The VM steps of the search for a thread that has no message in the
/// conversation that goes on, after `earlier` conversations of ten turns.
fn find_thread(earlier: i64) -> Result<u64, Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let (db, conn) = database(dir.path())?;
    let end = history(&conn, 0, earlier, 10)?;
    for n in end + 1..=end + 3 {
        let key = format!("cli-{n}");
        op(
            &conn,
            n,
            &key,
            &serde_json::json!({"type": "user_message", "text": "hi", "message_id": key}),
        )?;
    }
    let thread = Agent {
        key_prefix: "cli-acp-x-",
        ..AGENT
    };
    let mut found = None;
    let steps = vm_steps(|| found = joined(&db, thread).ok());
    assert_eq!(found, Some(false));
    Ok(steps)
}

#[test]
fn opening_a_conversation_reads_no_more_with_a_longer_history() {
    let short = open_oldest(5).unwrap();
    let long = open_oldest(200).unwrap();
    // 200 later conversations hold 40 times the ops of 5. A read that
    // walks the whole history grows about as much. A read of the one
    // conversation stays the same, give or take a step of a bound.
    assert!(
        long <= short + short / 10,
        "opening one conversation took {short} VM steps after 5 more conversations, \
         and {long} after 200"
    );
    let short = find_thread(5).unwrap();
    let long = find_thread(200).unwrap();
    assert!(
        long <= short + short / 10,
        "finding a thread in the live conversation took {short} VM steps after 5 \
         conversations, and {long} after 200"
    );
}
