//! Whether an op loaded a skill: the rules on a record, then a daemon.

use std::sync::Arc;

use autumn_harvest_agent::{
    AgentError, AgentModel, BoxFuture, ChatRequest, ChatResponse, ChatRole, ContentPart,
    LOAD_SKILL_TOOL, StopReason, TokenUsage,
};
use littleguy_core::{Config, OwnerName};
use littleguy_stores::skill_evals::LoadObservation::{self, NotSeen, Requested, Succeeded};
use serde_json::json;

use super::super::build::{CallResult, Origin, RunRecord, Turn};
use super::super::skill_load::{observe, skill_load};
use super::{call, record, result, turn};
use crate::daemon::Daemon;
use crate::protocol::{Request, Response};

const UID: u32 = 1000;

/// A `load_skill` call of `skill` with the id `id`.
fn load(id: &str, skill: &str) -> ContentPart {
    call(id, LOAD_SKILL_TOOL, json!({ "name": skill }))
}

/// A result of `id` from its activity that is an error.
fn refused(id: &str) -> CallResult {
    CallResult {
        is_error: Some(true),
        ..result(id, "{\"error\":\"no\"}", Origin::Activity)
    }
}

fn seen(turns: Vec<Turn>) -> LoadObservation {
    let record = RunRecord { turns, ..record() };
    observe(&record, "deploy")
}

fn ok(id: &str) -> CallResult {
    result(id, "1. Build.", Origin::Activity)
}

#[test]
fn a_load_that_gave_its_text_succeeded() {
    assert_eq!(
        seen(vec![turn(vec![load("a", "deploy")], vec![ok("a")])]),
        Succeeded
    );
}

#[test]
fn an_error_a_denial_or_a_missing_result_is_only_a_request() {
    let denied = CallResult {
        from: Origin::Decision,
        ..refused("a")
    };
    for results in [vec![refused("a")], vec![denied], Vec::new()] {
        assert_eq!(
            seen(vec![turn(vec![load("a", "deploy")], results)]),
            Requested
        );
    }
}

#[test]
fn a_result_that_the_activity_did_not_give_is_only_a_request() {
    for from in [Origin::Window, Origin::Transcript] {
        let found = result("a", "1. Build.", from);
        assert_eq!(
            seen(vec![turn(vec![load("a", "deploy")], vec![found])]),
            Requested
        );
    }
    let unsaid = CallResult {
        is_error: None,
        ..ok("a")
    };
    assert_eq!(
        seen(vec![turn(vec![load("a", "deploy")], vec![unsaid])]),
        Requested
    );
}

#[test]
fn another_skill_and_another_tool_are_not_seen() {
    let other = turn(vec![load("a", "deploy-site")], vec![ok("a")]);
    let tool = turn(
        vec![call("b", "read_note", json!({"name": "deploy"}))],
        vec![ok("b")],
    );
    let nameless = turn(
        vec![call("c", LOAD_SKILL_TOOL, json!("deploy"))],
        vec![ok("c")],
    );
    assert_eq!(seen(vec![other, tool, nameless]), NotSeen);
    assert_eq!(seen(Vec::new()), NotSeen);
}

/// A provider can count its call ids from zero in each turn.
#[test]
fn a_reused_id_joins_only_the_result_of_its_own_turn() {
    let asked = || turn(vec![load("call_0", "deploy")], vec![refused("call_0")]);
    let other = || turn(vec![load("call_0", "tag")], vec![ok("call_0")]);
    assert_eq!(seen(vec![asked(), other()]), Requested);
    assert_eq!(seen(vec![other(), asked()]), Requested);
}

#[test]
fn an_id_twice_in_one_turn_proves_nothing() {
    let calls = vec![load("a", "deploy"), load("a", "tag")];
    assert_eq!(
        seen(vec![turn(calls.clone(), vec![ok("a"), ok("a")])]),
        Requested
    );
    assert_eq!(seen(vec![turn(calls, vec![ok("a")])]), Requested);
    let one = vec![load("a", "deploy")];
    assert_eq!(
        seen(vec![turn(one, vec![ok("a"), refused("a")])]),
        Requested
    );
}

#[test]
fn one_success_wins_over_each_other_call() {
    let good = || turn(vec![load("a", "deploy")], vec![ok("a")]);
    let bad = || turn(vec![load("b", "deploy")], vec![refused("b")]);
    assert_eq!(seen(vec![bad(), good()]), Succeeded);
    assert_eq!(seen(vec![good(), bad()]), Succeeded);
}

/// Loads the skills `skills` in one turn, then answers.
#[derive(Debug)]
pub struct Loader {
    pub skills: Vec<&'static str>,
}

impl AgentModel for Loader {
    fn chat<'a>(
        &'a self,
        request: &'a ChatRequest,
    ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        let answered = littleguy_core::op_plan::before_tail(&request.messages)
            .last()
            .is_some_and(|message| message.role == ChatRole::Tool);
        let calls = !answered && !self.skills.is_empty();
        let content = if calls {
            self.skills
                .iter()
                .enumerate()
                .map(|(at, skill)| load(&format!("call_{at}"), skill))
                .collect()
        } else {
            vec![ContentPart::Text(String::from("done"))]
        };
        Box::pin(async move {
            Ok(ChatResponse {
                content,
                stop_reason: if calls {
                    StopReason::ToolUse
                } else {
                    StopReason::EndTurn
                },
                usage: TokenUsage::default(),
            })
        })
    }

    fn model_id(&self) -> Option<&str> {
        Some("test:loader")
    }

    fn cost_usd_micros(&self, _usage: &TokenUsage) -> Option<u64> {
        None
    }
}

/// Runs one op with the id `id` on a new database `db` whose skills folder
/// holds `deploy` and `tag`. The model loads `skills`.
pub async fn op(db: &std::path::Path, id: &str, skills: Vec<&'static str>) {
    let folder = tempfile::tempdir().unwrap();
    for name in ["deploy", "tag"] {
        crate::skills::write(folder.path(), name, "Ship it.", "1. Build.", "mark").unwrap();
    }
    let mut config = Config::for_owner(OwnerName::new("mark").unwrap());
    config.refine = Some(littleguy_core::RefineConfig::default());
    let mut daemon = Daemon::open(db, &config, Arc::new(Loader { skills }), UID, false)
        .unwrap()
        .with_skills_dir(folder.path().to_owned());
    daemon.tick().await.unwrap();
    let request = Request::Chat {
        message_id: id.to_owned(),
        text: String::from("Ship the site."),
    };
    let reply = daemon.handle_request(UID, request).await;
    // A response can hold an OAuth request, so no failure prints it.
    assert!(
        matches!(reply, Response::Reply { .. }),
        "the op gave no reply"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_history_of_a_daemon_says_what_its_op_loaded() {
    let dir = tempfile::tempdir().unwrap();
    for (at, (skills, wanted)) in [
        (vec!["tag", "deploy"], Succeeded),
        (vec!["tag"], NotSeen),
        (Vec::new(), NotSeen),
    ]
    .into_iter()
    .enumerate()
    {
        let db = dir.path().join(format!("{at}.db"));
        Box::pin(op(&db, "m-1", skills)).await;
        let found = skill_load(&db, "deploy", String::from("m-1")).unwrap();
        assert_eq!(found, wanted, "case {at}");
    }
    // A skill that the folder lacks gives an error to the model.
    let db = dir.path().join("missing.db");
    Box::pin(op(&db, "m-1", vec!["gone"])).await;
    let found = skill_load(&db, "gone", String::from("m-1")).unwrap();
    assert_eq!(found, Requested);
    // The op of another message, and a file that is no database.
    skill_load(&db, "gone", String::from("m-2")).unwrap_err();
    let bad = dir.path().join("bad.db");
    std::fs::write(&bad, "no database").unwrap();
    skill_load(&bad, "gone", String::from("m-1")).unwrap_err();
}
