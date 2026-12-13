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
        let after_tool = littleguy_core::op_plan::before_tail(&request.messages)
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

/// Reads a file of the editor once, then answers.
#[derive(Debug, Default)]
struct Reader;

impl AgentModel for Reader {
    fn chat<'a>(
        &'a self,
        request: &'a ChatRequest,
    ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        let after_tool = littleguy_core::op_plan::before_tail(&request.messages)
            .last()
            .is_some_and(|message| message.role == ChatRole::Tool);
        let (content, stop_reason) = if after_tool {
            (
                vec![ContentPart::Text(String::from("Read it."))],
                StopReason::EndTurn,
            )
        } else {
            (
                vec![ContentPart::ToolCall {
                    id: String::from("t-1"),
                    name: String::from("editor_read"),
                    arguments: serde_json::json!({"path": "notes.txt"}),
                }],
                StopReason::ToolUse,
            )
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

#[tokio::test(flavor = "multi_thread")]
async fn an_editor_message_reads_a_file_through_the_editor() {
    let dir = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    std::fs::write(folder.path().join("notes.txt"), "on disk").unwrap();
    let socket = dir.path().join("lg.sock");
    let uid = rustix::process::getuid().as_raw();
    let model: Arc<dyn AgentModel> = Arc::new(Reader);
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
    let cwd = folder.path().display().to_string();
    // The engine runs a tool with `block_in_place`, which holds the task
    // that drives it. So the editor runs on a task of its own, as Zed runs
    // in a process of its own.
    let client = tokio::spawn(async move {
        let caps = serde_json::json!({"fs": {"readTextFile": true, "writeTextFile": true}});
        zed.ask(
            1,
            "initialize",
            serde_json::json!({"protocolVersion": 1, "clientCapabilities": caps}),
        )
        .await;
        let _ = zed.until(1).await;
        zed.ask(
            2,
            "session/new",
            serde_json::json!({"cwd": cwd, "mcpServers": []}),
        )
        .await;
        let (made, _) = zed.until(2).await;
        let session = made["result"]["sessionId"].clone();
        zed.ask(
            3,
            "session/prompt",
            serde_json::json!({"sessionId": session, "prompt": [{"type": "text", "text": "read my notes"}]}),
        )
        .await;
        // The bridge asks the editor for the file, with its unsaved text.
        let read = loop {
            let line = tokio::time::timeout(Duration::from_secs(30), zed.lines.next_line())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            let message: serde_json::Value = serde_json::from_str(&line).unwrap();
            if message["method"] == "fs/read_text_file" {
                break message;
            }
        };
        let line = serde_json::json!({"jsonrpc": "2.0", "id": read["id"], "result": {"content": "unsaved notes"}});
        zed.write
            .write_all(format!("{line}\n").as_bytes())
            .await
            .unwrap();
        let done = zed.until(3).await;
        stop_tx.send(()).unwrap();
        (read, done)
    });
    run(daemon, listener, Links::default(), None, jobs(UID).1, stop)
        .await
        .unwrap();
    let (read, (done, before)) = client.await.unwrap();
    assert_eq!(
        read["params"]["path"],
        folder.path().join("notes.txt").display().to_string()
    );
    assert_eq!(done["result"]["stopReason"], "end_turn", "{done}");
    let ended = updates(&before, "tool_call_update");
    assert_eq!(ended.len(), 1, "{before:?}");
    assert_eq!(ended[0]["status"], "completed");
    let output = ended[0]["content"][0]["content"]["text"].as_str().unwrap();
    assert!(output.contains("unsaved notes"), "{output}");
}

/// A control plane reaches the editor tools through a handle, as the owner
/// hook does: the pieces carry the editor call, and the answer goes beside
/// the loop, which waits for it.
#[tokio::test(flavor = "multi_thread")]
async fn a_handle_streams_an_editor_call_and_takes_its_answer() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("lg.sock");
    let uid = rustix::process::getuid().as_raw();
    let model: Arc<dyn AgentModel> = Arc::new(Reader);
    let daemon = Daemon::open(&dir.path().join("lg.db"), &config(), model, uid, false).unwrap();
    let listener = bind(&socket).await.unwrap();
    let (handle, jobs) = jobs(uid);
    let handle = handle.with_live(daemon.live()).with_reads(daemon.reads());
    let (stop_tx, stop_rx) = oneshot::channel::<()>();
    let stop = async {
        let _ = stop_rx.await;
    };
    let client = tokio::spawn(async move {
        let request = Request::EditorChat {
            message_id: String::from("zed-1"),
            text: String::from("read my notes"),
            editor: Some(crate::protocol::EditorFolder {
                cwd: String::from("/w"),
                read: true,
                write: false,
                terminal: false,
            }),
        };
        let mut pieces = handle.editor_live(request);
        let mut calls = Vec::new();
        let answer = loop {
            let piece = tokio::time::timeout(Duration::from_secs(30), pieces.recv())
                .await
                .unwrap()
                .unwrap();
            match piece {
                live::Piece::EditorCall(call) => {
                    let given = handle.editor_answer(
                        &call.call,
                        crate::protocol::EditorAnswer::Text {
                            text: String::from("unsaved notes"),
                        },
                    );
                    assert!(matches!(given, Response::Answered), "{given:?}");
                    calls.push(call);
                }
                live::Piece::Answer(answer) => break answer,
                _ => {}
            }
        };
        let late = handle.editor_answer("e-404", crate::protocol::EditorAnswer::Missing);
        stop_tx.send(()).unwrap();
        (calls, answer, late, handle.side_status())
    });
    run(daemon, listener, Links::default(), None, jobs, stop)
        .await
        .unwrap();
    let (calls, answer, late, _status) = client.await.unwrap();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert!(
        matches!(&calls[0].op, crate::protocol::EditorOp::Read { path, .. } if path == "notes.txt"),
        "{calls:?}"
    );
    assert!(
        matches!(&answer, Response::Reply { text, .. } if text == "Read it."),
        "{answer:?}"
    );
    assert!(matches!(late, Response::Error { .. }), "{late:?}");
}

/// Reads a file of the editor twice, whatever the first read gives, then
/// answers. It keeps the roles of each request it reads, and the tool
/// results of the request that ends the op.
#[derive(Debug, Default)]
struct Stubborn {
    /// The roles of each request, in order. A failure prints them.
    seen: std::sync::Mutex<Vec<Vec<ChatRole>>>,
    /// Each tool result of the last request, wherever it stands in it.
    results: std::sync::Mutex<Vec<String>>,
}

impl AgentModel for Stubborn {
    fn chat<'a>(
        &'a self,
        request: &'a ChatRequest,
    ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        let tools = request
            .messages
            .iter()
            .filter(|message| message.role == ChatRole::Tool)
            .count();
        self.seen.lock().unwrap().push(
            request
                .messages
                .iter()
                .map(|message| message.role)
                .collect(),
        );
        // The window can hold a message after the tool results, so the
        // results come from the whole request that ends the op, not from
        // its last message.
        if tools >= 2 {
            *self.results.lock().unwrap() = request
                .messages
                .iter()
                .filter(|message| message.role == ChatRole::Tool)
                .map(|message| format!("{message:?}"))
                .collect();
        }
        let (content, stop_reason) = if tools >= 2 {
            (
                vec![ContentPart::Text(String::from("Stopped."))],
                StopReason::EndTurn,
            )
        } else {
            (
                vec![ContentPart::ToolCall {
                    id: format!("t-{tools}"),
                    name: String::from("editor_read"),
                    arguments: serde_json::json!({"path": "notes.txt"}),
                }],
                StopReason::ToolUse,
            )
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

/// The owner cancels in the editor while an editor call waits: the call
/// ends at once, and the next tool call of the op fails without reaching
/// the editor. A stop of a message whose op does not run stops nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_ends_the_editor_call_that_waits_and_runs_no_more_tools() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("lg.sock");
    let uid = rustix::process::getuid().as_raw();
    let model = Arc::new(Stubborn::default());
    let shared: Arc<dyn AgentModel> = Arc::clone(&model) as Arc<dyn AgentModel>;
    let daemon = Daemon::open(&dir.path().join("lg.db"), &config(), shared, uid, false).unwrap();
    let listener = bind(&socket).await.unwrap();
    let (handle, jobs) = jobs(uid);
    let handle = handle.with_live(daemon.live()).with_reads(daemon.reads());
    let (stop_tx, stop_rx) = oneshot::channel::<()>();
    let stop = async {
        let _ = stop_rx.await;
    };
    let client = tokio::spawn(async move {
        let request = Request::EditorChat {
            message_id: String::from("zed-1"),
            text: String::from("read my notes"),
            editor: Some(crate::protocol::EditorFolder {
                cwd: String::from("/w"),
                read: true,
                write: false,
                terminal: false,
            }),
        };
        let mut pieces = handle.editor_live(request);
        let mut calls = Vec::new();
        let mut stops = Vec::new();
        let answer = loop {
            let piece = tokio::time::timeout(Duration::from_secs(30), pieces.recv())
                .await
                .unwrap()
                .unwrap();
            match piece {
                // The editor never answers: its owner cancelled.
                live::Piece::EditorCall(call) => {
                    stops.push(handle.editor_stop("zed-other"));
                    stops.push(handle.editor_stop("zed-1"));
                    calls.push(call);
                }
                live::Piece::Answer(answer) => break answer,
                _ => {}
            }
        };
        stops.push(handle.editor_stop("zed-1"));
        stop_tx.send(()).unwrap();
        (calls, stops, answer)
    });
    run(daemon, listener, Links::default(), None, jobs, stop)
        .await
        .unwrap();
    let (calls, stops, answer) = client.await.unwrap();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(
        stops,
        [
            Response::Stopped { stopped: false },
            Response::Stopped { stopped: true },
            Response::Stopped { stopped: false },
        ]
    );
    assert!(
        matches!(&answer, Response::Reply { text, .. } if text == "Stopped."),
        "{answer:?}"
    );
    let seen = model.seen.lock().unwrap().clone();
    let results = model.results.lock().unwrap().clone();
    assert_eq!(results.len(), 2, "{results:?} {seen:?}");
    for result in &results {
        assert!(result.contains("stopped this op"), "{result}");
    }
}
