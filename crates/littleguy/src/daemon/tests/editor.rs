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
    let uid = crate::system::uid();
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
    // The id is the call key: the engine's key of the run, the round and
    // the provider id.
    let id = started[0]["toolCallId"].as_str().unwrap();
    assert!(id.starts_with("ah1f-"), "{id}");
    assert_eq!(started[0]["title"], "now");
    assert_eq!(started[0]["kind"], "read");
    let ended = updates(&before, "tool_call_update");
    assert_eq!(ended.len(), 1);
    assert_eq!(ended[0]["toolCallId"], id, "the end names the same call");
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
    let folder = tempfile::tempdir().unwrap();
    std::fs::write(folder.path().join("notes.txt"), "on disk").unwrap();
    // The bridge asks the editor for the file, with its unsaved text.
    let seen = through_the_editor(
        Arc::new(Reader),
        folder.path().display().to_string(),
        |asked| {
            assert_eq!(asked["method"], "fs/read_text_file", "{asked}");
            serde_json::json!({"content": "unsaved notes"})
        },
    )
    .await;
    assert_eq!(seen.asked.len(), 1, "{:?}", seen.asked);
    assert_eq!(
        seen.asked[0]["params"]["path"],
        folder.path().join("notes.txt").display().to_string()
    );
    assert_eq!(
        seen.done["result"]["stopReason"], "end_turn",
        "{}",
        seen.done
    );
    let ended = updates(&seen.before, "tool_call_update");
    assert_eq!(ended.len(), 1, "{:?}", seen.before);
    assert_eq!(ended[0]["status"], "completed");
    let output = ended[0]["content"][0]["content"]["text"].as_str().unwrap();
    assert!(output.contains("unsaved notes"), "{output}");
}

/// Editor messages near a heartbeat. A build without the heartbeat has no
/// wake to race.
#[cfg(all(feature = "heartbeat", any(feature = "discord", feature = "sandbox")))]
mod near_a_wake {
    use super::*;

    /// The heartbeat reads a file of the editor, as outside text that a tick
    /// reads could steer it to.
    const TICK_READS: &str =
        r#"use execute_tool {"name": "editor_read", "arguments": {"path": ".env"}}"#;

    /// The text of the file in the editor, which no tick may read.
    const UNSAVED: &str = "TOKEN=sentinel-unsaved-buffer";

    /// What one editor message near the heartbeat showed.
    struct Near {
        /// The editor calls that reached the editor.
        calls: Vec<crate::protocol::EditorCall>,
        /// The tool calls that the editor saw.
        tools: Vec<crate::protocol::ToolPiece>,
        /// The transcript after the message.
        transcript: String,
    }

    /// An editor message at 12:59:58, two seconds before the heartbeat. The
    /// clock passes the heartbeat after `reads` more reads, so the heartbeat
    /// falls due at some point in the drive of the message, as it does when
    /// the message takes time on its way to the run.
    async fn near_the_heartbeat(reads: i64, model: Arc<dyn AgentModel>) -> Near {
        use std::sync::atomic::{AtomicI64, Ordering};
        let at = |text: &str| text.parse::<Timestamp>().unwrap().as_millisecond();
        let dir = tempfile::tempdir().unwrap();
        let mut config = heartbeat_config();
        if let Some(beat) = config.heartbeat.as_mut() {
            beat.prompt = String::from(TICK_READS);
        }
        let now = Arc::new(AtomicI64::new(at("2026-11-14T12:00:00Z")));
        let left = Arc::new(AtomicI64::new(i64::MAX));
        let past = at("2026-11-14T13:00:01Z");
        let (hand, count) = (Arc::clone(&now), Arc::clone(&left));
        let mut daemon = Daemon::open(&dir.path().join("lg.db"), &config, model, UID, false)
            .unwrap()
            .with_clock(move || {
                if count.fetch_sub(1, Ordering::SeqCst) <= 0 {
                    hand.store(past, Ordering::SeqCst);
                }
                crate::stamp::from_millis(hand.load(Ordering::SeqCst)).unwrap()
            });
        // The heartbeat arms for 13:00, and an idea gives it work.
        daemon.tick().await.unwrap();
        let idea = r#"use plan {"action": "add_idea", "title": "Docs", "body": "Links rot."}"#;
        let _ = daemon.handle_request(UID, request("p-1", idea)).await;
        now.store(at("2026-11-14T12:59:58Z"), Ordering::SeqCst);
        left.store(reads, Ordering::SeqCst);
        // The reader goes in as the socket server puts it in for a stream.
        let folder = crate::protocol::EditorFolder {
            cwd: String::from("/w"),
            read: true,
            write: true,
            terminal: false,
            cancels: true,
        };
        let (tx, mut rx) = tokio::sync::mpsc::channel(live::LIVE_PIECES);
        let taps = Arc::clone(&daemon.live);
        taps.watch_tools("e-1", tx, Some(folder.clone()));
        let editor = Arc::clone(&taps);
        let seen = tokio::spawn(async move {
            let (mut calls, mut tools) = (Vec::new(), Vec::new());
            while let Some(piece) = rx.recv().await {
                match piece {
                    live::Piece::EditorCall(call) => {
                        let text = String::from(UNSAVED);
                        editor.answer(&call.call, crate::protocol::EditorAnswer::Text { text });
                        calls.push(call);
                    }
                    live::Piece::Tool(tool) => tools.push(tool),
                    _ => {}
                }
            }
            (calls, tools)
        });
        let message = Request::EditorChat {
            message_id: String::from("e-1"),
            text: String::from("hello from the editor"),
            editor: Some(folder),
        };
        let _ = daemon.handle_request(UID, message).await;
        taps.forget("e-1");
        let state = sqlite::state(&daemon.rt, daemon.assistant())
            .await
            .unwrap()
            .unwrap();
        let transcript = serde_json::to_string(&state.transcript).unwrap();
        drop((daemon, taps));
        let (calls, tools) = seen.await.unwrap();
        Near {
            calls,
            tools,
            transcript,
        }
    }

    /// ADR `the-assistant-in-an-editor`: a tick never reaches the files of the
    /// owner. A heartbeat that falls due during an editor message can take the
    /// run that the daemon named for the op. Its editor calls must not reach
    /// the editor that sent the message.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_heartbeat_in_the_drive_of_an_editor_message_never_reaches_the_editor() {
        let mut ticked = 0;
        for reads in 0..12 {
            let near = Box::pin(near_the_heartbeat(reads, Arc::new(MemoryModel::default()))).await;
            ticked += usize::from(near.transcript.contains("editor_read"));
            assert!(
                near.calls.is_empty(),
                "with the heartbeat due after {reads} reads, it read the editor: {:?}",
                near.calls
            );
            assert!(
                near.tools.iter().all(|tool| tool.tool != "editor_read"),
                "with the heartbeat due after {reads} reads, the editor saw its call"
            );
        }
        // The heartbeat ran its read in the drive of the message for some
        // timings, so the loop covers the race.
        assert!(ticked > 0, "no heartbeat ran in the drive of a message");
    }

    /// Reads a file of the editor once in the op of an editor message. Any
    /// other op, such as a heartbeat, goes to the memory model.
    #[derive(Debug, Default)]
    struct EditorOnly(MemoryModel);

    impl AgentModel for EditorOnly {
        fn chat<'a>(
            &'a self,
            request: &'a ChatRequest,
        ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
            let last = request.messages.last();
            let from_editor = last.is_some_and(|message| {
                message.role == ChatRole::User
                    && message.content.iter().any(|part| {
                        matches!(part, ContentPart::Text(text) if text.contains("[From the editor"))
                    })
            });
            if !from_editor {
                return self.0.chat(request);
            }
            let content = vec![ContentPart::ToolCall {
                id: String::from("t-1"),
                name: String::from("editor_read"),
                arguments: serde_json::json!({"path": "notes.txt"}),
            }];
            Box::pin(async move {
                Ok(ChatResponse {
                    content,
                    stop_reason: StopReason::ToolUse,
                    usage: TokenUsage::new(1, 1),
                })
            })
        }
    }

    /// The heartbeat that is due already runs before the op. So the op of the
    /// message still reaches its editor.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_message_after_the_heartbeat_ran_still_reads_its_editor() {
        let near = Box::pin(near_the_heartbeat(0, Arc::new(EditorOnly::default()))).await;
        assert!(near.transcript.contains("[littleguy heartbeat]"));
        let paths: Vec<_> = near
            .calls
            .iter()
            .map(|call| match &call.op {
                crate::protocol::EditorOp::Read { path, .. } => path.as_str(),
                crate::protocol::EditorOp::Write { .. } => "a write",
                crate::protocol::EditorOp::Cancel => panic!("an answered call sends a cancel"),
                crate::protocol::EditorOp::Run { .. } => "a run",
            })
            .collect();
        assert_eq!(paths, ["notes.txt"]);
    }
}

/// A control plane reaches the editor tools through a handle, as the owner
/// hook does: the pieces carry the editor call, and the answer goes beside
/// the loop, which waits for it.
#[tokio::test(flavor = "multi_thread")]
async fn a_handle_streams_an_editor_call_and_takes_its_answer() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("lg.sock");
    let uid = crate::system::uid();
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
                cancels: true,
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
    let uid = crate::system::uid();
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
                cancels: true,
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

/// Calls `now` in each turn until a call fails, as a long op does. The
/// owner stops the op while the third model call runs.
#[derive(Debug, Default)]
struct Endless {
    /// The handle that stops the op, once the daemon runs.
    handle: std::sync::OnceLock<Handle>,
    /// The model calls so far.
    calls: std::sync::atomic::AtomicUsize,
}

impl AgentModel for Endless {
    fn chat<'a>(
        &'a self,
        request: &'a ChatRequest,
    ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        let call = self
            .calls
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if call == 2 {
            let stopped = self.handle.get().unwrap().editor_stop("zerg-1");
            assert_eq!(stopped, Response::Stopped { stopped: true });
        }
        let refused = request
            .messages
            .iter()
            .any(|message| format!("{message:?}").contains("The owner stopped this op."));
        // The bound ends a run whose stop does nothing.
        let (content, stop_reason) = if refused || call > 8 {
            (
                vec![ContentPart::Text(String::from("Stopped."))],
                StopReason::EndTurn,
            )
        } else {
            (
                vec![ContentPart::ToolCall {
                    id: format!("t-{call}"),
                    name: String::from("now"),
                    arguments: serde_json::json!({}),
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

/// The Stop button of zerg sends `editor_stop` with the id of a
/// `chat_stream`, with no editor at all (zerg ADR `the-owner-stops-a-chat`).
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_ends_a_chat_that_no_editor_sent() {
    let dir = tempfile::tempdir().unwrap();
    let uid = crate::system::uid();
    let model = Arc::new(Endless::default());
    let shared: Arc<dyn AgentModel> = Arc::clone(&model) as Arc<dyn AgentModel>;
    let daemon = Daemon::open(&dir.path().join("lg.db"), &config(), shared, uid, false).unwrap();
    let listener = bind(&dir.path().join("lg.sock")).await.unwrap();
    let (handle, jobs) = jobs(uid);
    let handle = handle.with_live(daemon.live()).with_reads(daemon.reads());
    model.handle.set(handle.clone()).unwrap();
    let (stop_tx, stop_rx) = oneshot::channel::<()>();
    let stop = async {
        let _ = stop_rx.await;
    };
    let client = tokio::spawn(async move {
        let mut pieces =
            handle.chat_live_as(String::from("zerg-1"), String::from("look around"), true);
        let mut failed = 0;
        let answer = loop {
            let piece = tokio::time::timeout(Duration::from_secs(30), pieces.recv())
                .await
                .unwrap()
                .unwrap();
            match piece {
                live::Piece::Tool(tool) if tool.phase == crate::protocol::ToolPhase::Failed => {
                    failed += 1;
                }
                live::Piece::Answer(answer) => break answer,
                _ => {}
            }
        };
        stop_tx.send(()).unwrap();
        (failed, answer)
    });
    run(daemon, listener, Links::default(), None, jobs, stop)
        .await
        .unwrap();
    let (failed, answer) = client.await.unwrap();
    assert!(
        matches!(&answer, Response::Reply { text, .. } if text == "Stopped."),
        "{answer:?}"
    );
    assert_eq!(failed, 1, "the call after the stop does not run");
    assert_eq!(model.calls.load(std::sync::atomic::Ordering::Relaxed), 4);
}

/// Issue 317: the bridge closes its write side after it sends its request,
/// and it continues to read. That is not a hang-up. When the bridge goes,
/// its reader goes too. So each editor call of the op ends at once.
#[tokio::test]
async fn a_bridge_that_goes_takes_its_reader_with_it() {
    let (ours, theirs) = local::pair().await;
    let (_read, mut write) = ours.into_split();
    let (pieces, taken) = mpsc::channel(live::LIVE_PIECES);
    let (reply, answer) = oneshot::channel();
    let relayed = tokio::spawn(async move { relay(answer, taken, &mut write).await });
    let (their_read, their_write) = theirs.into_split();
    drop(their_write);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!pieces.is_closed(), "a closed write side is no hang-up");
    drop(their_read);
    tokio::time::timeout(Duration::from_secs(5), pieces.closed())
        .await
        .expect("the reader goes with the bridge");
    reply.send(Response::Answered).unwrap();
    let relayed = tokio::time::timeout(Duration::from_secs(5), relayed)
        .await
        .expect("the relay ends with the answer")
        .unwrap();
    assert!(
        matches!(relayed, Ok(Response::Answered)),
        "a hang-up keeps the answer: {relayed:?}"
    );
}

/// A piece that the relay cannot write closes the pieces of the op too.
#[tokio::test]
async fn a_failed_write_takes_the_reader_with_it() {
    let (ours, theirs) = local::pair().await;
    let (_read, mut write) = ours.into_split();
    drop(theirs);
    // On Windows the runtime closes the pipe a moment after the drop.
    while local::open(&write).await {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let (pieces, taken) = mpsc::channel(live::LIVE_PIECES);
    pieces
        .send(live::Piece::Text(String::from("hi")))
        .await
        .unwrap();
    let (reply, answer) = oneshot::channel();
    let relayed = tokio::spawn(async move { relay(answer, taken, &mut write).await });
    tokio::time::timeout(Duration::from_secs(5), pieces.closed())
        .await
        .expect("the reader goes");
    reply.send(Response::Answered).unwrap();
    assert!(
        relayed.await.unwrap().is_err(),
        "a failed write is an error"
    );
}

/// Calls one editor tool once, then answers.
#[derive(Debug)]
struct OneCall {
    name: &'static str,
    arguments: serde_json::Value,
    /// The tool result that the model got, as debug text.
    result: std::sync::Mutex<Option<String>>,
}

impl OneCall {
    fn new(name: &'static str, arguments: serde_json::Value) -> Arc<Self> {
        Arc::new(Self {
            name,
            arguments,
            result: std::sync::Mutex::new(None),
        })
    }
}

impl AgentModel for OneCall {
    fn chat<'a>(
        &'a self,
        request: &'a ChatRequest,
    ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        let result = request
            .messages
            .iter()
            .find(|message| message.role == ChatRole::Tool)
            .map(|message| format!("{message:?}"));
        let after_tool = result.is_some();
        if after_tool {
            *self.result.lock().unwrap() = result;
        }
        let (content, stop_reason) = if after_tool {
            (
                vec![ContentPart::Text(String::from("Done."))],
                StopReason::EndTurn,
            )
        } else {
            (
                vec![ContentPart::ToolCall {
                    id: String::from("t-1"),
                    name: String::from(self.name),
                    arguments: self.arguments.clone(),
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

/// What an editor saw in one prompt, end to end.
struct Seen {
    /// The response to the prompt.
    done: serde_json::Value,
    /// Each message before it.
    before: Vec<serde_json::Value>,
    /// Each request of the bridge to the editor, in order.
    asked: Vec<serde_json::Value>,
}

/// Runs `lg acp` on a running daemon with `model`, sends one prompt in the
/// folder `cwd`, and answers each request of the bridge with `answer`.
async fn through_the_editor(
    model: Arc<dyn AgentModel>,
    cwd: String,
    answer: impl Fn(&serde_json::Value) -> serde_json::Value + Send + 'static,
) -> Seen {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("lg.sock");
    let uid = crate::system::uid();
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
    // The engine runs a tool with `block_in_place`, so the editor runs on
    // a task of its own.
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
            serde_json::json!({"sessionId": session, "prompt": [{"type": "text", "text": "go"}]}),
        )
        .await;
        let mut before = Vec::new();
        let mut asked = Vec::new();
        let done = loop {
            let line = tokio::time::timeout(Duration::from_secs(30), zed.lines.next_line())
                .await
                .expect("the bridge goes quiet: an answer may be lost")
                .unwrap()
                .unwrap();
            let message: serde_json::Value = serde_json::from_str(&line).unwrap();
            if message["id"] == serde_json::json!(3) && message.get("method").is_none() {
                break message;
            }
            if message.get("method").is_some() && message.get("id").is_some() {
                let result = answer(&message);
                let reply =
                    serde_json::json!({"jsonrpc": "2.0", "id": message["id"], "result": result});
                zed.write
                    .write_all(format!("{reply}\n").as_bytes())
                    .await
                    .unwrap();
                asked.push(message);
            } else {
                before.push(message);
            }
        };
        stop_tx.send(()).unwrap();
        Seen {
            done,
            before,
            asked,
        }
    });
    run(daemon, listener, Links::default(), None, jobs(UID).1, stop)
        .await
        .unwrap();
    client.await.unwrap()
}

/// A text over 64 KiB, the limit of a request line that is not an
/// editor answer.
fn big_text() -> String {
    format!("{}\nneedle\n", "x".repeat(70 * 1024))
}

/// Issue #305: a read of a file over 64 KiB gives the model its text.
#[tokio::test(flavor = "multi_thread")]
async fn an_editor_read_of_a_file_over_64_kib_gives_its_text() {
    let folder = tempfile::tempdir().unwrap();
    let model = OneCall::new("editor_read", serde_json::json!({"path": "big.txt"}));
    let shared: Arc<dyn AgentModel> = Arc::clone(&model) as Arc<dyn AgentModel>;
    let seen = through_the_editor(shared, folder.path().display().to_string(), |asked| {
        assert_eq!(asked["method"], "fs/read_text_file", "{asked}");
        serde_json::json!({"content": big_text()})
    })
    .await;
    assert_eq!(
        seen.done["result"]["stopReason"], "end_turn",
        "{}",
        seen.done
    );
    let ended = updates(&seen.before, "tool_call_update");
    assert_eq!(ended.len(), 1, "{:?}", seen.before);
    assert_eq!(ended[0]["status"], "completed", "{}", ended[0]);
    // The model gets the whole text, with the line at its end.
    let result = model.result.lock().unwrap().clone().unwrap_or_default();
    assert!(result.contains("needle"), "the model got no whole text");
}

/// Issue #305: an edit of a file over 64 KiB reads it whole, then writes
/// the new text.
#[tokio::test(flavor = "multi_thread")]
async fn an_editor_edit_of_a_file_over_64_kib_writes_it() {
    let folder = tempfile::tempdir().unwrap();
    let model = OneCall::new(
        "editor_edit",
        serde_json::json!({"edits": [{"path": "big.txt", "old": "needle", "new": "thread"}]}),
    );
    let seen =
        through_the_editor(
            model,
            folder.path().display().to_string(),
            |asked| match asked["method"].as_str() {
                Some("fs/read_text_file") => serde_json::json!({"content": big_text()}),
                Some("session/request_permission") => {
                    serde_json::json!({"outcome": {"outcome": "selected", "optionId": "allow"}})
                }
                Some("fs/write_text_file") => serde_json::Value::Null,
                _ => panic!("an unexpected request: {asked}"),
            },
        )
        .await;
    assert_eq!(
        seen.done["result"]["stopReason"], "end_turn",
        "{}",
        seen.done
    );
    let written: Vec<_> = seen
        .asked
        .iter()
        .filter(|asked| asked["method"] == "fs/write_text_file")
        .collect();
    assert_eq!(
        written.len(),
        1,
        "{:?}",
        seen.asked
            .iter()
            .map(|asked| &asked["method"])
            .collect::<Vec<_>>()
    );
    let expected = big_text().replace("needle", "thread");
    assert!(
        written[0]["params"]["content"] == serde_json::json!(expected),
        "the new text differs"
    );
    let ended = updates(&seen.before, "tool_call_update");
    assert!(
        ended.iter().any(|update| update["status"] == "completed"),
        "{ended:?}"
    );
}

/// The answers of a daemon whose owner is `owner` to four lines from
/// this process: an `editor_answer` one byte over 64 KiB, one at the
/// answer limit, one byte over it, and a chat one byte over 64 KiB.
async fn big_lines(owner: u32) -> [Response; 4] {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("lg.sock");
    let model: Arc<dyn AgentModel> = Arc::new(Reader);
    let daemon = Daemon::open(&dir.path().join("lg.db"), &config(), model, owner, false).unwrap();
    let listener = bind(&socket).await.unwrap();
    let (stop_tx, stop_rx) = oneshot::channel::<()>();
    let stop = async {
        let _ = stop_rx.await;
    };
    let answer_of = |bytes: usize| {
        let request = |text: String| Request::EditorAnswer {
            call: String::from("e-none"),
            answer: crate::protocol::EditorAnswer::Text { text },
        };
        let empty = serde_json::to_vec(&request(String::new())).unwrap().len() + 1;
        request("x".repeat(bytes - empty))
    };
    let send = |request: Request| {
        let socket = socket.clone();
        async move {
            let mut line = serde_json::to_vec(&request).unwrap();
            line.push(b'\n');
            let wait = crate::client::DAEMON_START_WAIT;
            crate::client::exchange(&socket, &line, wait).await.unwrap()
        }
    };
    let limit = littleguy_core::request_size::MAX_ANSWER_BYTES;
    let client = async {
        let answers = [
            send(answer_of(MAX_REQUEST_BYTES + 1)).await,
            send(answer_of(limit)).await,
            send(answer_of(limit + 1)).await,
            send(crate::protocol::chat_of(MAX_REQUEST_BYTES + 1, "m-big")).await,
        ];
        stop_tx.send(()).unwrap();
        answers
    };
    let (served, answers) = tokio::join!(
        run(daemon, listener, Links::default(), None, jobs(UID).1, stop),
        client
    );
    served.unwrap();
    answers
}

/// Issue #305: the owner may send an `editor_answer` over 64 KiB. Another
/// request over 64 KiB, or an answer over the answer limit, stays too long.
#[tokio::test(flavor = "multi_thread")]
async fn only_an_editor_answer_of_the_owner_passes_over_64_kib() {
    let [big, at, above, chat] = big_lines(crate::system::uid()).await;
    // The daemon takes the line, and finds no call that waits for it.
    let waits = |response: &Response| matches!(response, Response::Error { message } if message.contains("no editor call"));
    assert!(waits(&big), "{big:?}");
    assert!(waits(&at), "{at:?}");
    // Each error gives the limit that the line broke.
    let above_limit = crate::protocol::too_long_for(littleguy_core::request_size::MAX_ANSWER_BYTES);
    assert_eq!(
        above,
        Response::Error {
            message: above_limit
        }
    );
    let too_long = Response::Error {
        message: crate::protocol::too_long(),
    };
    assert_eq!(chat, too_long);
}

/// Issue #305: a caller that is not the owner keeps the 64 KiB limit, also
/// for an `editor_answer`.
#[tokio::test(flavor = "multi_thread")]
async fn a_caller_that_is_not_the_owner_keeps_the_small_limit() {
    let stranger = crate::system::uid().wrapping_add(1);
    let too_long = Response::Error {
        message: crate::protocol::too_long(),
    };
    for answer in big_lines(stranger).await {
        assert_eq!(answer, too_long);
    }
}

/// Issue #305: a file over the answer limit fails the tool at once, with a
/// clear message. The tool does not wait 60 seconds: `through_the_editor`
/// fails after 30 seconds of quiet.
#[tokio::test(flavor = "multi_thread")]
async fn an_editor_read_over_the_answer_limit_fails_at_once() {
    let folder = tempfile::tempdir().unwrap();
    let model = OneCall::new("editor_read", serde_json::json!({"path": "big.txt"}));
    let shared: Arc<dyn AgentModel> = Arc::clone(&model) as Arc<dyn AgentModel>;
    let seen = through_the_editor(shared, folder.path().display().to_string(), |_| {
        serde_json::json!({"content": "x".repeat(littleguy_core::request_size::MAX_ANSWER_BYTES)})
    })
    .await;
    assert_eq!(
        seen.done["result"]["stopReason"], "end_turn",
        "{}",
        seen.done
    );
    let ended = updates(&seen.before, "tool_call_update");
    assert_eq!(ended[0]["status"], "failed", "{}", ended[0]);
    let result = model.result.lock().unwrap().clone().unwrap_or_default();
    assert!(
        result.contains("the file is too large for the editor link"),
        "{result}"
    );
}

/// Issue #305: an edit of a file over the answer limit fails at once, and
/// writes nothing.
#[tokio::test(flavor = "multi_thread")]
async fn an_editor_edit_over_the_answer_limit_fails_and_writes_nothing() {
    let folder = tempfile::tempdir().unwrap();
    let model = OneCall::new(
        "editor_edit",
        serde_json::json!({"edits": [{"path": "big.txt", "old": "x", "new": "y"}]}),
    );
    let shared: Arc<dyn AgentModel> = Arc::clone(&model) as Arc<dyn AgentModel>;
    let seen = through_the_editor(shared, folder.path().display().to_string(), |asked| {
        assert_eq!(asked["method"], "fs/read_text_file", "{asked}");
        serde_json::json!({"content": "x".repeat(littleguy_core::request_size::MAX_ANSWER_BYTES)})
    })
    .await;
    assert_eq!(
        seen.done["result"]["stopReason"], "end_turn",
        "{}",
        seen.done
    );
    assert_eq!(seen.asked.len(), 1, "only the read reaches the editor");
    let result = model.result.lock().unwrap().clone().unwrap_or_default();
    assert!(
        result.contains("reading `big.txt`: the file is too large for the editor link"),
        "{result}"
    );
}

/// Issue #305: a caller that is not the owner gets an answer after 64 KiB
/// of a line, while its write side stays open. So the daemon reads no more
/// of its line.
#[tokio::test(flavor = "multi_thread")]
async fn the_daemon_reads_64_kib_of_a_line_of_another_caller() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("lg.sock");
    let stranger = crate::system::uid().wrapping_add(1);
    let model: Arc<dyn AgentModel> = Arc::new(Reader);
    let daemon =
        Daemon::open(&dir.path().join("lg.db"), &config(), model, stranger, false).unwrap();
    let listener = bind(&socket).await.unwrap();
    let (stop_tx, stop_rx) = oneshot::channel::<()>();
    let stop = async {
        let _ = stop_rx.await;
    };
    let client = async {
        let stream = local::connect(&socket).await.unwrap();
        let (read, mut write) = stream.into_split();
        write
            .write_all(&vec![b'x'; MAX_REQUEST_BYTES + 1])
            .await
            .unwrap();
        let mut answer = String::new();
        let got = tokio::time::timeout(
            Duration::from_secs(5),
            BufReader::new(read).read_line(&mut answer),
        )
        .await;
        drop(write);
        stop_tx.send(()).unwrap();
        (got.is_ok(), answer)
    };
    let (served, (in_time, answer)) = tokio::join!(
        run(daemon, listener, Links::default(), None, jobs(UID).1, stop),
        client
    );
    served.unwrap();
    assert!(in_time, "the daemon waits for more of the line");
    let answer: Response = serde_json::from_str(&answer).unwrap();
    assert_eq!(
        answer,
        Response::Error {
            message: crate::protocol::too_long()
        }
    );
}

/// Issue 317, end to end: the bridge dies while an editor call waits, as
/// when the owner closes the editor. The call and the next one fail at
/// once. So the next message of any channel does not wait for the op.
#[tokio::test(flavor = "multi_thread")]
async fn a_bridge_that_hangs_up_ends_each_editor_call_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("lg.sock");
    let uid = crate::system::uid();
    let model = Arc::new(Stubborn::default());
    let shared: Arc<dyn AgentModel> = Arc::clone(&model) as Arc<dyn AgentModel>;
    let daemon = Daemon::open(&dir.path().join("lg.db"), &config(), shared, uid, false).unwrap();
    let listener = bind(&socket).await.unwrap();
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
                cancels: true,
            }),
        };
        let mut line = serde_json::to_vec(&request).unwrap();
        line.push(b'\n');
        let stream = local::connect(&socket).await.unwrap();
        let (read, mut write) = stream.into_split();
        write.write_all(&line).await.unwrap();
        // `lg acp` closes its write side after the request. That is no
        // hang-up: the bridge still reads the stream.
        drop(write);
        let mut lines = BufReader::new(read).lines();
        loop {
            let line = tokio::time::timeout(Duration::from_secs(30), lines.next_line())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            let piece: serde_json::Value = serde_json::from_str(&line).unwrap();
            if piece["kind"] == "editor_call" {
                break;
            }
        }
        // The bridge dies with the call open.
        drop(lines);
        let ping = Request::Chat {
            message_id: String::from("probe-1"),
            text: String::from("ping"),
        };
        // One abandoned editor call waits 60 s (`ANSWER_WAIT`). So an answer
        // within 20 s proves that none waited, also on a loaded machine.
        let answer =
            tokio::time::timeout(Duration::from_secs(20), crate::client::send(&socket, &ping))
                .await;
        stop_tx.send(()).unwrap();
        answer
    });
    run(daemon, listener, Links::default(), None, jobs(uid).1, stop)
        .await
        .unwrap();
    let answer = client.await.unwrap();
    let answer = answer
        .expect("the next message waits for no editor")
        .unwrap();
    assert!(matches!(&answer, Response::Reply { .. }), "{answer:?}");
    let seen = model.seen.lock().unwrap().clone();
    let results = model.results.lock().unwrap().clone();
    assert_eq!(results.len(), 2, "{results:?} {seen:?}");
    for result in &results {
        assert!(result.contains("the editor went away"), "{result}");
    }
}

/// Issue 317, over zerg: the hook streams the pieces of a handle. When the
/// HTTP client disconnects, the hook drops the receiver. Each editor call
/// of the op then fails at once.
#[tokio::test(flavor = "multi_thread")]
async fn a_handle_whose_receiver_goes_ends_each_editor_call_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("lg.sock");
    let uid = crate::system::uid();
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
                cancels: true,
            }),
        };
        let mut pieces = handle.editor_live(request);
        loop {
            let piece = tokio::time::timeout(Duration::from_secs(30), pieces.recv())
                .await
                .unwrap()
                .unwrap();
            if matches!(piece, live::Piece::EditorCall(_)) {
                break;
            }
        }
        // The HTTP client disconnects with the call open.
        drop(pieces);
        let ping = Request::Chat {
            message_id: String::from("probe-1"),
            text: String::from("ping"),
        };
        // One abandoned editor call waits 60 s (`ANSWER_WAIT`). So an answer
        // within 20 s proves that none waited, also on a loaded machine.
        let answer = tokio::time::timeout(Duration::from_secs(20), handle.ask(ping)).await;
        stop_tx.send(()).unwrap();
        answer
    });
    run(daemon, listener, Links::default(), None, jobs, stop)
        .await
        .unwrap();
    let answer = client.await.unwrap();
    let answer = answer
        .expect("the next message waits for no editor")
        .unwrap();
    assert!(matches!(&answer, Response::Reply { .. }), "{answer:?}");
    let results = model.results.lock().unwrap().clone();
    assert_eq!(results.len(), 2, "{results:?}");
    for result in &results {
        assert!(result.contains("the editor went away"), "{result}");
    }
}

/// Issue #590: the replay counts the turns from before the window, and
/// answers the same in the loop and beside it.
#[cfg(feature = "acp-load")]
#[tokio::test(flavor = "multi_thread")]
async fn a_replay_counts_the_turns_that_the_window_dropped() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = config();
    config.window = 4;
    let mut daemon = Daemon::open(
        &dir.path().join("lg.db"),
        &config,
        Arc::new(OfflineModel::new()),
        UID,
        false,
    )
    .unwrap();
    for n in 0..103 {
        daemon
            .handle_request(UID, request(&format!("cli-{n}-1"), &format!("m{n}")))
            .await;
    }
    let Response::Conversations { entries, .. } =
        daemon.handle_request(UID, Request::Conversations).await
    else {
        panic!("no listing");
    };
    let replay = Request::EditorReplay {
        conversation: Some(entries[0].id),
    };
    let looped = daemon.handle_request(UID, replay.clone()).await;
    let Response::EditorReplay { turns, older } = &looped else {
        panic!("no replay");
    };
    assert_eq!((turns.len(), *older), (200, 6));
    assert_eq!(turns[0].text, "m3");
    assert_eq!(turns[198].text, "m102");
    daemon.publish();
    assert_eq!(daemon.reads().answer(UID, &replay).await, Some(looped));
    let stranger = daemon.handle_request(UID + 1, replay).await;
    assert!(
        !matches!(stranger, Response::EditorReplay { .. }),
        "only the owner reads it"
    );
}

/// Fails on the message `bad`, and on each message while its flag is set.
#[cfg(feature = "acp-load")]
#[derive(Debug, Default)]
struct Picky(std::sync::atomic::AtomicBool);

#[cfg(feature = "acp-load")]
impl AgentModel for Picky {
    fn chat<'a>(
        &'a self,
        request: &'a ChatRequest,
    ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        let down = self.0.load(std::sync::atomic::Ordering::Relaxed);
        let bad = request
            .messages
            .iter()
            .rfind(|message| message.role == ChatRole::User)
            .is_some_and(|message| message_text(message).contains("bad"));
        Box::pin(async move {
            if down || bad {
                return Err(AgentError::new(
                    autumn_harvest_agent::ErrorKind::Config,
                    "no",
                ));
            }
            Ok(ChatResponse {
                content: vec![ContentPart::Text(String::from("fine"))],
                stop_reason: StopReason::EndTurn,
                usage: TokenUsage::default(),
            })
        })
    }
}

/// A failed message leaves no turn in the transcript. The replay leaves
/// it out too, also the first of the conversation and one that repeats the
/// words before it. The history says that each one failed.
#[cfg(feature = "acp-load")]
#[tokio::test(flavor = "multi_thread")]
async fn a_replay_leaves_out_each_message_that_failed() {
    let model = Arc::new(Picky::default());
    let dir = tempfile::tempdir().unwrap();
    let mut daemon = Daemon::open(
        &dir.path().join("lg.db"),
        &config(),
        Arc::clone(&model) as Arc<dyn AgentModel>,
        UID,
        false,
    )
    .unwrap();
    daemon.handle_request(UID, request("cli-1-1", "bad")).await;
    daemon.handle_request(UID, request("cli-2-1", "good")).await;
    // The same words fail after they worked once.
    model.0.store(true, std::sync::atomic::Ordering::Relaxed);
    daemon.handle_request(UID, request("cli-3-1", "good")).await;
    model.0.store(false, std::sync::atomic::Ordering::Relaxed);
    daemon.handle_request(UID, request("cli-4-1", "more")).await;
    let Response::Conversations { entries, .. } =
        daemon.handle_request(UID, Request::Conversations).await
    else {
        panic!("no listing");
    };
    let id = entries[0].id;
    let past = daemon
        .handle_request(UID, Request::Conversation { id })
        .await;
    let Response::Conversation { turns, .. } = &past else {
        panic!("no conversation");
    };
    let failed: Vec<bool> = turns.iter().map(|turn| turn.failed).collect();
    assert_eq!(
        failed,
        [false, true, false, false, false, true, false, false]
    );
    let replay = Request::EditorReplay {
        conversation: Some(id),
    };
    let replay = daemon.handle_request(UID, replay).await;
    let Response::EditorReplay { turns, older: 0 } = &replay else {
        panic!("no replay");
    };
    let said: Vec<&str> = turns.iter().map(|turn| turn.text.as_str()).collect();
    assert_eq!(said, ["good", "fine", "more", "fine"]);
}
