//! The remote models against a local HTTP server that plays their API.
//!
//! The server answers each connection with the next canned response and
//! records the request. So the tests check the wire, with no key and no
//! network.

use std::error::Error;
use std::fmt::Write as _;
use std::sync::{Arc, Mutex};

use autumn_harvest_agent::{
    AgentModel, ChatMessage, ChatRequest, ChatRole, ContentPart, ErrorKind, StopReason,
};
use littleguy_core::embed::Embedder;
use littleguy_models::{CacheTtl, ClaudeModel, OpenAiEmbedder, OpenAiModel, Provider};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpSocket};

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

/// One canned answer: a status, a content type and a body.
struct Canned {
    status: u16,
    content_type: &'static str,
    body: String,
}

impl Canned {
    fn json(status: u16, body: &Value) -> Self {
        Self {
            status,
            content_type: "application/json",
            body: body.to_string(),
        }
    }
}

/// One request that the server read.
#[derive(Debug, Clone)]
struct Seen {
    head: String,
    body: Value,
}

impl Seen {
    fn header(&self, name: &str) -> Option<String> {
        let prefix = format!("{name}:");
        self.head.lines().find_map(|line| {
            let lower = line.to_ascii_lowercase();
            lower
                .starts_with(&prefix)
                .then(|| line[prefix.len()..].trim().to_owned())
        })
    }
}

/// Serves `answers` in order, one per connection. Returns the endpoint and
/// the requests that it saw.
async fn serve(answers: Vec<Canned>) -> TestResult<(String, Arc<Mutex<Vec<Seen>>>)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let endpoint = format!("http://{}/v1/messages", listener.local_addr()?);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&seen);
    tokio::spawn(async move {
        for answer in answers {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let Ok(request) = read_request(&mut socket).await else {
                return;
            };
            if let Ok(mut log) = log.lock() {
                log.push(request);
            }
            let reply = format!(
                "HTTP/1.1 {} X\r\ncontent-type: {}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                answer.status,
                answer.content_type,
                answer.body.len(),
                answer.body
            );
            let _ = socket.write_all(reply.as_bytes()).await;
            let _ = socket.shutdown().await;
        }
    });
    Ok((endpoint, seen))
}

/// A port that refuses each connection while the socket lives. The socket
/// holds the port and never listens. A listener that a test drops gives its
/// port back, and the server of another test can take it.
fn no_server() -> TestResult<TcpSocket> {
    let socket = TcpSocket::new_v4()?;
    socket.bind("127.0.0.1:0".parse()?)?;
    Ok(socket)
}

/// Reads one request with a `content-length` body.
async fn read_request(socket: &mut tokio::net::TcpStream) -> TestResult<Seen> {
    let mut bytes = Vec::new();
    let mut chunk = [0_u8; 4096];
    let split = loop {
        let n = socket.read(&mut chunk).await?;
        if n == 0 {
            return Err("the client closed early".into());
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
        .ok_or("no content-length")?
        .parse()?;
    let mut body = bytes[split + 4..].to_vec();
    while body.len() < length {
        let n = socket.read(&mut chunk).await?;
        if n == 0 {
            return Err("the body is short".into());
        }
        body.extend_from_slice(&chunk[..n]);
    }
    Ok(Seen {
        head,
        body: serde_json::from_slice(&body)?,
    })
}

fn seen(log: &Mutex<Vec<Seen>>) -> TestResult<Vec<Seen>> {
    Ok(log.lock().map_err(|e| e.to_string())?.clone())
}

fn ask(text: &str) -> ChatRequest {
    ChatRequest {
        messages: vec![
            ChatMessage::text(ChatRole::System, "You are littleguy."),
            ChatMessage::text(ChatRole::User, text),
        ],
        tools: Vec::new(),
        max_tokens: None,
        temperature: None,
        draw: None,
    }
}

fn answer(text: &str) -> Value {
    json!({
        "type": "message",
        "role": "assistant",
        "content": [
            {"type": "thinking", "thinking": "", "signature": "sig-1"},
            {"type": "text", "text": text},
        ],
        "stop_reason": "end_turn",
        "usage": {"input_tokens": 10, "output_tokens": 4, "cache_read_input_tokens": 2},
    })
}

#[tokio::test]
async fn a_reply_comes_back_and_its_thinking_block_is_replayed() -> TestResult {
    let (endpoint, log) = serve(vec![
        Canned::json(200, &answer("hello")),
        Canned::json(200, &answer("again")),
    ])
    .await?;
    let model = ClaudeModel::new("sk-test").endpoint(endpoint);
    let first = model.chat(&ask("hi")).await?;
    assert_eq!(first.content, vec![ContentPart::Text("hello".into())]);
    assert_eq!(first.stop_reason, StopReason::EndTurn);
    assert_eq!(first.usage.input_tokens, 12);
    assert_eq!(first.usage.output_tokens, 4);

    let mut next = ask("hi");
    next.messages
        .push(ChatMessage::text(ChatRole::Assistant, "hello"));
    next.messages
        .push(ChatMessage::text(ChatRole::User, "more"));
    model.chat(&next).await?;

    let requests = seen(&log)?;
    assert_eq!(requests.len(), 2);
    let head = &requests[0];
    assert_eq!(head.header("x-api-key").as_deref(), Some("sk-test"));
    assert!(head.header("anthropic-version").is_some());
    assert_eq!(head.body["model"], "claude-opus-5-5");
    assert_eq!(head.body["system"][0]["text"], "You are littleguy.");
    // The second request sends the first turn back with its thinking block.
    let replayed = &requests[1].body["messages"][1];
    assert_eq!(replayed["role"], "assistant");
    assert_eq!(replayed["content"][0]["type"], "thinking");
    assert_eq!(replayed["content"][0]["signature"], "sig-1");
    assert_eq!(replayed["content"][1]["text"], "hello");
    // The first ask is one-shot and carries no mark on the conversation.
    // The second one marks the opening of each message for the hour, and
    // its last block carries a mark, so the top level carries none.
    assert!(head.body.get("cache_control").is_none());
    let hour = json!({"type": "ephemeral", "ttl": "1h"});
    let next = &requests[1].body;
    assert_eq!(next["messages"][0]["content"][0]["cache_control"], hour);
    assert_eq!(next["messages"][2]["content"][0]["cache_control"], hour);
    assert!(next.get("cache_control").is_none());
    Ok(())
}

/// A turn directory that cannot be written costs the restart its replay,
/// not the paid call (ADR `the-turn-key-binds-tools-and-model`).
#[tokio::test]
async fn a_turn_dir_that_cannot_be_written_does_not_fail_the_chat() -> TestResult {
    let (endpoint, log) = serve(vec![
        Canned::json(200, &answer("hello")),
        Canned::json(200, &answer("again")),
    ])
    .await?;
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("a-file");
    std::fs::write(&file, b"x")?;
    let model = ClaudeModel::new("sk-test")
        .endpoint(endpoint)
        .turn_dir(file.join("turns"));
    let first = model.chat(&ask("hi")).await?;
    assert_eq!(first.content, vec![ContentPart::Text("hello".into())]);
    let mut next = ask("hi");
    next.messages
        .push(ChatMessage::text(ChatRole::Assistant, "hello"));
    next.messages
        .push(ChatMessage::text(ChatRole::User, "more"));
    model.chat(&next).await?;
    // The memory still replays the thinking block.
    let replayed = &seen(&log)?[1].body["messages"][1];
    assert_eq!(replayed["content"][0]["signature"], "sig-1");
    Ok(())
}

#[tokio::test]
async fn claude_keeps_tier_0_for_an_hour_unless_told_five_minutes() -> TestResult {
    let (endpoint, log) = serve(vec![
        Canned::json(200, &answer("one")),
        Canned::json(200, &answer("two")),
    ])
    .await?;
    let hour = ClaudeModel::new("sk-test").endpoint(endpoint.clone());
    hour.chat(&ask("hi")).await?;
    let five = ClaudeModel::new("sk-test")
        .endpoint(endpoint)
        .prefix_ttl(CacheTtl::FiveMinutes);
    five.chat(&ask("hi")).await?;
    let requests = seen(&log)?;
    assert_eq!(
        requests[0].body["system"][0]["cache_control"],
        json!({"type": "ephemeral", "ttl": "1h"})
    );
    assert_eq!(
        requests[1].body["system"][0]["cache_control"],
        json!({"type": "ephemeral"})
    );
    // One question with no tools is one-shot: nothing reads a mark on the
    // conversation, so it carries none.
    for request in &requests {
        assert!(request.body.get("cache_control").is_none());
        assert!(
            request.body["messages"][0]["content"][0]
                .get("cache_control")
                .is_none()
        );
    }
    Ok(())
}

#[tokio::test]
async fn claude_on_openrouter_keeps_tier_0_for_the_ttl_it_is_given() -> TestResult {
    let (endpoint, log) = serve(vec![
        Canned::json(200, &completion("one")),
        Canned::json(200, &completion("two")),
    ])
    .await?;
    let base = endpoint.trim_end_matches("/messages").to_owned();
    let claude = "anthropic/claude-opus-5-5";
    OpenAiModel::new(Provider::OpenRouter, "sk-or", claude)
        .base_url(base.clone())
        .chat(&ask("hi"))
        .await?;
    OpenAiModel::new(Provider::OpenRouter, "sk-or", claude)
        .base_url(base)
        .prefix_ttl(CacheTtl::FiveMinutes)
        .chat(&ask("hi"))
        .await?;
    let requests = seen(&log)?;
    assert_eq!(
        requests[0].body["messages"][0]["content"][0]["cache_control"],
        json!({"type": "ephemeral", "ttl": "1h"})
    );
    assert_eq!(
        requests[1].body["messages"][0]["content"][0]["cache_control"],
        json!({"type": "ephemeral"})
    );
    // A one-shot ask carries no mark on the conversation.
    for request in &requests {
        assert!(request.body.get("cache_control").is_none());
    }
    Ok(())
}

#[tokio::test]
async fn an_http_error_maps_to_its_kind() -> TestResult {
    let error = json!({"type": "error", "error": {"type": "x", "message": "slow down"}});
    let (endpoint, _) = serve(vec![
        Canned::json(429, &error),
        Canned::json(401, &error),
        Canned::json(529, &error),
        Canned::json(400, &error),
    ])
    .await?;
    let model = ClaudeModel::new("sk-test").endpoint(endpoint);
    for kind in [
        ErrorKind::RateLimited,
        ErrorKind::Authentication,
        ErrorKind::Unavailable,
        ErrorKind::Provider,
    ] {
        let Err(failure) = model.chat(&ask("hi")).await else {
            return Err("an error status gave a reply".into());
        };
        assert_eq!(failure.kind(), kind);
        assert!(
            failure.message().contains("slow down"),
            "{}",
            failure.message()
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_body_that_is_not_json_is_a_decode_error() -> TestResult {
    let (endpoint, _) = serve(vec![Canned {
        status: 200,
        content_type: "text/plain",
        body: "not json".into(),
    }])
    .await?;
    let model = ClaudeModel::new("sk-test").endpoint(endpoint);
    let Err(failure) = model.chat(&ask("hi")).await else {
        return Err("text gave a reply".into());
    };
    assert_eq!(failure.kind(), ErrorKind::Decode);
    Ok(())
}

#[tokio::test]
async fn no_server_is_a_transport_error() -> TestResult {
    let silent = no_server()?;
    let endpoint = format!("http://{}/v1/messages", silent.local_addr()?);
    let model = ClaudeModel::new("sk-test").endpoint(endpoint);
    let Err(failure) = model.chat(&ask("hi")).await else {
        return Err("no server gave a reply".into());
    };
    assert_eq!(failure.kind(), ErrorKind::Transport);
    Ok(())
}

#[tokio::test]
async fn a_stream_passes_each_text_delta_and_returns_the_message() -> TestResult {
    let events = [
        json!({"type": "message_start", "message": {"type": "message", "role": "assistant", "content": [], "usage": {"input_tokens": 3}}}),
        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "hel"}}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "lo"}}),
        json!({"type": "content_block_stop", "index": 0}),
        json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 2}}),
        json!({"type": "message_stop"}),
    ];
    let body = events.iter().fold(String::new(), |mut body, event| {
        let _ = write!(body, "event: x\ndata: {event}\n\n");
        body
    });
    let (endpoint, log) = serve(vec![Canned {
        status: 200,
        content_type: "text/event-stream",
        body,
    }])
    .await?;
    let model = ClaudeModel::new("sk-test").endpoint(endpoint);
    let pieces = Arc::new(Mutex::new(String::new()));
    let sink = Arc::clone(&pieces);
    let on_delta = move |piece: &str| {
        if let Ok(mut text) = sink.lock() {
            text.push_str(piece);
        }
    };
    let response = model.chat_stream(&ask("hi"), &on_delta).await?;
    assert_eq!(response.content, vec![ContentPart::Text("hello".into())]);
    assert_eq!(response.usage.output_tokens, 2);
    assert_eq!(pieces.lock().map_err(|e| e.to_string())?.as_str(), "hello");
    assert_eq!(seen(&log)?[0].body["stream"], true);
    Ok(())
}

/// A conversation goes on after a turn that a limit cut inside its only
/// tool call (issue #462).
#[tokio::test]
async fn a_conversation_goes_on_after_a_turn_cut_inside_its_only_call() -> TestResult {
    let events = [
        json!({"type": "message_start", "message": {"type": "message", "role": "assistant",
            "content": [], "stop_reason": null, "usage": {"input_tokens": 9, "output_tokens": 1}}}),
        json!({"type": "content_block_start", "index": 0,
            "content_block": {"type": "tool_use", "id": "t", "name": "write_file", "input": {}}}),
        json!({"type": "content_block_delta", "index": 0,
            "delta": {"type": "input_json_delta", "partial_json": "{\"path\": \"a.txt\", \"con"}}),
        json!({"type": "content_block_stop", "index": 0}),
        json!({"type": "message_delta", "delta": {"stop_reason": "max_tokens"},
            "usage": {"output_tokens": 9}}),
        json!({"type": "message_stop"}),
    ];
    let mut wire = String::new();
    for event in &events {
        write!(wire, "event: x\ndata: {event}\n\n")?;
    }
    let cut = Canned {
        status: 200,
        content_type: "text/event-stream",
        body: wire,
    };
    let (endpoint, log) = serve(vec![cut, Canned::json(200, &answer("Hello."))]).await?;
    let model = ClaudeModel::new("key").endpoint(endpoint);

    let mut request = ask("Write a file.");
    let first = model.chat_stream(&request, &|_| {}).await?;
    assert_eq!(first.stop_reason, StopReason::MaxTokens);
    request.messages.push(ChatMessage {
        role: ChatRole::Assistant,
        content: first.content,
    });
    request
        .messages
        .push(ChatMessage::text(ChatRole::User, "next"));
    model.chat(&request).await?;

    let seen = seen(&log)?;
    let messages = seen[1].body["messages"].as_array().ok_or("no messages")?;
    assert_eq!(messages.len(), 3);
    for message in messages {
        let blocks = message["content"].as_array().ok_or("no content")?;
        assert!(!blocks.is_empty(), "the API refuses {message}");
    }
    Ok(())
}

/// A plain answer with the id `id` and the text `text`.
fn answer_with_id(id: &str, text: &str) -> Value {
    json!({
        "type": "message",
        "id": id,
        "model": "claude-opus-5-5",
        "role": "assistant",
        "content": [{"type": "text", "text": text}],
        "stop_reason": "end_turn",
        "usage": {"input_tokens": 10, "output_tokens": 4},
        "diagnostics": null,
    })
}

#[tokio::test]
async fn a_local_endpoint_sends_no_diagnostics_unless_asked() -> TestResult {
    let (endpoint, log) = serve(vec![
        Canned::json(200, &answer_with_id("msg_1", "hello")),
        Canned::json(200, &answer_with_id("msg_2", "hello")),
        Canned::json(200, &answer_with_id("msg_3", "again")),
    ])
    .await?;
    // A proxy may refuse a field it does not know.
    ClaudeModel::new("sk-test")
        .endpoint(endpoint.clone())
        .chat(&ask("hi"))
        .await?;
    let model = ClaudeModel::new("sk-test")
        .endpoint(endpoint)
        .diagnostics(true);
    model.chat(&ask("hi")).await?;
    let mut next = ask("hi");
    next.messages
        .push(ChatMessage::text(ChatRole::Assistant, "hello"));
    next.messages
        .push(ChatMessage::text(ChatRole::User, "more"));
    model.chat(&next).await?;
    let requests = seen(&log)?;
    assert!(requests[0].body.get("diagnostics").is_none());
    assert_eq!(
        requests[1].body["diagnostics"],
        json!({"previous_message_id": null})
    );
    assert_eq!(
        requests[2].body["diagnostics"],
        json!({"previous_message_id": "msg_2"})
    );
    Ok(())
}

#[test]
fn the_model_id_names_the_settings() {
    let model = ClaudeModel::new("sk-test");
    assert_eq!(
        model.model_id(),
        Some("claude-opus-5-5+effort:high+fallbacks:default")
    );
    let other = ClaudeModel::new("sk-test").model("claude-sonnet-5-5");
    assert_eq!(other.model_id(), Some("claude-sonnet-5-5"));
    let more = other.reasoning(littleguy_models::Reasoning::XHigh);
    assert_eq!(more.model_id(), Some("claude-sonnet-5-5+effort:xhigh"));
    let less = ClaudeModel::new("sk-test").reasoning(littleguy_models::Reasoning::Low);
    assert_eq!(
        less.model_id(),
        Some("claude-opus-5-5+effort:low+fallbacks:default")
    );
}

fn completion(text: &str) -> Value {
    json!({
        "choices": [{"finish_reason": "stop", "message": {"role": "assistant", "content": text}}],
        "usage": {"prompt_tokens": 9, "completion_tokens": 2},
    })
}

#[tokio::test]
async fn openai_sends_a_bearer_key_and_reads_the_reply() -> TestResult {
    let (endpoint, log) = serve(vec![Canned::json(200, &completion("hello"))]).await?;
    let base = endpoint.trim_end_matches("/messages").to_owned();
    let model = OpenAiModel::new(Provider::OpenAi, "sk-openai", "gpt-test").base_url(base);
    let reply = model.chat(&ask("hi")).await?;
    assert_eq!(reply.content, vec![ContentPart::Text("hello".into())]);
    assert_eq!(reply.usage.input_tokens, 9);
    // OpenAI reports no cost, so the call has no price.
    assert_eq!(model.cost_usd_micros(&reply.usage), None);
    let requests = seen(&log)?;
    let head = &requests[0];
    assert!(
        head.head.starts_with("POST /v1/chat/completions "),
        "{}",
        head.head
    );
    assert_eq!(
        head.header("authorization").as_deref(),
        Some("Bearer sk-openai")
    );
    assert_eq!(head.header("x-title"), None);
    assert_eq!(head.body["model"], "gpt-test");
    assert_eq!(head.body["messages"][0]["role"], "system");
    // A server at another URL than OpenAI's may refuse a field it does not
    // know (ADR `requests-stick-to-a-warm-cache`).
    assert!(head.body.get("prompt_cache_key").is_none());
    assert!(head.body.get("session_id").is_none());
    Ok(())
}

#[tokio::test]
async fn openrouter_names_the_app_and_maps_an_upstream_error() -> TestResult {
    let upstream = json!({"error": {"code": 503, "message": "no provider"}});
    let (endpoint, log) = serve(vec![
        Canned::json(200, &upstream),
        Canned::json(402, &json!({"error": {"message": "no credits"}})),
    ])
    .await?;
    let base = endpoint.trim_end_matches("/messages").to_owned();
    let model = OpenAiModel::new(Provider::OpenRouter, "sk-or", "a/b").base_url(base);
    let Err(failure) = model.chat(&ask("hi")).await else {
        return Err("an error body gave a reply".into());
    };
    assert_eq!(failure.kind(), ErrorKind::Unavailable);
    let Err(failure) = model.chat(&ask("hi")).await else {
        return Err("an error status gave a reply".into());
    };
    assert_eq!(failure.kind(), ErrorKind::Provider);
    assert!(failure.message().contains("no credits"));
    let requests = seen(&log)?;
    assert_eq!(requests[0].header("x-title").as_deref(), Some("littleguy"));
    // A live call sticks to the provider that holds its cache.
    let key = littleguy_models::openai::cache_key("a/b", &ask("hi")).ok_or("no key")?;
    assert_eq!(requests[0].body["session_id"], json!(key));
    Ok(())
}

#[tokio::test]
async fn openai_with_no_server_or_a_bad_body_fails() -> TestResult {
    let (endpoint, _) = serve(vec![Canned {
        status: 200,
        content_type: "text/plain",
        body: "not json".into(),
    }])
    .await?;
    let base = endpoint.trim_end_matches("/messages").to_owned();
    let model = OpenAiModel::new(Provider::OpenAi, "k", "m").base_url(base);
    let Err(failure) = model.chat(&ask("hi")).await else {
        return Err("text gave a reply".into());
    };
    assert_eq!(failure.kind(), ErrorKind::Decode);
    let silent = no_server()?;
    let dead = format!("http://{}/v1", silent.local_addr()?);
    let model = OpenAiModel::new(Provider::OpenAi, "k", "m").base_url(dead);
    let Err(failure) = model.chat(&ask("hi")).await else {
        return Err("no server gave a reply".into());
    };
    assert_eq!(failure.kind(), ErrorKind::Transport);
    Ok(())
}

#[tokio::test]
async fn openrouter_streams_each_text_delta_and_returns_the_message() -> TestResult {
    let chunks = [
        json!({"choices": [{"index": 0, "delta": {"role": "assistant", "content": "hel"}, "finish_reason": null}]}),
        json!({"choices": [{"index": 0, "delta": {"content": "lo"}, "finish_reason": "stop"}]}),
        json!({"choices": [], "usage": {"prompt_tokens": 9, "completion_tokens": 2, "cost": 0.000_183}}),
    ];
    let mut body = chunks.iter().fold(String::new(), |mut body, chunk| {
        let _ = write!(body, ": OPENROUTER PROCESSING\n\ndata: {chunk}\n\n");
        body
    });
    body.push_str("data: [DONE]\n\n");
    let (endpoint, log) = serve(vec![
        Canned {
            status: 200,
            content_type: "text/event-stream",
            body,
        },
        Canned::json(401, &json!({"error": {"message": "bad key"}})),
    ])
    .await?;
    let base = endpoint.trim_end_matches("/messages").to_owned();
    let model = OpenAiModel::new(Provider::OpenRouter, "sk-or", "a/b").base_url(base);
    let pieces = Arc::new(Mutex::new(String::new()));
    let sink = Arc::clone(&pieces);
    let on_delta = move |piece: &str| {
        if let Ok(mut text) = sink.lock() {
            text.push_str(piece);
        }
    };
    let response = model.chat_stream(&ask("hi"), &on_delta).await?;
    assert_eq!(response.content, vec![ContentPart::Text("hello".into())]);
    assert_eq!(response.stop_reason, StopReason::EndTurn);
    assert_eq!(response.usage.output_tokens, 2);
    // The last chunk carries the cost that OpenRouter charged.
    assert_eq!(model.cost_usd_micros(&response.usage), Some(183));
    assert_eq!(pieces.lock().map_err(|e| e.to_string())?.as_str(), "hello");
    let requests = seen(&log)?;
    assert_eq!(requests[0].body["stream"], true);
    assert_eq!(requests[0].header("x-title").as_deref(), Some("littleguy"));
    // The stream sticks to the cache of the plain request.
    let key = littleguy_models::openai::cache_key("a/b", &ask("hi")).ok_or("no key")?;
    assert_eq!(requests[0].body["session_id"], json!(key));
    // An error status fails before any text, as a plain request does.
    let Err(failure) = model.chat_stream(&ask("hi"), &on_delta).await else {
        return Err("an error status gave a reply".into());
    };
    assert_eq!(failure.kind(), ErrorKind::Authentication);
    Ok(())
}

/// A completion of `text` with `prompt_tokens`, whose usage also holds
/// the cost fields of `cost`.
fn priced(text: &str, prompt_tokens: u32, cost: &Value) -> Value {
    let mut usage = json!({"prompt_tokens": prompt_tokens, "completion_tokens": 2});
    if let (Some(usage), Some(cost)) = (usage.as_object_mut(), cost.as_object()) {
        usage.extend(cost.clone());
    }
    json!({
        "choices": [{"finish_reason": "stop", "message": {"role": "assistant", "content": text}}],
        "usage": usage,
    })
}

#[tokio::test]
async fn openrouter_reports_the_cost_of_each_call() -> TestResult {
    let (endpoint, _) = serve(vec![
        Canned::json(
            200,
            &priced("a", 9, &json!({"cost": 0.0123, "is_byok": false})),
        ),
        // With a key of the owner at the vendor, the vendor bills the
        // upstream cost on top of the fee of OpenRouter.
        Canned::json(
            200,
            &priced(
                "b",
                10,
                &json!({"cost": 0.0001, "is_byok": true,
                        "cost_details": {"upstream_inference_cost": 0.002}}),
            ),
        ),
        Canned::json(200, &priced("c", 11, &json!({}))),
        // A later call with the same counts and no cost drops the old one.
        Canned::json(200, &priced("d", 9, &json!({}))),
    ])
    .await?;
    let model = OpenAiModel::new(Provider::OpenRouter, "sk-or", "a/b").base_url(base(&endpoint));
    let first = model.chat(&ask("hi")).await?.usage;
    let byok = model.chat(&ask("hi")).await?.usage;
    let none = model.chat(&ask("hi")).await?.usage;
    assert_eq!(model.cost_usd_micros(&first), Some(12_300));
    // A clone, such as the one the batch model holds, shares the costs.
    assert_eq!(model.clone().cost_usd_micros(&byok), Some(2_100));
    assert_eq!(model.cost_usd_micros(&none), None);
    let again = model.chat(&ask("hi")).await?.usage;
    assert_eq!(again, first);
    assert_eq!(model.cost_usd_micros(&first), None);
    Ok(())
}

/// The base URL of the test server, from its messages endpoint.
fn base(endpoint: &str) -> String {
    endpoint.trim_end_matches("/messages").to_owned()
}

#[tokio::test]
async fn the_embedder_sends_the_texts_and_reads_a_vector_for_each() -> TestResult {
    let answer = json!({ "data": [
        { "index": 0, "embedding": [1.0, 0.0] },
        { "index": 1, "embedding": [0.0, 1.0] },
    ]});
    let (endpoint, log) = serve(vec![Canned::json(200, &answer)]).await?;
    let embedder = OpenAiEmbedder::new(
        base(&endpoint),
        "text-embedding-3-small",
        2,
        Some("sk-test".to_owned()),
    );
    let texts = vec!["tea".to_owned(), "coffee".to_owned()];
    let vectors = embedder.embed(&texts).await?;
    assert_eq!(vectors, vec![vec![1.0, 0.0], vec![0.0, 1.0]]);
    let seen = seen(&log)?;
    assert!(seen[0].head.starts_with("POST /v1/embeddings "));
    assert_eq!(
        seen[0].header("authorization").as_deref(),
        Some("Bearer sk-test")
    );
    assert_eq!(seen[0].body["model"], json!("text-embedding-3-small"));
    assert_eq!(seen[0].body["input"], json!(["tea", "coffee"]));
    assert!(seen[0].body.get("dimensions").is_none());
    Ok(())
}

#[tokio::test]
async fn the_embedder_sends_no_token_to_a_local_server() -> TestResult {
    let answer = json!({ "data": [{ "index": 0, "embedding": [1.0] }] });
    let (endpoint, log) = serve(vec![Canned::json(200, &answer)]).await?;
    let embedder = OpenAiEmbedder::new(base(&endpoint), "nomic-embed-text", 1, None);
    embedder.embed(&["tea".to_owned()]).await?;
    assert_eq!(seen(&log)?[0].header("authorization"), None);
    // No text needs no request.
    assert_eq!(embedder.embed(&[]).await?, Vec::<Vec<f32>>::new());
    Ok(())
}

#[tokio::test]
async fn an_embeddings_error_maps_to_its_kind() -> TestResult {
    let (endpoint, _log) = serve(vec![
        Canned::json(401, &json!({ "error": "no" })),
        Canned {
            status: 200,
            content_type: "text/plain",
            body: "not json".to_owned(),
        },
    ])
    .await?;
    let embedder = OpenAiEmbedder::new(base(&endpoint), "m", 1, None);
    let texts = vec!["tea".to_owned()];
    let auth = embedder.embed(&texts).await.err().map(|e| e.kind());
    assert_eq!(auth, Some(ErrorKind::Authentication));
    let decode = embedder.embed(&texts).await.err().map(|e| e.kind());
    assert_eq!(decode, Some(ErrorKind::Decode));
    let gone = OpenAiEmbedder::new("http://127.0.0.1:9", "m", 1, None);
    let transport = gone.embed(&texts).await.err().map(|e| e.kind());
    assert_eq!(transport, Some(ErrorKind::Transport));
    Ok(())
}

#[tokio::test]
async fn the_jev_gate_posts_nouls_with_the_key_and_reads_the_answers() -> TestResult {
    use littleguy_core::gate::{Ask, Gate, Kind, Question};
    use littleguy_models::JevGate;
    let (endpoint, log) = serve(vec![Canned::json(
        200,
        &json!({
            "model": "jev-1.14.0",
            "answers": {"q0": {"type": "noul", "noul": 0.9}, "q1": {"type": "noul", "noul": 0.2}},
        }),
    )])
    .await?;
    let url = endpoint.replace("/v1/messages", "/v1/systemone");
    let gate = JevGate::new(&url, "jev-latest", "ts-key");
    let questions = [Question {
        kind: Kind::Skill,
        name: String::from("triage-inbox"),
        about: String::from("Sort the inbox."),
        group: None,
    }];
    let asks = [Ask::Need(Kind::Skill), Ask::Piece(0)];
    let answers = gate.ask("sort my mail", &asks, &questions).await?;
    assert_eq!(answers.scores, [900, 200]);
    assert_eq!(answers.model, "jev-1.14.0");
    let seen = seen(&log)?;
    assert!(seen[0].head.starts_with("POST /v1/systemone "));
    assert_eq!(
        seen[0].header("authorization").as_deref(),
        Some("Bearer ts-key")
    );
    assert_eq!(seen[0].body["state"], "sort my mail");
    assert_eq!(seen[0].body["questions"]["q1"]["type"], "noul");
    Ok(())
}

#[tokio::test]
async fn a_jev_error_maps_to_its_kind() -> TestResult {
    use littleguy_core::gate::{Ask, Gate, Kind, Question};
    let (endpoint, _log) = serve(vec![Canned::json(429, &json!({"error": "slow"}))]).await?;
    let gate = littleguy_models::JevGate::new(&endpoint, "m", "k");
    let questions = [Question {
        kind: Kind::Tool,
        name: String::from("t"),
        about: String::from("x"),
        group: None,
    }];
    let error = gate
        .ask("hi", &[Ask::Piece(0)], &questions)
        .await
        .err()
        .ok_or("a 429 must fail")?;
    assert_eq!(error.kind(), autumn_harvest_agent::ErrorKind::RateLimited);
    Ok(())
}
