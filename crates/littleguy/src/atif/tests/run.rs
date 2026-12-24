//! An op on the daemon, then its trajectory from the database.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use autumn_harvest_agent::{
    AgentError, AgentModel, BoxFuture, ChatRequest, ChatResponse, ChatRole, ContentPart, ErrorKind,
    StopReason, TokenUsage,
};
use littleguy_core::{Config, OwnerName};
use serde_json::{Value, json};

use super::super::{Info, Op, export, write};
use super::valid;
use crate::daemon::Daemon;
use crate::protocol::{Request, Response};

const UID: u32 = 1000;

/// Calls three tools, and answers once their results are back. Each answer
/// after the first `most` fails.
#[derive(Debug)]
struct Scripted {
    most: usize,
    answers: AtomicUsize,
}

impl Scripted {
    const fn answering(most: usize) -> Self {
        Self {
            most,
            answers: AtomicUsize::new(0),
        }
    }
}

impl AgentModel for Scripted {
    fn chat<'a>(
        &'a self,
        request: &'a ChatRequest,
    ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        let answered = littleguy_core::op_plan::before_tail(&request.messages)
            .last()
            .is_some_and(|message| message.role == ChatRole::Tool);
        if answered && self.answers.fetch_add(1, Ordering::SeqCst) >= self.most {
            return Box::pin(async {
                Err(AgentError::new(ErrorKind::Provider, "HTTP 400: refused"))
            });
        }
        let call = |id: &str, name: &str, arguments: Value| ContentPart::ToolCall {
            id: String::from(id),
            name: String::from(name),
            arguments,
        };
        let (content, stop_reason) = if answered {
            (
                vec![ContentPart::Text(String::from("All done."))],
                StopReason::EndTurn,
            )
        } else {
            (
                vec![
                    ContentPart::Text(String::from("Looking.")),
                    call("call-1", "list_files", json!({})),
                    call("call-2", "read_file", json!({"path": "missing.txt"})),
                    call("call-3", "no_such_tool", json!({"x": 1})),
                ],
                StopReason::ToolUse,
            )
        };
        Box::pin(async move {
            Ok(ChatResponse {
                content,
                stop_reason,
                usage: TokenUsage {
                    input_tokens: 100,
                    output_tokens: 10,
                    cache_read_tokens: 40,
                    cache_write_tokens: 5,
                },
            })
        })
    }

    fn model_id(&self) -> Option<&str> {
        Some("test:scripted")
    }

    fn cost_usd_micros(&self, _usage: &TokenUsage) -> Option<u64> {
        Some(1_500)
    }
}

async fn ask(daemon: &mut Daemon, id: &str, text: &str) -> String {
    let request = Request::Chat {
        message_id: String::from(id),
        text: String::from(text),
    };
    match daemon.handle_request(UID, request).await {
        Response::Reply { text, .. } => text,
        _ => panic!("the op gave no reply"),
    }
}

/// The calls of `step` by name, and the result of each by call id.
fn calls(step: &Value) -> (Vec<&str>, Vec<(&str, &str)>) {
    let names = step["tool_calls"]
        .as_array()
        .unwrap()
        .iter()
        .map(|call| call["function_name"].as_str().unwrap())
        .collect();
    let results = step["observation"]["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|result| {
            (
                result["source_call_id"].as_str().unwrap(),
                result["extra"]["from"].as_str().unwrap(),
            )
        })
        .collect();
    (names, results)
}

/// The agent step of the first turn: three calls, each with its result.
fn tool_step(tools: &Value) {
    assert_eq!(tools["message"], "Looking.");
    let (names, results) = calls(tools);
    assert_eq!(names, ["list_files", "read_file", "no_such_tool"]);
    let ids: Vec<&str> = results.iter().map(|(id, _)| *id).collect();
    assert_eq!(
        ids,
        ["call-1", "call-2", "call-3"],
        "each call has its result"
    );
    assert_eq!(results[0].1, "activity");
    assert_eq!(
        tools["observation"]["results"][0]["extra"]["is_error"],
        false
    );
    assert_eq!(
        tools["observation"]["results"][1]["extra"]["is_error"], true,
        "a missing file is an error"
    );
    assert_eq!(tools["model_name"], "test:scripted");
    assert_eq!(tools["llm_call_count"], 1);
    assert_eq!(tools["metrics"]["prompt_tokens"], 100);
    assert_eq!(tools["metrics"]["completion_tokens"], 10);
    assert_eq!(tools["metrics"]["cached_tokens"], 40);
    assert_eq!(tools["metrics"]["cost_usd"], 0.0015);
    assert_eq!(tools["metrics"]["extra"]["cache_write_tokens"], 5);
    assert_eq!(tools["metrics"]["extra"]["stop_reason"], "tool_use");
    assert!(tools["metrics"]["extra"]["latency_ms"].is_u64());
}

/// The second op: its own message and two turns, and none of the first op.
fn second_op(value: &Value) {
    let steps = value["steps"].as_array().unwrap();
    let agents = steps
        .iter()
        .filter(|step| step["source"] == "agent")
        .count();
    assert_eq!(agents, 2, "{value:#}");
    let users: Vec<&str> = steps
        .iter()
        .filter(|step| step["source"] == "user")
        .map(|step| step["message"].as_str().unwrap())
        .collect();
    assert_eq!(users.len(), 1);
    assert!(users[0].ends_with("and again"), "{users:?}");
    assert!(
        !value.to_string().contains("look around"),
        "the first op stays out"
    );
    assert_eq!(steps[0]["source"], "system");
    assert_ne!(steps[0]["message"], "");
    // The window of the second op is a delta on the first, so its system
    // prompt comes from the first op.
    assert_eq!(steps[0]["is_copied_context"], true, "{value:#}");
}

#[tokio::test(flavor = "multi_thread")]
async fn each_op_exports_its_own_system_user_tool_and_answer_steps() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lg.db");
    let config = Config::for_owner(OwnerName::new("mark").unwrap());
    let mut daemon = Daemon::open(
        &db,
        &config,
        Arc::new(Scripted::answering(usize::MAX)),
        UID,
        false,
    )
    .unwrap();
    let agent = daemon.assistant().as_str().to_owned();
    assert_eq!(ask(&mut daemon, "m-1", "look around").await, "All done.");

    // The read needs no writer lock, so it works beside the daemon.
    let info = Info {
        model_name: Some(String::from("test/scripted")),
        ..Info::littleguy()
    };
    let first = export(&db, &agent, Op::Last, &info).unwrap();
    let value = valid(&first);
    let steps = value["steps"].as_array().unwrap();
    let sources: Vec<&str> = steps
        .iter()
        .map(|step| step["source"].as_str().unwrap())
        .collect();
    assert_eq!(sources, ["system", "user", "agent", "agent"], "{value:#}");
    // Each step has a time, and the times do not go back.
    let stamps: Vec<&str> = steps
        .iter()
        .map(|step| step["timestamp"].as_str().unwrap())
        .collect();
    let mut sorted = stamps.clone();
    sorted.sort_unstable();
    assert_eq!(stamps, sorted);
    assert_ne!(steps[0]["message"], "");
    assert!(steps[0].get("is_copied_context").is_none());
    assert!(
        steps[1]["message"]
            .as_str()
            .unwrap()
            .ends_with("look around"),
        "{}",
        steps[1]["message"]
    );
    assert!(steps[1].get("timestamp").is_some());
    assert_eq!(
        value["session_id"], "m-1",
        "the message id names the session"
    );

    tool_step(&steps[2]);

    let answer = &steps[3];
    assert_eq!(answer["message"], "All done.");
    assert_eq!(answer["extra"]["final_answer"], "All done.");
    assert_eq!(answer["extra"]["stop"], "completed");
    assert_eq!(value["extra"]["final_answer"], "All done.");
    assert_eq!(value["extra"]["stop"], "completed");
    assert_eq!(value["final_metrics"]["total_prompt_tokens"], 200);
    assert_eq!(value["final_metrics"]["total_steps"], 4);
    assert_eq!(value["agent"]["model_name"], "test/scripted");
    let run = value["extra"]["run_id"].as_str().unwrap().to_owned();
    assert!(run.ends_with(":s0"), "{run}");

    // A second op in the same database exports only its own steps.
    assert_eq!(ask(&mut daemon, "m-2", "and again").await, "All done.");
    drop(daemon);
    let second = export(&db, &agent, Op::Last, &info).unwrap();
    let value = valid(&second);
    assert!(value["extra"]["run_id"].as_str().unwrap().ends_with(":s1"));
    assert_eq!(value["session_id"], "m-2");
    second_op(&value);

    // The first op by its run id is the same as before.
    let again = export(&db, &agent, Op::Run(run), &info).unwrap();
    assert_eq!(again, first);

    // The last op by its message id is the last op. An older message is
    // not the last op, so it has no trajectory.
    let by_id = export(&db, &agent, Op::Message(String::from("m-2")), &info).unwrap();
    assert_eq!(by_id, second);
    let error = export(&db, &agent, Op::Message(String::from("m-1")), &info).unwrap_err();
    assert!(format!("{error:#}").contains("m-1"), "{error:#}");
    assert!(format!("{error:#}").contains("m-2"), "{error:#}");

    // The file holds the trajectory.
    let path = dir.path().join("logs").join("trajectory.json");
    write(&path, &second).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), value);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_with_no_op_or_an_unknown_run_has_no_trajectory() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lg.db");
    let config = Config::for_owner(OwnerName::new("mark").unwrap());
    let mut daemon = Daemon::open(
        &db,
        &config,
        Arc::new(Scripted::answering(usize::MAX)),
        UID,
        false,
    )
    .unwrap();
    let agent = daemon.assistant().as_str().to_owned();
    let info = Info::littleguy();
    let error = export(&db, &agent, Op::Last, &info).unwrap_err();
    assert!(format!("{error:#}").contains("no run"), "{error:#}");
    let error = export(&db, &agent, Op::Message(String::from("m-1")), &info).unwrap_err();
    assert!(format!("{error:#}").contains("no run"), "{error:#}");
    ask(&mut daemon, "m-1", "hello").await;
    let error = export(&db, &agent, Op::Run(String::from("x:s9")), &info).unwrap_err();
    assert!(format!("{error:#}").contains("x:s9"), "{error:#}");
    let error = export(&db, "assistant/nobody", Op::Last, &info).unwrap_err();
    assert!(format!("{error:#}").contains("no run"), "{error:#}");
    let error = export(&dir.path().join("none.db"), &agent, Op::Last, &info).unwrap_err();
    assert!(format!("{error:#}").contains("opening"), "{error:#}");
}

/// A failed op leaves the state of the op before it: its answer, its stop
/// and its transcript. None of them is part of the failed op (issue #576).
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_op_takes_nothing_from_the_op_before_it() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lg.db");
    let config = Config::for_owner(OwnerName::new("mark").unwrap());
    let model = Scripted::answering(1);
    let mut daemon = Daemon::open(&db, &config, Arc::new(model), UID, false).unwrap();
    let agent = daemon.assistant().as_str().to_owned();
    assert_eq!(ask(&mut daemon, "m-1", "look around").await, "All done.");
    let info = Info::littleguy();
    let first = export(&db, &agent, Op::Last, &info).unwrap();

    // Two failed ops in a row: the second follows a failed op.
    for id in ["m-2", "m-3"] {
        let request = Request::Chat {
            message_id: String::from(id),
            text: String::from("and again"),
        };
        let response = daemon.handle_request(UID, request).await;
        assert!(matches!(response, Response::NoAnswer { .. }), "{id}");
        let failed = export(&db, &agent, Op::Message(String::from(id)), &info).unwrap();
        let value = valid(&failed);
        assert!(value["extra"].get("final_answer").is_none(), "{value:#}");
        assert!(value["extra"].get("stop").is_none(), "{value:#}");
        let step = value["steps"]
            .as_array()
            .unwrap()
            .iter()
            .rfind(|step| step["source"] == "agent")
            .unwrap();
        assert_eq!(step["message"], "Looking.");
        assert!(step["extra"].get("final_answer").is_none(), "{step:#}");
        // The model uses its call ids again. The transcript holds the
        // results of the first op, so no result comes from it.
        let (_, results) = calls(step);
        assert!(!results.is_empty(), "{step:#}");
        assert!(
            results.iter().all(|(_, from)| *from != "transcript"),
            "{results:?}"
        );
    }

    // The first op keeps its answer after the failures.
    let run = first.extra.as_ref().unwrap()["run_id"].as_str().unwrap();
    let again = export(&db, &agent, Op::Run(run.to_owned()), &info).unwrap();
    assert_eq!(again, first);
}
