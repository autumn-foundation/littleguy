use autumn_harvest_agent::ToolDefinition;
use serde_json::{Value, json};

use super::*;

/// A budget that never runs out.
const BIG: u64 = u64::MAX;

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
    assert_eq!(planned(&asked, PlanOps::All, BIG), None);
}

#[test]
fn after_a_tool_call_the_tail_asks_for_a_plan() {
    let asked = request(vec![
        ChatMessage::text(ChatRole::User, "fix the bug"),
        call("c1", "read_file", json!({})),
        result("c1"),
    ]);
    let out = planned(&asked, PlanOps::All, BIG).unwrap();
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
    let out = planned(&asked, PlanOps::All, BIG).unwrap();
    // The block before the refused call shows the second plan in full.
    let before = &out.messages[out.messages.len() - 4];
    assert!(first_text(before).unwrap().ends_with("- [doing] second"));
    // The refused call left it, so the tail says it stands.
    let second = Plan::from_input(&steps("second", "doing")).unwrap();
    assert_eq!(tail(&out), op_plan::unchanged(&second));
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
    let out = planned(&asked, PlanOps::All, BIG).unwrap();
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
    let save = planned(&request(messages.clone()), PlanOps::All, BIG).unwrap();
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
    assert_eq!(planned(&restored, PlanOps::All, BIG), None);
    messages.push(call("c2", "read_file", json!({})));
    messages.push(result("c2"));
    let out = planned(&request(messages), PlanOps::All, BIG).unwrap();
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
    assert_eq!(planned(&asked, PlanOps::All, BIG), None);
}

#[test]
fn project_ops_cover_ticks_and_project_calls_only() {
    let chat = request(vec![
        ChatMessage::text(ChatRole::User, "what is new?"),
        call("c1", "read_file", json!({})),
        result("c1"),
    ]);
    assert_eq!(planned(&chat, PlanOps::Project, BIG), None);
    assert!(planned(&chat, PlanOps::All, BIG).is_some());
    let coding = request(vec![
        ChatMessage::text(ChatRole::User, "fix it"),
        call("c1", "project_read", json!({})),
        result("c1"),
    ]);
    assert!(planned(&coding, PlanOps::Project, BIG).is_some());
    let tick = request(vec![
        ChatMessage::text(
            ChatRole::User,
            format!("{}\nlook around", crate::wake::HEARTBEAT_MARK),
        ),
        call("c1", "read_file", json!({})),
        result("c1"),
    ]);
    assert!(planned(&tick, PlanOps::Project, BIG).is_some());
}

#[test]
fn a_request_without_the_tool_stays() {
    let mut asked = request(vec![
        ChatMessage::text(ChatRole::User, "fix it"),
        call("c1", "read_file", json!({})),
        result("c1"),
    ]);
    asked.tools.retain(|tool| tool.name != UPDATE_PLAN_TOOL);
    assert_eq!(planned(&asked, PlanOps::All, BIG), None);
}

#[tokio::test]
async fn the_tool_checks_the_plan() {
    let tool = tool();
    let ctx = autumn_harvest_agent::ToolContext::new(autumn_harvest_agent::RunId::new("run"), "c1");
    let ok = tool.execute(steps("a", "todo"), &ctx).await.unwrap();
    assert_eq!(ok, json!({"ok": true, "steps": 1}));
    for bad in [json!({}), json!({"steps": []}), steps("a", "pending")] {
        let error = tool.execute(bad, &ctx).await.unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Refused);
    }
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
    let first = planned(&request(history.clone()), PlanOps::All, BIG).unwrap();
    // The model answers with a plan; the engine keeps only the call.
    history.push(call("c2", UPDATE_PLAN_TOOL, steps("fix", "doing")));
    history.push(result("c2"));
    let second = planned(&request(history.clone()), PlanOps::All, BIG).unwrap();
    // The second request starts with the exact messages of the first.
    assert_eq!(second.messages[..first.messages.len()], first.messages[..]);
    assert!(tail(&second).ends_with("- [doing] fix"));
    // A third round keeps both earlier blocks in place.
    history.push(call("c3", "read_file", json!({})));
    history.push(result("c3"));
    let third = planned(&request(history), PlanOps::All, BIG).unwrap();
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
    assert!(planned(&coding, PlanOps::Project, BIG).is_some());
    let twice = request(vec![
        ChatMessage::text(ChatRole::User, "fix it"),
        call(
            "c1",
            EXECUTE_TOOL,
            json!({"name": EXECUTE_TOOL, "arguments": {
                "name": "project_read",
                "arguments": {"project": "app", "path": "a.rs"},
            }}),
        ),
        result("c1"),
    ]);
    assert!(planned(&twice, PlanOps::Project, BIG).is_some());
    let planning = request(vec![
        ChatMessage::text(ChatRole::User, "fix it"),
        call(
            "c1",
            EXECUTE_TOOL,
            json!({"name": UPDATE_PLAN_TOOL, "arguments": steps("via catalog", "doing")}),
        ),
        result("c1"),
    ]);
    let out = planned(&planning, PlanOps::All, BIG).unwrap();
    assert!(tail(&out).ends_with("- [doing] via catalog"));
}

#[test]
fn a_plan_that_did_not_change_shows_in_one_line() {
    let history = vec![
        ChatMessage::text(ChatRole::User, "fix the bug"),
        call("c1", UPDATE_PLAN_TOOL, steps("fix", "doing")),
        result("c1"),
        call("c2", "read_file", json!({})),
        result("c2"),
    ];
    let out = planned(&request(history), PlanOps::All, BIG).unwrap();
    let plan = Plan::from_input(&steps("fix", "doing")).unwrap();
    // The block before the second call shows the plan in full.
    assert!(out.messages.iter().any(|message| {
        first_text(message).is_some_and(|text| text == op_plan::block(Some(&plan)))
    }));
    // The tail block says only that the plan stands.
    assert_eq!(tail(&out), op_plan::unchanged(&plan));
}

#[test]
fn the_blocks_stop_at_the_block_room() {
    let mut history = vec![ChatMessage::text(ChatRole::User, "fix the bug")];
    for round in 0..200 {
        let id = format!("c{round}");
        let status = if round % 2 == 0 { "todo" } else { "doing" };
        history.push(call(&id, UPDATE_PLAN_TOOL, steps("fix", status)));
        history.push(result(&id));
    }
    let spent = |budget| {
        planned(&request(history.clone()), PlanOps::All, budget).map_or(0, |out| {
            out.messages
                .iter()
                .filter(|message| op_plan::is_block_message(message))
                .filter_map(first_text)
                .map(str::len)
                .sum::<usize>()
        })
    };
    // The blocks take 2,000 bytes at most, and leave the hint room free.
    let budget = op_plan::SAVE_HINT_ROOM + 2_000;
    assert!(spent(budget) > 0);
    assert!(u64::try_from(spent(budget)).unwrap() <= op_plan::block_room(budget));
    // A budget within the hint room leaves no room for a block.
    assert_eq!(spent(op_plan::SAVE_HINT_ROOM), 0);
    assert_eq!(planned(&request(history.clone()), PlanOps::All, 0), None);
}

#[test]
fn a_save_hint_counts_against_the_budget() {
    let messages = vec![
        ChatMessage::text(ChatRole::User, "fix the bug"),
        call("c1", UPDATE_PLAN_TOOL, steps("fix", "doing")),
        result("c1"),
        ChatMessage::text(ChatRole::User, RESET_NOTICE),
    ];
    let plan = Plan::from_input(&steps("fix", "doing")).unwrap();
    let hint = op_plan::save_hint(&plan).len();
    // Room for the hint alone: the notice gets it and no block shows.
    let tight = u64::try_from(hint).unwrap();
    let out = planned(&request(messages), PlanOps::All, tight).unwrap();
    assert_eq!(out.messages.last().unwrap().content.len(), 2);
    assert!(!out.messages.iter().any(op_plan::is_block_message));
}

#[test]
fn a_project_tool_without_the_prefix_counts_as_project_work() {
    for name in ["propose_branch", "open_pr"] {
        let direct = request(vec![
            ChatMessage::text(ChatRole::User, "publish it"),
            call("c1", name, json!({"project": "app"})),
            result("c1"),
        ]);
        assert!(planned(&direct, PlanOps::Project, BIG).is_some(), "{name}");
        let behind = request(vec![
            ChatMessage::text(ChatRole::User, "publish it"),
            call(
                "c1",
                EXECUTE_TOOL,
                json!({"name": name, "arguments": {"project": "app"}}),
            ),
            result("c1"),
        ]);
        assert!(planned(&behind, PlanOps::Project, BIG).is_some(), "{name}");
    }
    assert!(!is_project_tool("read_file"));
}

/// An op of `rounds` plan updates. Each update changes the plan, so each
/// block shows the plan in full.
fn long_op(rounds: usize, text: &str) -> Vec<ChatMessage> {
    let mut history = vec![ChatMessage::text(ChatRole::User, "fix the bug")];
    for round in 0..rounds {
        let id = format!("c{round}");
        let status = if round % 2 == 0 { "todo" } else { "doing" };
        history.push(call(&id, UPDATE_PLAN_TOOL, steps(text, status)));
        history.push(result(&id));
    }
    history
}

#[test]
fn a_long_op_still_gets_the_save_hint() {
    // Issue 326: the earlier blocks spend the block share, but the save
    // hint of the newest plan still fits.
    let text = "x".repeat(1_000);
    let history = long_op(200, &text);
    let budget = op_plan::budget(200_000);
    let prior = planned(&request(history.clone()), PlanOps::All, budget).unwrap();
    let blocks = prior
        .messages
        .iter()
        .filter(|message| op_plan::is_block_message(message))
        .count();
    assert!(blocks < 200, "the blocks run out");
    let mut saving = history;
    saving.push(ChatMessage::text(ChatRole::User, RESET_NOTICE));
    let save = planned(&request(saving), PlanOps::All, budget).unwrap();
    let newest = Plan::from_input(&steps(&text, "doing")).unwrap();
    let (notice, before) = save.messages.split_last().unwrap();
    assert_eq!(
        notice.content.get(1),
        Some(&ContentPart::Text(op_plan::save_hint(&newest)))
    );
    // The save turn keeps the exact bytes of the request before it.
    assert_eq!(before, op_plan::before_tail(&prior.messages));
}

proptest::proptest! {
    /// Whatever the earlier blocks spent, a save turn gets the hint of the
    /// newest plan when the hint fits in the room that the blocks leave.
    #[test]
    fn the_save_hint_survives_any_op(
        lens in proptest::collection::vec(1..=4_086usize, 1..60),
        cap in proptest::prop_oneof![0..12_000u64, 0..400_000u64],
    ) {
        let mut history = vec![ChatMessage::text(ChatRole::User, "fix the bug")];
        for (round, len) in lens.iter().enumerate() {
            let id = format!("c{round}");
            history.push(call(&id, UPDATE_PLAN_TOOL, steps(&"x".repeat(*len), "doing")));
            history.push(result(&id));
        }
        history.push(ChatMessage::text(ChatRole::User, RESET_NOTICE));
        let budget = op_plan::budget(cap);
        let newest = Plan::from_input(&steps(&"x".repeat(*lens.last().unwrap()), "doing")).unwrap();
        let hint = op_plan::save_hint(&newest);
        let room = budget - op_plan::block_room(budget);
        let shown = planned(&request(history), PlanOps::All, budget)
            .and_then(|out| out.messages.last().and_then(|notice| notice.content.get(1).cloned()));
        let fits = u64::try_from(hint.len()).unwrap() <= room;
        proptest::prop_assert_eq!(shown, fits.then_some(ContentPart::Text(hint)));
        // On a cap that holds twice the share and the hint, it always fits.
        if cap / 2 >= op_plan::share(cap) + op_plan::SAVE_HINT_ROOM {
            proptest::prop_assert!(fits);
        }
    }
}

/// The description asks for the update beside another call, as the block
/// does. A turn that only updates the plan sends the whole request again.
#[test]
fn the_tool_asks_for_no_turn_of_its_own() {
    let tool = tool();
    let text = tool.description();
    assert!(
        text.contains("in the same turn as the next tool call"),
        "{text}"
    );
    assert!(text.contains("needs no last update"), "{text}");
}
