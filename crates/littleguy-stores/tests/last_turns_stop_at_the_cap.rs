//! The read of the last turns stops at its cap for any length of the
//! history (ADR `sql-profiling`).
//!
//! The agent of the test never got a turn of the other prefix. A find for
//! that prefix alone reads each op of the history and finds nothing.
//!
//! This file holds one test. It reads the counters of the global SQL
//! profiler, so no other read of this binary may run beside it.

use std::error::Error;

use littleguy_stores::conversations::Agent;
use littleguy_stores::conversations::last::last_turns;
use littleguy_stores::sql_profile::{DbName, global};
use rusqlite::{Connection, params};

const AGENT: Agent<'static> = Agent {
    workflow: "agent",
    id: "assistant/mark",
    key_prefix: "cli-",
    snapshot: "harvest.entity.state",
};

/// The turns that each read keeps.
const CAP: usize = 5;

/// The VM steps of a read of the last turns in a history of `turns` turns.
/// Each op has its own run, as in the engine.
fn steps(turns: i64) -> Result<u64, Box<dyn Error>> {
    let dir = tempfile::tempdir()?;
    let db = dir.path().join("lg.db");
    drop(autumn_harvest_sqlite::SqliteRuntime::open(&db)?);
    let mut conn = Connection::open(&db)?;
    let tx = conn.transaction()?;
    for n in 1..=turns {
        let exec = format!("r{n}");
        tx.execute(
            "INSERT INTO harvest_executions \
             (exec_id, workflow_name, workflow_id, input_json, state) \
             VALUES (?1, 'agent', 'assistant/mark', '{}', 'COMPLETED')",
            params![exec],
        )?;
        let op = serde_json::json!({"type": "user_message", "text": format!("turn {n}")});
        tx.execute(
            "INSERT INTO harvest_signals \
             (exec_id, name, payload_json, delivered, received_at, idempotency_key) \
             VALUES (?1, 'harvest.entity.op', ?2, 1, ?3, ?4)",
            params![
                exec,
                serde_json::json!({"kind": "op", "op": op}).to_string(),
                n,
                format!("cli-{n}")
            ],
        )?;
    }
    tx.commit()?;
    global().reset();
    let last = last_turns(&db, AGENT, "zerg-", CAP, |text| Some(text.to_owned()))?;
    assert_eq!(last.len(), CAP);
    assert_eq!(last[0].kept, format!("turn {turns}"));
    Ok(global()
        .snapshot()
        .statements
        .iter()
        .filter(|stat| stat.db == DbName::Runtime)
        .map(|stat| stat.counters.vm_steps)
        .sum())
}

#[test]
fn the_last_turns_cost_the_same_in_any_history() {
    let short = steps(20).unwrap();
    let long = steps(2_000).unwrap();
    assert_eq!(
        short, long,
        "the last turns of 20 took {short} VM steps, and of 2,000 took {long}"
    );
}
