use std::collections::VecDeque;
use std::time::Duration;

use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, Lines};

use super::*;
use crate::rpc::serve;
use crate::wire::ApprovalEntry;

type Held = Arc<Mutex<Vec<mpsc::Sender<Result<Line, DaemonError>>>>>;

/// An assistant that answers from a script and records each request.
#[derive(Debug, Default, Clone)]
struct Script {
    seen: Arc<Mutex<Vec<Request>>>,
    streams: Arc<Mutex<VecDeque<Vec<Line>>>>,
    calls: Arc<Mutex<VecDeque<Response>>>,
    /// A stream that never ends, for a cancel.
    hang: bool,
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
    let (agent, editor) = tokio::io::duplex(1 << 16);
    let (read, write) = tokio::io::split(agent);
    tokio::spawn(serve(read, write, Arc::new(Bridge::new(script))));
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
        Request::EditorChat { message_id, text } => {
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
    };
    let script = Script::default()
        .stream(vec![
            delta("I will run it."),
            Line::Response(Response::Waiting { approval: 9 }),
        ])
        .call(Response::Approvals {
            entries: vec![entry],
        })
        .call(reply("It printed 4."));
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
    assert_eq!(script.seen()[2], Request::Approve { id: 9 });
}

#[tokio::test]
async fn a_denial_sends_its_reason_and_a_cancelled_ask_leaves_the_wait() {
    let script = Script::default()
        .stream(vec![Line::Response(Response::Waiting { approval: 2 })])
        .call(Response::Approvals {
            entries: Vec::new(),
        })
        .call(reply("Fine, I will not."))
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
    assert_eq!(
        script.seen()[2],
        Request::Deny {
            id: 2,
            reason: Some(String::from(DENY_REASON))
        }
    );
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
async fn a_cancel_ends_the_prompt_at_once() {
    let script = Script {
        hang: true,
        ..Script::default()
    };
    let mut editor = start(script);
    let session = editor.session().await;
    let id = editor.prompt(&session, "a long task").await;
    editor
        .send(
            json!({"jsonrpc": "2.0", "method": "session/cancel", "params": {"sessionId": session}}),
        )
        .await;
    let (done, _) = editor.until(id).await;
    assert_eq!(done["result"]["stopReason"], "cancelled");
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
