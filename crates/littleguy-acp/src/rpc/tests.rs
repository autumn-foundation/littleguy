use std::time::Duration;

use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, Lines};

use super::*;

/// Echoes each request, asks the editor once on `ask`, and counts each
/// notification.
#[derive(Debug, Default)]
struct Echo {
    notes: Mutex<Vec<String>>,
}

impl Handler for Echo {
    async fn request(
        &self,
        peer: Arc<Peer>,
        _place: u64,
        method: String,
        params: Value,
    ) -> Result<Reply, RpcError> {
        match method.as_str() {
            "echo" => Ok(Reply {
                result: params,
                then: vec![Notice {
                    method: "after",
                    params: json!(1),
                }],
            }),
            "ask" => {
                let answer = peer.request("question", json!({"q": 1})).await?;
                Reply::of(json!({"editor_said": answer}))
            }
            other => Err(RpcError::no_method(other)),
        }
    }

    fn notification(&self, _peer: &Arc<Peer>, _place: u64, method: &str, _params: Value) {
        self.notes.lock().unwrap().push(method.to_owned());
    }
}

struct Editor {
    write: tokio::io::WriteHalf<DuplexStream>,
    lines: Lines<BufReader<tokio::io::ReadHalf<DuplexStream>>>,
}

impl Editor {
    async fn send(&mut self, message: Value) {
        let mut line = message.to_string();
        line.push('\n');
        self.write.write_all(line.as_bytes()).await.unwrap();
    }

    async fn next(&mut self) -> Value {
        let line = tokio::time::timeout(Duration::from_secs(5), self.lines.next_line())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        serde_json::from_str(&line).unwrap()
    }
}

fn start(handler: Arc<Echo>) -> (Editor, tokio::task::JoinHandle<std::io::Result<()>>) {
    let (agent, editor) = tokio::io::duplex(1 << 16);
    let (read, write) = tokio::io::split(agent);
    let served = tokio::spawn(serve(read, write, handler));
    let (read, write) = tokio::io::split(editor);
    let lines = BufReader::new(read).lines();
    (Editor { write, lines }, served)
}

#[tokio::test]
async fn a_request_gets_its_result_then_its_notifications() {
    let (mut editor, _served) = start(Arc::new(Echo::default()));
    editor
        .send(json!({"jsonrpc": "2.0", "id": 7, "method": "echo", "params": {"a": 1}}))
        .await;
    assert_eq!(
        editor.next().await,
        json!({"jsonrpc": "2.0", "id": 7, "result": {"a": 1}})
    );
    assert_eq!(
        editor.next().await,
        json!({"jsonrpc": "2.0", "method": "after", "params": 1})
    );
}

#[tokio::test]
async fn the_agent_asks_the_editor_and_gets_its_answer() {
    let (mut editor, _served) = start(Arc::new(Echo::default()));
    editor
        .send(json!({"jsonrpc": "2.0", "id": "a", "method": "ask"}))
        .await;
    let question = editor.next().await;
    assert_eq!(question["method"], "question");
    editor
        .send(json!({"jsonrpc": "2.0", "id": question["id"], "result": "yes"}))
        .await;
    assert_eq!(
        editor.next().await,
        json!({"jsonrpc": "2.0", "id": "a", "result": {"editor_said": "yes"}})
    );
}

#[tokio::test]
async fn an_error_of_the_editor_reaches_the_agent() {
    let (mut editor, _served) = start(Arc::new(Echo::default()));
    editor
        .send(json!({"jsonrpc": "2.0", "id": 1, "method": "ask"}))
        .await;
    let question = editor.next().await;
    editor
        .send(json!({"jsonrpc": "2.0", "id": question["id"], "error": {"code": -1, "message": "nope"}}))
        .await;
    let answer = editor.next().await;
    assert_eq!(answer["error"]["code"], -1);
    assert_eq!(answer["error"]["message"], "nope");
}

#[tokio::test]
async fn a_bad_line_or_method_gets_an_error_and_a_notification_runs() {
    let echo = Arc::new(Echo::default());
    let (mut editor, _served) = start(Arc::clone(&echo));
    editor.write.write_all(b"not json\n\n").await.unwrap();
    assert_eq!(editor.next().await["error"]["code"], PARSE_ERROR);
    editor.send(json!({"jsonrpc": "2.0"})).await;
    assert_eq!(editor.next().await["error"]["code"], INVALID_REQUEST);
    editor
        .send(json!({"jsonrpc": "2.0", "method": "poke"}))
        .await;
    editor
        .send(json!({"jsonrpc": "2.0", "id": 2, "method": "nothing"}))
        .await;
    assert_eq!(editor.next().await["error"]["code"], METHOD_NOT_FOUND);
    assert_eq!(*echo.notes.lock().unwrap(), vec![String::from("poke")]);
}

#[tokio::test]
async fn the_agent_stops_when_the_editor_goes() {
    let (mut editor, served) = start(Arc::new(Echo::default()));
    editor
        .send(json!({"jsonrpc": "2.0", "id": 1, "method": "ask"}))
        .await;
    let _question = editor.next().await;
    drop(editor);
    tokio::time::timeout(Duration::from_secs(5), served)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

#[test]
fn a_response_with_no_result_is_null_and_errors_keep_their_code() {
    assert_eq!(
        parse(r#"{"jsonrpc":"2.0","id":3}"#),
        Message::Response {
            id: json!(3),
            result: Ok(Value::Null)
        }
    );
    assert_eq!(
        parse(r#"{"jsonrpc":"2.0","id":3,"error":{}}"#),
        Message::Response {
            id: json!(3),
            result: Err(RpcError::new(INTERNAL_ERROR, "the editor gave no message")),
        }
    );
    assert_eq!(RpcError::new(5, "x").to_string(), "x (5)");
}
