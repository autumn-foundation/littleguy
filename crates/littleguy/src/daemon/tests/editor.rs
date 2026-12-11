//! An editor, end to end: `lg acp` over the socket of a running daemon
//! (ADR `the-assistant-in-an-editor`).

use std::time::Duration;

use autumn_harvest_agent::{
    AgentError, BoxFuture, ChatRequest, ChatResponse, ChatRole, ContentPart, StopReason, TokenUsage,
};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use super::*;

/// Calls the `now` tool once, then answers.
#[derive(Debug, Default)]
struct Clocky;

impl AgentModel for Clocky {
    fn chat<'a>(
        &'a self,
        request: &'a ChatRequest,
    ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        let after_tool = request
            .messages
            .last()
            .is_some_and(|message| message.role == ChatRole::Tool);
        let content = if after_tool {
            vec![ContentPart::Text(String::from("It is late."))]
        } else {
            vec![
                ContentPart::Text(String::from("Let me check.")),
                ContentPart::ToolCall {
                    id: String::from("t-1"),
                    name: String::from("now"),
                    arguments: serde_json::json!({}),
                },
            ]
        };
        let stop_reason = if after_tool {
            StopReason::EndTurn
        } else {
            StopReason::ToolUse
        };
        Box::pin(async move {
            Ok(ChatResponse {
                content,
                stop_reason,
                usage: TokenUsage::new(1, 1),
            })
        })
    }
}

/// The editor side: writes requests and reads every message.
struct Zed {
    write: tokio::io::WriteHalf<tokio::io::DuplexStream>,
    lines: tokio::io::Lines<BufReader<tokio::io::ReadHalf<tokio::io::DuplexStream>>>,
}

impl Zed {
    async fn ask(&mut self, id: u64, method: &str, params: serde_json::Value) {
        let line =
            serde_json::json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        self.write
            .write_all(format!("{line}\n").as_bytes())
            .await
            .unwrap();
    }

    async fn until(&mut self, id: u64) -> (serde_json::Value, Vec<serde_json::Value>) {
        let mut before = Vec::new();
        loop {
            let line = tokio::time::timeout(Duration::from_secs(30), self.lines.next_line())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            let message: serde_json::Value = serde_json::from_str(&line).unwrap();
            if message["id"] == serde_json::json!(id) && message.get("method").is_none() {
                return (message, before);
            }
            before.push(message);
        }
    }
}

fn updates<'a>(messages: &'a [serde_json::Value], kind: &str) -> Vec<&'a serde_json::Value> {
    messages
        .iter()
        .filter(|m| m["params"]["update"]["sessionUpdate"] == kind)
        .map(|m| &m["params"]["update"])
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_editor_sees_the_text_and_the_tool_calls_of_its_message() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("lg.sock");
    let uid = rustix::process::getuid().as_raw();
    let model: Arc<dyn AgentModel> = Arc::new(Clocky);
    let daemon = Daemon::open(&dir.path().join("lg.db"), &config(), model, uid, false).unwrap();
    let listener = bind(&socket).await.unwrap();
    let (stop_tx, stop_rx) = oneshot::channel::<()>();
    let stop = async {
        let _ = stop_rx.await;
    };
    let (agent, editor) = tokio::io::duplex(1 << 16);
    let (read, write) = tokio::io::split(agent);
    let bridge = littleguy_acp::Bridge::new(crate::editor::Socket::new(socket.clone()));
    tokio::spawn(littleguy_acp::rpc::serve(read, write, Arc::new(bridge)));
    let (read, write) = tokio::io::split(editor);
    let mut zed = Zed {
        write,
        lines: BufReader::new(read).lines(),
    };
    let client = async {
        zed.ask(1, "initialize", serde_json::json!({"protocolVersion": 1}))
            .await;
        let _ = zed.until(1).await;
        zed.ask(
            2,
            "session/new",
            serde_json::json!({"cwd": "/w", "mcpServers": []}),
        )
        .await;
        let (made, _) = zed.until(2).await;
        let session = made["result"]["sessionId"].clone();
        let prompt = |text: &str| serde_json::json!({"sessionId": session, "prompt": [{"type": "text", "text": text}]});
        zed.ask(3, "session/prompt", prompt("what time is it"))
            .await;
        let chat = zed.until(3).await;
        zed.ask(4, "session/prompt", prompt("/lately 3")).await;
        let lately = zed.until(4).await;
        zed.ask(5, "session/prompt", prompt("/ahead nine")).await;
        let wrong = zed.until(5).await;
        stop_tx.send(()).unwrap();
        (chat, lately, wrong)
    };
    let (served, ((done, before), (lately, lately_before), (wrong, wrong_before))) = tokio::join!(
        run(daemon, listener, Links::default(), None, jobs(UID).1, stop),
        client
    );
    served.unwrap();
    assert_eq!(done["result"]["stopReason"], "end_turn", "{done}");
    let text: String = updates(&before, "agent_message_chunk")
        .iter()
        .map(|update| update["content"]["text"].as_str().unwrap())
        .collect();
    // The model does not stream, so only the answer shows. A streaming
    // model shows the text before the call too.
    assert_eq!(text, "It is late.");
    let started = updates(&before, "tool_call");
    assert_eq!(started.len(), 1, "{before:?}");
    assert_eq!(started[0]["toolCallId"], "t-1");
    assert_eq!(started[0]["title"], "now");
    assert_eq!(started[0]["kind"], "read");
    let ended = updates(&before, "tool_call_update");
    assert_eq!(ended.len(), 1);
    assert_eq!(ended[0]["status"], "completed");
    assert_eq!(lately["result"]["stopReason"], "end_turn");
    assert_eq!(updates(&lately_before, "agent_message_chunk").len(), 1);
    assert_eq!(wrong["result"]["stopReason"], "end_turn");
    let said = updates(&wrong_before, "agent_message_chunk")[0]["content"]["text"].clone();
    assert!(said.as_str().unwrap().contains("whole number"), "{said}");
}

/// A daemon without a listener answers a stream with an error.
#[tokio::test(flavor = "multi_thread")]
async fn the_bridge_says_when_no_daemon_answers() {
    use littleguy_acp::Daemon as _;
    let dir = tempfile::tempdir().unwrap();
    let socket = crate::editor::Socket::new(dir.path().join("none.sock"));
    let error = socket
        .call(littleguy_acp::wire::Request::Approvals)
        .await
        .unwrap_err();
    assert!(
        matches!(error, littleguy_acp::DaemonError::Unreachable(_)),
        "{error}"
    );
}
