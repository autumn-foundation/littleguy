//! The builder against each rule of `ATIF` v1.8, and a checker of those
//! rules on the JSON as written.

mod run;
#[cfg(feature = "skills")]
pub mod skill_load;

use autumn_harvest_agent::{ContentPart, StopReason};
use jiff::Timestamp;
use serde_json::{Value, json};

use super::build::{
    Before, CallResult, Origin, Prompt, RunRecord, Said, Turn, Usage, arguments, iso,
};
use super::model::Source;
use super::*;

/// The keys that each kind of object may have.
const ROOT: &[&str] = &[
    "schema_version",
    "session_id",
    "trajectory_id",
    "agent",
    "steps",
    "notes",
    "final_metrics",
    "continued_trajectory_ref",
    "extra",
    "subagent_trajectories",
];
const AGENT: &[&str] = &["name", "version", "model_name", "tool_definitions", "extra"];
const STEP: &[&str] = &[
    "step_id",
    "timestamp",
    "source",
    "model_name",
    "reasoning_effort",
    "message",
    "reasoning_content",
    "tool_calls",
    "observation",
    "metrics",
    "is_copied_context",
    "llm_call_count",
    "extra",
];
const AGENT_ONLY: &[&str] = &[
    "model_name",
    "reasoning_effort",
    "reasoning_content",
    "tool_calls",
    "metrics",
];
const TOOL_CALL: &[&str] = &["tool_call_id", "function_name", "arguments", "extra"];
const OBSERVATION: &[&str] = &["results"];
const RESULT: &[&str] = &[
    "source_call_id",
    "content",
    "subagent_trajectory_ref",
    "extra",
];
const METRICS: &[&str] = &[
    "prompt_tokens",
    "completion_tokens",
    "cached_tokens",
    "cost_usd",
    "prompt_token_ids",
    "completion_token_ids",
    "logprobs",
    "extra",
];
const FINAL_METRICS: &[&str] = &[
    "total_prompt_tokens",
    "total_completion_tokens",
    "total_cached_tokens",
    "total_cost_usd",
    "total_steps",
    "extra",
];

/// Each break of the `ATIF` v1.8 rules in `value`, as Harbor's models and
/// validators check them. Empty means valid. It also refuses a `null`,
/// which Harbor never writes.
pub(super) fn check(value: &Value) -> Vec<String> {
    let mut errors = Vec::new();
    let mut fail = |error: String| errors.push(error);
    let Some(root) = keys(value, ROOT, "trajectory", &mut fail) else {
        return errors;
    };
    let versions: Vec<String> = (0..=8).map(|minor| format!("ATIF-v1.{minor}")).collect();
    if !root
        .get("schema_version")
        .and_then(Value::as_str)
        .is_some_and(|version| versions.iter().any(|known| known == version))
    {
        fail(String::from("schema_version is not an ATIF version"));
    }
    for key in [
        "session_id",
        "trajectory_id",
        "notes",
        "continued_trajectory_ref",
    ] {
        optional_string(root, key, "trajectory", &mut fail);
    }
    optional_object(root, "extra", "trajectory", &mut fail);
    match root.get("agent") {
        Some(agent) => {
            if let Some(agent) = keys(agent, AGENT, "agent", &mut fail) {
                for key in ["name", "version"] {
                    if !agent.get(key).is_some_and(Value::is_string) {
                        fail(format!("agent.{key} is not a string"));
                    }
                }
                optional_string(agent, "model_name", "agent", &mut fail);
                optional_object(agent, "extra", "agent", &mut fail);
            }
        }
        None => fail(String::from("no agent")),
    }
    match root.get("steps").and_then(Value::as_array) {
        Some(steps) if !steps.is_empty() => {
            for (index, step) in steps.iter().enumerate() {
                check_step(index, step, &mut fail);
            }
        }
        _ => fail(String::from("steps is not a list of at least one step")),
    }
    if let Some(metrics) = root.get("final_metrics")
        && let Some(metrics) = keys(metrics, FINAL_METRICS, "final_metrics", &mut fail)
    {
        numbers(metrics, "final_metrics", &mut fail);
    }
    errors
}

/// The checks of one step.
fn check_step(index: usize, step: &Value, fail: &mut impl FnMut(String)) {
    let at = format!("steps[{index}]");
    let Some(step) = keys(step, STEP, &at, fail) else {
        return;
    };
    if step.get("step_id").and_then(Value::as_u64) != u64::try_from(index + 1).ok() {
        fail(format!("{at}.step_id is not {}", index + 1));
    }
    let source = step.get("source").and_then(Value::as_str).unwrap_or("");
    if !["system", "user", "agent"].contains(&source) {
        fail(format!("{at}.source is not system, user or agent"));
    }
    if !step.get("message").is_some_and(Value::is_string) {
        fail(format!("{at}.message is not a string"));
    }
    if let Some(stamp) = step.get("timestamp") {
        // Python reads `Z` as `+00:00`, and littleguy writes the offset.
        let parsed = stamp
            .as_str()
            .map(|stamp| stamp.replace('Z', "+00:00"))
            .is_some_and(|stamp| stamp.parse::<Timestamp>().is_ok());
        if !parsed {
            fail(format!("{at}.timestamp is not ISO 8601 with an offset"));
        }
    }
    if source != "agent" {
        for key in AGENT_ONLY {
            if step.contains_key(*key) {
                fail(format!("{at}.{key} is only for an agent step"));
            }
        }
    }
    if let Some(count) = step.get("llm_call_count") {
        if count.as_u64().is_none() {
            fail(format!("{at}.llm_call_count is not a count"));
        }
        if count.as_u64() == Some(0)
            && source == "agent"
            && (step.contains_key("metrics") || step.contains_key("reasoning_content"))
        {
            fail(format!("{at} makes no model call but has metrics"));
        }
    }
    optional_object(step, "extra", &at, fail);
    let mut ids = Vec::new();
    if let Some(calls) = step.get("tool_calls") {
        for (n, call) in calls.as_array().into_iter().flatten().enumerate() {
            let at = format!("{at}.tool_calls[{n}]");
            if let Some(call) = keys(call, TOOL_CALL, &at, fail) {
                match call.get("tool_call_id").and_then(Value::as_str) {
                    Some(id) => ids.push(id.to_owned()),
                    None => fail(format!("{at}.tool_call_id is not a string")),
                }
                if !call.get("function_name").is_some_and(Value::is_string) {
                    fail(format!("{at}.function_name is not a string"));
                }
                if !call.get("arguments").is_some_and(Value::is_object) {
                    fail(format!("{at}.arguments is not an object"));
                }
            }
        }
    }
    if let Some(observation) = step.get("observation")
        && let Some(observation) = keys(observation, OBSERVATION, &at, fail)
    {
        let results = observation.get("results").and_then(Value::as_array);
        if results.is_none() {
            fail(format!("{at}.observation.results is not a list"));
        }
        for (n, result) in results.into_iter().flatten().enumerate() {
            let at = format!("{at}.observation.results[{n}]");
            if let Some(result) = keys(result, RESULT, &at, fail) {
                if let Some(id) = result.get("source_call_id")
                    && !id
                        .as_str()
                        .is_some_and(|id| ids.iter().any(|own| own == id))
                {
                    fail(format!(
                        "{at}.source_call_id names no tool call of its step"
                    ));
                }
                optional_string(result, "content", &at, fail);
            }
        }
    }
    if let Some(metrics) = step.get("metrics")
        && let Some(metrics) = keys(metrics, METRICS, &at, fail)
    {
        numbers(metrics, &at, fail);
    }
}

/// `value` as an object with only `allowed` keys and no `null`.
fn keys<'a>(
    value: &'a Value,
    allowed: &[&str],
    at: &str,
    fail: &mut impl FnMut(String),
) -> Option<&'a serde_json::Map<String, Value>> {
    let Some(object) = value.as_object() else {
        fail(format!("{at} is not an object"));
        return None;
    };
    for (key, value) in object {
        if !allowed.contains(&key.as_str()) {
            fail(format!("{at} has the unknown key {key}"));
        }
        if value.is_null() {
            fail(format!("{at}.{key} is null"));
        }
    }
    Some(object)
}

fn optional_string(
    object: &serde_json::Map<String, Value>,
    key: &str,
    at: &str,
    fail: &mut impl FnMut(String),
) {
    if object.get(key).is_some_and(|value| !value.is_string()) {
        fail(format!("{at}.{key} is not a string"));
    }
}

fn optional_object(
    object: &serde_json::Map<String, Value>,
    key: &str,
    at: &str,
    fail: &mut impl FnMut(String),
) {
    if object.get(key).is_some_and(|value| !value.is_object()) {
        fail(format!("{at}.{key} is not an object"));
    }
}

/// Each count is a whole number of at least 0, and each cost a number.
fn numbers(object: &serde_json::Map<String, Value>, at: &str, fail: &mut impl FnMut(String)) {
    for (key, value) in object {
        let fine = match key.as_str() {
            "extra" | "prompt_token_ids" | "completion_token_ids" | "logprobs" => true,
            "cost_usd" | "total_cost_usd" => value.is_number(),
            _ => value.as_u64().is_some(),
        };
        if !fine {
            fail(format!("{at}.{key} is not a valid number"));
        }
    }
}

/// The checked JSON of `trajectory`, which must also decode back to it.
pub(super) fn valid(trajectory: &Trajectory) -> Value {
    let value = serde_json::to_value(trajectory).unwrap();
    let errors = check(&value);
    assert!(errors.is_empty(), "{errors:#?}\n{value:#}");
    let back: Trajectory = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(&back, trajectory, "the JSON decodes to the same trajectory");
    value
}

fn time(seconds: i64) -> Timestamp {
    Timestamp::from_second(1_765_000_000 + seconds).unwrap()
}

fn call(id: &str, name: &str, arguments: Value) -> ContentPart {
    ContentPart::ToolCall {
        id: String::from(id),
        name: String::from(name),
        arguments,
    }
}

fn text(text: &str) -> ContentPart {
    ContentPart::Text(String::from(text))
}

fn result(id: &str, content: &str, from: Origin) -> CallResult {
    CallResult {
        call_id: String::from(id),
        content: String::from(content),
        is_error: Some(false),
        from,
    }
}

fn turn(content: Vec<ContentPart>, results: Vec<CallResult>) -> Turn {
    Turn {
        at: Some(time(10)),
        before: Vec::new(),
        model: Some(String::from("openai:gpt-test")),
        content,
        stop: StopReason::ToolUse,
        usage: Usage {
            prompt: 100,
            completion: 10,
            cached: 40,
            cache_write: 5,
        },
        cost_usd_micros: Some(1_500),
        latency_ms: Some(250),
        llm_calls: 1,
        results,
    }
}

/// An op that calls a tool and then answers.
fn record() -> RunRecord {
    let mut answer = turn(vec![text("It is done.")], Vec::new());
    answer.stop = StopReason::EndTurn;
    answer.at = Some(time(20));
    RunRecord {
        run_id: String::from("inc:s0"),
        message_id: Some(String::from("cli-1")),
        system: Some(Prompt {
            text: String::from("You are littleguy."),
            at: Some(time(0)),
            copied: false,
        }),
        user: Some(Said {
            text: String::from("List my files."),
            at: Some(time(1)),
        }),
        turns: vec![
            turn(
                vec![text("Looking."), call("c1", "list_files", json!({}))],
                vec![result("c1", "[]", Origin::Activity)],
            ),
            answer,
        ],
        answer: Some(String::from("It is done.")),
        stop: Some(String::from("completed")),
    }
}

fn info() -> Info {
    Info {
        model_name: Some(String::from("openai/gpt-test")),
        reasoning_effort: Some(String::from("high")),
        ..Info::littleguy()
    }
}

#[test]
fn an_op_becomes_a_system_a_user_and_one_agent_step_per_turn() {
    let trajectory = trajectory(&record(), &info());
    let value = valid(&trajectory);
    let sources: Vec<Source> = trajectory.steps.iter().map(|step| step.source).collect();
    assert_eq!(
        sources,
        [Source::System, Source::User, Source::Agent, Source::Agent]
    );
    let ids: Vec<u64> = trajectory.steps.iter().map(|step| step.step_id).collect();
    assert_eq!(ids, [1, 2, 3, 4]);
    assert_eq!(value["schema_version"], "ATIF-v1.8");
    assert_eq!(value["agent"]["name"], "littleguy");
    assert_eq!(value["agent"]["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(value["agent"]["model_name"], "openai/gpt-test");
    assert_eq!(value["session_id"], "cli-1");
    assert_eq!(value["steps"][0]["message"], "You are littleguy.");
    assert_eq!(value["steps"][1]["message"], "List my files.");
    let step = &value["steps"][2];
    assert_eq!(step["message"], "Looking.");
    assert_eq!(step["model_name"], "openai:gpt-test");
    assert_eq!(step["reasoning_effort"], "high");
    assert_eq!(step["llm_call_count"], 1);
    assert_eq!(
        step["tool_calls"],
        json!([{"tool_call_id": "c1", "function_name": "list_files", "arguments": {}}])
    );
    assert_eq!(
        step["observation"],
        json!({"results": [{
            "source_call_id": "c1",
            "content": "[]",
            "extra": {"from": "activity", "is_error": false},
        }]})
    );
    assert_eq!(
        step["metrics"],
        json!({
            "prompt_tokens": 100,
            "completion_tokens": 10,
            "cached_tokens": 40,
            "cost_usd": 0.0015,
            "extra": {"cache_write_tokens": 5, "latency_ms": 250, "stop_reason": "tool_use"},
        })
    );
    assert!(
        step.get("extra").is_none(),
        "only the last agent step ends the op"
    );
}

#[test]
fn the_answer_and_the_stop_end_the_trajectory_and_its_last_agent_step() {
    let value = valid(&trajectory(&record(), &info()));
    let last = &value["steps"][3];
    assert_eq!(last["message"], "It is done.");
    assert_eq!(
        last["extra"],
        json!({"final_answer": "It is done.", "stop": "completed"})
    );
    assert_eq!(
        value["extra"],
        json!({"run_id": "inc:s0", "final_answer": "It is done.", "stop": "completed"})
    );
    assert_eq!(last["metrics"]["extra"]["stop_reason"], "end_turn");
}

#[test]
fn with_no_recorded_answer_the_last_reply_with_no_call_is_the_answer() {
    let mut record = record();
    record.answer = None;
    record.stop = None;
    let value = valid(&trajectory(&record, &info()));
    assert_eq!(value["extra"]["final_answer"], "It is done.");
    assert!(value["extra"].get("stop").is_none());
    // A last turn that still calls a tool gave no answer.
    record.turns.pop();
    let value = valid(&trajectory(&record, &info()));
    assert!(value["extra"].get("final_answer").is_none());
}

#[test]
fn the_final_metrics_sum_the_agent_steps() {
    let mut record = record();
    record.turns[1].cost_usd_micros = None;
    let value = valid(&trajectory(&record, &info()));
    assert_eq!(
        value["final_metrics"],
        json!({
            "total_prompt_tokens": 200,
            "total_completion_tokens": 20,
            "total_cached_tokens": 80,
            "total_cost_usd": 0.0015,
            "total_steps": 4,
            "extra": {"llm_call_count": 2},
        })
    );
}

#[test]
fn a_step_with_no_model_call_has_no_metrics() {
    let mut record = record();
    record.turns[0].llm_calls = 0;
    let value = valid(&trajectory(&record, &info()));
    let step = &value["steps"][2];
    assert_eq!(step["llm_call_count"], 0);
    assert!(step.get("metrics").is_none());
    assert_eq!(
        step["extra"],
        json!({"cache_hit": true, "stop_reason": "tool_use"})
    );
    assert_eq!(value["final_metrics"]["total_prompt_tokens"], 100);
    // No step with metrics: no totals but the step count.
    record.turns[1].llm_calls = 0;
    let value = valid(&trajectory(&record, &info()));
    assert_eq!(
        value["final_metrics"],
        json!({"total_steps": 4, "extra": {"llm_call_count": 0}})
    );
}

#[test]
fn a_result_joins_only_a_call_of_its_own_step() {
    let mut record = record();
    // A result for a call that the reply does not hold has no place.
    record.turns[0]
        .results
        .push(result("elsewhere", "lost", Origin::Window));
    // A call with no result has no observation result.
    record.turns[0].content.push(call("c2", "now", json!({})));
    let value = valid(&trajectory(&record, &info()));
    let results = value["steps"][2]["observation"]["results"]
        .as_array()
        .unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0]["source_call_id"], "c1");
    assert!(value["steps"][3].get("observation").is_none());
}

#[test]
fn results_keep_the_order_of_the_calls_and_say_where_they_came_from() {
    let mut record = record();
    record.turns[0].content = vec![
        call("a", "read_file", json!({"path": "x"})),
        call("b", "nope", json!({})),
    ];
    record.turns[0].results = vec![
        CallResult {
            call_id: String::from("b"),
            content: String::from(r#"{"error":"unknown tool"}"#),
            is_error: Some(true),
            from: Origin::Decision,
        },
        CallResult {
            is_error: None,
            ..result("a", "text", Origin::Transcript)
        },
    ];
    let value = valid(&trajectory(&record, &info()));
    assert_eq!(
        value["steps"][2]["observation"]["results"],
        json!([
            {"source_call_id": "a", "content": "text", "extra": {"from": "transcript"}},
            {"source_call_id": "b", "content": "{\"error\":\"unknown tool\"}",
             "extra": {"from": "decision", "is_error": true}},
        ])
    );
}

#[test]
fn each_argument_becomes_an_object() {
    assert_eq!(
        arguments(&json!({"a": 1})),
        json!({"a": 1}).as_object().unwrap().clone()
    );
    let cases = [
        (json!(r#"{"path": "x"}"#), json!({"path": "x"})),
        (json!("[1, 2]"), json!({"value": [1, 2]})),
        (json!("not json {"), json!({"raw": "not json {"})),
        (json!(3), json!({"value": 3})),
        (json!(null), json!({"value": null})),
        (json!([true]), json!({"value": [true]})),
    ];
    for (given, wanted) in cases {
        assert_eq!(Value::Object(arguments(&given)), wanted, "{given}");
    }
    let mut record = record();
    record.turns[0].content = vec![call("c1", "list_files", json!("oops"))];
    let value = valid(&trajectory(&record, &info()));
    assert_eq!(
        value["steps"][2]["tool_calls"][0]["arguments"],
        json!({"raw": "oops"})
    );
}

#[test]
fn a_timestamp_is_iso_8601_with_an_offset() {
    let stamp = iso(Timestamp::from_microsecond(1_765_000_000_123_456).unwrap());
    assert_eq!(stamp, "2025-12-06T05:46:40.123456+00:00");
    let whole = iso(Timestamp::from_second(1_765_000_000).unwrap());
    assert_eq!(whole, "2025-12-06T05:46:40.000000+00:00");
    let value = valid(&trajectory(&record(), &info()));
    assert_eq!(value["steps"][0]["timestamp"], iso(time(0)));
    assert_eq!(value["steps"][3]["timestamp"], iso(time(20)));
}

#[test]
fn engine_messages_mid_op_become_their_own_steps() {
    let mut record = record();
    record.turns[1].before = vec![
        Before::User(Said {
            text: String::from("also check x"),
            at: Some(time(11)),
        }),
        Before::Notice(Said {
            text: String::from("[Context reset] soon"),
            at: Some(time(12)),
        }),
        Before::Reset {
            system: String::from("You are littleguy."),
            notes: Some(String::from("listed the files")),
            at: Some(time(13)),
        },
    ];
    let value = valid(&trajectory(&record, &info()));
    let steps = value["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 7);
    assert_eq!(steps[3]["source"], "user");
    assert_eq!(steps[3]["extra"], json!({"mid_op": true}));
    assert_eq!(steps[4]["source"], "system");
    assert_eq!(steps[4]["extra"], json!({"engine_notice": true}));
    assert_eq!(steps[5]["source"], "system");
    assert_eq!(
        steps[5]["extra"],
        json!({"context_management": {"type": "compaction", "boundary": "replace"}})
    );
    assert_eq!(
        steps[5]["observation"],
        json!({"results": [{"content": "listed the files", "extra": {"progress_notes": true}}]})
    );
    assert_eq!(steps[6]["source"], "agent");
    assert_eq!(steps[6]["step_id"], 7);
    // A reset with no notes has no observation.
    record.turns[1].before = vec![Before::Reset {
        system: String::new(),
        notes: None,
        at: None,
    }];
    let value = valid(&trajectory(&record, &info()));
    assert!(value["steps"][3].get("observation").is_none());
}

#[test]
fn a_system_prompt_from_an_earlier_op_is_copied_context() {
    let mut record = record();
    if let Some(system) = &mut record.system {
        system.copied = true;
    }
    let value = valid(&trajectory(&record, &info()));
    assert_eq!(value["steps"][0]["is_copied_context"], true);
    assert!(value.get("notes").is_none());
}

#[test]
fn a_record_with_parts_missing_says_so_and_still_has_a_step() {
    let empty = RunRecord {
        run_id: String::from("inc:s4"),
        ..RunRecord::default()
    };
    let value = valid(&trajectory(&empty, &Info::littleguy()));
    assert_eq!(
        value["steps"],
        json!([{"step_id": 1, "source": "system", "message": ""}])
    );
    assert_eq!(
        value["session_id"], "inc:s4",
        "the run id names the session"
    );
    let notes = value["notes"].as_str().unwrap();
    for part in ["system prompt", "message that started it", "model turn"] {
        assert!(notes.contains(part), "{notes}");
    }
    assert!(value["agent"].get("model_name").is_none());
}

#[test]
fn the_info_names_the_session_and_the_agent() {
    let mut info = info();
    info.session_id = Some(String::from("trial-7"));
    info.model_name = None;
    info.extra = Some(json!("not an object"));
    let value = valid(&trajectory(&record(), &info));
    assert_eq!(value["session_id"], "trial-7");
    assert_eq!(
        value["agent"]["model_name"], "openai:gpt-test",
        "the ledger names it"
    );
    assert_eq!(value["agent"]["extra"], json!({"value": "not an object"}));
    info.extra = Some(json!({"provider": "openai"}));
    let value = valid(&trajectory(&record(), &info));
    assert_eq!(value["agent"]["extra"], json!({"provider": "openai"}));
}

#[test]
fn the_checker_finds_each_broken_rule() {
    let good = serde_json::to_value(trajectory(&record(), &info())).unwrap();
    assert_eq!(check(&good), Vec::<String>::new());
    let broken = |change: &dyn Fn(&mut Value), wanted: &str| {
        let mut value = good.clone();
        change(&mut value);
        let errors = check(&value);
        assert!(
            errors.iter().any(|error| error.contains(wanted)),
            "{wanted}: {errors:?}"
        );
    };
    broken(&|v| v["steps"][1]["step_id"] = json!(5), "step_id is not 2");
    broken(
        &|v| v["steps"][1]["model_name"] = json!("m"),
        "only for an agent step",
    );
    broken(
        &|v| v["steps"][0]["tool_calls"] = json!([]),
        "only for an agent step",
    );
    broken(
        &|v| v["steps"][2]["surprise"] = json!(1),
        "unknown key surprise",
    );
    broken(&|v| v["surprise"] = json!(1), "unknown key surprise");
    broken(
        &|v| v["agent"]["surprise"] = json!(1),
        "unknown key surprise",
    );
    broken(
        &|v| v["steps"][2]["observation"]["results"][0]["source_call_id"] = json!("c9"),
        "names no tool call",
    );
    broken(
        &|v| v["steps"][2]["tool_calls"][0]["arguments"] = json!([]),
        "arguments is not an object",
    );
    broken(
        &|v| v["steps"][0]["timestamp"] = json!("yesterday"),
        "ISO 8601",
    );
    broken(
        &|v| v["steps"][2]["llm_call_count"] = json!(0),
        "no model call",
    );
    broken(&|v| v["steps"][2]["session"] = Value::Null, "is null");
    broken(
        &|v| v["schema_version"] = json!("ATIF-v2.0"),
        "not an ATIF version",
    );
    broken(&|v| v["steps"] = json!([]), "at least one step");
    broken(
        &|v| v["steps"][1]["source"] = json!("robot"),
        "source is not",
    );
    broken(
        &|v| v["steps"][1]["message"] = json!(1),
        "message is not a string",
    );
    broken(&|v| v["agent"]["version"] = json!(1), "agent.version");
    broken(
        &|v| v["final_metrics"]["total_steps"] = json!(-1),
        "not a valid number",
    );
    broken(
        &|v| v["steps"][2]["metrics"]["prompt_tokens"] = json!("1"),
        "not a valid number",
    );
    broken(&|v| v["extra"] = json!([]), "extra is not an object");
    broken(
        &|v| v["steps"][2]["tool_calls"][0]["function_name"] = json!(1),
        "function_name",
    );
    broken(
        &|v| v["steps"][2]["observation"]["results"] = json!({}),
        "results is not a list",
    );
    broken(&|v| *v = json!([]), "trajectory is not an object");
    // The serde types refuse an unknown key too.
    let mut value = good.clone();
    value["steps"][2]["metrics"]["surprise"] = json!(1);
    assert!(serde_json::from_value::<Trajectory>(value).is_err());
}

#[test]
fn write_makes_the_folder_and_a_whole_pretty_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir
        .path()
        .join("logs")
        .join("agent")
        .join("trajectory.json");
    let trajectory = trajectory(&record(), &info());
    write(&path, &trajectory).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.ends_with("}\n"));
    assert!(text.contains("\n  \"schema_version\": \"ATIF-v1.8\""));
    let back: Trajectory = serde_json::from_str(&text).unwrap();
    assert_eq!(back, trajectory);
    // A second write replaces the file and leaves no scratch file.
    let mut other = trajectory.clone();
    other.notes = Some(String::from("again"));
    write(&path, &other).unwrap();
    let back: Trajectory = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(back.notes.as_deref(), Some("again"));
    let names: Vec<_> = std::fs::read_dir(path.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(names, ["trajectory.json"]);
    // A path with no file name fails.
    assert!(write(Path::new("/"), &trajectory).is_err());
}
