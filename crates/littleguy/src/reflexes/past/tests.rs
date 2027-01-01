use std::path::Path;

use autumn_harvest_sqlite::WorkflowEvent;
use serde_json::{Value, json};

use super::*;

/// A runtime database with one task for each item: its script, and how the
/// script ended.
fn past(dir: &Path, tasks: &[(&str, i64, &str)]) -> Past {
    let db = dir.join("lg.db");
    drop(autumn_harvest_sqlite::SqliteRuntime::open(&db).unwrap());
    let conn = rusqlite::Connection::open(&db).unwrap();
    for (seq, (code, exit, stderr)) in (1_i64..).zip(tasks) {
        let exec = format!("e{seq}");
        let activity = uuid(seq);
        let input = json!({
            "run_id": exec,
            "step": 0,
            "call": {
                "id": "c",
                "name": "run_code",
                "arguments": {"runtime": "bash", "code": code, "project": "lg"},
            },
        });
        let result = json!({"exit_code": exit, "stdout": "", "stderr": stderr});
        let done = WorkflowEvent::ActivityCompleted {
            activity_id: serde_json::from_value(json!(activity)).unwrap(),
            output: json!({"content": result.to_string(), "is_error": false}),
        };
        conn.execute(
            "INSERT INTO harvest_executions \
             (exec_id, workflow_name, workflow_id, input_json, state) \
             VALUES (?1, 'agent', ?2, '{}', 'COMPLETED')",
            [&exec, me().as_str()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO harvest_tasks \
             (task_id, exec_id, activity_id, name, input_json, queue, state, attempt, run_at, \
              seq, scheduled_at) \
             VALUES (?1, ?2, ?1, 'agent_tool_call', ?3, 'q', 'DONE', 1, 0, ?4, ?4)",
            rusqlite::params![activity, exec, input.to_string(), seq],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO harvest_events (exec_id, seq, event_json) VALUES (?1, 1, ?2)",
            [&exec, &serde_json::to_string(&done).unwrap()],
        )
        .unwrap();
    }
    Past {
        runtime: Arc::new(RuntimeReads::once(&db)),
        assistant: me(),
        repos: BTreeMap::from([(String::from("lg"), String::from("a/b"))]),
    }
}

fn me() -> AgentId {
    AgentId::new("assistant", "me").unwrap()
}

fn uuid(seq: i64) -> String {
    format!("00000000-0000-0000-0000-{seq:012}")
}

fn rules(text: &str) -> Vec<Reflex> {
    Config::parse(&format!("owner = 'mark'\n{text}"))
        .unwrap()
        .reflex
}

#[tokio::test]
async fn a_try_reads_the_result_of_a_script_that_failed() {
    let dir = tempfile::tempdir().unwrap();
    let past = past(
        dir.path(),
        &[
            ("cargo build", 1, "linking with cc failed"),
            ("cargo build", 0, "linking with cc failed"),
            ("cargo   test --all", 101, "linking with cc failed"),
            ("make", 2, "linking with cc failed"),
            ("cargo check", 101, "a type error"),
        ],
    );
    let rules = rules(
        "[[reflex]]\nname = 'linker'\nthen = { skill = 'link' }\n\
         when = { move = 'fails', command = 'cargo *', output = 'linking with .* failed' }\n\
         [[reflex]]\nname = 'never'\nthen = { skill = 'link' }\n\
         when = { move = 'runs', command = 'npm *' }\n\
         [[reflex]]\nname = 'each'\nthen = { say = 'Look in {repo}.' }\n\
         when = { move = 'runs' }\nexpect = { move = 'reads' }\n",
    );
    let tries = past.try_on(rules).await.unwrap();
    let numbers: Vec<(u64, u64, bool)> = tries
        .iter()
        .map(|tried| (tried.spoke, tried.tasks, tried.whole))
        .collect();
    assert_eq!(numbers, [(2, 5, true), (0, 5, true), (5, 5, true)]);
    let texts: Vec<&str> = tries[0]
        .calls
        .iter()
        .map(|call| call.text.as_str())
        .collect();
    assert_eq!(texts, ["cargo test --all", "cargo build"], "newest first");
    assert_eq!(tries[2].calls.len(), MAX_SHOWN);
}

#[test]
fn a_try_with_no_time_says_that_it_is_not_whole() {
    let dir = tempfile::tempdir().unwrap();
    let past = past(dir.path(), &[("make", 0, "")]);
    let rules = rules("[[reflex]]\nname = 'r'\nwhen = { move = 'runs' }\nthen = { skill = 'x' }\n");
    let tries = past.read(&rules, Instant::now()).unwrap();
    assert_eq!((tries[0].tasks, tries[0].whole), (0, false));
}

#[test]
fn a_shown_call_is_one_short_line() {
    let call = past_calls::PastCall {
        activity: String::new(),
        at_ms: 1,
        tool: String::from("run_code"),
        arguments: Value::Null,
    };
    assert_eq!(shown(&call, "a\n  b").text, "a b");
    let long = shown(&call, &"é".repeat(MAX_SHOWN_CHARS + 1)).text;
    assert_eq!(long.chars().count(), MAX_SHOWN_CHARS + 1);
    assert!(long.ends_with('…'));
}
