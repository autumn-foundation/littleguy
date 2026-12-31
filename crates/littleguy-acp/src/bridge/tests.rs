use std::collections::VecDeque;
use std::time::Duration;

use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, Lines};

use super::*;
use crate::rpc::serve;
use crate::wire::{ApprovalEntry, ConnectNeed};

type Held = Arc<Mutex<Vec<mpsc::Sender<Result<Line, DaemonError>>>>>;

/// An assistant that answers from a script and records each request.
#[derive(Debug, Default, Clone)]
struct Script {
    seen: Arc<Mutex<Vec<Request>>>,
    streams: Arc<Mutex<VecDeque<Vec<Line>>>>,
    calls: Arc<Mutex<VecDeque<Response>>>,
    /// A stream that never ends, for a cancel.
    hang: bool,
    /// A call that never answers, for an assistant that stalls.
    stall: bool,
    /// The senders of the streams that hang, kept open.
    open: Held,
}

impl Script {
    fn stream(self, lines: Vec<Line>) -> Self {
        self.streams.lock().unwrap().push_back(lines);
        self
    }

    fn call(self, response: Response) -> Self {
        self.calls.lock().unwrap().push_back(response);
        self
    }

    fn seen(&self) -> Vec<Request> {
        self.seen.lock().unwrap().clone()
    }
}

impl Daemon for Script {
    async fn call(&self, request: Request) -> Result<Response, DaemonError> {
        self.seen.lock().unwrap().push(request);
        tokio::task::yield_now().await;
        if self.stall {
            std::future::pending::<()>().await;
        }
        self.calls
            .lock()
            .unwrap()
            .pop_front()
            .ok_or_else(|| DaemonError::Unreachable(String::from("no scripted answer")))
    }

    async fn stream(
        &self,
        request: Request,
    ) -> Result<mpsc::Receiver<Result<Line, DaemonError>>, DaemonError> {
        self.seen.lock().unwrap().push(request);
        let (tx, rx) = mpsc::channel(64);
        if self.hang {
            self.open.lock().unwrap().push(tx);
            return Ok(rx);
        }
        let lines = self.streams.lock().unwrap().pop_front().unwrap_or_default();
        for line in lines {
            tx.send(Ok(line)).await.unwrap();
        }
        Ok(rx)
    }
}

struct Editor {
    write: tokio::io::WriteHalf<DuplexStream>,
    lines: Lines<BufReader<tokio::io::ReadHalf<DuplexStream>>>,
    next_id: u64,
}

impl Editor {
    async fn send(&mut self, message: Value) {
        let mut line = message.to_string();
        line.push('\n');
        self.write.write_all(line.as_bytes()).await.unwrap();
    }

    async fn ask(&mut self, method: &str, params: Value) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
            .await;
        id
    }

    async fn next(&mut self) -> Value {
        let line = tokio::time::timeout(Duration::from_secs(5), self.lines.next_line())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        serde_json::from_str(&line).unwrap()
    }

    /// Reads until the response of `id`, and returns it with each message
    /// before it.
    async fn until(&mut self, id: u64) -> (Value, Vec<Value>) {
        let mut before = Vec::new();
        loop {
            let message = self.next().await;
            if message["id"] == json!(id) && message.get("method").is_none() {
                return (message, before);
            }
            before.push(message);
        }
    }

    async fn session(&mut self) -> String {
        let id = self.ask("initialize", json!({"protocolVersion": 1})).await;
        let (init, _) = self.until(id).await;
        assert_eq!(init["result"]["protocolVersion"], 1);
        let id = self
            .ask("session/new", json!({"cwd": "/w", "mcpServers": []}))
            .await;
        let (made, _) = self.until(id).await;
        let session = made["result"]["sessionId"].as_str().unwrap().to_owned();
        let commands = self.next().await;
        assert_eq!(
            commands["params"]["update"]["sessionUpdate"],
            "available_commands_update"
        );
        session
    }

    async fn prompt(&mut self, session: &str, text: &str) -> u64 {
        self.ask(
            "session/prompt",
            json!({"sessionId": session, "prompt": [{"type": "text", "text": text}]}),
        )
        .await
    }
}

fn start(script: Script) -> Editor {
    start_on(Bridge::new(script))
}

fn start_on(bridge: Bridge<Script>) -> Editor {
    let (agent, editor) = tokio::io::duplex(1 << 16);
    let (read, write) = tokio::io::split(agent);
    tokio::spawn(serve(read, write, Arc::new(bridge)));
    let (read, write) = tokio::io::split(editor);
    Editor {
        write,
        lines: BufReader::new(read).lines(),
        next_id: 0,
    }
}

fn delta(text: &str) -> Line {
    Line::Piece(Piece::Delta {
        text: text.to_owned(),
    })
}

fn reply(text: &str) -> Response {
    Response::Reply {
        text: text.to_owned(),
    }
}

/// The text of each message chunk in `messages`, joined.
fn said(messages: &[Value]) -> String {
    messages
        .iter()
        .filter(|m| m["params"]["update"]["sessionUpdate"] == "agent_message_chunk")
        .map(|m| {
            m["params"]["update"]["content"]["text"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect()
}

#[tokio::test]
async fn initialize_offers_no_loading_and_names_the_agent() {
    let mut editor = start(Script::default());
    let id = editor
        .ask("initialize", json!({"protocolVersion": 7}))
        .await;
    let (init, _) = editor.until(id).await;
    let result = &init["result"];
    assert_eq!(result["protocolVersion"], 1);
    assert_eq!(result["agentCapabilities"]["loadSession"], false);
    assert_eq!(result["agentInfo"]["name"], "littleguy");
    let id = editor.ask("authenticate", json!({"methodId": "x"})).await;
    assert!(editor.until(id).await.0.get("result").is_some());
}

#[tokio::test]
async fn a_prompt_streams_its_text_and_tool_calls_then_ends_its_turn() {
    let tool = |phase, input: Option<&str>, output: Option<&str>| {
        Line::Piece(Piece::Tool(ToolPiece {
            call: String::from("c1"),
            tool: String::from("web_fetch"),
            effect: String::from("read_only"),
            phase,
            input: input.map(str::to_owned),
            output: output.map(str::to_owned),
        }))
    };
    let script = Script::default().stream(vec![
        Line::Piece(Piece::Restart),
        delta("Let me look."),
        tool(ToolPhase::Start, Some(r#"{"url":"https://a.b"}"#), None),
        tool(ToolPhase::Done, None, Some("page text")),
        Line::Piece(Piece::Restart),
        delta("It says "),
        Line::Response(reply("It says hi.")),
    ]);
    let mut editor = start(script.clone());
    let session = editor.session().await;
    let id = editor.prompt(&session, "read a.b").await;
    let (done, before) = editor.until(id).await;
    assert_eq!(done["result"]["stopReason"], "end_turn");
    assert_eq!(said(&before), "Let me look.\n\nIt says hi.");
    let started = before
        .iter()
        .find(|m| m["params"]["update"]["sessionUpdate"] == "tool_call")
        .unwrap();
    assert_eq!(started["params"]["update"]["toolCallId"], "c1");
    assert_eq!(
        started["params"]["update"]["title"],
        "web_fetch: https://a.b"
    );
    assert_eq!(started["params"]["update"]["kind"], "fetch");
    assert_eq!(started["params"]["update"]["status"], "in_progress");
    assert_eq!(
        started["params"]["update"]["rawInput"],
        json!({"url": "https://a.b"})
    );
    let ended = before
        .iter()
        .find(|m| m["params"]["update"]["sessionUpdate"] == "tool_call_update")
        .unwrap();
    assert_eq!(ended["params"]["update"]["status"], "completed");
    assert_eq!(
        ended["params"]["update"]["content"][0]["content"]["text"],
        "page text"
    );
    match &script.seen()[0] {
        Request::EditorChat {
            message_id,
            text,
            editor,
        } => {
            assert_eq!(
                *editor, None,
                "an editor with no file methods lends no folder"
            );
            assert!(message_id.starts_with("cli-acp-"));
            assert!(message_id.ends_with("-0"));
            assert_eq!(text, "read a.b");
        }
        other => panic!("not a chat: {other:?}"),
    }
}

#[tokio::test]
async fn a_call_that_waits_asks_the_editor_and_an_approval_brings_the_answer() {
    let entry = ApprovalEntry {
        id: 9,
        tool: String::from("run_code"),
        text: String::from("Runtime: bash"),
        connect: None,
    };
    let script = Script::default()
        .stream(vec![
            delta("I will run it."),
            Line::Response(Response::Waiting { approval: 9 }),
        ])
        .call(Response::Approvals {
            entries: vec![entry],
        })
        .stream(vec![Line::Response(reply("It printed 4."))]);
    let mut editor = start(script.clone());
    let session = editor.session().await;
    let id = editor.prompt(&session, "run 2+2").await;
    let ask = loop {
        let message = editor.next().await;
        if message["method"] == "session/request_permission" {
            break message;
        }
    };
    assert_eq!(ask["params"]["toolCall"]["toolCallId"], "approval-9");
    assert_eq!(
        ask["params"]["toolCall"]["content"][0]["content"]["text"],
        "Runtime: bash"
    );
    assert_eq!(ask["params"]["options"][0]["kind"], "allow_once");
    assert_eq!(ask["params"]["options"][1]["kind"], "reject_once");
    editor
        .send(json!({"jsonrpc": "2.0", "id": ask["id"], "result": {"outcome": {"outcome": "selected", "optionId": "approve"}}}))
        .await;
    let (done, before) = editor.until(id).await;
    assert_eq!(done["result"]["stopReason"], "end_turn");
    assert_eq!(said(&before), "It printed 4.");
    match &script.seen()[2] {
        Request::EditorDecide {
            id: 9,
            approve: true,
            reason: None,
            ..
        } => {}
        other => panic!("not an approval: {other:?}"),
    }
}

#[tokio::test]
async fn a_wait_for_a_connect_offers_connected_and_skip() {
    let script = Script::default()
        .stream(vec![Line::Response(Response::Waiting { approval: 9 })])
        .call(Response::Approvals {
            entries: vec![ApprovalEntry {
                id: 9,
                tool: String::from("api_get"),
                text: String::from("Connect `acme`, then the call goes on."),
                connect: Some(ConnectNeed {
                    integration: Some(String::from("acme")),
                }),
            }],
        })
        .stream(vec![Line::Response(reply("It went on."))]);
    let mut editor = start(script);
    let session = editor.session().await;
    let id = editor.prompt(&session, "get it").await;
    let ask = editor.next().await;
    assert_eq!(
        ask["params"]["toolCall"]["title"],
        "Connect an account for request #9: api_get"
    );
    assert_eq!(ask["params"]["options"][0]["name"], "Connected");
    assert_eq!(ask["params"]["options"][1]["name"], "Skip");
    editor
        .send(json!({"jsonrpc": "2.0", "id": ask["id"], "result": {"outcome": {"outcome": "selected", "optionId": "approve"}}}))
        .await;
    let (done, _) = editor.until(id).await;
    assert_eq!(done["result"]["stopReason"], "end_turn");
}

#[tokio::test]
async fn a_denial_sends_its_reason_and_a_cancelled_ask_leaves_the_wait() {
    let script = Script::default()
        .stream(vec![Line::Response(Response::Waiting { approval: 2 })])
        .call(Response::Approvals {
            entries: Vec::new(),
        })
        .stream(vec![Line::Response(reply("Fine, I will not."))])
        .stream(vec![Line::Response(Response::Waiting { approval: 3 })])
        .call(Response::Approvals {
            entries: Vec::new(),
        });
    let mut editor = start(script.clone());
    let session = editor.session().await;
    for (choice, stop) in [
        (
            json!({"outcome": "selected", "optionId": "deny"}),
            "end_turn",
        ),
        (json!({"outcome": "cancelled"}), "cancelled"),
    ] {
        let id = editor.prompt(&session, "do it").await;
        let ask = editor.next().await;
        assert_eq!(ask["method"], "session/request_permission");
        editor
            .send(json!({"jsonrpc": "2.0", "id": ask["id"], "result": {"outcome": choice}}))
            .await;
        let (done, _) = editor.until(id).await;
        assert_eq!(done["result"]["stopReason"], stop);
    }
    match &script.seen()[2] {
        Request::EditorDecide {
            id: 2,
            approve: false,
            reason: Some(reason),
            ..
        } => assert_eq!(reason, DENY_REASON),
        other => panic!("not a denial: {other:?}"),
    }
    assert_eq!(script.seen().len(), 5, "a cancelled ask decides nothing");
}

#[tokio::test]
async fn a_busy_assistant_asks_about_the_call_that_holds_it_then_sends_again() {
    let script = Script::default()
        .stream(vec![Line::Response(Response::Busy { approval: 4 })])
        .call(Response::Approvals {
            entries: Vec::new(),
        })
        .call(reply("The old call ran."))
        .stream(vec![
            delta("Now yours."),
            Line::Response(reply("Now yours.")),
        ]);
    let mut editor = start(script.clone());
    let session = editor.session().await;
    let id = editor.prompt(&session, "hello").await;
    let ask = editor.next().await;
    editor
        .send(json!({"jsonrpc": "2.0", "id": ask["id"], "result": {"outcome": {"outcome": "selected", "optionId": "approve"}}}))
        .await;
    let (done, before) = editor.until(id).await;
    assert_eq!(done["result"]["stopReason"], "end_turn");
    assert_eq!(said(&before), "Now yours.");
    let seen = script.seen();
    assert_eq!(
        seen[0], seen[3],
        "the same message, with the same id, goes again"
    );
}

#[tokio::test]
async fn a_cancel_ends_the_prompt_at_once_and_stops_its_op() {
    let script = Script {
        hang: true,
        ..Script::default()
    }
    .call(Response::Stopped { stopped: true });
    let mut editor = start(script.clone());
    let session = editor.session().await;
    let id = editor.prompt(&session, "a long task").await;
    // The op runs once its stream starts.
    tokio::time::timeout(Duration::from_secs(5), async {
        while script.seen().is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    editor
        .send(
            json!({"jsonrpc": "2.0", "method": "session/cancel", "params": {"sessionId": session}}),
        )
        .await;
    let (done, _) = editor.until(id).await;
    assert_eq!(done["result"]["stopReason"], "cancelled");
    let seen = script.seen();
    let Request::EditorChat { message_id, .. } = &seen[0] else {
        panic!("{seen:?}");
    };
    assert_eq!(
        seen[1..],
        [Request::EditorStop {
            message_id: message_id.clone()
        }]
    );
}

#[tokio::test]
async fn a_slash_command_goes_as_a_command_and_shows_its_answer() {
    let script = Script::default()
        .call(reply("Nothing wakes the assistant in the next 12 hours."))
        .call(Response::Cleared);
    let mut editor = start(script.clone());
    let session = editor.session().await;
    let id = editor.prompt(&session, "/ahead 12").await;
    let (done, before) = editor.until(id).await;
    assert_eq!(done["result"]["stopReason"], "end_turn");
    assert_eq!(
        said(&before),
        "Nothing wakes the assistant in the next 12 hours."
    );
    let id = editor.prompt(&session, "/new").await;
    let (_, before) = editor.until(id).await;
    assert_eq!(said(&before), "A new conversation starts.");
    assert_eq!(
        script.seen(),
        vec![
            Request::EditorCommand {
                line: String::from("/ahead 12")
            },
            Request::EditorCommand {
                line: String::from("/new")
            },
        ]
    );
}

#[tokio::test]
async fn each_end_without_a_reply_says_why() {
    let script = Script::default()
        .stream(vec![Line::Response(Response::NoAnswer {
            reason: String::from("it stopped"),
        })])
        .stream(vec![Line::Response(Response::Dropped)])
        .stream(vec![Line::Response(Response::Duplicate {
            last_answer: Some(String::from("old")),
        })])
        .stream(vec![Line::Response(Response::Error {
            message: String::from("unknown variant `editor_chat`"),
        })])
        .stream(vec![Line::Response(Response::Other {
            kind: String::from("pairing"),
        })])
        .stream(vec![Line::Response(Response::Error {
            message: String::from("the disk is full"),
        })]);
    let mut editor = start(script);
    let session = editor.session().await;
    let mut shown = Vec::new();
    for stop in [
        "refusal", "refusal", "end_turn", "end_turn", "end_turn", "end_turn",
    ] {
        let id = editor.prompt(&session, "hi").await;
        let (done, before) = editor.until(id).await;
        assert_eq!(done["result"]["stopReason"], stop);
        shown.push(said(&before));
    }
    assert!(shown[0].contains("it stopped"));
    assert!(shown[1].contains("dropped"));
    assert_eq!(shown[2], "old");
    assert!(shown[3].contains("too old for an editor"));
    assert!(shown[4].contains("pairing"));
    assert!(shown[5].contains("the disk is full"));
}

#[tokio::test]
async fn a_closed_stream_or_an_unknown_session_is_an_error() {
    let mut editor = start(Script::default());
    let session = editor.session().await;
    let id = editor.prompt(&session, "hi").await;
    let (done, _) = editor.until(id).await;
    assert!(
        done["error"]["message"]
            .as_str()
            .unwrap()
            .contains("closed the stream")
    );
    let id = editor.prompt("nobody", "hi").await;
    let (done, _) = editor.until(id).await;
    assert_eq!(done["error"]["code"], crate::rpc::INVALID_PARAMS);
    let id = editor.ask("session/load", json!({})).await;
    let (done, _) = editor.until(id).await;
    assert_eq!(done["error"]["code"], crate::rpc::METHOD_NOT_FOUND);
}

impl Editor {
    /// A session in `cwd` of an editor that reads and writes files.
    async fn session_in(&mut self, cwd: &std::path::Path) -> String {
        self.session_with(
            cwd,
            json!({"fs": {"readTextFile": true, "writeTextFile": true}}),
        )
        .await
    }

    /// A session in `cwd` of an editor with the capabilities `caps`.
    async fn session_with(&mut self, cwd: &std::path::Path, caps: Value) -> String {
        let id = self
            .ask(
                "initialize",
                json!({"protocolVersion": 1, "clientCapabilities": caps}),
            )
            .await;
        self.until(id).await;
        let id = self
            .ask(
                "session/new",
                json!({"cwd": cwd.display().to_string(), "mcpServers": []}),
            )
            .await;
        let (made, _) = self.until(id).await;
        assert_eq!(made["result"]["modes"]["currentModeId"], "ask");
        let session = made["result"]["sessionId"].as_str().unwrap().to_owned();
        self.next().await;
        session
    }

    /// Reads until a request of the bridge with `method`.
    async fn asked(&mut self, method: &str) -> Value {
        loop {
            let message = self.next().await;
            if message["method"] == method && message.get("id").is_some() {
                return message;
            }
        }
    }

    async fn answer(&mut self, request: &Value, result: Value) {
        self.send(json!({"jsonrpc": "2.0", "id": request["id"], "result": result}))
            .await;
    }

    /// Answers `request` with an error, as an editor does for a file that
    /// it does not have.
    async fn refuse(&mut self, request: &Value) {
        self.send(json!({"jsonrpc": "2.0", "id": request["id"], "error": {"code": -32603, "message": "not found"}}))
            .await;
    }

    /// Answers the next read of the editor with an error.
    async fn has_no_file(&mut self) {
        let read = self.asked("fs/read_text_file").await;
        self.refuse(&read).await;
    }
}

fn editor_call(op: crate::wire::EditorOp) -> Line {
    Line::Piece(Piece::EditorCall(crate::wire::EditorCall {
        call: String::from("e-0"),
        tool_call: String::from("t-1"),
        op,
    }))
}

fn answers(script: &Script) -> Vec<crate::wire::EditorAnswer> {
    script
        .seen()
        .into_iter()
        .filter_map(|request| match request {
            Request::EditorAnswer { call, answer } => {
                assert_eq!(call, "e-0");
                Some(answer)
            }
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn an_editor_read_goes_through_the_editor_and_its_text_goes_back() {
    use crate::wire::{EditorAnswer, EditorOp};
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.rs"), "on disk").unwrap();
    let script = Script::default()
        .stream(vec![
            editor_call(EditorOp::Read {
                path: String::from("a.rs"),
                line: Some(2),
                limit: None,
            }),
            editor_call(EditorOp::Read {
                path: String::from("gone.rs"),
                line: None,
                limit: None,
            }),
            Line::Response(reply("Read it.")),
        ])
        .call(Response::Answered)
        .call(Response::Answered);
    let mut editor = start(script.clone());
    let session = editor.session_in(dir.path()).await;
    let id = editor.prompt(&session, "read a.rs").await;
    let read = editor.asked("fs/read_text_file").await;
    assert_eq!(
        read["params"]["path"],
        dir.path().join("a.rs").display().to_string()
    );
    assert_eq!(read["params"]["line"], 2);
    editor
        .answer(&read, json!({"content": "unsaved text"}))
        .await;
    // The editor decides first, then the disk: no file anywhere.
    editor.has_no_file().await;
    let (done, _) = editor.until(id).await;
    assert_eq!(done["result"]["stopReason"], "end_turn");
    assert_eq!(
        answers(&script),
        vec![
            EditorAnswer::Text {
                text: String::from("unsaved text")
            },
            EditorAnswer::Missing,
        ]
    );
    match &script.seen()[0] {
        Request::EditorChat {
            editor: Some(folder),
            ..
        } => {
            assert_eq!(folder.cwd, dir.path().display().to_string());
            assert!(folder.write);
        }
        other => panic!("no folder: {other:?}"),
    }
}

#[tokio::test]
async fn an_edit_shows_its_diff_and_waits_for_a_permission_in_ask_mode() {
    use crate::wire::{EditorAnswer, EditorOp, FileWrite};
    let dir = tempfile::tempdir().unwrap();
    let write = || {
        editor_call(EditorOp::Write {
            files: vec![FileWrite {
                path: String::from("src/new.rs"),
                old: None,
                new: String::from("fn main() {}\n"),
            }],
        })
    };
    let script = Script::default()
        .stream(vec![write(), Line::Response(reply("Refused."))])
        .call(Response::Answered)
        .stream(vec![write(), Line::Response(reply("Written."))])
        .call(Response::Answered)
        .stream(vec![write(), Line::Response(reply("Written again."))])
        .call(Response::Answered);
    let mut editor = start(script.clone());
    let session = editor.session_in(dir.path()).await;
    let full = dir.path().join("src").join("new.rs").display().to_string();
    // Ask mode: the owner rejects, then allows.
    for (option, then) in [("reject", None), ("allow", Some(()))] {
        let id = editor.prompt(&session, "add a file").await;
        let mut diff = None;
        let ask = loop {
            let message = editor.next().await;
            if message["params"]["update"]["sessionUpdate"] == "tool_call_update" {
                diff = Some(message.clone());
            }
            if message["method"] == "session/request_permission" {
                break message;
            }
        };
        let diff = diff.expect("the diff shows before the question");
        assert_eq!(diff["params"]["update"]["toolCallId"], "t-1");
        let content = &diff["params"]["update"]["content"][0];
        assert_eq!(content["type"], "diff");
        assert_eq!(content["path"], full);
        assert_eq!(content["oldText"], Value::Null);
        assert_eq!(content["newText"], "fn main() {}\n");
        assert_eq!(ask["params"]["toolCall"]["toolCallId"], "t-1");
        editor
            .answer(
                &ask,
                json!({"outcome": {"outcome": "selected", "optionId": option}}),
            )
            .await;
        if then.is_some() {
            // The file is still new after the question.
            editor.has_no_file().await;
            let written = editor.asked("fs/write_text_file").await;
            assert_eq!(written["params"]["path"], full);
            assert_eq!(written["params"]["content"], "fn main() {}\n");
            editor.answer(&written, Value::Null).await;
        }
        editor.until(id).await;
    }
    // Edit mode: no question.
    let id = editor
        .ask(
            "session/set_mode",
            json!({"sessionId": session, "modeId": "edit"}),
        )
        .await;
    let (set, _) = editor.until(id).await;
    assert!(set.get("error").is_none());
    let id = editor.prompt(&session, "add it again").await;
    editor.has_no_file().await;
    let written = editor.asked("fs/write_text_file").await;
    editor.answer(&written, Value::Null).await;
    let (_, before) = editor.until(id).await;
    assert!(
        before
            .iter()
            .all(|m| m["method"] != "session/request_permission")
    );
    assert_eq!(
        answers(&script),
        vec![
            EditorAnswer::Refused,
            EditorAnswer::Done,
            EditorAnswer::Done
        ]
    );
    let id = editor
        .ask(
            "session/set_mode",
            json!({"sessionId": session, "modeId": "yolo"}),
        )
        .await;
    let (bad, _) = editor.until(id).await;
    assert_eq!(bad["error"]["code"], crate::rpc::INVALID_PARAMS);
}

#[cfg(unix)]
#[cfg(unix)]
#[tokio::test]
async fn a_link_out_of_the_folder_is_refused_on_this_machine() {
    use crate::wire::{EditorAnswer, EditorOp, FileWrite};
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("secret"), "s").unwrap();
    let dir = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(outside.path(), dir.path().join("out")).unwrap();
    let script = Script::default()
        .stream(vec![
            editor_call(EditorOp::Read {
                path: String::from("out/secret"),
                line: None,
                limit: None,
            }),
            editor_call(EditorOp::Write {
                files: vec![FileWrite {
                    path: String::from("out/new"),
                    old: None,
                    new: String::from("x"),
                }],
            }),
            Line::Response(reply("No.")),
        ])
        .call(Response::Answered)
        .call(Response::Answered);
    let mut editor = start(script.clone());
    let session = editor.session_in(dir.path()).await;
    let id = editor.prompt(&session, "read out/secret").await;
    let (_, before) = editor.until(id).await;
    assert!(
        before.iter().all(|m| m.get("id").is_none()),
        "no fs request"
    );
    let got = answers(&script);
    assert_eq!(got.len(), 2);
    for answer in got {
        match answer {
            EditorAnswer::Failed { message } => assert!(message.contains("symbolic link")),
            other => panic!("not refused: {other:?}"),
        }
    }
}

impl Editor {
    /// Allows the command that waits, then plays the terminal of the
    /// editor: it makes `term-1` in `cwd`, the command exits 0, and its
    /// output is `test result: ok`.
    async fn allows_and_runs(&mut self, cwd: &std::path::Path) {
        let editor = self;
        let ask = editor.asked("session/request_permission").await;
        editor
            .answer(
                &ask,
                json!({"outcome": {"outcome": "selected", "optionId": "allow"}}),
            )
            .await;
        let create = editor.asked("terminal/create").await;
        assert_eq!(create["params"]["command"], "cargo");
        assert_eq!(create["params"]["args"], json!(["test"]));
        assert_eq!(create["params"]["cwd"], cwd.display().to_string());
        assert_eq!(
            create["params"]["outputByteLimit"],
            crate::files::OUTPUT_LIMIT
        );
        editor
            .answer(&create, json!({"terminalId": "term-1"}))
            .await;
        let mut shown = None;
        let wait = loop {
            let message = editor.next().await;
            if message["params"]["update"]["sessionUpdate"] == "tool_call_update" {
                shown = Some(message.clone());
            }
            if message["method"] == "terminal/wait_for_exit" {
                break message;
            }
        };
        let shown = shown.expect("the terminal shows on the tool call");
        assert_eq!(shown["params"]["update"]["content"][0]["type"], "terminal");
        assert_eq!(
            shown["params"]["update"]["content"][0]["terminalId"],
            "term-1"
        );
        assert_eq!(wait["params"]["terminalId"], "term-1");
        editor
            .answer(&wait, json!({"exitCode": 0, "signal": null}))
            .await;
        let output = editor.asked("terminal/output").await;
        editor
            .answer(
                &output,
                json!({"output": "test result: ok", "truncated": false, "exitStatus": {"exitCode": 0}}),
            )
            .await;
        let release = editor.asked("terminal/release").await;
        assert_eq!(release["params"]["terminalId"], "term-1");
        editor.answer(&release, Value::Null).await;
    }
}

#[tokio::test]
async fn a_command_asks_each_time_then_runs_in_a_terminal_of_the_editor() {
    use crate::wire::{EditorAnswer, EditorOp};
    let dir = tempfile::tempdir().unwrap();
    let run = || {
        editor_call(EditorOp::Run {
            command: String::from("cargo"),
            args: vec![String::from("test")],
        })
    };
    let script = Script::default()
        .stream(vec![run(), Line::Response(reply("Refused."))])
        .call(Response::Answered)
        .stream(vec![run(), Line::Response(reply("Ran."))])
        .call(Response::Answered);
    let mut editor = start(script.clone());
    let caps = json!({"fs": {"readTextFile": true, "writeTextFile": true}, "terminal": true});
    let session = editor.session_with(dir.path(), caps).await;
    // Edit mode lets edits go, but each command still asks.
    let id = editor
        .ask(
            "session/set_mode",
            json!({"sessionId": session, "modeId": "edit"}),
        )
        .await;
    editor.until(id).await;
    let id = editor.prompt(&session, "test it").await;
    let ask = editor.asked("session/request_permission").await;
    assert_eq!(ask["params"]["toolCall"]["title"], "Run `cargo test`");
    assert_eq!(ask["params"]["toolCall"]["kind"], "execute");
    let kinds: Vec<&str> = ask["params"]["options"]
        .as_array()
        .unwrap()
        .iter()
        .map(|option| option["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["allow_once", "reject_once"]);
    editor
        .answer(
            &ask,
            json!({"outcome": {"outcome": "selected", "optionId": "reject"}}),
        )
        .await;
    let (_, before) = editor.until(id).await;
    assert!(before.iter().all(|m| m["method"] != "terminal/create"));

    let id = editor.prompt(&session, "test it now").await;
    editor.allows_and_runs(dir.path()).await;
    editor.until(id).await;
    assert_eq!(
        answers(&script),
        vec![
            EditorAnswer::Refused,
            EditorAnswer::Ran {
                output: String::from("test result: ok"),
                truncated: false,
                exit_code: Some(0),
                signal: None,
                timed_out: false,
            },
        ]
    );
    match &script.seen()[0] {
        Request::EditorChat {
            editor: Some(folder),
            ..
        } => assert!(folder.terminal),
        other => panic!("no folder: {other:?}"),
    }
}

#[tokio::test]
async fn an_editor_without_terminals_lends_none() {
    let dir = tempfile::tempdir().unwrap();
    let script = Script::default().stream(vec![Line::Response(reply("Hi."))]);
    let mut editor = start(script.clone());
    let session = editor.session_in(dir.path()).await;
    let id = editor.prompt(&session, "hi").await;
    editor.until(id).await;
    match &script.seen()[0] {
        Request::EditorChat {
            editor: Some(folder),
            ..
        } => assert!(!folder.terminal),
        other => panic!("no folder: {other:?}"),
    }
}

/// With a fresh assistant for each session, a session opens its own at
/// its first prompt, in its folder, and keeps it for the next prompt. A
/// session that never prompts opens none.
#[tokio::test]
async fn each_fresh_session_opens_its_own_assistant_once() {
    let opened: Arc<Mutex<Vec<(String, Script)>>> = Arc::default();
    let kept = Arc::clone(&opened);
    let open: Opener<Script> = Arc::new(move |cwd| {
        let script = Script::default()
            .stream(vec![Line::Response(reply("one"))])
            .stream(vec![Line::Response(reply("two"))]);
        kept.lock().unwrap().push((cwd, script.clone()));
        Box::pin(async move { Ok(script) })
    });
    let mut editor = start_on(Bridge::fresh(open));
    let first = editor.session().await;
    let second = editor.session().await;
    let _idle = editor.session().await;
    for session in [&first, &second, &first] {
        let id = editor.prompt(session, "hi").await;
        let (done, _) = editor.until(id).await;
        assert_eq!(done["result"]["stopReason"], "end_turn");
    }
    let opened = opened.lock().unwrap().clone();
    assert_eq!(opened.len(), 2, "one for each session that prompted");
    assert!(opened.iter().all(|(cwd, _)| cwd == "/w"));
    assert_eq!(
        opened[0].1.seen().len(),
        2,
        "the first session kept its own"
    );
    assert_eq!(opened[1].1.seen().len(), 1);
}

#[tokio::test]
async fn a_fresh_session_that_cannot_open_says_why() {
    let open: Opener<Script> = Arc::new(|_| {
        Box::pin(async { Err(DaemonError::Unreachable(String::from("no model key"))) })
    });
    let mut editor = start_on(Bridge::fresh(open));
    let session = editor.session().await;
    let id = editor.prompt(&session, "hi").await;
    let (done, _) = editor.until(id).await;
    let message = done["error"]["message"].as_str().unwrap();
    assert!(message.contains("no model key"), "{done}");
}

/// The owner may change a file while the question waits. The edit then
/// writes nothing. A write that fails halfway puts back each file that it
/// wrote, so an edit stays all or none.
#[tokio::test]
async fn an_edit_checks_each_file_again_and_undoes_a_half_write() {
    use crate::wire::{EditorAnswer, EditorOp, FileWrite};
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.rs"), "a1").unwrap();
    std::fs::write(dir.path().join("b.rs"), "b1").unwrap();
    let write = || {
        editor_call(EditorOp::Write {
            files: vec![
                FileWrite {
                    path: String::from("a.rs"),
                    old: Some(String::from("a1")),
                    new: String::from("a2"),
                },
                FileWrite {
                    path: String::from("b.rs"),
                    old: Some(String::from("b1")),
                    new: String::from("b2"),
                },
            ],
        })
    };
    let script = Script::default()
        .stream(vec![write(), Line::Response(reply("Stale."))])
        .call(Response::Answered)
        .stream(vec![write(), Line::Response(reply("Half."))])
        .call(Response::Answered);
    let mut editor = start(script.clone());
    let session = editor.session_in(dir.path()).await;
    let allow = json!({"outcome": {"outcome": "selected", "optionId": "allow"}});

    let id = editor.prompt(&session, "edit both").await;
    let ask = editor.asked("session/request_permission").await;
    editor.answer(&ask, allow.clone()).await;
    let read = editor.asked("fs/read_text_file").await;
    editor
        .answer(&read, json!({"content": "a1 and the owner"}))
        .await;
    let (_, before) = editor.until(id).await;
    assert!(before.iter().all(|m| m["method"] != "fs/write_text_file"));

    let id = editor.prompt(&session, "edit both again").await;
    let ask = editor.asked("session/request_permission").await;
    editor.answer(&ask, allow).await;
    for text in ["a1", "b1"] {
        let read = editor.asked("fs/read_text_file").await;
        editor.answer(&read, json!({"content": text})).await;
    }
    let first = editor.asked("fs/write_text_file").await;
    assert_eq!(first["params"]["content"], "a2");
    editor.answer(&first, Value::Null).await;
    let second = editor.asked("fs/write_text_file").await;
    assert_eq!(second["params"]["content"], "b2");
    editor.refuse(&second).await;
    let back = editor.asked("fs/write_text_file").await;
    assert_eq!(back["params"]["content"], "a1", "a.rs goes back");
    editor.answer(&back, Value::Null).await;
    editor.until(id).await;

    let answers = answers(&script);
    assert!(
        matches!(&answers[0], EditorAnswer::Failed { message } if message.contains("changed in the editor")),
        "{answers:?}"
    );
    assert!(
        matches!(&answers[1], EditorAnswer::Failed { message } if message.contains("No file changed")),
        "{answers:?}"
    );
}

/// A cancel while the owner looks at an edit ends the editor call, so
/// the op does not wait for an answer that never comes.
#[tokio::test]
async fn a_cancel_ends_the_editor_call_that_waits() {
    use crate::wire::{EditorAnswer, EditorOp, FileWrite};
    let dir = tempfile::tempdir().unwrap();
    let script = Script::default()
        .stream(vec![editor_call(EditorOp::Write {
            files: vec![FileWrite {
                path: String::from("new.rs"),
                old: None,
                new: String::from("x"),
            }],
        })])
        .call(Response::Answered);
    let mut editor = start(script.clone());
    let session = editor.session_in(dir.path()).await;
    let id = editor.prompt(&session, "add it").await;
    editor.asked("session/request_permission").await;
    editor
        .send(
            json!({"jsonrpc": "2.0", "method": "session/cancel", "params": {"sessionId": session}}),
        )
        .await;
    let (done, _) = editor.until(id).await;
    assert_eq!(done["result"]["stopReason"], "cancelled");
    // The cancel can also come in the middle of a write, so the answer never
    // says that the owner refused it.
    let answers = answers(&script);
    assert!(
        matches!(&answers[..], [EditorAnswer::Failed { message }] if message.contains("cancelled")),
        "{answers:?}"
    );
}

/// Two paths of one edit that name one file write nothing.
#[cfg(unix)]
#[cfg(unix)]
#[tokio::test]
async fn an_edit_of_one_file_under_two_names_writes_nothing() {
    use crate::wire::{EditorAnswer, EditorOp, FileWrite};
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.rs"), "a").unwrap();
    std::os::unix::fs::symlink(dir.path().join("a.rs"), dir.path().join("b.rs")).unwrap();
    let file = |path: &str, new: &str| FileWrite {
        path: path.to_owned(),
        old: Some(String::from("a")),
        new: new.to_owned(),
    };
    let script = Script::default()
        .stream(vec![
            editor_call(EditorOp::Write {
                files: vec![file("a.rs", "a1"), file("b.rs", "a2")],
            }),
            Line::Response(reply("No.")),
        ])
        .call(Response::Answered);
    let mut editor = start(script.clone());
    let session = editor.session_in(dir.path()).await;
    let id = editor.prompt(&session, "edit").await;
    let (_, before) = editor.until(id).await;
    assert!(
        before
            .iter()
            .all(|m| m["method"] != "session/request_permission")
    );
    let answers = answers(&script);
    assert!(
        matches!(&answers[0], EditorAnswer::Failed { message } if message.contains("another path")),
        "{answers:?}"
    );
}

/// A cancel while a command runs kills it and releases its terminal, so
/// the command does not outlive its prompt.
#[tokio::test]
async fn a_cancel_kills_the_command_and_releases_its_terminal() {
    use crate::wire::EditorOp;
    let dir = tempfile::tempdir().unwrap();
    let script = Script::default()
        .stream(vec![editor_call(EditorOp::Run {
            command: String::from("sleep"),
            args: vec![String::from("600")],
        })])
        .call(Response::Answered);
    let mut editor = start(script.clone());
    let caps = json!({"fs": {"readTextFile": true, "writeTextFile": true}, "terminal": true});
    let session = editor.session_with(dir.path(), caps).await;
    let id = editor.prompt(&session, "wait").await;
    let ask = editor.asked("session/request_permission").await;
    editor
        .answer(
            &ask,
            json!({"outcome": {"outcome": "selected", "optionId": "allow"}}),
        )
        .await;
    let create = editor.asked("terminal/create").await;
    editor
        .answer(&create, json!({"terminalId": "term-9"}))
        .await;
    editor.asked("terminal/wait_for_exit").await;
    editor
        .send(
            json!({"jsonrpc": "2.0", "method": "session/cancel", "params": {"sessionId": session}}),
        )
        .await;
    let (done, seen) = editor.until(id).await;
    assert_eq!(done["result"]["stopReason"], "cancelled");
    let mut methods: Vec<&str> = seen
        .iter()
        .filter_map(|m| m["method"].as_str())
        .filter(|m| m.starts_with("terminal/"))
        .collect();
    // The kill and the release may come after the reply to the prompt.
    let mut later = Vec::new();
    while !methods.contains(&"terminal/release") && later.len() < 2 {
        later.push(editor.next().await);
        methods = seen
            .iter()
            .chain(later.iter())
            .filter_map(|m| m["method"].as_str())
            .filter(|m| m.starts_with("terminal/"))
            .collect();
    }
    assert_eq!(methods, ["terminal/kill", "terminal/release"]);
    for message in seen.iter().chain(later.iter()) {
        if message["method"]
            .as_str()
            .is_some_and(|m| m.starts_with("terminal/"))
        {
            assert_eq!(message["params"]["terminalId"], "term-9");
        }
    }
}

/// An editor that runs commands but reads no files still lends its
/// terminals, and no files.
#[tokio::test]
async fn an_editor_with_terminals_only_lends_them() {
    let dir = tempfile::tempdir().unwrap();
    let script = Script::default().stream(vec![Line::Response(reply("Hi."))]);
    let mut editor = start(script.clone());
    let caps = json!({"terminal": true});
    let session = editor.session_with(dir.path(), caps).await;
    let id = editor.prompt(&session, "hi").await;
    editor.until(id).await;
    match &script.seen()[0] {
        Request::EditorChat {
            editor: Some(folder),
            ..
        } => {
            assert!(folder.terminal);
            assert!(!folder.read);
            assert!(!folder.write);
        }
        other => panic!("no folder: {other:?}"),
    }
}

/// A cancel before the editor says which terminal it made still kills
/// that terminal and releases it, once its id comes.
#[tokio::test]
async fn a_cancel_while_the_terminal_is_made_kills_it_when_it_comes() {
    use crate::wire::EditorOp;
    let dir = tempfile::tempdir().unwrap();
    let script = Script::default()
        .stream(vec![editor_call(EditorOp::Run {
            command: String::from("sleep"),
            args: vec![String::from("600")],
        })])
        .call(Response::Answered);
    let mut editor = start(script.clone());
    let caps = json!({"fs": {"readTextFile": true, "writeTextFile": true}, "terminal": true});
    let session = editor.session_with(dir.path(), caps).await;
    let id = editor.prompt(&session, "wait").await;
    let ask = editor.asked("session/request_permission").await;
    editor
        .answer(
            &ask,
            json!({"outcome": {"outcome": "selected", "optionId": "allow"}}),
        )
        .await;
    let create = editor.asked("terminal/create").await;
    editor
        .send(
            json!({"jsonrpc": "2.0", "method": "session/cancel", "params": {"sessionId": session}}),
        )
        .await;
    let (done, _) = editor.until(id).await;
    assert_eq!(done["result"]["stopReason"], "cancelled");
    editor
        .answer(&create, json!({"terminalId": "term-late"}))
        .await;
    let kill = editor.asked("terminal/kill").await;
    assert_eq!(kill["params"]["terminalId"], "term-late");
    let release = editor.asked("terminal/release").await;
    assert_eq!(release["params"]["terminalId"], "term-late");
}

/// An assistant that stalls on the stop does not hold the cancel.
#[tokio::test]
async fn a_stalled_stop_does_not_hold_the_cancel() {
    let script = Script {
        hang: true,
        stall: true,
        ..Script::default()
    };
    let mut editor = start(script.clone());
    let session = editor.session().await;
    let id = editor.prompt(&session, "a long task").await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while script.seen().is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    editor
        .send(
            json!({"jsonrpc": "2.0", "method": "session/cancel", "params": {"sessionId": session}}),
        )
        .await;
    let (done, _) = editor.until(id).await;
    assert_eq!(done["result"]["stopReason"], "cancelled");
    assert!(matches!(script.seen()[1], Request::EditorStop { .. }));
}

/// Issue 318: the owner allows the edit late, so little of the wait of the
/// tool stays. The check after the permission stops at `WRITE_LIMIT`, and
/// no file changes.
#[tokio::test(start_paused = true)]
async fn an_edit_writes_nothing_after_its_window() {
    use crate::files::{PERMISSION_LIMIT, WRITE_LIMIT};
    use crate::wire::{EditorAnswer, EditorOp, FileWrite};
    let dir = tempfile::tempdir().unwrap();
    let write = editor_call(EditorOp::Write {
        files: vec![FileWrite {
            path: String::from("a.rs"),
            old: Some(String::from("x\n")),
            new: String::from("y\n"),
        }],
    });
    let script = Script::default()
        .stream(vec![write, Line::Response(reply("Late."))])
        .call(Response::Answered);
    let mut editor = start(script.clone());
    let session = editor.session_in(dir.path()).await;
    let id = editor.prompt(&session, "edit a.rs").await;
    let ask = editor.asked("session/request_permission").await;
    // The owner allows just before the permission prompt ends.
    let late = PERMISSION_LIMIT
        .checked_sub(Duration::from_secs(1))
        .unwrap();
    tokio::time::sleep(late).await;
    editor
        .answer(
            &ask,
            json!({"outcome": {"outcome": "selected", "optionId": "allow"}}),
        )
        .await;
    // The editor does not answer the check. The window ends `WRITE_LIMIT`
    // after the call, not after the permission. A window that starts at
    // the permission ends minutes later, and `next` fails first.
    editor.asked("fs/read_text_file").await;
    tokio::time::sleep(WRITE_LIMIT.checked_sub(late).unwrap()).await;
    let (_, before) = editor.until(id).await;
    assert!(
        before.iter().all(|m| m["method"] != "fs/write_text_file"),
        "{before:?}"
    );
    match answers(&script).as_slice() {
        [EditorAnswer::Failed { message }] => {
            assert!(
                message.contains("did not start its write in time"),
                "{message}"
            );
        }
        other => panic!("not a failure: {other:?}"),
    }
}

/// An empty prompt starts no op: the model gets no empty owner turn.
#[tokio::test]
async fn an_empty_prompt_starts_no_op() {
    let script = Script::default();
    let mut editor = start(script.clone());
    let session = editor.session().await;
    for prompt in [json!([]), json!([{"type": "text", "text": " \n"}])] {
        let id = editor
            .ask(
                "session/prompt",
                json!({"sessionId": session, "prompt": prompt}),
            )
            .await;
        let (done, _) = editor.until(id).await;
        assert_eq!(done["result"]["stopReason"], "end_turn", "{done}");
    }
    assert_eq!(script.seen(), Vec::new());
}

/// Review of issue 318: a command gets the time that its permission left.
/// The owner allows at once, and the command runs past `PERMISSION_LIMIT`
/// and still ends well.
#[tokio::test(start_paused = true)]
async fn a_command_gets_the_time_that_its_permission_left() {
    use crate::files::PERMISSION_LIMIT;
    use crate::wire::{EditorAnswer, EditorOp};
    let dir = tempfile::tempdir().unwrap();
    let run = editor_call(EditorOp::Run {
        command: String::from("cargo"),
        args: vec![String::from("test")],
    });
    let script = Script::default()
        .stream(vec![run, Line::Response(reply("Ran."))])
        .call(Response::Answered);
    let mut editor = start(script.clone());
    let caps = json!({"terminal": true});
    let session = editor.session_with(dir.path(), caps).await;
    let id = editor.prompt(&session, "test it").await;
    let ask = editor.asked("session/request_permission").await;
    editor
        .answer(
            &ask,
            json!({"outcome": {"outcome": "selected", "optionId": "allow"}}),
        )
        .await;
    let create = editor.asked("terminal/create").await;
    editor
        .answer(&create, json!({"terminalId": "term-1"}))
        .await;
    let wait = editor.asked("terminal/wait_for_exit").await;
    tokio::time::sleep(PERMISSION_LIMIT + Duration::from_mins(1)).await;
    editor
        .answer(&wait, json!({"exitCode": 0, "signal": null}))
        .await;
    let output = editor.asked("terminal/output").await;
    editor
        .answer(
            &output,
            json!({"output": "ok", "truncated": false, "exitStatus": {"exitCode": 0}}),
        )
        .await;
    let release = editor.asked("terminal/release").await;
    editor.answer(&release, Value::Null).await;
    editor.until(id).await;
    match answers(&script).as_slice() {
        [EditorAnswer::Ran { timed_out, .. }] => assert!(!timed_out, "the bridge killed it"),
        other => panic!("not a run: {other:?}"),
    }
}

/// Review of issue 318: the time of a command counts from its call. An
/// owner who allows late leaves the command less time.
#[tokio::test(start_paused = true)]
async fn a_late_permission_leaves_a_command_less_time() {
    use crate::files::{PERMISSION_LIMIT, RUN_LIMIT};
    use crate::wire::EditorOp;
    let dir = tempfile::tempdir().unwrap();
    let run = editor_call(EditorOp::Run {
        command: String::from("sleep"),
        args: vec![String::from("999")],
    });
    let script = Script::default()
        .stream(vec![run, Line::Response(reply("Killed."))])
        .call(Response::Answered);
    let mut editor = start(script.clone());
    let caps = json!({"terminal": true});
    let session = editor.session_with(dir.path(), caps).await;
    editor.prompt(&session, "wait").await;
    let ask = editor.asked("session/request_permission").await;
    let late = PERMISSION_LIMIT
        .checked_sub(Duration::from_secs(1))
        .unwrap();
    tokio::time::sleep(late).await;
    editor
        .answer(
            &ask,
            json!({"outcome": {"outcome": "selected", "optionId": "allow"}}),
        )
        .await;
    let create = editor.asked("terminal/create").await;
    editor
        .answer(&create, json!({"terminalId": "term-1"}))
        .await;
    editor.asked("terminal/wait_for_exit").await;
    // The command never exits. The bridge kills it `RUN_LIMIT` after the
    // call, not `RUN_LIMIT` after the permission.
    tokio::time::sleep(RUN_LIMIT.checked_sub(late).unwrap()).await;
    let kill = editor.asked("terminal/kill").await;
    assert_eq!(kill["params"]["terminalId"], "term-1");
}

/// Issue #305: an answer too large for the link goes as a failure with a
/// clear message. The daemon refuses the failure here, and the bridge does
/// not send it again.
#[tokio::test]
async fn an_answer_too_large_for_the_link_goes_as_a_failure() {
    use crate::wire::{EditorAnswer, EditorOp, MAX_ANSWER_BYTES};
    let dir = tempfile::tempdir().unwrap();
    let script = Script::default()
        .stream(vec![
            editor_call(EditorOp::Read {
                path: String::from("big.txt"),
                line: None,
                limit: None,
            }),
            Line::Response(reply("Too big.")),
        ])
        .call(Response::Error {
            message: String::from("no editor call `e-0` waits for an answer"),
        });
    let mut editor = start(script.clone());
    let session = editor.session_in(dir.path()).await;
    let id = editor.prompt(&session, "read big.txt").await;
    let read = editor.asked("fs/read_text_file").await;
    let text = "x".repeat(MAX_ANSWER_BYTES);
    editor.answer(&read, json!({"content": text})).await;
    let (done, _) = editor.until(id).await;
    assert_eq!(done["result"]["stopReason"], "end_turn");
    let answers = answers(&script);
    assert_eq!(answers.len(), 1, "{answers:?}");
    assert!(
        matches!(&answers[0], EditorAnswer::Failed { message } if message.contains("too large for the editor link")),
        "{answers:?}"
    );
}

/// Issue #305: when the assistant refuses an answer, the call gets one
/// failure with the reason. A refused failure gets no second try.
#[tokio::test]
async fn a_refused_answer_fails_the_call_once_with_the_reason() {
    use crate::wire::{EditorAnswer, EditorOp};
    let dir = tempfile::tempdir().unwrap();
    let refused = || Response::Error {
        message: String::from("the request is longer than 65536 bytes"),
    };
    let script = Script::default()
        .stream(vec![
            editor_call(EditorOp::Read {
                path: String::from("a.txt"),
                line: None,
                limit: None,
            }),
            Line::Response(reply("Refused.")),
        ])
        .call(refused())
        .call(refused());
    let mut editor = start(script.clone());
    let session = editor.session_in(dir.path()).await;
    let id = editor.prompt(&session, "read a.txt").await;
    let read = editor.asked("fs/read_text_file").await;
    editor.answer(&read, json!({"content": "text"})).await;
    let (done, _) = editor.until(id).await;
    assert_eq!(done["result"]["stopReason"], "end_turn");
    let answers = answers(&script);
    assert_eq!(answers.len(), 2, "{answers:?}");
    assert_eq!(
        answers[0],
        EditorAnswer::Text {
            text: String::from("text")
        }
    );
    assert!(
        matches!(&answers[1], EditorAnswer::Failed { message } if message.contains("the request is longer than 65536 bytes")),
        "{answers:?}"
    );
}

/// Issue #305: when the send of an answer fails, the call gets one failure
/// with the reason, cut to a short length.
#[tokio::test]
async fn a_lost_answer_fails_the_call_with_a_short_reason() {
    use crate::wire::{EditorAnswer, EditorOp};
    let dir = tempfile::tempdir().unwrap();
    let page = format!("zerg answered 413: {}", "<p>too big</p>".repeat(1_000));
    let script = Script::default()
        .stream(vec![
            editor_call(EditorOp::Read {
                path: String::from("a.txt"),
                line: None,
                limit: None,
            }),
            Line::Response(reply("Lost.")),
        ])
        .call(Response::Error { message: page })
        .call(Response::Answered);
    let mut editor = start(script.clone());
    let session = editor.session_in(dir.path()).await;
    let id = editor.prompt(&session, "read a.txt").await;
    let read = editor.asked("fs/read_text_file").await;
    editor.answer(&read, json!({"content": "text"})).await;
    let (done, _) = editor.until(id).await;
    assert_eq!(done["result"]["stopReason"], "end_turn");
    let answers = answers(&script);
    assert_eq!(answers.len(), 2, "{answers:?}");
    match &answers[1] {
        EditorAnswer::Failed { message } => {
            assert!(message.contains("zerg answered 413"), "{message}");
            assert!(message.chars().count() < 1_100, "{}", message.len());
        }
        other => panic!("{other:?}"),
    }
}

/// Issue #305: a send that fails on the way gets one failure too. When
/// that send fails as well, the prompt ends with the error.
#[tokio::test]
async fn a_failed_send_of_an_answer_tries_one_failure() {
    use crate::wire::{EditorAnswer, EditorOp};
    let dir = tempfile::tempdir().unwrap();
    // No call has a scripted answer, so each send fails on the way.
    let script = Script::default().stream(vec![
        editor_call(EditorOp::Read {
            path: String::from("a.txt"),
            line: None,
            limit: None,
        }),
        Line::Response(reply("Read.")),
    ]);
    let mut editor = start(script.clone());
    let session = editor.session_in(dir.path()).await;
    let id = editor.prompt(&session, "read a.txt").await;
    let read = editor.asked("fs/read_text_file").await;
    editor.answer(&read, json!({"content": "text"})).await;
    let (done, _) = editor.until(id).await;
    assert!(done.get("error").is_some(), "{done}");
    let answers = answers(&script);
    assert_eq!(answers.len(), 2, "{answers:?}");
    assert!(
        matches!(&answers[1], EditorAnswer::Failed { message } if message.contains("no scripted answer")),
        "{answers:?}"
    );
}

/// A thread of the editor reopens after a restart, while its conversation
/// goes on (ADR `an-editor-thread-outlives-a-restart`, issue #494).
#[cfg(feature = "load")]
mod load {
    use super::*;
    use crate::wire::{ConversationEntry, Speaker, Turn};

    fn listing(live: Option<i64>) -> Response {
        let mut entries = vec![ConversationEntry { id: 3, live: false }];
        if let Some(id) = live {
            entries.insert(0, ConversationEntry { id, live: true });
        }
        Response::Conversations {
            entries,
            partial: false,
        }
    }

    /// A listing after a purge took the first turns of the conversation
    /// that goes on: the one entry is live, and its id moved on.
    fn purged(live: i64) -> Response {
        Response::Conversations {
            entries: vec![ConversationEntry {
                id: live,
                live: true,
            }],
            partial: true,
        }
    }

    fn replayed(turns: Vec<Turn>) -> Response {
        Response::EditorReplay { turns, older: 0 }
    }

    fn joined(joined: bool) -> Response {
        Response::EditorThread { joined }
    }

    fn asks(session: &str) -> Request {
        Request::EditorThread {
            session: session.to_owned(),
        }
    }

    fn turn(from: Speaker, text: &str) -> Turn {
        Turn {
            from,
            text: text.to_owned(),
        }
    }

    async fn initialized(editor: &mut Editor) -> Value {
        let id = editor
            .ask("initialize", json!({"protocolVersion": 1}))
            .await;
        editor.until(id).await.0
    }

    async fn load(editor: &mut Editor, session: &str) -> (Value, Vec<Value>) {
        let id = editor
            .ask(
                "session/load",
                json!({"sessionId": session, "cwd": "/w2", "mcpServers": []}),
            )
            .await;
        editor.until(id).await
    }

    /// The kind and the text of each update in `messages`.
    fn updates(messages: &[Value]) -> Vec<(String, String)> {
        messages
            .iter()
            .map(|m| {
                let update = &m["params"]["update"];
                (
                    update["sessionUpdate"].as_str().unwrap().to_owned(),
                    update["content"]["text"].as_str().unwrap_or("").to_owned(),
                )
            })
            .collect()
    }

    #[tokio::test]
    async fn only_a_bridge_that_loads_on_one_assistant_offers_loading() {
        let mut editor = start_on(Bridge::new(Script::default()).loading());
        let init = initialized(&mut editor).await;
        assert_eq!(init["result"]["agentCapabilities"]["loadSession"], true);
        let open: Opener<Script> = Arc::new(|_| Box::pin(async { Ok(Script::default()) }));
        let mut editor = start_on(Bridge::fresh(open).loading());
        let init = initialized(&mut editor).await;
        assert_eq!(init["result"]["agentCapabilities"]["loadSession"], false);
        let id = load(&mut editor, "lg-conversation-1-x").await;
        assert_eq!(id.0["error"]["code"], crate::rpc::METHOD_NOT_FOUND);
    }

    #[tokio::test]
    async fn a_new_thread_names_the_conversation_that_goes_on() {
        let script = Script::default().call(listing(Some(9)));
        let mut editor = start_on(Bridge::new(script.clone()).loading());
        let session = editor.session().await;
        assert!(session.starts_with("lg-conversation-9-"), "{session}");
        assert_eq!(crate::load::conversation_of(&session), Some(9));
        assert_eq!(script.seen(), vec![Request::Conversations]);
    }

    /// No conversation, or an assistant that does not answer, still gives
    /// a thread. It only cannot reopen.
    #[tokio::test]
    async fn a_new_thread_with_no_conversation_still_opens() {
        let script = Script::default().call(listing(None));
        let mut editor = start_on(Bridge::new(script).loading());
        let session = editor.session().await;
        assert_eq!(crate::load::conversation_of(&session), None);
        let mut editor = start_on(Bridge::new(Script::default()).loading());
        let session = editor.session().await;
        assert_eq!(crate::load::conversation_of(&session), None);
    }

    #[tokio::test]
    async fn a_thread_of_the_live_conversation_reopens_with_its_turns() {
        let framed = "fix it\n[From the editor, in the folder `/w`: editor_read and \
                      editor_edit reach its files. The project tools act on other copies.]";
        let script = Script::default()
            .call(listing(Some(9)))
            .call(replayed(vec![
                turn(Speaker::Person, framed),
                turn(Speaker::Assistant, "Fixed."),
                turn(Speaker::Unprompted, "The build is green."),
            ]))
            .call(listing(Some(9)))
            .stream(vec![Line::Response(reply("one"))])
            .stream(vec![Line::Response(reply("two"))]);
        // A restart: a new bridge, and the id that the editor kept.
        let mut editor = start_on(Bridge::new(script.clone()).loading());
        initialized(&mut editor).await;
        let session = "lg-conversation-9-18f3a-77-0";
        let (loaded, before) = load(&mut editor, session).await;
        assert!(loaded.get("error").is_none(), "{loaded}");
        assert_eq!(loaded["result"]["modes"]["currentModeId"], "ask");
        assert_eq!(
            updates(&before),
            vec![
                (String::from("user_message_chunk"), String::from("fix it")),
                (String::from("agent_message_chunk"), String::from("Fixed.")),
                (
                    String::from("agent_message_chunk"),
                    String::from("The build is green.")
                ),
            ]
        );
        assert!(before.iter().all(|m| m["params"]["sessionId"] == session));
        let commands = editor.next().await;
        assert_eq!(
            commands["params"]["update"]["sessionUpdate"],
            "available_commands_update"
        );
        let id = editor.prompt(session, "go on").await;
        let (done, said_now) = editor.until(id).await;
        assert_eq!(done["result"]["stopReason"], "end_turn");
        assert_eq!(said(&said_now), "one");
        let Request::EditorChat {
            message_id,
            editor: folder,
            ..
        } = &script.seen()[3]
        else {
            panic!("not a chat: {:?}", script.seen());
        };
        // The thread went on before the restart. A message id of the
        // reopened thread is new, so the daemon never takes it as a repeat.
        assert_ne!(message_id, &format!("{MESSAGE_ID_PREFIX}{session}-0"));
        assert!(message_id.starts_with(&format!("{MESSAGE_ID_PREFIX}{session}-")));
        assert_eq!(*folder, None, "this editor lends no file methods");
    }

    #[tokio::test]
    async fn a_thread_of_an_ended_conversation_says_to_start_a_new_one() {
        let script = Script::default()
            .call(listing(Some(10)))
            .call(joined(false));
        let mut editor = start_on(Bridge::new(script.clone()).loading());
        initialized(&mut editor).await;
        let (loaded, before) = load(&mut editor, "lg-conversation-9-x").await;
        assert_eq!(loaded["error"]["message"], ENDED_THREAD, "{loaded}");
        assert!(ENDED_THREAD.contains("`lg history`"));
        assert_eq!(before, Vec::<Value>::new());
        assert_eq!(
            script.seen(),
            vec![Request::Conversations, asks("lg-conversation-9-x")]
        );
        let id = editor.prompt("lg-conversation-9-x", "hi").await;
        let (done, _) = editor.until(id).await;
        assert!(done.get("error").is_some(), "an ended thread stays closed");
    }

    #[tokio::test]
    async fn a_thread_with_no_conversation_and_no_message_cannot_reopen() {
        let script = Script::default().call(listing(Some(9))).call(joined(false));
        let mut editor = start_on(Bridge::new(script.clone()).loading());
        initialized(&mut editor).await;
        let (loaded, _) = load(&mut editor, "18f3a2b-77-0").await;
        assert_eq!(loaded["error"]["message"], UNKNOWN_THREAD, "{loaded}");
        assert!(UNKNOWN_THREAD.contains("`lg history`"));
        assert_eq!(
            script.seen(),
            vec![Request::Conversations, asks("18f3a2b-77-0")]
        );
    }

    /// A thread that ran `/new` itself keeps the id of the conversation
    /// before (issue #516). A thread from before the first turn names none
    /// (issue #517). Each one reopens by its message in the conversation
    /// that goes on.
    #[tokio::test]
    async fn a_thread_with_a_message_in_the_live_conversation_reopens() {
        for session in ["lg-conversation-3-x", "18f3a2b-77-0"] {
            let script = Script::default()
                .call(listing(Some(9)))
                .call(joined(true))
                .call(replayed(vec![turn(Speaker::Person, "b")]))
                .call(listing(Some(9)))
                .call(joined(true));
            let mut editor = start_on(Bridge::new(script.clone()).loading());
            initialized(&mut editor).await;
            let (loaded, before) = load(&mut editor, session).await;
            assert!(loaded.get("error").is_none(), "{loaded}");
            assert_eq!(
                updates(&before),
                vec![(String::from("user_message_chunk"), String::from("b"))]
            );
            assert_eq!(script.seen()[1], asks(session));
        }
    }

    /// A `/new` between the reads ends the load of such a thread too, also
    /// when the thread has a message in the newest conversation.
    #[tokio::test]
    async fn a_new_conversation_during_the_load_ends_a_joined_thread() {
        let script = Script::default()
            .call(listing(Some(9)))
            .call(joined(true))
            .call(replayed(Vec::new()))
            .call(listing(Some(10)))
            .call(joined(true));
        let mut editor = start_on(Bridge::new(script).loading());
        initialized(&mut editor).await;
        let (loaded, before) = load(&mut editor, "lg-conversation-3-x").await;
        assert_eq!(loaded["error"]["message"], ENDED_THREAD, "{loaded}");
        assert_eq!(before, Vec::<Value>::new());
    }

    /// An `lg serve` from before the request decides by the id alone.
    #[tokio::test]
    async fn an_older_assistant_decides_by_the_id_of_the_thread() {
        let script = Script::default()
            .call(listing(Some(9)))
            .call(Response::Error {
                message: String::from(
                    "the request is not valid: unknown variant `editor_thread`, expected one of",
                ),
            });
        let mut editor = start_on(Bridge::new(script).loading());
        initialized(&mut editor).await;
        let (loaded, _) = load(&mut editor, "lg-conversation-3-x").await;
        assert_eq!(loaded["error"]["message"], ENDED_THREAD, "{loaded}");
    }

    #[tokio::test]
    async fn a_long_thread_says_how_many_turns_stay_in_the_history() {
        let script = Script::default()
            .call(listing(Some(4)))
            .call(Response::EditorReplay {
                turns: vec![turn(Speaker::Assistant, "t40")],
                older: 40,
            })
            .call(listing(Some(4)));
        let mut editor = start_on(Bridge::new(script).loading());
        initialized(&mut editor).await;
        let (_, before) = load(&mut editor, "lg-conversation-4-x").await;
        let shown = updates(&before);
        assert_eq!(shown.len(), 2);
        assert!(shown[0].1.contains("(40 older turns"), "{:?}", shown[0]);
        assert_eq!(shown[1].1, "t40");
    }

    /// An `lg serve` from before the replay gives the turns of its window.
    #[tokio::test]
    async fn an_older_assistant_shows_the_last_turns_of_its_window() {
        let turns = (0..load_turns())
            .map(|n| turn(Speaker::Assistant, &format!("t{n}")))
            .collect();
        let script = Script::default()
            .call(listing(Some(4)))
            .call(Response::Error {
                message: String::from(
                    "the request is not valid: unknown variant `editor_replay`, expected one of",
                ),
            })
            .call(Response::History { turns })
            .call(listing(Some(4)));
        let mut editor = start_on(Bridge::new(script).loading());
        initialized(&mut editor).await;
        let (loaded, before) = load(&mut editor, "lg-conversation-4-x").await;
        assert!(loaded.get("error").is_none(), "{loaded}");
        let shown = updates(&before);
        assert_eq!(shown.len(), crate::load::MAX_REPLAY + 1);
        assert!(shown[0].1.contains("5 older turns"), "{:?}", shown[0]);
        assert_eq!(shown[1].1, "t5");
        assert_eq!(
            shown[crate::load::MAX_REPLAY].1,
            format!("t{}", load_turns() - 1)
        );
    }

    /// A `/new` of another client between the two reads ends the load,
    /// so a thread never shows the turns of another conversation.
    #[tokio::test]
    async fn a_new_conversation_during_the_load_ends_it() {
        let script = Script::default()
            .call(listing(Some(9)))
            .call(replayed(vec![turn(Speaker::Person, "the new one")]))
            .call(listing(Some(10)))
            .call(joined(false));
        let mut editor = start_on(Bridge::new(script.clone()).loading());
        initialized(&mut editor).await;
        let (loaded, before) = load(&mut editor, "lg-conversation-9-x").await;
        assert_eq!(loaded["error"]["message"], ENDED_THREAD, "{loaded}");
        assert_eq!(before, Vec::<Value>::new(), "no turn shows");
        assert_eq!(
            script.seen(),
            vec![
                Request::Conversations,
                Request::EditorReplay {
                    conversation: Some(9),
                },
                Request::Conversations,
                asks("lg-conversation-9-x"),
            ]
        );
    }

    /// `[runs] keep_days` purged the first turns of the conversation, so
    /// its id moved on with no `/new`. The thread still reopens.
    #[tokio::test]
    async fn a_thread_whose_first_turns_a_purge_took_reopens() {
        let script = Script::default()
            .call(purged(40))
            .call(replayed(vec![turn(Speaker::Assistant, "still here")]))
            .call(purged(40));
        let mut editor = start_on(Bridge::new(script).loading());
        initialized(&mut editor).await;
        let (loaded, before) = load(&mut editor, "lg-conversation-9-x").await;
        assert!(loaded.get("error").is_none(), "{loaded}");
        assert_eq!(
            updates(&before),
            vec![(
                String::from("agent_message_chunk"),
                String::from("still here")
            )]
        );
        // A purge with a conversation that ended in the listing is no open
        // start: the thread of an older id ended.
        let script = Script::default()
            .call(Response::Conversations {
                entries: vec![
                    ConversationEntry { id: 40, live: true },
                    ConversationEntry {
                        id: 20,
                        live: false,
                    },
                ],
                partial: true,
            })
            .call(joined(false));
        let mut editor = start_on(Bridge::new(script).loading());
        initialized(&mut editor).await;
        let (loaded, _) = load(&mut editor, "lg-conversation-9-x").await;
        assert_eq!(loaded["error"]["message"], ENDED_THREAD, "{loaded}");
    }

    fn load_turns() -> usize {
        crate::load::MAX_REPLAY + 5
    }

    #[tokio::test]
    async fn a_daemon_error_fails_the_load_with_its_message() {
        let script = Script::default().call(Response::Error {
            message: String::from("past conversations are not in this build"),
        });
        let mut editor = start_on(Bridge::new(script).loading());
        initialized(&mut editor).await;
        let (loaded, _) = load(&mut editor, "lg-conversation-4-x").await;
        assert!(
            loaded["error"]["message"]
                .as_str()
                .unwrap()
                .contains("not in this build"),
            "{loaded}"
        );
    }
}

/// A line of the daemon for the editor call `call`.
fn call_line(call: &str, op: crate::wire::EditorOp) -> Line {
    Line::Piece(Piece::EditorCall(crate::wire::EditorCall {
        call: call.to_owned(),
        tool_call: format!("t-{call}"),
        op,
    }))
}

/// A prompt whose stream the test feeds, on an editor with files and
/// terminals.
async fn fed(
    dir: &std::path::Path,
) -> (Script, Editor, u64, mpsc::Sender<Result<Line, DaemonError>>) {
    let script = Script {
        hang: true,
        ..Script::default()
    };
    let mut editor = start(script.clone());
    let caps = json!({"fs": {"readTextFile": true, "writeTextFile": true}, "terminal": true});
    let session = editor.session_with(dir, caps).await;
    let id = editor.prompt(&session, "go").await;
    let feed = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let feed = script.open.lock().unwrap().pop();
            if let Some(feed) = feed {
                break feed;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    (script, editor, id, feed)
}

/// A run of `sleep 600` as an editor call.
fn sleep() -> crate::wire::EditorOp {
    crate::wire::EditorOp::Run {
        command: String::from("sleep"),
        args: vec![String::from("600")],
    }
}

/// The answer of an owner who allows.
fn allowed() -> Value {
    json!({"outcome": {"outcome": "selected", "optionId": "allow"}})
}

/// Issue 322: the assistant gives up on a command that runs. The bridge
/// kills it, releases its terminal, ends the tool call in the editor and
/// sends no answer. Then the prompt goes on, in order.
#[tokio::test]
async fn a_cancel_of_a_call_kills_its_command_and_the_prompt_goes_on() {
    use crate::wire::EditorOp;
    let dir = tempfile::tempdir().unwrap();
    let (script, mut editor, id, feed) = fed(dir.path()).await;
    match &script.seen()[0] {
        Request::EditorChat {
            editor: Some(folder),
            ..
        } => assert!(folder.cancels, "the bridge says that it takes a cancel"),
        other => panic!("no folder: {other:?}"),
    }
    feed.send(Ok(call_line("e-0", sleep()))).await.unwrap();
    let ask = editor.asked("session/request_permission").await;
    editor.answer(&ask, allowed()).await;
    let create = editor.asked("terminal/create").await;
    editor
        .answer(&create, json!({"terminalId": "term-1"}))
        .await;
    editor.asked("terminal/wait_for_exit").await;
    // A cancel of another call changes nothing here.
    for (call, op) in [("e-7", EditorOp::Cancel), ("e-0", EditorOp::Cancel)] {
        feed.send(Ok(call_line(call, op))).await.unwrap();
    }
    feed.send(Ok(Line::Response(reply("Too slow."))))
        .await
        .unwrap();
    let (done, seen) = editor.until(id).await;
    assert_eq!(done["result"]["stopReason"], "end_turn");
    let shown: Vec<String> = seen
        .iter()
        .map(|m| match m["method"].as_str() {
            Some("session/update") => {
                let update = &m["params"]["update"];
                let status = update["status"].as_str();
                let text = update["content"]["text"].as_str();
                status.or(text).unwrap_or("?").to_owned()
            }
            method => method.unwrap_or("?").to_owned(),
        })
        .collect();
    assert_eq!(
        shown,
        ["terminal/kill", "terminal/release", "failed", "Too slow."]
    );
    assert_eq!(seen[2]["params"]["update"]["toolCallId"], "t-e-0");
    assert_eq!(
        script.seen().len(),
        1,
        "no answer goes: {:?}",
        script.seen()
    );
}

/// Issue 322: a cancel while the owner still decides. An allow that comes
/// after it starts no command.
#[tokio::test]
async fn an_allow_after_the_cancel_of_a_call_runs_nothing() {
    use crate::wire::EditorOp;
    let dir = tempfile::tempdir().unwrap();
    let (_script, mut editor, id, feed) = fed(dir.path()).await;
    feed.send(Ok(call_line("e-0", sleep()))).await.unwrap();
    let ask = editor.asked("session/request_permission").await;
    feed.send(Ok(call_line("e-0", EditorOp::Cancel)))
        .await
        .unwrap();
    let ended = editor.next().await;
    assert_eq!(ended["params"]["update"]["status"], "failed", "{ended}");
    editor.answer(&ask, allowed()).await;
    feed.send(Ok(Line::Response(reply("Late.")))).await.unwrap();
    let (_, seen) = editor.until(id).await;
    assert!(
        seen.iter().all(|m| m["method"] != "terminal/create"),
        "{seen:?}"
    );
}

/// Issue 322: two calls of one round wait in line. A cancel of the second
/// one, while the first one runs, means that the second one never starts.
#[tokio::test]
async fn a_cancel_of_a_call_that_waits_in_line_drops_it() {
    use crate::wire::EditorOp;
    let dir = tempfile::tempdir().unwrap();
    let (_script, mut editor, id, feed) = fed(dir.path()).await;
    for (call, op) in [
        ("e-0", sleep()),
        ("e-1", sleep()),
        ("e-1", EditorOp::Cancel),
        ("e-0", EditorOp::Cancel),
    ] {
        feed.send(Ok(call_line(call, op))).await.unwrap();
    }
    feed.send(Ok(Line::Response(reply("Done.")))).await.unwrap();
    let (_, seen) = editor.until(id).await;
    let asked = seen
        .iter()
        .filter(|m| m["method"] == "session/request_permission")
        .count();
    assert!(asked <= 1, "the second call never asks: {seen:?}");
    assert!(
        !seen.iter().any(|m| m.to_string().contains("t-e-1")),
        "{seen:?}"
    );
}

/// Issue 322: a cancel after the first write of an edit. The edit still
/// writes each file, so it stays all or none.
#[tokio::test]
async fn an_edit_that_writes_ends_whole_after_its_cancel() {
    use crate::wire::{EditorOp, FileWrite};
    let dir = tempfile::tempdir().unwrap();
    let (script, mut editor, id, feed) = fed(dir.path()).await;
    let files = ["a.rs", "b.rs"]
        .map(|path| FileWrite {
            path: path.to_owned(),
            old: None,
            new: String::from("x"),
        })
        .to_vec();
    feed.send(Ok(call_line("e-0", EditorOp::Write { files })))
        .await
        .unwrap();
    let ask = editor.asked("session/request_permission").await;
    editor.answer(&ask, allowed()).await;
    editor.has_no_file().await;
    editor.has_no_file().await;
    let first = editor.asked("fs/write_text_file").await;
    feed.send(Ok(call_line("e-0", EditorOp::Cancel)))
        .await
        .unwrap();
    // The bridge takes the cancel before the editor answers the write.
    while feed.capacity() < feed.max_capacity() {
        tokio::task::yield_now().await;
    }
    editor.answer(&first, Value::Null).await;
    let second = editor.asked("fs/write_text_file").await;
    assert!(
        second["params"]["path"].as_str().unwrap().ends_with("b.rs"),
        "{second}"
    );
    editor.answer(&second, Value::Null).await;
    feed.send(Ok(Line::Response(reply("Late.")))).await.unwrap();
    editor.until(id).await;
    assert_eq!(script.seen().len(), 1, "no one waits for an answer");
}

/// Runs `command` with `args` through the bridge, and allows it. Returns
/// the permission request and the request that starts the command.
async fn allowed_run(command: &str, args: &[&str]) -> (Value, Value) {
    use crate::wire::EditorOp;
    let dir = tempfile::tempdir().unwrap();
    let script = Script::default()
        .stream(vec![editor_call(EditorOp::Run {
            command: command.to_owned(),
            args: args.iter().map(|arg| String::from(*arg)).collect(),
        })])
        .call(Response::Answered);
    let mut editor = start(script);
    let caps = json!({"fs": {"readTextFile": true, "writeTextFile": true}, "terminal": true});
    let session = editor.session_with(dir.path(), caps).await;
    editor.prompt(&session, "check it").await;
    let ask = editor.asked("session/request_permission").await;
    editor
        .answer(
            &ask,
            json!({"outcome": {"outcome": "selected", "optionId": "allow"}}),
        )
        .await;
    let create = editor.asked("terminal/create").await;
    (ask, create)
}

/// All text of the permission request `ask`: its title and its content.
fn shown_to_the_owner(ask: &Value) -> String {
    let call = &ask["params"]["toolCall"];
    let mut text = call["title"].as_str().unwrap().to_owned();
    for part in call["content"].as_array().into_iter().flatten() {
        text.push('\n');
        text.push_str(part["content"]["text"].as_str().unwrap_or_default());
    }
    text
}

/// The permission is the only guard of a command on the machine of the
/// owner. So a long start must not hide the end of the command.
#[tokio::test]
async fn a_permission_shows_the_whole_command_that_runs() {
    let script = format!("cargo test {}; echo SENTINEL", "-q ".repeat(100));
    let (ask, create) = allowed_run("sh", &["-c", &script]).await;
    assert_eq!(create["params"]["args"], json!(["-c", script]));
    let shown = shown_to_the_owner(&ask);
    assert!(shown.contains("echo SENTINEL"), "cut: {shown}");
}

/// A control or bidi character can draw another command over the real one.
#[tokio::test]
async fn a_permission_marks_the_characters_that_do_not_show() {
    let script = "echo SENTINEL\r\u{1b}[2Kcargo test\u{202e}\u{200b}\u{3164}\n`x`";
    let (ask, create) = allowed_run("sh", &["-c", script]).await;
    assert_eq!(create["params"]["args"], json!(["-c", script]));
    let shown = shown_to_the_owner(&ask);
    for hidden in ['\r', '\u{1b}', '\u{202e}', '\u{200b}', '\u{3164}'] {
        assert!(!shown.contains(hidden), "{hidden:?} is raw in {shown:?}");
    }
    for mark in ["\\r", "\\u001b", "\\u202e", "\\u200b", "\\u3164"] {
        assert!(shown.contains(mark), "no {mark} in {shown}");
    }
    let title = ask["params"]["toolCall"]["title"].as_str().unwrap();
    assert!(!title.contains('\n'), "two lines: {title}");
    assert_eq!(title.matches('`').count(), 2, "an open code span: {title}");
}

/// `rm "a b"` and `rm a b` remove other files.
#[tokio::test]
async fn a_permission_shows_where_each_argument_ends() {
    let (one, _) = allowed_run("rm", &["a b"]).await;
    let (two, _) = allowed_run("rm", &["a", "b"]).await;
    assert_ne!(shown_to_the_owner(&one), shown_to_the_owner(&two));
}
