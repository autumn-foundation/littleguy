//! Unattended calls by batch, end to end on the daemon (ADR
//! `unhurried-turns-go-by-batch`): a heartbeat tick goes through the batch
//! API of a local server that plays OpenRouter, a chat stays live, and the
//! job of a person raises the pace.

use std::sync::Mutex;

use littleguy_core::ModelBatch;
use littleguy_models::{OpenAiModel, Pace, Provider};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use super::*;

/// A server that plays OpenRouter. It answers each batch at once, with
/// the text `batched`, and each live call with `live`. It keeps the method
/// and path of each request. For a batch, it then keeps a line `TOOLS`
/// with the tool names that the batch sends.
async fn open_router() -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/api/v1", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&seen);
    tokio::spawn(async move {
        let mut ids: Vec<String> = Vec::new();
        while let Ok((mut socket, _)) = listener.accept().await {
            let Some((line, body)) = read(&mut socket).await else {
                continue;
            };
            let mut parts = line.split_whitespace();
            let method = parts.next().unwrap_or_default().to_owned();
            let path = parts
                .next()
                .unwrap_or_default()
                .trim_start_matches("/api/v1/")
                .to_owned();
            log.lock().unwrap().push(format!("{method} {path}"));
            let answer = match (method.as_str(), path.as_str()) {
                ("POST", "batches") => {
                    if let Some(id) = body["requests"][0]["custom_id"].as_str() {
                        ids.push(id.to_owned());
                    }
                    let tools = body["requests"][0]["body"]["tools"]
                        .as_array()
                        .map(|tools| {
                            tools
                                .iter()
                                .filter_map(|tool| tool["function"]["name"].as_str())
                                .collect::<Vec<_>>()
                                .join(",")
                        })
                        .unwrap_or_default();
                    log.lock().unwrap().push(format!("TOOLS {tools}"));
                    json!({"id": format!("batch_{}", ids.len()), "status": "validating"})
                }
                ("GET", path) if path.starts_with("batches/batch_") => {
                    let n: usize = path["batches/batch_".len()..].parse().unwrap_or(1);
                    let id = ids.get(n - 1).cloned().unwrap_or_default();
                    json!({"id": path, "status": "completed", "results": [{
                        "custom_id": id,
                        "response": {"status_code": 200, "body": completion("batched")},
                        "error": null,
                    }]})
                }
                _ => completion("live"),
            };
            let text = answer.to_string();
            let reply = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}",
                text.len()
            );
            let _ = socket.write_all(reply.as_bytes()).await;
            let _ = socket.shutdown().await;
        }
    });
    (base, seen)
}

fn completion(text: &str) -> Value {
    json!({
        "choices": [{"message": {"role": "assistant", "content": text}, "finish_reason": "stop"}],
        "usage": {"prompt_tokens": 5, "completion_tokens": 1},
    })
}

/// Reads one request: its first line and its JSON body.
async fn read(socket: &mut tokio::net::TcpStream) -> Option<(String, Value)> {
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
    let head = String::from_utf8_lossy(&bytes[..split]).into_owned();
    let length: usize = head
        .lines()
        .find_map(|line| {
            line.to_ascii_lowercase()
                .strip_prefix("content-length:")
                .map(|v| v.trim().to_owned())
        })
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let mut body = bytes[split + 4..].to_vec();
    while body.len() < length {
        let n = socket.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    let body = serde_json::from_slice(&body).unwrap_or(Value::Null);
    Some((head.lines().next()?.to_owned(), body))
}

/// A daemon at noon with a heartbeat each hour and batches on. Its live
/// model is the memory model, and its batch model asks `base`.
async fn noon(dir: &Path, base: &str) -> (Daemon, HandClock) {
    let mut config = heartbeat_config();
    config.model.batch = Some(ModelBatch::Unattended);
    let clock = HandClock::at("2026-11-14T12:00:00Z");
    let extras = Extras {
        batch: Some(crate::batch::Plan {
            live: OpenAiModel::new(Provider::OpenRouter, "sk-test", "vendor/small:batch")
                .base_url(base),
            council: None,
            minutes: 5,
        }),
        ..Extras::default()
    };
    let hand = clock.clone();
    let mut daemon = Daemon::open_with(
        &dir.join("lg.db"),
        &config,
        Arc::new(MemoryModel::default()),
        UID,
        false,
        extras,
    )
    .unwrap()
    .with_clock(move || hand.now());
    daemon.tick().await.unwrap();
    daemon
        .handle_request(
            UID,
            request(
                "p-1",
                r#"use plan {"action": "add_idea", "title": "Docs", "body": "Links rot."}"#,
            ),
        )
        .await;
    (daemon, clock)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_heartbeat_tick_goes_by_batch_and_a_chat_stays_live() {
    let dir = tempfile::tempdir().unwrap();
    let (base, seen) = open_router().await;
    let (mut daemon, clock) = Box::pin(noon(dir.path(), &base)).await;
    // The chat at noon ran on the live model, and sent no batch.
    assert!(seen.lock().unwrap().is_empty());
    let stores = Arc::clone(daemon.kit.stores.as_ref().unwrap());
    let before = stores.recent_ticks(8).unwrap().len();
    clock.set("2026-11-14T13:00:01Z");
    for _ in 0..20 {
        daemon.tick().await.unwrap();
        if stores.recent_ticks(8).unwrap().len() > before {
            break;
        }
    }
    let seen = seen.lock().unwrap().clone();
    assert_eq!(
        seen.first().map(String::as_str),
        Some("POST batches"),
        "{seen:?}"
    );
    assert!(
        !seen.iter().any(|line| line.ends_with("chat/completions")),
        "the tick took the batch answer: {seen:?}"
    );
    let counts = stores.batch_counts(0).unwrap();
    assert_eq!(counts.taken, 1, "{counts:?}");
    // The batch model sits behind the catalog lens too.
    #[cfg(feature = "catalog")]
    {
        let tools = seen
            .iter()
            .find_map(|line| line.strip_prefix("TOOLS "))
            .unwrap_or_default();
        let names: Vec<&str> = tools.split(',').collect();
        assert!(names.contains(&"execute_tool"), "{tools}");
        assert!(!names.contains(&"config_summary"), "{tools}");
    }
}

#[tokio::test]
async fn the_job_of_a_person_raises_the_pace_until_it_ends() {
    let pace = Pace::shared();
    let (tx, rx) = mpsc::channel::<Sent>(4);
    let (task, mut queued) = queue(
        rx,
        #[cfg(feature = "thread-notices")]
        Arc::default(),
        Arc::clone(&pace),
    );
    let (reply, _answer) = oneshot::channel();
    tx.send(Sent::from(Job::Socket {
        uid: UID,
        request: Request::Pairs,
        reply,
    }))
    .await
    .unwrap();
    let job = queued.recv().await.unwrap();
    assert!(
        pace.hurried(),
        "a person waits while the job waits and runs"
    );
    drop(job);
    assert!(!pace.hurried(), "the pace falls when the job ends");
    let (reply, _done) = watch::channel(None);
    tx.send(Sent::from(Job::Tick { reply })).await.unwrap();
    let job = queued.recv().await.unwrap();
    assert!(!pace.hurried(), "no person waits for a tick");
    drop(job);
    drop(tx);
    task.await.unwrap();
}
