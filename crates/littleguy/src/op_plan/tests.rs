use autumn_harvest_agent::ToolDefinition;
use serde_json::{Value, json};

use super::*;

fn offered() -> Vec<ToolDefinition> {
    [UPDATE_PLAN_TOOL, "read_file", "project_read"]
        .into_iter()
        .map(|name| ToolDefinition {
            name: name.into(),
            description: String::new(),
            input_schema: json!({"type": "object"}),
        })
        .collect()
}

fn request(messages: Vec<ChatMessage>) -> ChatRequest {
    ChatRequest {
        messages,
        tools: offered(),
        max_tokens: None,
        temperature: None,
        draw: None,
    }
}

fn call(id: &str, name: &str, arguments: Value) -> ChatMessage {
    ChatMessage {
        role: ChatRole::Assistant,
        content: vec![ContentPart::ToolCall {
            id: id.into(),
            name: name.into(),
            arguments,
        }],
    }
}

fn result(id: &str) -> ChatMessage {
    ChatMessage {
        role: ChatRole::Tool,
        content: vec![ContentPart::ToolResult {
            tool_call_id: id.into(),
            content: "{}".into(),
        }],
    }
}

fn steps(text: &str, status: &str) -> Value {
    json!({"steps": [{"step": text, "status": status}]})
}

fn tail(request: &ChatRequest) -> &str {
    first_text(request.messages.last().unwrap()).unwrap()
}

#[test]
fn an_op_with_no_tool_call_sees_no_block() {
    let asked = request(vec![
        ChatMessage::text(ChatRole::System, "sys"),
        ChatMessage::text(ChatRole::User, "hi"),
    ]);
    assert_eq!(planned(&asked, PlanOps::All), None);
}

#[test]
fn after_a_tool_call_the_tail_asks_for_a_plan() {
    let asked = request(vec![
        ChatMessage::text(ChatRole::User, "fix the bug"),
        call("c1", "read_file", json!({})),
        result("c1"),
    ]);
    let out = planned(&asked, PlanOps::All).unwrap();
    assert_eq!(out.messages.len(), asked.messages.len() + 1);
    assert_eq!(tail(&out), op_plan::block(None));
    assert_eq!(out.messages[..asked.messages.len()], asked.messages[..]);
}

#[test]
fn the_newest_valid_plan_of_the_op_shows() {
    let asked = request(vec![
        ChatMessage::text(ChatRole::User, "fix the bug"),
        call("c1", UPDATE_PLAN_TOOL, steps("first", "doing")),
        result("c1"),
        call("c2", UPDATE_PLAN_TOOL, steps("second", "doing")),
        result("c2"),
        // A refused call changes no plan.
        call("c3", UPDATE_PLAN_TOOL, json!({"steps": []})),
        result("c3"),
    ]);
    let out = planned(&asked, PlanOps::All).unwrap();
    assert!(tail(&out).ends_with("- [doing] second"));
}

#[test]
fn a_plan_of_an_earlier_op_does_not_show() {
    let asked = request(vec![
        ChatMessage::text(ChatRole::User, "first task"),
        call("c1", UPDATE_PLAN_TOOL, steps("old", "done")),
        result("c1"),
        ChatMessage::text(ChatRole::Assistant, "Done."),
        ChatMessage::text(ChatRole::User, "second task"),
        call("c2", "read_file", json!({})),
        result("c2"),
    ]);
    let out = planned(&asked, PlanOps::All).unwrap();
    assert_eq!(tail(&out), op_plan::block(None));
}

#[test]
fn the_save_turn_keeps_the_plan_and_the_reset_reads_it_back() {
    let mut messages = vec![
        ChatMessage::text(ChatRole::User, "fix the bug"),
        call("c1", UPDATE_PLAN_TOOL, steps("keep me", "doing")),
        result("c1"),
        ChatMessage::text(ChatRole::User, RESET_NOTICE),
    ];
    let save = planned(&request(messages.clone()), PlanOps::All).unwrap();
    let hint = &save.messages.last().unwrap().content[1];
    let ContentPart::Text(hint) = hint else {
        panic!("the hint is text");
    };
    assert_eq!(save.messages.len(), messages.len(), "no extra message");
    // The model copies the hint into its notes; the reset restores them.
    messages = vec![
        ChatMessage::text(ChatRole::User, "fix the bug"),
        call(
            RESTORED_CALL_ID,
            SAVE_PROGRESS_TOOL,
            json!({"notes": format!("Found it.\n{hint}")}),
        ),
        result(RESTORED_CALL_ID),
    ];
    let restored = request(messages.clone());
    // Restored notes alone are not a tool call of the op.
    assert_eq!(planned(&restored, PlanOps::All), None);
    messages.push(call("c2", "read_file", json!({})));
    messages.push(result("c2"));
    let out = planned(&request(messages), PlanOps::All).unwrap();
    assert!(tail(&out).ends_with("- [doing] keep me"));
}

#[test]
fn a_save_turn_with_no_plan_stays() {
    let asked = request(vec![
        ChatMessage::text(ChatRole::User, "fix the bug"),
        call("c1", "read_file", json!({})),
        result("c1"),
        ChatMessage::text(ChatRole::User, RESET_NOTICE),
    ]);
    assert_eq!(planned(&asked, PlanOps::All), None);
}

#[test]
fn project_ops_cover_ticks_and_project_calls_only() {
    let chat = request(vec![
        ChatMessage::text(ChatRole::User, "what is new?"),
        call("c1", "read_file", json!({})),
        result("c1"),
    ]);
    assert_eq!(planned(&chat, PlanOps::Project), None);
    assert!(planned(&chat, PlanOps::All).is_some());
    let coding = request(vec![
        ChatMessage::text(ChatRole::User, "fix it"),
        call("c1", "project_read", json!({})),
        result("c1"),
    ]);
    assert!(planned(&coding, PlanOps::Project).is_some());
    let tick = request(vec![
        ChatMessage::text(
            ChatRole::User,
            format!("{}\nlook around", crate::wake::HEARTBEAT_MARK),
        ),
        call("c1", "read_file", json!({})),
        result("c1"),
    ]);
    assert!(planned(&tick, PlanOps::Project).is_some());
}

#[test]
fn a_request_without_the_tool_stays() {
    let mut asked = request(vec![
        ChatMessage::text(ChatRole::User, "fix it"),
        call("c1", "read_file", json!({})),
        result("c1"),
    ]);
    asked.tools.retain(|tool| tool.name != UPDATE_PLAN_TOOL);
    assert_eq!(planned(&asked, PlanOps::All), None);
}

#[tokio::test]
async fn the_tool_checks_the_plan() {
    let tool = tool();
    let ctx = autumn_harvest_agent::ToolContext {
        run_id: autumn_harvest_agent::RunId::new("run"),
        call_id: "c1".into(),
        session_id: None,
        step: 0,
        workspace: None,
    };
    let ok = tool.execute(steps("a", "todo"), &ctx).await.unwrap();
    assert_eq!(ok, json!({"ok": true, "steps": 1}));
    let refused = tool.execute(json!({"steps": []}), &ctx).await;
    assert!(refused.is_err());
    assert_eq!(tool.effect(), ToolEffect::ReadOnly);
}

#[test]
fn each_earlier_block_stands_before_its_answer() {
    // The first request after a tool call ends with the ask.
    let mut history = vec![
        ChatMessage::text(ChatRole::User, "fix the bug"),
        call("c1", "read_file", json!({})),
        result("c1"),
    ];
    let first = planned(&request(history.clone()), PlanOps::All).unwrap();
    // The model answers with a plan; the engine keeps only the call.
    history.push(call("c2", UPDATE_PLAN_TOOL, steps("fix", "doing")));
    history.push(result("c2"));
    let second = planned(&request(history.clone()), PlanOps::All).unwrap();
    // The second request starts with the exact messages of the first.
    assert_eq!(second.messages[..first.messages.len()], first.messages[..]);
    assert!(tail(&second).ends_with("- [doing] fix"));
    // A third round keeps both earlier blocks in place.
    history.push(call("c3", "read_file", json!({})));
    history.push(result("c3"));
    let third = planned(&request(history), PlanOps::All).unwrap();
    assert_eq!(third.messages[..second.messages.len()], second.messages[..]);
    let blocks = third
        .messages
        .iter()
        .filter(|message| op_plan::is_block_message(message))
        .count();
    assert_eq!(blocks, 3);
}

#[test]
fn a_catalog_call_counts_by_the_name_of_its_tool() {
    let coding = request(vec![
        ChatMessage::text(ChatRole::User, "fix it"),
        call(
            "c1",
            EXECUTE_TOOL,
            json!({"name": "project_read", "arguments": {"project": "app", "path": "a.rs"}}),
        ),
        result("c1"),
    ]);
    assert!(planned(&coding, PlanOps::Project).is_some());
    let planning = request(vec![
        ChatMessage::text(ChatRole::User, "fix it"),
        call(
            "c1",
            EXECUTE_TOOL,
            json!({"name": UPDATE_PLAN_TOOL, "arguments": steps("via catalog", "doing")}),
        ),
        result("c1"),
    ]);
    let out = planned(&planning, PlanOps::All).unwrap();
    assert!(tail(&out).ends_with("- [doing] via catalog"));
}
