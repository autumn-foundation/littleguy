use std::sync::Arc;

use autumn_harvest_agent::{AgentError, ErrorKind, FnTool, RunId, Tool, ToolContext, ToolEffect};
use tokio::sync::mpsc;

use super::*;
use crate::daemon::live::Piece;

fn ctx(call: &str) -> ToolContext {
    ctx_at(call, 0)
}

fn ctx_at(call: &str, step: u32) -> ToolContext {
    ToolContext {
        run_id: RunId::new("r"),
        call_id: call.to_owned(),
        session_id: None,
        step,
        workspace: None,
    }
}

fn echo() -> Arc<dyn Tool> {
    FnTool::new(
        "echo",
        "Echo the text.",
        serde_json::json!({"type": "object"}),
        |input| async move { Ok(input["text"].clone()) },
    )
    .effect(ToolEffect::Write)
    .shared()
}

fn broken() -> Arc<dyn Tool> {
    FnTool::new(
        "broken",
        "Always fails.",
        serde_json::json!({"type": "object"}),
        |_input| async move { Err(AgentError::new(ErrorKind::Tool, "no such file")) },
    )
    .shared()
}

fn watched_by(live: &Arc<Live>, tools: bool) -> mpsc::Receiver<Piece> {
    let (tx, rx) = mpsc::channel(8);
    if tools {
        live.watch_tools("m-1", tx, None);
    } else {
        live.watch("m-1", tx);
    }
    live.begin("m-1");
    live.expect("r");
    rx
}

fn tool_of(piece: Piece) -> ToolPiece {
    match piece {
        Piece::Tool(tool) => tool,
        other => panic!("not a tool piece: {other:?}"),
    }
}

#[tokio::test]
async fn a_call_sends_its_start_with_the_input_and_its_end_with_the_result() {
    let live = Arc::new(Live::default());
    let mut rx = watched_by(&live, true);
    let tool = Watched::wrap(echo(), &live);
    let out = tool
        .execute(serde_json::json!({"text": "hi"}), &ctx("c-1"))
        .await
        .unwrap();
    assert_eq!(out, serde_json::json!("hi"));
    let start = tool_of(rx.try_recv().unwrap());
    assert_eq!(start.call, "r:0:c-1");
    assert_eq!(start.tool, "echo");
    assert_eq!(start.effect, "write");
    assert_eq!(start.phase, ToolPhase::Start);
    assert_eq!(start.input.as_deref(), Some(r#"{"text":"hi"}"#));
    assert_eq!(start.output, None);
    let end = tool_of(rx.try_recv().unwrap());
    assert_eq!(end.phase, ToolPhase::Done);
    assert_eq!(end.output.as_deref(), Some("hi"));
    assert_eq!(end.input, None);
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn a_failed_call_ends_with_its_error() {
    let live = Arc::new(Live::default());
    let mut rx = watched_by(&live, true);
    let tool = Watched::wrap(broken(), &live);
    assert!(
        tool.execute(serde_json::json!({}), &ctx("c-2"))
            .await
            .is_err()
    );
    let _start = rx.try_recv().unwrap();
    let end = tool_of(rx.try_recv().unwrap());
    assert_eq!(end.phase, ToolPhase::Failed);
    assert!(end.output.unwrap().contains("no such file"));
}

#[tokio::test]
async fn a_reader_of_text_only_never_gets_a_tool_piece() {
    let live = Arc::new(Live::default());
    let mut rx = watched_by(&live, false);
    let tool = Watched::wrap(echo(), &live);
    tool.execute(serde_json::json!({"text": "hi"}), &ctx("c-3"))
        .await
        .unwrap();
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn a_call_of_another_run_goes_nowhere() {
    let live = Arc::new(Live::default());
    let mut rx = watched_by(&live, true);
    let tool = Watched::wrap(echo(), &live);
    let mut tick = ctx("c-4");
    tick.run_id = RunId::new("tick");
    tool.execute(serde_json::json!({"text": "hi"}), &tick)
        .await
        .unwrap();
    assert!(rx.try_recv().is_err());
}

#[test]
fn a_long_text_is_cut_with_a_mark_and_a_short_one_stays() {
    let long = "é".repeat(MAX_TOOL_PIECE_CHARS + 5);
    let cut_text = cut(&long);
    assert_eq!(cut_text.chars().count(), MAX_TOOL_PIECE_CHARS + 1);
    assert!(cut_text.ends_with('…'));
    assert_eq!(cut("short"), "short");
}

#[test]
fn the_wrapper_keeps_the_name_effect_and_labels_of_its_tool() {
    let live = Arc::new(Live::default());
    let inner = echo();
    let tool = Watched::wrap(Arc::clone(&inner), &live);
    assert_eq!(tool.name(), "echo");
    assert_eq!(tool.effect(), ToolEffect::Write);
    assert_eq!(tool.labels(), inner.labels());
    assert_eq!(tool.description(), inner.description());
    assert_eq!(tool.input_schema(), inner.input_schema());
}

#[tokio::test]
async fn a_reused_call_id_in_a_later_round_is_a_new_call() {
    let live = Arc::new(Live::default());
    let mut rx = watched_by(&live, true);
    let tool = Watched::wrap(echo(), &live);
    for step in [0, 1] {
        tool.execute(serde_json::json!({"text": "hi"}), &ctx_at("call_0", step))
            .await
            .unwrap();
    }
    let calls: Vec<String> = std::iter::from_fn(|| rx.try_recv().ok())
        .map(|piece| tool_of(piece).call)
        .collect();
    assert_eq!(
        calls,
        ["r:0:call_0", "r:0:call_0", "r:1:call_0", "r:1:call_0"]
    );
}
