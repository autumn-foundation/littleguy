//! A find of a common phrase reads the newest turns and stops at the cap
//! (ADR `the-owner-finds-a-past-conversation`, ADR `sql-profiling`).
//!
//! A find answers at most a cap of hits, newest first. A read that numbers
//! every op of the history before it sorts them reads the whole history
//! for each find, even when the newest turns fill the cap. At 3,200 turns
//! a find of a phrase in every turn took 652,411 VM steps for 50 hits.
//!
//! This file holds one test. It reads the counters of the global SQL
//! profiler, so no other read of this binary may run beside it.

use std::path::{Path, PathBuf};

use littleguy_stores::conversations::Agent;
use littleguy_stores::conversations::find::find;
use littleguy_stores::sql_profile::{DbName, global};
use rusqlite::{Connection, params};

const AGENT: Agent<'static> = Agent {
    workflow: "agent",
    id: "assistant/mark",
    key_prefix: "cli-",
    snapshot: "harvest.entity.state",
};

/// The most hits of each find.
const CAP: usize = 5;

/// A runtime database with the schema of the engine.
fn database(dir: &Path) -> Result<(PathBuf, Connection), Box<dyn std::error::Error>> {
    let db = dir.join("lg.db");
    drop(autumn_harvest_sqlite::SqliteRuntime::open(&db)?);
    let conn = Connection::open(&db)?;
    Ok((db, conn))
}

/// Adds op `n` with `key` in its own run, as the engine does.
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

/// A history of `conversations` conversations of three turns each, all of
/// them about tea, each closed by a clear.
fn history(conn: &Connection, conversations: i64) -> rusqlite::Result<()> {
    let mut n = 0;
    for _ in 0..conversations {
        for _ in 0..3 {
            n += 1;
            let key = format!("cli-{n}");
            let text = format!("turn {n}: more tea, please");
            op(
                conn,
                n,
                &key,
                &serde_json::json!({"type": "user_message", "text": text, "message_id": key}),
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
    Ok(())
}

/// The hits and the VM steps of a find of "tea" in a history of
/// `conversations` conversations.
fn steps(conversations: i64) -> Result<(usize, bool, u64), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let (db, conn) = database(dir.path())?;
    history(&conn, conversations)?;
    global().reset();
    let found = find(&db, AGENT, "tea", CAP, |text: &str| {
        text.contains("tea").then_some(())
    })?;
    let steps = global()
        .snapshot()
        .statements
        .iter()
        .filter(|stat| stat.db == DbName::Runtime)
        .map(|stat| stat.counters.vm_steps)
        .sum();
    Ok((found.hits.len(), found.more, steps))
}

#[test]
fn a_find_that_fills_its_cap_reads_the_same_for_any_length() {
    let (short_hits, short_more, short) = steps(10).unwrap();
    let (long_hits, long_more, long) = steps(400).unwrap();
    assert_eq!((short_hits, short_more), (CAP, true));
    assert_eq!((long_hits, long_more), (CAP, true));
    assert_eq!(
        short, long,
        "a find in 10 conversations took {short} VM steps, and in 400 took {long}"
    );
}
