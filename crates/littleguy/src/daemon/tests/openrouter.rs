//! The cost that OpenRouter reports for a call reaches the ledger through
//! the wrappers of the daemon (ADR `openrouter-reports-its-cost`).

use std::fmt::Write as _;

use littleguy_models::{OpenAiModel, Provider};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use super::*;

/// The answer of each call, with the cost that OpenRouter charged.
fn completion() -> Value {
    json!({
        "choices": [{"finish_reason": "stop",
                     "message": {"role": "assistant", "content": "hello"}}],
        "usage": {"prompt_tokens": 1_000, "completion_tokens": 50,
                  "cost": 0.004_25, "is_byok": false},
    })
}

/// The answer as a stream. The last chunk carries the usage.
fn chunks() -> String {
    let done = completion();
    let chunks = [
        json!({"choices": [{"index": 0, "delta": {"role": "assistant", "content": "hello"},
                            "finish_reason": "stop"}]}),
        json!({"choices": [], "usage": done["usage"]}),
    ];
    let mut wire = chunks.iter().fold(String::new(), |mut wire, chunk| {
        let _ = write!(wire, "data: {chunk}\n\n");
        wire
    });
    wire.push_str("data: [DONE]\n\n");
    wire
}

/// A server that plays OpenRouter. It answers each call with
/// [`completion`], or its stream when the call asks for one.
async fn open_router() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/api/v1", listener.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let Some(body) = read_body(&mut socket).await else {
                continue;
            };
            let (kind, text) = if body["stream"] == true {
                ("text/event-stream", chunks())
            } else {
                ("application/json", completion().to_string())
            };
            let reply = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: {kind}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}",
                text.len()
            );
            let _ = socket.write_all(reply.as_bytes()).await;
            let _ = socket.shutdown().await;
        }
    });
    base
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
async fn an_openrouter_turn_gets_its_cost_in_the_ledger() {
    let base = open_router().await;
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lg.db");
    let model =
        OpenAiModel::new(Provider::OpenRouter, "sk-or", "google/gemini-4-neon").base_url(base);
    let mut daemon = Daemon::open(&db, &config(), Arc::new(model), UID, false).unwrap();
    let reply = daemon.handle_request(UID, request("o-1", "hello")).await;
    // OpenRouter charged $0.00425 for the call.
    assert_eq!(
        usage_of(&reply),
        crate::protocol::Usage {
            calls: 1,
            input_tokens: 1_000,
            output_tokens: 50,
            cost_usd_micros: 4_250,
            unpriced_calls: 0,
        }
    );
}
