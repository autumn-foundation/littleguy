//! A find hands the caller only the turns that hold the probe and the
//! clears (ADR `the-owner-finds-a-past-conversation`, ADR `sql-profiling`).
//!
//! A find of a phrase that few turns hold walks the whole history. The walk
//! once handed back every op, with its turn flag and its clear flag, so
//! that the caller could track the first turn of each conversation. At
//! 3,200 turns a find of a missing phrase took 176,230 VM steps, about 38
//! steps for each op. Now SQLite keeps only the clears and the turns that
//! hold the probe, and a clear names the first turn after it.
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

/// The most VM steps that a find may take for each op that it walks. The
/// walk that handed back every op took 38.
const MAX_STEPS_PER_OP: u64 = 26;

/// The most VM steps for each op of a find in a history where every
/// second op is a clear and no conversation has a turn. Each clear looks
/// for its first turn, so this costs more than a plain history: 56 for
/// each op, against 32 for the walk that handed back every op. A look
/// that ran on past the next clear took 3,779, and grew with the history.
const MAX_STEPS_PER_EMPTY_OP: u64 = 60;

/// The most VM steps of a find of a probe that each turn holds, in the
/// history of the test. The walk that handed back every op took 98,831.
const MAX_STEPS_COMMON: u64 = 98_831;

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

/// A history of `conversations` conversations, each of nine turns about
/// tea, two messages about tea from another source and a clear. Returns the
/// count of ops.
fn history(conn: &Connection, conversations: i64) -> rusqlite::Result<i64> {
    let mut n = 0;
    for _ in 0..conversations {
        for _ in 0..9 {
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
        for _ in 0..2 {
            n += 1;
            let key = format!("slack:{n}");
            op(
                conn,
                n,
                &key,
                &serde_json::json!({"type": "user_message", "text": "tea from slack", "message_id": key}),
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

/// The VM steps of a find of `probe` in `db` that keeps no turn, and the
/// count of its hits.
fn steps(db: &Path, probe: &str) -> Result<(usize, u64), Box<dyn std::error::Error>> {
    global().reset();
    let found = find(db, AGENT, probe, 50, |_: &str| None::<()>)?;
    let steps = global()
        .snapshot()
        .statements
        .iter()
        .filter(|stat| stat.db == DbName::Runtime)
        .map(|stat| stat.counters.vm_steps)
        .sum();
    Ok((found.hits.len(), steps))
}

/// A history of `conversations` conversations with no turn: each holds one
/// message from another source and its clear. Returns the count of ops.
fn empty_history(conn: &Connection, conversations: i64) -> rusqlite::Result<i64> {
    let mut n = 0;
    for _ in 0..conversations {
        n += 1;
        let key = format!("slack:{n}");
        op(
            conn,
            n,
            &key,
            &serde_json::json!({"type": "user_message", "text": "tea from slack", "message_id": key}),
        )?;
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
fn a_find_of_a_missing_phrase_reads_little_for_each_op() {
    let dir = tempfile::tempdir().unwrap();
    let (db, conn) = database(dir.path()).unwrap();
    let ops = u64::try_from(history(&conn, 200).unwrap()).unwrap();
    let (hits, missing) = steps(&db, "coffee").unwrap();
    assert_eq!(hits, 0);
    let per_op = missing / ops;
    assert!(
        per_op <= MAX_STEPS_PER_OP,
        "a find of a missing phrase took {missing} VM steps for {ops} ops, {per_op} for each"
    );
    // A probe that each turn holds hands back each turn. That walk must not
    // cost more than the walk that handed back every op.
    let (hits, common) = steps(&db, "tea").unwrap();
    assert_eq!(hits, 0, "the caller keeps no turn");
    assert!(
        common <= MAX_STEPS_COMMON,
        "a find of a probe in each turn took {common} VM steps for {ops} ops"
    );
    // A clear looks for the first turn of its own conversation only. A
    // look that ran past the next clear read the rest of the history for
    // each clear of a run of conversations with no turn.
    let dir = tempfile::tempdir().unwrap();
    let (db, conn) = database(dir.path()).unwrap();
    let ops = u64::try_from(empty_history(&conn, 1_000).unwrap()).unwrap();
    let (hits, empty) = steps(&db, "coffee").unwrap();
    assert_eq!(hits, 0);
    let per_op = empty / ops;
    assert!(
        per_op <= MAX_STEPS_PER_EMPTY_OP,
        "a find in conversations with no turn took {empty} VM steps for {ops} ops, {per_op} for each"
    );
}
