//! The cost of a Claude call reaches the ledger through the wrappers of the
//! daemon (ADR `the-cache-is-measured-and-priced`).

use std::fmt::Write as _;

use littleguy_models::ClaudeModel;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use super::*;

/// The answer of each call: 2000 uncached tokens, 25000 read, 3000
/// written for five minutes and 8000 for an hour, and 1000 out.
fn message() -> Value {
    json!({
        "type": "message",
        "id": "msg_1",
        "model": "claude-opus-5-5",
        "role": "assistant",
        "content": [{"type": "text", "text": "hello"}],
        "stop_reason": "end_turn",
        "usage": {
            "input_tokens": 2_000,
            "output_tokens": 1_000,
            "cache_read_input_tokens": 25_000,
            "cache_creation_input_tokens": 11_000,
            "cache_creation": {
                "ephemeral_5m_input_tokens": 3_000,
                "ephemeral_1h_input_tokens": 8_000
            }
        }
    })
}

/// The events of [`message`] as a stream.
fn events() -> String {
    let mut start = message();
    start["content"] = json!([]);
    start["stop_reason"] = Value::Null;
    let events = [
        json!({"type": "message_start", "message": start}),
        json!({"type": "content_block_start", "index": 0,
               "content_block": {"type": "text", "text": ""}}),
        json!({"type": "content_block_delta", "index": 0,
               "delta": {"type": "text_delta", "text": "hello"}}),
        json!({"type": "content_block_stop", "index": 0}),
        json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"},
               "usage": {"output_tokens": 1_000}}),
        json!({"type": "message_stop"}),
    ];
    events.iter().fold(String::new(), |mut wire, event| {
        let _ = write!(wire, "event: x\ndata: {event}\n\n");
        wire
    })
}

/// A server that plays the Messages API. It answers each call with
/// [`message`], or its stream when the call asks for one.
async fn messages_api() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1/messages", listener.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let Some(body) = read_body(&mut socket).await else {
                continue;
            };
            let (kind, text) = if body["stream"] == true {
                ("text/event-stream", events())
            } else {
                ("application/json", message().to_string())
            };
            let reply = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: {kind}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}",
                text.len()
            );
            let _ = socket.write_all(reply.as_bytes()).await;
            let _ = socket.shutdown().await;
        }
    });
    endpoint
}

/// Reads one request and returns its JSON body.
async fn read_body(socket: &mut tokio::net::TcpStream) -> Option<Value> {
    let mut bytes = Vec::new();
    let mut chunk = [0_u8; 8192];
    let split = loop {
        let n = socket.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        bytes.extend_from_slice(&chunk[..n]);
        if let Some(at) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
            break at;
        }
    };
    let head = String::from_utf8_lossy(&bytes[..split]).to_ascii_lowercase();
    let length: usize = head
        .lines()
        .find_map(|line| line.strip_prefix("content-length:"))
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(0);
    let mut body = bytes[split + 4..].to_vec();
    while body.len() < length {
        let n = socket.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    serde_json::from_slice(&body).ok()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_claude_turn_gets_its_cost_in_the_ledger() {
    let endpoint = messages_api().await;
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lg.db");
    let model = ClaudeModel::new("sk-test").endpoint(endpoint);
    let mut daemon = Daemon::open(&db, &config(), Arc::new(model), UID, false).unwrap();
    let reply = daemon.handle_request(UID, request("c-1", "hello")).await;
    // 8000 + 5000 + 15000 + 64000 + 20000 micro dollars, with the exact
    // split of the cache writes.
    assert_eq!(
        usage_of(&reply),
        crate::protocol::Usage {
            calls: 1,
            input_tokens: 38_000,
            output_tokens: 1_000,
            cost_usd_micros: 112_000,
            unpriced_calls: 0,
        }
    );
}
