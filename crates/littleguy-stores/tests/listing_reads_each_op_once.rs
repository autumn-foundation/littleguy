//! The listing of the past conversations reads each op once, and sorts
//! no op (ADR `sql-profiling`).
//!
//! The listing numbers each op by the clears before it, and groups the ops
//! by that number. A read that numbers every op with a window function
//! sorts every op of the history, writes each one to a temporary table,
//! and sorts them all again to group them. At 3,200 turns that read took
//! 600,398 VM steps, about 131 for each op signal.
//!
//! The clears bound the conversations, and they are few. A read that finds
//! the clears first and then counts the turns of each range of
//! `signal_seq` reads each op once more and sorts only the clears and the
//! turns.
//!
//! This file holds one test. It reads the counters of the global SQL
//! profiler, so no other read of this binary may run beside it.

use std::path::{Path, PathBuf};

use littleguy_stores::conversations::{Agent, conversations};
use littleguy_stores::sql_profile::{DbName, global};
use rusqlite::{Connection, params};

const AGENT: Agent<'static> = Agent {
    workflow: "agent",
    id: "assistant/mark",
    key_prefix: "cli-",
    snapshot: "harvest.entity.state",
};

/// The most VM steps that the listing may take for each op signal. In
/// this history, the read that numbered every op took 137, and the read
/// by ranges takes 57.
const MAX_STEPS_PER_OP: u64 = 70;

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

/// A history of `conversations` conversations. Each holds three turns and
/// one message from a chat service, and a clear closes it. It answers the
/// count of op signals.
fn history(conn: &Connection, conversations: i64) -> rusqlite::Result<i64> {
    let mut n = 0;
    for _ in 0..conversations {
        for turn in 0..4 {
            n += 1;
            let key = if turn == 2 {
                format!("slack:{n}")
            } else {
                format!("cli-{n}")
            };
            let text = format!("turn {n}: the Lisbon trip is in May");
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
    Ok(n)
}

#[test]
fn the_listing_reads_each_op_in_few_steps() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let (db, conn) = database(dir.path())?;
    let ops = history(&conn, 400)?;
    global().reset();
    let listing = conversations(&db, AGENT)?;
    assert_eq!(listing.conversations.len(), 400);
    assert!(listing.conversations.iter().all(|each| each.turns == 3));
    let steps: u64 = global()
        .snapshot()
        .statements
        .iter()
        .filter(|stat| stat.db == DbName::Runtime)
        .map(|stat| stat.counters.vm_steps)
        .sum();
    let per_op = steps / u64::try_from(ops)?;
    assert!(
        per_op <= MAX_STEPS_PER_OP,
        "the listing of {ops} ops took {steps} VM steps, {per_op} for each op"
    );
    Ok(())
}
