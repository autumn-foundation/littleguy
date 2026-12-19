//! The batch model against a local HTTP server that plays OpenRouter (ADR
//! `unhurried-turns-go-by-batch`).
//!
//! The server answers each connection with the next canned answer and
//! records the request line and body. So each test checks which calls went
//! out, in order, with no key and no network.

use std::collections::HashMap;
use std::error::Error;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use autumn_harvest_agent::{AgentError, AgentModel, ChatMessage, ChatRequest, ChatRole, ErrorKind};
use littleguy_core::batch_wait::{BatchBook, Booked, Outcome};
use littleguy_models::{BatchModel, OpenAiModel, Pace, Provider};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

/// One request that the server read: its first line and its body.
#[derive(Debug, Clone)]
struct Seen {
    line: String,
    body: Value,
}

/// A status that holds the connection open and never answers.
const STALL: u16 = 0;

/// Serves `answers` in order, one per connection. Returns the base URL and
/// the requests that it saw.
async fn serve(answers: Vec<(u16, Value)>) -> TestResult<(String, Arc<Mutex<Vec<Seen>>>)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}/api/v1", listener.local_addr()?);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&seen);
    tokio::spawn(async move {
        for (status, body) in answers {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let Ok(request) = read_request(&mut socket).await else {
                return;
            };
            if let Ok(mut log) = log.lock() {
                log.push(request);
            }
            if status == STALL {
                // The answer never comes, and the socket stays open.
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_secs(120)).await;
                    drop(socket);
                });
                continue;
            }
            let body = body.to_string();
            let reply = format!(
                "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len(),
            );
            let _ = socket.write_all(reply.as_bytes()).await;
            let _ = socket.shutdown().await;
        }
    });
    Ok((base, seen))
}

/// Reads one request. A request with no `content-length` has no body.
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
        .map_or(Ok(0), |v| v.parse())?;
    let mut body = bytes[split + 4..].to_vec();
    while body.len() < length {
        let n = socket.read(&mut chunk).await?;
        if n == 0 {
            return Err("the body is short".into());
        }
        body.extend_from_slice(&chunk[..n]);
    }
    Ok(Seen {
        line: head.lines().next().unwrap_or_default().to_owned(),
        body: if body.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&body)?
        },
    })
}

fn lines(log: &Mutex<Vec<Seen>>) -> TestResult<Vec<String>> {
    Ok(log
        .lock()
        .map_err(|e| e.to_string())?
        .iter()
        .map(|seen| {
            // "POST /api/v1/batches HTTP/1.1" -> "POST batches"
            let mut parts = seen.line.split_whitespace();
            let method = parts.next().unwrap_or_default();
            let path = parts.next().unwrap_or_default();
            format!("{method} {}", path.trim_start_matches("/api/v1/"))
        })
        .collect())
}

/// A book in memory.
#[derive(Debug, Default)]
struct Book(Mutex<HashMap<String, (Booked, Outcome)>>);

impl Book {
    fn outcomes(&self) -> Vec<Outcome> {
        self.0
            .lock()
            .map(|rows| rows.values().map(|(_, outcome)| *outcome).collect())
            .unwrap_or_default()
    }
}

impl BatchBook for Book {
    fn batch_of(&self, key: &str) -> Result<Option<Booked>, AgentError> {
        Ok(self
            .0
            .lock()
            .map_err(|_| AgentError::new(ErrorKind::Provider, "poisoned"))?
            .get(key)
            .map(|(booked, _)| booked.clone()))
    }

    fn book_batch(&self, key: &str, booked: &Booked) -> Result<(), AgentError> {
        self.0
            .lock()
            .map_err(|_| AgentError::new(ErrorKind::Provider, "poisoned"))?
            .insert(key.to_owned(), (booked.clone(), Outcome::Waiting));
        Ok(())
    }

    fn note_outcome(&self, key: &str, outcome: Outcome) -> Result<(), AgentError> {
        if let Some(row) = self
            .0
            .lock()
            .map_err(|_| AgentError::new(ErrorKind::Provider, "poisoned"))?
            .get_mut(key)
        {
            row.1 = outcome;
        }
        Ok(())
    }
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

fn completion(text: &str) -> Value {
    json!({
        "choices": [{"message": {"role": "assistant", "content": text}, "finish_reason": "stop"}],
        "usage": {"prompt_tokens": 10, "completion_tokens": 2, "cost": 0.000_05},
    })
}

fn created() -> Value {
    json!({"id": "batch_1", "object": "batch", "status": "validating", "results": null})
}

fn pending() -> Value {
    json!({"id": "batch_1", "object": "batch", "status": "in_progress", "results": null})
}

/// A finished batch whose one row answers `text`, for the request that the
/// server saw first.
fn finished(custom_id: &str, text: &str) -> Value {
    json!({
        "id": "batch_1",
        "status": "completed",
        "results": [{
            "id": "r1",
            "custom_id": custom_id,
            "response": {"status_code": 200, "request_id": "q", "body": completion(text)},
            "error": null,
        }],
    })
}

/// The custom id that the model gives the request `text`. It sends one
/// batch to a server that only records it, and reads the id back.
async fn custom_id_of(text: &str) -> TestResult<String> {
    let (base, seen) = serve(vec![(500, json!({}))]).await?;
    let model = model(&base, Arc::new(Book::default()), Pace::shared())?;
    let _ = tokio::time::timeout(Duration::from_secs(5), model.chat(&ask(text))).await;
    let body = seen.lock().map_err(|e| e.to_string())?[0].body.clone();
    Ok(body["requests"][0]["custom_id"]
        .as_str()
        .ok_or("no custom id")?
        .to_owned())
}

fn model(base: &str, book: Arc<Book>, pace: Arc<Pace>) -> TestResult<BatchModel> {
    let live =
        OpenAiModel::new(Provider::OpenRouter, "sk-test", "vendor/small:batch").base_url(base);
    Ok(BatchModel::new(live, book, pace, 1)?.timing(200, 10, 10))
}

#[tokio::test]
async fn a_finished_batch_answers_the_call() -> TestResult {
    let id = custom_id_of("hello").await?;
    let (base, seen) = serve(vec![
        (202, created()),
        (200, pending()),
        (200, finished(&id, "batched hi")),
    ])
    .await?;
    let book = Arc::new(Book::default());
    let batch = model(&base, Arc::clone(&book), Pace::shared())?;
    let answer = batch.chat(&ask("hello")).await?;
    assert_eq!(
        answer.content,
        vec![autumn_harvest_agent::ContentPart::Text("batched hi".into())]
    );
    // The row of the batch carries the cost that OpenRouter charged.
    assert_eq!(batch.cost_usd_micros(&answer.usage), Some(50));
    assert_eq!(
        lines(&seen)?,
        ["POST batches", "GET batches/batch_1", "GET batches/batch_1"]
    );
    // The batch goes to the base name, on the chat endpoint, with the
    // same body as a live call.
    let sent = seen.lock().map_err(|e| e.to_string())?[0].body.clone();
    assert_eq!(sent["model"], "vendor/small");
    assert_eq!(sent["endpoint"], "/v1/chat/completions");
    assert_eq!(sent["requests"][0]["body"]["model"], "vendor/small");
    // A batch runs where the provider likes, so it carries no route to a
    // warm cache (ADR `requests-stick-to-a-warm-cache`).
    for field in ["session_id", "prompt_cache_key"] {
        assert!(sent["requests"][0]["body"].get(field).is_none(), "{field}");
    }
    assert_eq!(book.outcomes(), [Outcome::Taken]);
    Ok(())
}

#[tokio::test]
async fn a_model_with_no_batch_price_goes_live_and_stops_trying() -> TestResult {
    let (base, seen) = serve(vec![
        (
            404,
            json!({"error": {"code": 404, "message": "no batch variant"}}),
        ),
        (200, completion("live one")),
        (200, completion("live two")),
    ])
    .await?;
    let model = model(&base, Arc::new(Book::default()), Pace::shared())?;
    model.chat(&ask("one")).await?;
    model.chat(&ask("two")).await?;
    assert_eq!(
        lines(&seen)?,
        [
            "POST batches",
            "POST chat/completions",
            "POST chat/completions"
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_hurried_call_sends_no_batch() -> TestResult {
    let (base, seen) = serve(vec![(200, completion("live"))]).await?;
    let pace = Pace::shared();
    let _held = pace.hold();
    let batch = model(&base, Arc::new(Book::default()), pace)?;
    let answer = batch.chat(&ask("hi")).await?;
    assert_eq!(lines(&seen)?, ["POST chat/completions"]);
    // A call that goes live is priced too.
    assert_eq!(batch.cost_usd_micros(&answer.usage), Some(50));
    Ok(())
}

#[tokio::test]
async fn a_person_who_writes_sends_a_waiting_call_live() -> TestResult {
    let (base, seen) = serve(vec![
        (202, created()),
        (200, pending()),
        (200, completion("live")),
    ])
    .await?;
    let pace = Pace::shared();
    let live = OpenAiModel::new(Provider::OpenRouter, "sk-test", "vendor/small").base_url(&base);
    // A long poll and a long slice: only the person ends the wait.
    let model = BatchModel::new(live, Arc::new(Book::default()), Arc::clone(&pace), 1)?
        .timing(60_000, 30_000, 30_000);
    let call = tokio::spawn(async move { model.chat(&ask("hi")).await });
    tokio::time::sleep(Duration::from_millis(300)).await;
    let _held = pace.hold();
    let answer = tokio::time::timeout(Duration::from_secs(5), call).await???;
    assert_eq!(answer.content.len(), 1);
    assert_eq!(
        lines(&seen)?,
        [
            "POST batches",
            "GET batches/batch_1",
            "POST chat/completions"
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_spent_slice_yields_and_the_retry_waits_for_the_same_batch() -> TestResult {
    let id = custom_id_of("slow").await?;
    let mut answers = vec![(202, created())];
    answers.extend(std::iter::repeat_with(|| (200, pending())).take(40));
    let (base, seen) = serve(answers).await?;
    let book = Arc::new(Book::default());
    let first = model(&base, Arc::clone(&book), Pace::shared())?
        .timing(30, 10, 10)
        .chat(&ask("slow"))
        .await;
    let error = first.err().ok_or("the first attempt should yield")?;
    assert_eq!(error.kind(), ErrorKind::Unavailable);
    let polls = lines(&seen)?.len();
    assert!(polls >= 2, "{polls}");
    // The retry polls the batch of the first attempt, and sends none.
    let (base, again) = serve(vec![(200, finished(&id, "late"))]).await?;
    let answer = model(&base, Arc::clone(&book), Pace::shared())?
        .chat(&ask("slow"))
        .await?;
    assert_eq!(answer.content.len(), 1);
    assert_eq!(lines(&again)?, ["GET batches/batch_1"]);
    assert_eq!(book.outcomes(), [Outcome::Taken]);
    Ok(())
}

#[tokio::test]
async fn a_failed_batch_goes_live() -> TestResult {
    let (base, seen) = serve(vec![
        (202, created()),
        (
            200,
            json!({"id": "batch_1", "status": "expired", "results": null}),
        ),
        (200, completion("live")),
    ])
    .await?;
    let book = Arc::new(Book::default());
    model(&base, Arc::clone(&book), Pace::shared())?
        .chat(&ask("hi"))
        .await?;
    assert_eq!(
        lines(&seen)?,
        [
            "POST batches",
            "GET batches/batch_1",
            "POST chat/completions"
        ]
    );
    assert_eq!(book.outcomes(), [Outcome::Live]);
    Ok(())
}

#[tokio::test]
async fn a_spent_tick_budget_goes_live_until_the_next_tick() -> TestResult {
    let (base, seen) = serve(vec![
        (202, created()),
        (200, pending()),
        (200, completion("live")),
        (200, completion("live again")),
    ])
    .await?;
    let pace = Pace::shared();
    let live = OpenAiModel::new(Provider::OpenRouter, "sk-test", "vendor/small").base_url(&base);
    let model = BatchModel::new(live, Arc::new(Book::default()), Arc::clone(&pace), 1)?
        .timing(120_000, 30_000, 30_000);
    // The tick spent all but a sliver of its one minute already.
    pace.spend(&littleguy_models::batch::spell(&ask("one")), 59_900);
    model.chat(&ask("one")).await?;
    // The next step of the tool loop has nothing left, so it sends no batch.
    let mut step = ask("one");
    step.messages
        .push(ChatMessage::text(ChatRole::Assistant, "a tool result came"));
    model.chat(&step).await?;
    assert_eq!(
        lines(&seen)?,
        [
            "POST batches",
            "GET batches/batch_1",
            // The wait spends the rest, so the call asks no more.
            "POST chat/completions",
            "POST chat/completions"
        ]
    );
    // A new tick has the whole budget again.
    assert_eq!(
        pace.left(&littleguy_models::batch::spell(&ask("next")), 60_000),
        60_000
    );
    Ok(())
}

#[test]
fn only_openrouter_goes_by_batch() {
    let live = OpenAiModel::new(Provider::OpenAi, "sk-test", "gpt");
    assert!(BatchModel::new(live, Arc::new(Book::default()), Pace::shared(), 5).is_err());
}

#[tokio::test]
async fn a_person_who_writes_ends_a_stalled_poll() -> TestResult {
    let (base, seen) = serve(vec![
        (202, created()),
        (STALL, Value::Null),
        (200, completion("live")),
    ])
    .await?;
    let pace = Pace::shared();
    let live = OpenAiModel::new(Provider::OpenRouter, "sk-test", "vendor/small").base_url(&base);
    let model = BatchModel::new(live, Arc::new(Book::default()), Arc::clone(&pace), 1)?.unsliced();
    let call = tokio::spawn(async move { model.chat(&ask("hi")).await });
    tokio::time::sleep(Duration::from_millis(300)).await;
    let _held = pace.hold();
    let answer = tokio::time::timeout(Duration::from_secs(5), call).await???;
    assert_eq!(answer.content.len(), 1);
    assert_eq!(
        lines(&seen)?,
        [
            "POST batches",
            "GET batches/batch_1",
            "POST chat/completions"
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_stalled_poll_ends_with_its_slice() -> TestResult {
    let (base, _seen) = serve(vec![(202, created()), (STALL, Value::Null)]).await?;
    let answer = tokio::time::timeout(
        Duration::from_secs(5),
        model(&base, Arc::new(Book::default()), Pace::shared())?
            .timing(200, 10, 10)
            .chat(&ask("hi")),
    )
    .await?;
    let error = answer.err().ok_or("a stalled poll should yield")?;
    assert_eq!(error.kind(), ErrorKind::Unavailable);
    Ok(())
}

/// The answer to the submit of batch `n`.
fn created_as(n: u32) -> Value {
    json!({"id": format!("batch_{n}"), "object": "batch", "status": "validating", "results": null})
}

/// Batch `n`, which the provider refused, with the error of OpenAI's shape.
fn refused(n: u32, message: &str) -> Value {
    json!({
        "id": format!("batch_{n}"),
        "status": "failed",
        "error_file_id": "file_1",
        "errors": {"object": "list", "data": [{"code": "invalid_request", "message": message, "line": 1}]},
        "results": null,
    })
}

#[tokio::test]
async fn the_same_refusal_twice_marks_the_model_refused() -> TestResult {
    let (base, seen) = serve(vec![
        (202, created_as(1)),
        (200, refused(1, "Unknown field: reasoning")),
        (200, completion("live one")),
        (202, created_as(2)),
        (200, refused(2, "Unknown field: reasoning")),
        (200, completion("live two")),
        (200, completion("live three")),
    ])
    .await?;
    let model = model(&base, Arc::new(Book::default()), Pace::shared())?;
    model.chat(&ask("one")).await?;
    model.chat(&ask("two")).await?;
    model.chat(&ask("three")).await?;
    assert_eq!(
        lines(&seen)?,
        [
            "POST batches",
            "GET batches/batch_1",
            "POST chat/completions",
            "POST batches",
            "GET batches/batch_2",
            "POST chat/completions",
            // The third call goes live with no try.
            "POST chat/completions",
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_failure_that_can_pass_or_a_new_refusal_keeps_batching() -> TestResult {
    let expired = json!({"id": "batch_1", "status": "expired", "results": null});
    let (base, seen) = serve(vec![
        (202, created_as(1)),
        (200, expired.clone()),
        (200, completion("live one")),
        (202, created_as(2)),
        (200, expired),
        (200, completion("live two")),
        (202, created_as(3)),
        (200, refused(3, "Unknown field: reasoning")),
        (200, completion("live three")),
        (202, created_as(4)),
        (200, refused(4, "Unknown field: tools")),
        (200, completion("live four")),
        (202, created_as(5)),
        (200, refused(5, "Unknown field: tools")),
        (200, completion("live five")),
    ])
    .await?;
    let model = model(&base, Arc::new(Book::default()), Pace::shared())?;
    for text in ["one", "two", "three", "four", "five"] {
        model.chat(&ask(text)).await?;
    }
    let sent = lines(&seen)?;
    // Two expired batches and two refusals of another kind each send a
    // batch. Only the fifth call repeats the fourth refusal.
    assert_eq!(
        sent.iter().filter(|line| *line == "POST batches").count(),
        5
    );
    Ok(())
}

#[tokio::test]
async fn a_batch_that_answers_between_two_refusals_resets_the_count() -> TestResult {
    let id = custom_id_of("two").await?;
    let (base, seen) = serve(vec![
        (202, created_as(1)),
        (200, refused(1, "Unknown field: reasoning")),
        (200, completion("live one")),
        (202, created_as(2)),
        (200, finished(&id, "batched two")),
        (202, created_as(3)),
        (200, refused(3, "Unknown field: reasoning")),
        (200, completion("live three")),
        (202, created_as(4)),
        (200, finished("lg-none", "never read")),
    ])
    .await?;
    let model = model(&base, Arc::new(Book::default()), Pace::shared())?;
    for text in ["one", "two", "three"] {
        model.chat(&ask(text)).await?;
    }
    // The fourth call still sends a batch.
    let _ = tokio::time::timeout(Duration::from_secs(2), model.chat(&ask("four"))).await;
    let sent = lines(&seen)?;
    assert_eq!(
        sent.iter().filter(|line| *line == "POST batches").count(),
        4
    );
    Ok(())
}

#[tokio::test]
async fn a_retry_that_polls_the_same_refused_batch_counts_it_once() -> TestResult {
    let (base, seen) = serve(vec![
        (202, created_as(1)),
        (200, refused(1, "Unknown field: reasoning")),
        // The live call fails, so the engine retries the request.
        (500, json!({"error": {"message": "busy"}})),
        // The retry finds batch_1 in the book and polls it again.
        (200, refused(1, "Unknown field: reasoning")),
        (200, completion("live one")),
        // A new request still goes by batch.
        (202, created_as(2)),
        (200, refused(2, "Unknown field: reasoning")),
        (200, completion("live two")),
    ])
    .await?;
    let model = model(&base, Arc::new(Book::default()), Pace::shared())?;
    assert!(model.chat(&ask("one")).await.is_err());
    model.chat(&ask("one")).await?;
    model.chat(&ask("two")).await?;
    assert_eq!(
        lines(&seen)?,
        [
            "POST batches",
            "GET batches/batch_1",
            "POST chat/completions",
            "GET batches/batch_1",
            "POST chat/completions",
            "POST batches",
            "GET batches/batch_2",
            "POST chat/completions",
        ]
    );
    Ok(())
}

/// A request with `count` tools of one string field each.
fn with_tools(text: &str, count: usize) -> ChatRequest {
    let mut request = ask(text);
    request.tools = (0..count)
        .map(|n| autumn_harvest_agent::ToolDefinition {
            name: format!("tool_{n}"),
            description: "A tool.".into(),
            input_schema: json!({"type": "object", "properties": {format!("f{n}"): {"type": "string"}}}),
        })
        .collect();
    request
}

/// A batch model of `name` against `base`.
fn named(base: &str, name: &str) -> TestResult<BatchModel> {
    let live = OpenAiModel::new(Provider::OpenRouter, "sk-test", name).base_url(base);
    Ok(BatchModel::new(live, Arc::new(Book::default()), Pace::shared(), 1)?.timing(200, 10, 10))
}

// Google refuses every batch line with more than one tool: its batch path
// files the fields of one tool under another (issue 231). So such a call
// goes live with no batch, and the other calls of the model still batch.
#[tokio::test]
async fn a_google_call_with_many_tools_goes_live_with_no_batch() -> TestResult {
    let id = custom_id_of_request(&with_tools("one", 1), "google/gemini-4-neon").await?;
    let (base, seen) = serve(vec![
        (200, completion("live many")),
        (202, created()),
        (200, finished(&id, "batched one")),
    ])
    .await?;
    let model = named(&base, "google/gemini-4-neon")?;
    model.chat(&with_tools("many", 2)).await?;
    let answer = model.chat(&with_tools("one", 1)).await?;
    assert_eq!(
        answer.content,
        vec![autumn_harvest_agent::ContentPart::Text(
            "batched one".into()
        )]
    );
    assert_eq!(
        lines(&seen)?,
        [
            "POST chat/completions",
            "POST batches",
            "GET batches/batch_1"
        ]
    );
    Ok(())
}

#[tokio::test]
async fn another_vendor_batches_a_call_with_many_tools() -> TestResult {
    let (base, seen) = serve(vec![(500, json!({})), (200, completion("live"))]).await?;
    named(&base, "anthropic/claude-haiku-5.5")?
        .chat(&with_tools("many", 3))
        .await?;
    assert_eq!(lines(&seen)?, ["POST batches", "POST chat/completions"]);
    Ok(())
}

/// The custom id that a model of `name` gives `request`.
async fn custom_id_of_request(request: &ChatRequest, name: &str) -> TestResult<String> {
    let (base, seen) = serve(vec![(500, json!({}))]).await?;
    let model = named(&base, name)?;
    let _ = tokio::time::timeout(Duration::from_secs(5), model.chat(request)).await;
    let body = seen.lock().map_err(|e| e.to_string())?[0].body.clone();
    Ok(body["requests"][0]["custom_id"]
        .as_str()
        .ok_or("no custom id")?
        .to_owned())
}
