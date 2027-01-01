use std::sync::Arc;

use autumn_harvest_agent::{
    AgentError, BoxFuture, ErrorKind, FnTool, RunId, Tool, ToolContext, ToolEffect,
};
use tokio::sync::mpsc;

use super::*;
use crate::daemon::live::{Piece, STOPPED};

fn ctx(call: &str) -> ToolContext {
    ctx_at(call, 0)
}

fn ctx_at(call: &str, step: u32) -> ToolContext {
    ToolContext {
        step,
        ..ToolContext::new(RunId::new("r"), call.to_owned())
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
        live.watch("m-1", tx, false);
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
    assert_eq!(start.call, littleguy_core::call_key(&ctx("c-1")));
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

/// A call that the engine drops in the middle does not stay as the one that
/// runs now.
#[cfg(feature = "thread-steps")]
#[tokio::test]
async fn a_call_that_is_dropped_no_longer_runs() {
    let live = Arc::new(Live::default());
    let slow = FnTool::new("slow", "", serde_json::json!({}), |_| {
        std::future::pending::<Result<serde_json::Value, AgentError>>()
    })
    .shared();
    let tool = Watched::wrap(slow, &live);
    let ctx = ctx("c-1");
    let mut call = tool.execute(serde_json::json!({"path": "a.md"}), &ctx);
    assert_eq!(live.step_now(), None);
    assert!(one_poll(&mut call).await.is_none());
    assert_eq!(live.step_now().unwrap().about, "Using slow: a.md");
    drop(call);
    assert_eq!(live.step_now(), None);
}

/// One poll of `call`: `None` while it runs.
#[cfg(feature = "thread-steps")]
async fn one_poll<T: Send>(call: &mut autumn_harvest_agent::BoxFuture<'_, T>) -> Option<T> {
    tokio::time::timeout(std::time::Duration::ZERO, call)
        .await
        .ok()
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

/// ADR `the-chat-says-what-it-does`: a chat page learns what a call does
/// and how it ends. No argument and no result goes on its wire.
#[tokio::test]
async fn a_chat_page_learns_what_a_call_does_and_not_its_arguments() {
    let live = Arc::new(Live::default());
    let (tx, mut rx) = mpsc::channel(8);
    live.watch("m-1", tx, true);
    live.begin("m-1");
    live.expect("r");
    let input = serde_json::json!({"text": "hi", "path": "a.md"});
    Watched::wrap(echo(), &live)
        .execute(input, &ctx("c-1"))
        .await
        .unwrap();
    assert!(
        Watched::wrap(broken(), &live)
            .execute(serde_json::json!({}), &ctx("c-2"))
            .await
            .is_err()
    );
    let pieces: Vec<ToolPiece> = std::iter::from_fn(|| rx.try_recv().ok())
        .map(tool_of)
        .collect();
    let seen: Vec<(ToolPhase, Option<&str>)> = pieces
        .iter()
        .map(|piece| (piece.phase, piece.about.as_deref()))
        .collect();
    assert_eq!(
        seen,
        [
            (ToolPhase::Start, Some("Using echo: a.md")),
            (ToolPhase::Done, None),
            (ToolPhase::Start, Some("Using broken")),
            (ToolPhase::Failed, None),
        ]
    );
    assert!(
        pieces
            .iter()
            .all(|piece| piece.input.is_none() && piece.output.is_none())
    );
    // A page is no editor, so the editor tools refuse its op.
    assert!(!live.sent_by_editor("r"));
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
    let (first, second) = (
        littleguy_core::call_key(&ctx_at("call_0", 0)),
        littleguy_core::call_key(&ctx_at("call_0", 1)),
    );
    assert_ne!(first, second);
    assert_eq!(calls, [first.clone(), first, second.clone(), second]);
}

/// A tool whose effect call returns an undo token.
#[derive(Debug)]
struct Undoable;

impl Tool for Undoable {
    fn name(&self) -> &'static str {
        "undoable"
    }

    fn description(&self) -> &'static str {
        "Takes back its own write."
    }

    fn input_schema(&self) -> serde_json::Value {
        serde_json::json!({"type": "object"})
    }

    fn execute<'a>(
        &'a self,
        _input: serde_json::Value,
        _ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<serde_json::Value, AgentError>> {
        Box::pin(async { Ok(serde_json::json!("plain")) })
    }

    fn execute_effect<'a>(
        &'a self,
        _input: serde_json::Value,
        ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<Executed, AgentError>> {
        let target = autumn_harvest_agent::reversibility::TargetRef::new("t").unwrap_or_default();
        let token = UndoToken::new(
            ctx.effect_key(),
            target,
            autumn_harvest_agent::reversibility::Inverse::Discard,
        );
        Box::pin(async move { Ok(Executed::new(serde_json::json!("wrote")).with_undo(token)) })
    }

    fn compensate<'a>(
        &'a self,
        _token: &'a UndoToken,
        _ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<CompensationStatus, AgentError>> {
        Box::pin(async { Ok(CompensationStatus::Restored) })
    }
}

#[tokio::test]
async fn an_effect_call_sends_its_pieces_and_keeps_its_token() {
    let live = Arc::new(Live::default());
    let mut rx = watched_by(&live, true);
    let tool = Watched::wrap(Arc::new(Undoable), &live);
    let ctx = ctx("c-1");
    let executed = tool
        .execute_effect(serde_json::json!({"text": "hi"}), &ctx)
        .await
        .unwrap();
    assert!(executed.undo.is_some());
    let start = tool_of(rx.try_recv().unwrap());
    assert_eq!(start.phase, ToolPhase::Start);
    assert_eq!(start.input.as_deref(), Some(r#"{"text":"hi"}"#));
    let end = tool_of(rx.try_recv().unwrap());
    assert_eq!(end.phase, ToolPhase::Done);
    assert_eq!(end.output.as_deref(), Some("wrote"));
}

#[tokio::test]
async fn a_stopped_op_runs_no_effect_call_but_still_takes_one_back() {
    let live = Arc::new(Live::default());
    let mut rx = watched_by(&live, true);
    let tool = Watched::wrap(Arc::new(Undoable), &live);
    let ctx = ctx("c-1");
    let token = tool
        .execute_effect(serde_json::json!({}), &ctx)
        .await
        .unwrap()
        .undo
        .expect("a token");
    assert!(live.stop("m-1"));
    let refused = tool
        .execute_effect(serde_json::json!({}), &ctx)
        .await
        .unwrap_err();
    assert!(refused.to_string().contains(STOPPED));
    assert_eq!(refused.kind(), autumn_harvest_agent::ErrorKind::Refused);
    let status = tool.compensate(&token, &ctx).await.unwrap();
    assert_eq!(status, CompensationStatus::Restored);
    let ends: Vec<ToolPhase> = std::iter::from_fn(|| rx.try_recv().ok())
        .map(|piece| tool_of(piece).phase)
        .filter(|phase| *phase != ToolPhase::Start)
        .collect();
    assert_eq!(ends, [ToolPhase::Done, ToolPhase::Failed, ToolPhase::Done]);
}
