//! A cached statement compiles once (ADR `sqlite-keeps-its-plans`).
//!
//! SQLite 3.54 marks a statement for a fresh compile when a bound value
//! may change its plan: a `col = ?` term that no index serves, a
//! `LIMIT ?`, a `LIKE ?`. The statement cache of rusqlite clears the
//! bindings of each statement that it takes back, and SQLite treats that
//! clear as a change of value. So each reuse of such a statement compiled
//! it again, in the engine and in the stores alike. The build turns on the
//! query planner stability guarantee (`SQLITE_ENABLE_QPSG` in
//! `.cargo/config.toml`), and a plan no longer depends on a bound value.

use std::path::Path;

use rusqlite::{Connection, StatementStatus, params};

/// The statement of the engine that reads the due timers of a run
/// (`autumn_harvest_sqlite::queue::due_timers`). Each drive of a run runs
/// it. The `fired = 0` term is the one that no index serves.
const DUE_TIMERS: &str = "SELECT timer_id FROM harvest_timers \
     WHERE exec_id = ?1 AND fired = 0 AND fire_at <= ?2 ORDER BY fire_at, arm_seq";

/// A runtime database with the schema of the engine.
fn database(dir: &Path) -> Result<Connection, Box<dyn std::error::Error>> {
    let db = dir.join("lg.db");
    drop(autumn_harvest_sqlite::SqliteRuntime::open(&db)?);
    Ok(Connection::open(&db)?)
}

/// How many times `sql` compiled again over `runs` runs from the cache,
/// each with its own bound values.
fn recompiles(conn: &Connection, sql: &str, runs: i64) -> rusqlite::Result<i32> {
    for n in 0..runs {
        let mut statement = conn.prepare_cached(sql)?;
        let mut rows = statement.query(params![format!("run-{n}"), n])?;
        while rows.next()?.is_some() {}
    }
    let statement = conn.prepare_cached(sql)?;
    Ok(statement.get_status(StatementStatus::RePrepare))
}

#[test]
fn the_build_turns_on_the_planner_guarantee() -> Result<(), Box<dyn std::error::Error>> {
    let conn = Connection::open_in_memory()?;
    let used: i64 = conn.query_row(
        "SELECT sqlite_compileoption_used('ENABLE_QPSG')",
        [],
        |row| row.get(0),
    )?;
    assert_eq!(used, 1, "SQLite is built without SQLITE_ENABLE_QPSG");
    Ok(())
}

#[test]
fn a_statement_of_the_engine_compiles_once() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let conn = database(dir.path())?;
    assert_eq!(recompiles(&conn, DUE_TIMERS, 20)?, 0);
    Ok(())
}

#[test]
fn a_limit_and_a_like_compile_once() -> Result<(), Box<dyn std::error::Error>> {
    let conn = Connection::open_in_memory()?;
    conn.execute_batch("CREATE TABLE t (k TEXT PRIMARY KEY, v INTEGER NOT NULL)")?;
    let limit = "SELECT k FROM t WHERE k > ?1 ORDER BY k LIMIT ?2";
    let like = "SELECT k FROM t WHERE k LIKE ?1 ESCAPE '\\' AND v >= ?2";
    assert_eq!(recompiles(&conn, limit, 20)?, 0);
    assert_eq!(recompiles(&conn, like, 20)?, 0);
    Ok(())
}

#[test]
fn a_plan_still_uses_the_index_of_a_bound_value() -> Result<(), Box<dyn std::error::Error>> {
    let conn = Connection::open_in_memory()?;
    conn.execute_batch(
        "CREATE TABLE t (k TEXT PRIMARY KEY, v INTEGER NOT NULL, w INTEGER); \
         CREATE INDEX t_v ON t (v)",
    )?;
    let plan: String = conn.query_row(
        "EXPLAIN QUERY PLAN SELECT k FROM t WHERE v = ?1 AND w = ?2",
        params![1, 2],
        |row| row.get(3),
    )?;
    assert!(plan.contains("USING INDEX t_v"), "{plan}");
    Ok(())
}
