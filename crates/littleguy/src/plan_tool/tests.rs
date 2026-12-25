//! The tests of the undo of `plan` (ADR `a-plan-write-takes-back-itself`).

use std::sync::Arc;

use autumn_harvest_agent::reversibility::{CompensationStatus, UndoToken, lint_tool};
use autumn_harvest_agent::{ErrorKind, RunId, Tool, ToolContext};
use littleguy_stores::SqliteStores;
use littleguy_stores::plans::Plans;
use serde_json::{Value, json};

use super::tool;

struct Rig {
    stores: Arc<SqliteStores>,
    tool: Arc<dyn Tool>,
}

impl Rig {
    fn new() -> Self {
        let stores = Arc::new(SqliteStores::open_in_memory().unwrap());
        let tool = tool(&stores);
        Self { stores, tool }
    }

    fn plans(&self) -> Plans {
        self.stores.plans().unwrap()
    }

    /// One call, with its answer and its token.
    async fn run(&self, input: Value, call: &str) -> (Value, UndoToken) {
        let executed = self.tool.execute_effect(input, &ctx(call)).await.unwrap();
        (executed.output, *executed.undo.expect("a token"))
    }

    async fn undo(&self, token: &UndoToken) -> CompensationStatus {
        self.tool.compensate(token, &ctx("undo")).await.unwrap()
    }
}

fn ctx(call: &str) -> ToolContext {
    ToolContext::new(RunId::new("run-1"), call.to_owned())
}

fn add_idea() -> Value {
    json!({"action": "add_idea", "title": "Secret title", "body": "why"})
}

/// Each action gives a token, and the tokens take the op back, the newest
/// first.
#[tokio::test]
async fn an_undo_of_each_action_leaves_the_plans_as_they_were() {
    let rig = Rig::new();
    let goal = rig
        .stores
        .propose_goal("g", "Watch", "w", Some(3600), None, 0)
        .unwrap();
    rig.stores.accept_goal(goal, 0).unwrap();
    let mut before = vec![rig.plans()];
    let mut tokens = Vec::new();
    for (n, input) in [
        add_idea(),
        json!({"action": "research_idea", "idea": 1, "note": "Secret note"}),
        json!({"action": "propose_goal", "title": "Secret goal", "why": "w", "from_idea": 1}),
        json!({"action": "add_idea", "title": "Other", "body": "why"}),
        json!({"action": "conclude_idea", "idea": 2, "note": "Secret answer"}),
        json!({"action": "goal_progress", "goal": goal, "note": "Secret step"}),
        json!({"action": "goal_progress", "goal": goal, "note": "End", "finished": true}),
    ]
    .into_iter()
    .enumerate()
    {
        let call = format!("c{n}");
        let first = rig.run(input.clone(), &call).await;
        assert_eq!(first.1.key(), ctx(&call).effect_key());
        assert!(first.1.idempotent_inverse());
        let kept = serde_json::to_string(&first.1).unwrap();
        assert!(!kept.contains("Secret"), "a token holds no text: {kept}");
        // A restart can start the call again after it landed (issue #474).
        let after = rig.plans();
        assert_eq!(rig.run(input, &call).await, first);
        assert_eq!(rig.plans(), after);
        tokens.push(first.1);
        before.push(after);
    }
    before.pop();
    for (token, was) in tokens.iter().zip(&before).rev() {
        assert_eq!(rig.undo(token).await, CompensationStatus::Restored);
        assert_eq!(&rig.plans(), was);
        assert_eq!(rig.undo(token).await, CompensationStatus::AlreadyRestored);
    }
}

#[tokio::test]
async fn an_undo_after_the_owner_accepted_conflicts() {
    let rig = Rig::new();
    let input = json!({"action": "propose_goal", "title": "Go", "why": "w"});
    let (answer, token) = rig.run(input, "c0").await;
    let goal = answer["goal"].as_i64().unwrap();
    rig.stores.accept_goal(goal, 0).unwrap();
    assert_eq!(rig.undo(&token).await, CompensationStatus::Conflict);
    assert_eq!(rig.plans().goals.len(), 1);
}

/// Each mistake of the model is a refusal, so `enforce` knows that nothing
/// happened and keeps its trust in the tool. #656 shows the cost of any
/// other kind.
#[tokio::test]
async fn a_bad_call_is_a_refusal_that_changed_nothing() {
    let rig = Rig::new();
    for (input, says) in [
        (json!({}), "action"),
        (json!({"action": "drop_goal"}), "add_idea, research_idea"),
        (json!({"action": "add_idea", "title": "T"}), "body"),
        (
            json!({"action": "add_idea", "title": " ", "body": "b"}),
            "empty",
        ),
        (
            json!({"action": "research_idea", "idea": "1", "note": "n"}),
            "idea",
        ),
        (
            json!({"action": "conclude_idea", "idea": 9, "note": "n"}),
            "not open",
        ),
        (
            json!({"action": "goal_progress", "goal": 9, "note": "n"}),
            "not active",
        ),
        (
            json!({"action": "goal_progress", "goal": 9, "note": "n", "finished": "yes"}),
            "finished",
        ),
    ] {
        let shown = input.to_string();
        let error = rig
            .tool
            .execute_effect(input, &ctx("c0"))
            .await
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Refused, "{shown}: {error}");
        assert!(error.message().contains(says), "{shown}: {error}");
    }
    assert_eq!(rig.plans(), Plans::default());
}

#[test]
fn the_startup_lint_finds_nothing() {
    assert_eq!(lint_tool(Rig::new().tool.as_ref()), Vec::new());
}
