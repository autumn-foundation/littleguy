use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::json;

use super::*;

/// A file of the runtime with the run `exec` of each agent in `agents`.
fn database(dir: &Path, agents: &[(&str, &str)]) -> (PathBuf, Connection) {
    let db = dir.join("lg.db");
    drop(autumn_harvest_sqlite::SqliteRuntime::open(&db).unwrap());
    let conn = Connection::open(&db).unwrap();
    for (exec, agent) in agents {
        conn.execute(
            "INSERT INTO harvest_executions (exec_id, workflow_name, workflow_id, input_json, state) \
             VALUES (?1, 'agent', ?2, '{}', 'COMPLETED')",
            [exec, agent],
        )
        .unwrap();
    }
    (db, conn)
}

/// Adds the call `seq` of the task `run`, with its result.
fn call(conn: &Connection, seq: i64, exec: &str, run: &str, result: Option<(&str, bool)>) {
    let activity = format!("a{seq}");
    let input = json!({
        "run_id": run,
        "step": 0,
        "call": {"id": "c", "name": "run_code", "arguments": {"code": seq}},
    });
    conn.execute(
        "INSERT INTO harvest_tasks \
         (task_id, exec_id, activity_id, name, input_json, queue, state, attempt, run_at, seq, \
          scheduled_at) \
         VALUES (?1, ?2, ?1, 'agent_tool_call', ?3, 'q', 'DONE', 1, 0, ?4, ?4)",
        params![activity, exec, input.to_string(), seq],
    )
    .unwrap();
    let Some((content, is_error)) = result else {
        return;
    };
    // The text of the engine, so a change of its shape fails here.
    let id = autumn_harvest_sqlite::WorkflowEvent::ActivityCompleted {
        activity_id: serde_json::from_value(json!("00000000-0000-0000-0000-000000000001")).unwrap(),
        output: json!({"content": content, "is_error": is_error}),
    };
    let event = serde_json::to_string(&id)
        .unwrap()
        .replace("00000000-0000-0000-0000-000000000001", &activity);
    conn.execute(
        "INSERT INTO harvest_events (exec_id, seq, event_json) VALUES (?1, ?2, ?3)",
        params![exec, seq, event],
    )
    .unwrap();
}

/// The numbers of the calls of each task, and whether the walk read all.
fn tasks(db: &Path, until: Instant) -> (Vec<Vec<i64>>, bool) {
    let mut found = Vec::new();
    let whole = walk(db, "agent", "me", until, |task| {
        found.push(task.calls.iter().map(|call| call.at_ms).collect());
        Ok(())
    })
    .unwrap();
    (found, whole)
}

#[test]
fn the_walk_gives_each_task_of_the_agent_newest_first() {
    let dir = tempfile::tempdir().unwrap();
    let (db, conn) = database(dir.path(), &[("e1", "me"), ("e2", "me"), ("e3", "other")]);
    for (seq, exec, run) in [
        (1, "e1", "r1"),
        (2, "e1", "r1"),
        (3, "e3", "x"),
        (4, "e2", "r2"),
        (5, "e2", "r3"),
    ] {
        call(&conn, seq, exec, run, None);
    }
    let late = Instant::now() + Duration::from_secs(60);
    assert_eq!(tasks(&db, late), (vec![vec![5], vec![4], vec![1, 2]], true));
    // No time is left, so no task is whole.
    assert_eq!(tasks(&db, Instant::now()), (Vec::new(), false));
    assert_eq!(
        tasks(&dir.path().join("none.db"), late),
        (Vec::new(), true),
        "a daemon with no run yet has no file"
    );
}

#[test]
fn a_task_gives_the_results_that_the_caller_asks_for() {
    let dir = tempfile::tempdir().unwrap();
    let (db, conn) = database(dir.path(), &[("e1", "me")]);
    call(&conn, 1, "e1", "r1", Some(("one", false)));
    call(&conn, 2, "e1", "r1", Some(("refused", true)));
    call(&conn, 3, "e1", "r1", Some(("three", false)));
    call(&conn, 4, "e1", "r1", None);
    let late = Instant::now() + Duration::from_secs(60);
    let mut seen = 0;
    walk(&db, "agent", "me", late, |task| {
        seen += 1;
        assert!(task.results(&[])?.is_empty());
        let found = task.results(&["a1", "a2", "a4"])?;
        assert_eq!(found, HashMap::from([("a1".into(), "one".into())]));
        assert_eq!(task.calls[0].tool, "run_code");
        assert_eq!(task.calls[2].arguments, json!({"code": 3}));
        Ok(())
    })
    .unwrap();
    assert_eq!(seen, 1);
}

#[test]
fn the_limit_stops_a_statement_that_gives_no_row() {
    let dir = tempfile::tempdir().unwrap();
    let (db, conn) = database(dir.path(), &[("e1", "me")]);
    call(&conn, 1, "e1", "r1", None);
    let reads = crate::runtime_reads::RuntimeReads::new(&db);
    let mut seen = 0;
    let soon = Instant::now() + Duration::from_secs(1);
    let whole = walk(&reads, "agent", "me", soon, |task| {
        seen += 1;
        task.conn
            .query_row(
                "WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM n) \
                 SELECT count(*) FROM n",
                [],
                |_| Ok(()),
            )
            .map_err(|e| read_error(&e))
    })
    .unwrap();
    assert_eq!((seen, whole), (1, false));
    // The next read on the same connection runs to its end.
    let late = Instant::now() + Duration::from_secs(60);
    assert!(walk(&reads, "agent", "me", late, |_| Ok(())).unwrap());
}

#[test]
fn an_error_before_the_limit_stays_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let (db, conn) = database(dir.path(), &[("e1", "me")]);
    call(&conn, 1, "e1", "r1", None);
    let late = Instant::now() + Duration::from_secs(60);
    let fail = |_: &Task<'_>| Err(AgentError::new(ErrorKind::Tool, "broken"));
    let error = walk(&db, "agent", "me", late, fail).unwrap_err();
    assert!(error.to_string().contains("broken"));
}
