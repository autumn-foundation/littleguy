//! The tests of the undo of `note` (ADR `a-note-takes-back-its-own-write`,
//! issue #476).

use std::sync::Arc;

use autumn_harvest_agent::reversibility::conformance::{SCENARIOS, check};
use autumn_harvest_agent::reversibility::{CompensationStatus, Fence, UndoToken, lint_tool};
use autumn_harvest_agent::{ErrorKind, RunId, Tool, ToolContext};
use littleguy_stores::SqliteStores;
use serde_json::{Value, json};

use super::NoteTool;

fn stores() -> Arc<SqliteStores> {
    Arc::new(SqliteStores::open_in_memory().unwrap())
}

/// The context of the call `call`, with the precondition that its capture
/// read.
async fn captured(tool: &NoteTool, input: &Value, call: &str) -> ToolContext {
    let mut ctx = ToolContext::new(RunId::new("run-1"), call.to_owned());
    let classified = tool.classify(input.clone(), &ctx).await.unwrap();
    assert_eq!(classified.fence(), Fence::VersionCas);
    ctx.precondition = classified.precondition().cloned();
    ctx
}

/// One captured call of `tool` with `input`, and its token.
async fn forward(tool: &NoteTool, input: Value, call: &str) -> (ToolContext, UndoToken) {
    let ctx = captured(tool, &input, call).await;
    let executed = tool.execute_effect(input, &ctx).await.unwrap();
    let token = executed.undo.clone().expect("a token");
    assert_eq!(executed.precondition_echo, ctx.precondition);
    (ctx, *token)
}

fn write(name: &str, text: &str) -> Value {
    json!({"action": "write", "name": name, "text": text})
}

fn text_of(stores: &SqliteStores, name: &str) -> Option<String> {
    stores.note(name).unwrap().map(|note| note.text)
}

/// The acceptance of issue #476: the kit of the engine runs each race
/// over a real store, with a write that cuts in inside the guarded write.
#[tokio::test]
async fn the_tool_passes_each_scenario_of_the_fence_kit() {
    let tool = NoteTool::new(stores(), None);
    let passed = check(&tool).await.unwrap();
    assert_eq!(passed.fence, Fence::VersionCas);
    assert_eq!(passed.scenarios, SCENARIOS.to_vec());
}

#[test]
fn the_startup_lint_finds_nothing() {
    let tool = NoteTool::new(stores(), None);
    assert_eq!(lint_tool(&tool), Vec::new());
}

#[tokio::test]
async fn an_undo_puts_the_old_text_back_once() {
    let stores = stores();
    stores.write_note("drinks", "green tea", 1).unwrap();
    let tool = NoteTool::new(Arc::clone(&stores), None);
    let (ctx, token) = forward(&tool, write("drinks", "coffee"), "c1").await;
    assert_eq!(token.key(), ctx.effect_key());
    assert_eq!(token.target().as_str(), "note:drinks");
    assert!(token.idempotent_inverse());
    assert!(token.valid_until().is_some());
    assert_eq!(text_of(&stores, "drinks").as_deref(), Some("coffee"));
    let status = tool.compensate(&token, &ctx).await.unwrap();
    assert_eq!(status, CompensationStatus::Restored);
    assert_eq!(text_of(&stores, "drinks").as_deref(), Some("green tea"));
    let again = tool.compensate(&token, &ctx).await.unwrap();
    assert_eq!(again, CompensationStatus::AlreadyRestored);
    assert_eq!(text_of(&stores, "drinks").as_deref(), Some("green tea"));
}

#[tokio::test]
async fn an_undo_after_another_write_conflicts_and_keeps_it() {
    let stores = stores();
    stores.write_note("drinks", "green tea", 1).unwrap();
    let tool = NoteTool::new(Arc::clone(&stores), None);
    let (ctx, token) = forward(&tool, write("drinks", "coffee"), "c1").await;
    stores.write_note("drinks", "water", 2).unwrap();
    let status = tool.compensate(&token, &ctx).await.unwrap();
    assert_eq!(status, CompensationStatus::Conflict);
    assert_eq!(text_of(&stores, "drinks").as_deref(), Some("water"));
}

/// The engine takes back two writes of one note, the newest first.
#[tokio::test]
async fn the_undo_of_two_writes_of_one_note_reaches_the_text_before_both() {
    let stores = stores();
    stores.write_note("drinks", "green tea", 1).unwrap();
    let tool = NoteTool::new(Arc::clone(&stores), None);
    let first = forward(&tool, write("drinks", "coffee"), "c1").await;
    let second = forward(&tool, write("drinks", "water"), "c2").await;
    for ((ctx, token), text) in [(&second, "coffee"), (&first, "green tea")] {
        let status = tool.compensate(token, ctx).await.unwrap();
        assert_eq!(status, CompensationStatus::Restored);
        assert_eq!(text_of(&stores, "drinks").as_deref(), Some(text));
    }
    let again = tool.compensate(&first.1, &first.0).await.unwrap();
    assert_eq!(again, CompensationStatus::AlreadyRestored);
    let late = tool.compensate(&second.1, &second.0).await.unwrap();
    assert_eq!(late, CompensationStatus::Conflict, "it moved on again");
    assert_eq!(text_of(&stores, "drinks").as_deref(), Some("green tea"));
}

/// Another write between the two undos still wins.
#[tokio::test]
async fn a_write_between_two_undos_stops_the_second() {
    let stores = stores();
    stores.write_note("drinks", "green tea", 1).unwrap();
    let tool = NoteTool::new(Arc::clone(&stores), None);
    let first = forward(&tool, write("drinks", "coffee"), "c1").await;
    let second = forward(&tool, write("drinks", "water"), "c2").await;
    tool.compensate(&second.1, &second.0).await.unwrap();
    stores.write_note("drinks", "juice", 2).unwrap();
    let status = tool.compensate(&first.1, &first.0).await.unwrap();
    assert_eq!(status, CompensationStatus::Conflict);
    assert_eq!(text_of(&stores, "drinks").as_deref(), Some("juice"));
}

#[tokio::test]
async fn an_undo_of_a_new_note_leaves_no_note() {
    let stores = stores();
    let tool = NoteTool::new(Arc::clone(&stores), None);
    let (ctx, token) = forward(&tool, write("todo", "Fix the links."), "c1").await;
    assert_eq!(text_of(&stores, "todo").as_deref(), Some("Fix the links."));
    let status = tool.compensate(&token, &ctx).await.unwrap();
    assert_eq!(status, CompensationStatus::Restored);
    assert_eq!(text_of(&stores, "todo"), None);
}

#[tokio::test]
async fn an_undo_of_a_delete_brings_the_note_back() {
    let stores = stores();
    stores.write_note("todo", "Fix the links.", 1).unwrap();
    let tool = NoteTool::new(Arc::clone(&stores), None);
    let delete = json!({"action": "delete", "name": "todo"});
    let (ctx, token) = forward(&tool, delete, "c1").await;
    assert_eq!(text_of(&stores, "todo"), None);
    let status = tool.compensate(&token, &ctx).await.unwrap();
    assert_eq!(status, CompensationStatus::Restored);
    assert_eq!(text_of(&stores, "todo").as_deref(), Some("Fix the links."));
}

/// A write that lands after its capture read the note fails, writes
/// nothing, and says so.
#[tokio::test]
async fn a_write_after_another_write_since_the_capture_is_refused() {
    let stores = stores();
    stores.write_note("todo", "one", 1).unwrap();
    let tool = NoteTool::new(Arc::clone(&stores), None);
    let input = write("todo", "two");
    let ctx = captured(&tool, &input, "c1").await;
    stores.write_note("todo", "outside", 2).unwrap();
    let error = tool.execute_effect(input, &ctx).await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Refused);
    assert!(error.message().contains("Read it again"), "{error}");
    assert_eq!(text_of(&stores, "todo").as_deref(), Some("outside"));
}

/// A call with no precondition, as in an op that does not opt in, writes
/// as before and keeps no token.
#[tokio::test]
async fn a_call_with_no_precondition_writes_with_no_token() {
    let stores = stores();
    let tool = NoteTool::new(Arc::clone(&stores), None);
    let ctx = ToolContext::new(RunId::new("run-1"), String::from("c1"));
    let executed = tool.execute_effect(write("todo", "x"), &ctx).await.unwrap();
    assert!(executed.undo.is_none());
    assert_eq!(executed.output["new"], true);
    assert_eq!(text_of(&stores, "todo").as_deref(), Some("x"));
}

/// A name too long for a target keeps its fence and its undo. The token
/// names it by a digest.
#[tokio::test]
async fn a_name_too_long_for_a_target_is_undone_too() {
    let stores = stores();
    let tool = NoteTool::new(Arc::clone(&stores), None);
    let long = "n".repeat(600);
    stores.write_note(&long, "one", 1).unwrap();
    let (ctx, token) = forward(&tool, write(&long, "two"), "c1").await;
    assert!(token.target().is_valid());
    assert_eq!(text_of(&stores, &long).as_deref(), Some("two"));
    let status = tool.compensate(&token, &ctx).await.unwrap();
    assert_eq!(status, CompensationStatus::Restored);
    assert_eq!(text_of(&stores, &long).as_deref(), Some("one"));
}

/// Two long names that differ only at the end have two targets, and so do
/// a long name and a note named after its target.
#[test]
fn each_name_has_its_own_target() {
    let long = "n".repeat(600);
    let digest = super::target_of(&long);
    assert_ne!(digest, super::target_of(&format!("{long}m")));
    assert_ne!(digest, super::target_of(digest.as_str()));
    assert_eq!(super::target_of(&"n".repeat(507)).as_str().len(), 512);
    assert!(super::target_of(&"n".repeat(508)).as_str().len() < 512);
}

/// A call that breaks a rule is captured as each other call, and its
/// refusal says that it changed nothing (issue #656). Any other kind reads
/// as an unknown outcome, and holds the next `note` call.
#[tokio::test]
async fn a_bad_call_is_captured_and_refused() {
    let stores = stores();
    let tool = NoteTool::new(Arc::clone(&stores), None);
    for (input, reason) in [
        (json!({"action": "write", "text": "x"}), "`name` is missing"),
        (json!({"action": "write", "name": 7, "text": "x"}), "`name`"),
        (write("  ", "x"), "is not empty"),
        (write("two\nlines", "x"), "is one line"),
        (write("\u{202e}txt.live", "x"), "is one line"),
        (json!({"action": "write", "name": "a"}), "`text` is missing"),
        (json!({"action": "burn", "name": "a"}), "no action `burn`"),
        (json!({"name": "a"}), "`action` is missing"),
        (json!({"action": "delete"}), "`name` is missing"),
    ] {
        let plain = ToolContext::new(RunId::new("run-1"), String::from("c1"));
        for ctx in [captured(&tool, &input, "c1").await, plain] {
            let error = tool.execute_effect(input.clone(), &ctx).await.unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Refused, "{input}: {error}");
            assert!(error.message().contains(reason), "{input}: {error}");
        }
    }
    assert_eq!(stores.notes().unwrap(), []);
}

/// The engine-level acceptance of issue #476. A run under `Enforce`
/// writes a note, then waits on the approval of a `pause`. A `tool_undo`
/// of the write arrives while it waits. After the approval, the note is
/// back, and the next model request ends with the undo note.
mod live_undo {
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    use autumn_harvest::jiff::{SignedDuration, Timestamp};
    use autumn_harvest_agent::reversibility::{
        CompensationStatus, Executed, Inverse, Reversibility, TargetRef, UNDO_NOTE_HEAD,
        UndoRequest, UndoToken, undo_signal,
    };
    use autumn_harvest_agent::{
        AgentError, AgentHarness, AgentModel, AgentTask, Approval, ChatMessage, ChatRequest,
        ChatResponse, ChatRole, ContentPart, RevMode, Rule, StopReason, TokenUsage, Tool,
        ToolContext, ToolEffect, ToolRules, model::BoxFuture, sqlite,
    };
    use autumn_harvest_sqlite::{RunState, SqliteRuntime};
    use littleguy_stores::SqliteStores;
    use serde_json::{Value, json};

    use super::super::NoteTool;

    /// A model that answers from a script and keeps each request.
    #[derive(Debug, Default)]
    struct Scripted {
        replies: Mutex<VecDeque<ChatResponse>>,
        requests: Mutex<Vec<ChatRequest>>,
    }

    impl AgentModel for Scripted {
        fn chat<'a>(
            &'a self,
            request: &'a ChatRequest,
        ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
            self.requests.lock().unwrap().push(request.clone());
            let reply = self.replies.lock().unwrap().pop_front().unwrap();
            Box::pin(std::future::ready(Ok(reply)))
        }
    }

    fn call(id: &str, name: &str, arguments: Value) -> ChatResponse {
        ChatResponse {
            content: vec![ContentPart::ToolCall {
                id: id.to_owned(),
                name: name.to_owned(),
                arguments,
            }],
            stop_reason: StopReason::ToolUse,
            usage: TokenUsage::new(1, 0),
        }
    }

    fn answer(text: &str) -> ChatResponse {
        ChatResponse {
            content: vec![ContentPart::Text(text.to_owned())],
            stop_reason: StopReason::EndTurn,
            usage: TokenUsage::new(1, 0),
        }
    }

    /// A call that a person approves, so the run waits while an undo
    /// arrives. An app tool cannot be confined, so only a compensable
    /// class keeps the unit of the note write open: any other call is a
    /// pivot, and an undo after it gives `unit_committed`.
    #[derive(Debug)]
    struct Pause;

    impl Tool for Pause {
        fn name(&self) -> &'static str {
            "pause"
        }

        fn description(&self) -> &'static str {
            "Wait for a person."
        }

        fn input_schema(&self) -> Value {
            json!({"type": "object"})
        }

        fn effect(&self) -> ToolEffect {
            ToolEffect::Internal
        }

        fn reversibility(&self) -> Reversibility {
            Reversibility::Clean
        }

        fn compensates(&self) -> bool {
            true
        }

        fn execute<'a>(
            &'a self,
            _input: Value,
            _ctx: &'a ToolContext,
        ) -> BoxFuture<'a, Result<Value, AgentError>> {
            Box::pin(std::future::ready(Ok(json!("resumed"))))
        }

        fn execute_effect<'a>(
            &'a self,
            _input: Value,
            ctx: &'a ToolContext,
        ) -> BoxFuture<'a, Result<Executed, AgentError>> {
            let target = TargetRef::new("pause").unwrap();
            let until = Timestamp::now() + SignedDuration::from_hours(1);
            let token =
                UndoToken::new(ctx.effect_key(), target, Inverse::Discard).with_valid_until(until);
            let executed = Executed::new(json!("resumed")).with_undo(token);
            Box::pin(std::future::ready(Ok(executed)))
        }

        fn compensate<'a>(
            &'a self,
            _token: &'a UndoToken,
            _ctx: &'a ToolContext,
        ) -> BoxFuture<'a, Result<CompensationStatus, AgentError>> {
            Box::pin(std::future::ready(Ok(CompensationStatus::Restored)))
        }
    }

    /// The text of the last message, when it is a user text.
    fn last_user_text(messages: &[ChatMessage]) -> Option<String> {
        let last = messages.last()?;
        if last.role != ChatRole::User {
            return None;
        }
        last.content.iter().find_map(|part| match part {
            ContentPart::Text(text) => Some(text.clone()),
            _ => None,
        })
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_undo_in_a_live_run_puts_the_note_back_before_the_next_turn() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("agent.db");
        let stores = Arc::new(SqliteStores::open_in_memory().unwrap());
        stores.write_note("drinks", "green tea", 1).unwrap();
        let model = Arc::new(Scripted::default());
        model.replies.lock().unwrap().extend([
            call(
                "n1",
                "note",
                json!({"action": "write", "name": "drinks", "text": "coffee"}),
            ),
            call("p1", "pause", json!({})),
            answer("done"),
        ]);
        let pause: Arc<dyn Tool> = Arc::new(Pause);
        let harness = AgentHarness::new(Arc::clone(&model) as Arc<dyn AgentModel>)
            .tool(Arc::new(NoteTool::new(Arc::clone(&stores), None)) as Arc<dyn Tool>)
            .tool(pause)
            .policy(Arc::new(ToolRules::new().tool("pause", Rule::Ask)))
            .reversibility_ceiling(RevMode::Enforce)
            .unwrap()
            .undo_source(Arc::new(sqlite::Sources::open(&db)));
        let mut rt = SqliteRuntime::open(&db).unwrap();
        sqlite::register(&mut rt, Arc::new(harness));
        let mut task = AgentTask::new("note what Mark drinks");
        task.reversibility = Some(RevMode::Enforce);
        let exec = sqlite::start(&mut rt, &task).unwrap();
        let mut sent = false;
        loop {
            let state = rt.run_until_blocked(exec).await.unwrap();
            let RunState::WaitingSignal(signal) = state else {
                assert!(matches!(state, RunState::Completed(_)), "{state:?}");
                break;
            };
            assert!(signal.starts_with("tool_approval:"), "{signal}");
            if !sent && signal.ends_with(":p1") {
                assert_eq!(
                    stores.note("drinks").unwrap().unwrap().text,
                    "coffee",
                    "the write landed before the pause"
                );
                let request = serde_json::to_value(UndoRequest::new()).unwrap();
                rt.send_signal(exec, &undo_signal(0, 0, "n1"), request)
                    .unwrap();
                sent = true;
            }
            sqlite::decide(&mut rt, exec, &signal, &Approval::Approve).unwrap();
        }
        assert!(sent, "the run waited on the approval of the pause");
        assert_eq!(stores.note("drinks").unwrap().unwrap().text, "green tea");
        let requests = model.requests.lock().unwrap().clone();
        assert_eq!(requests.len(), 3, "three turns ran");
        let note = last_user_text(&requests[2].messages).expect("a note before the third turn");
        assert!(note.starts_with(UNDO_NOTE_HEAD), "{note}");
        assert!(note.contains("n1"), "{note}");
    }
}
