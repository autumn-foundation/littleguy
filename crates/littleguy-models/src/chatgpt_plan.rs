//! The subscription-backed Responses model.

use std::sync::atomic::{AtomicBool, Ordering};

use autumn_harvest_agent::{
    AgentError, AgentModel, BoxFuture, ChatRequest, ChatResponse, ChatRole, ContentPart, ErrorKind,
    StopReason, TokenUsage,
};
use serde_json::{Value, json};

use crate::http::{MAX_BODY_BYTES, SseFrames, Text, credential_client, error_kind};
use crate::openai::cache_key;
use crate::reasoning::Reasoning;

mod session;
pub use session::{GRANT_KIND, GRANT_VERSION, Grant, RELAY_TOKEN_VAR, Session, login, models};

/// The header that routes a plan call to a warm cache (ADR
/// `requests-stick-to-a-warm-cache`). A plan call takes its cache from this
/// header, and the body field alone does not route it.
const SESSION_HEADER: &str = "session-id";

/// A model that uses the owner's `ChatGPT` plan grant, held on this host
/// or by a relay such as zerg.
#[derive(Debug)]
pub struct PlanModel {
    grant: Grant,
    model: String,
    id: String,
    /// How hard the model thinks. `None` leaves its own default.
    reasoning: Option<Reasoning>,
    http: Result<reqwest::Client, AgentError>,
}

impl PlanModel {
    /// Select a model and a grant. No API key or fallback is used.
    #[must_use]
    pub fn new(grant: impl Into<Grant>, model: &str) -> Self {
        Self {
            grant: grant.into(),
            model: model.to_owned(),
            id: format!("chatgpt-plan:{model}"),
            reasoning: None,
            http: credential_client(),
        }
    }

    /// Ask the model for `effort`.
    #[must_use]
    pub const fn reasoning(mut self, effort: Reasoning) -> Self {
        self.reasoning = Some(effort);
        self
    }

    /// The body of one call for `request`.
    fn body(&self, request: &ChatRequest, key: Option<&str>) -> Value {
        let mut body = body(request, &self.model, key);
        if let Some(effort) = self.reasoning {
            body["reasoning"] = json!({"effort": effort.as_str()});
        }
        body
    }

    async fn answer(
        &self,
        request: &ChatRequest,
        on_delta: &(dyn Fn(&str) + Send + Sync),
    ) -> Result<ChatResponse, AgentError> {
        let key = cache_key(&self.model, request);
        let body = self.body(request, key.as_deref());
        let (base, token) = self.grant.access().await?;
        let mut call = self
            .http
            .as_ref()
            .map_err(Clone::clone)?
            .post(format!("{base}/responses"))
            .bearer_auth(token)
            .json(&body);
        if let Some(key) = key {
            call = call.header(SESSION_HEADER, key);
        }
        let answer = stream(call, on_delta).await;
        if let Err(error) = &answer
            && error.kind() == ErrorKind::Decode
        {
            // A `Decode` error of a stream is fixed text of this module, so
            // it holds nothing of the answer.
            tracing::warn!(%error, "an answer of the ChatGPT plan did not read");
        }
        answer
    }
}

async fn stream(
    call: reqwest::RequestBuilder,
    on_delta: &(dyn Fn(&str) + Send + Sync),
) -> Result<ChatResponse, AgentError> {
    let mut response = call
        .send()
        .await
        .map_err(|_| AgentError::new(ErrorKind::Transport, "ChatGPT plan request failed"))?;
    let status = response.status().as_u16();
    if !response.status().is_success() {
        let detail = match status {
            401 | 403 => "ChatGPT plan rejected access; check plan consent or sign in again",
            429 => "ChatGPT plan is rate limited or out of allowance",
            _ => "ChatGPT plan request was refused",
        };
        return Err(AgentError::new(
            error_kind(status),
            format!("{detail} (HTTP {status})"),
        ));
    }
    let mut frames = SseFrames::default();
    let mut total = 0_usize;
    let spoke = AtomicBool::new(false);
    let on_delta = |text: &str| {
        spoke.fetch_or(!text.is_empty(), Ordering::Relaxed);
        on_delta(text);
    };
    // The person saw the text, so an end without it is not an empty answer.
    let whole = |answer: ChatResponse| {
        if answer.content.is_empty() && spoke.load(Ordering::Relaxed) {
            return Err(decode("completed response lost its streamed text"));
        }
        Ok(answer)
    };
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| AgentError::new(ErrorKind::Transport, "ChatGPT plan stream disconnected"))?
    {
        total = total.saturating_add(chunk.len());
        if total > MAX_BODY_BYTES {
            return Err(decode(
                "ChatGPT plan stream exceeds the response size limit",
            ));
        }
        for data in frames.push(&chunk) {
            if let Some(answer) = event(&data, &on_delta)? {
                return whole(answer);
            }
        }
    }
    for data in frames.end() {
        if let Some(answer) = event(&data, &on_delta)? {
            return whole(answer);
        }
    }
    Err(decode(
        "ChatGPT plan stream ended without response.completed",
    ))
}

impl AgentModel for PlanModel {
    fn chat<'a>(
        &'a self,
        request: &'a ChatRequest,
    ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        self.chat_stream(request, &|_| {})
    }

    fn chat_stream<'a>(
        &'a self,
        request: &'a ChatRequest,
        on_delta: &'a (dyn Fn(&str) + Send + Sync),
    ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        Box::pin(self.answer(request, on_delta))
    }

    fn model_id(&self) -> Option<&str> {
        Some(&self.id)
    }
}

fn decode(detail: &'static str) -> AgentError {
    AgentError::new(ErrorKind::Decode, detail)
}

/// The body of a plan call. `key` is the [`cache_key`] of the request.
fn body(request: &ChatRequest, model: &str, key: Option<&str>) -> Value {
    let mut input = Vec::new();
    for message in &request.messages {
        let role = match message.role {
            ChatRole::System => "developer",
            ChatRole::User => "user",
            ChatRole::Assistant => "assistant",
            ChatRole::Tool => "tool",
        };
        for part in &message.content {
            match part {
                ContentPart::Text(text) if !text.is_empty() && role != "tool" => {
                    input.push(json!({"type":"message", "role":role, "content":text}));
                }
                ContentPart::Text(_) => {}
                ContentPart::ToolCall {
                    id,
                    name,
                    arguments,
                } => {
                    input.push(json!({"type":"function_call", "namespace":"littleguy", "call_id":id, "name":name, "arguments":arguments.to_string()}));
                }
                ContentPart::ToolResult {
                    tool_call_id,
                    content,
                } => {
                    input.push(json!({"type":"function_call_output", "call_id":tool_call_id, "output":content}));
                }
            }
        }
    }
    let mut result = json!({"model":model, "input":input, "store":false, "stream":true});
    if let Some(key) = key {
        result["prompt_cache_key"] = json!(key);
    }
    if !request.tools.is_empty() {
        let tools: Vec<_> = request.tools.iter().map(|tool| {
            json!({"type":"function", "name":tool.name, "description":tool.description, "parameters":tool.input_schema, "strict":false})
        }).collect();
        result["tools"] = json!([{"type":"namespace", "name":"littleguy", "description":"Local Littleguy tools", "tools":tools}]);
    }
    result
}

/// The type of an event that carries a piece of the text.
const TEXT_DELTA: &str = "response.output_text.delta";

/// The types of the events that end an answer, whole or not.
const ENDS: [&str; 5] = [
    "response.completed",
    "response.incomplete",
    "response.failed",
    "error",
    "response.refusal.done",
];

/// The fields of an event that carries a piece of the answer.
#[derive(serde::Deserialize)]
struct Piece<'a> {
    #[serde(borrow, rename = "type")]
    kind: Option<Text<'a>>,
    #[serde(borrow)]
    delta: Option<Text<'a>>,
}

fn event(data: &str, on_delta: &dyn Fn(&str)) -> Result<Option<ChatResponse>, AgentError> {
    if data == "[DONE]" {
        return Ok(None);
    }
    // Nearly each event of an answer is a piece of text or one that changes
    // nothing here. Only an event that ends the answer, or one of another
    // shape, goes through a value.
    if let Ok(Piece {
        kind: Some(kind),
        delta,
    }) = serde_json::from_str::<Piece<'_>>(data)
    {
        if *kind == *TEXT_DELTA {
            if let Some(delta) = delta {
                on_delta(&delta);
            }
            return Ok(None);
        }
        if !ENDS.contains(&&*kind) {
            return Ok(None);
        }
    }
    let value: Value =
        serde_json::from_str(data).map_err(|_| decode("invalid ChatGPT plan stream event"))?;
    match value["type"].as_str() {
        Some(TEXT_DELTA) => {
            if let Some(delta) = value["delta"].as_str() {
                on_delta(delta);
            }
            Ok(None)
        }
        Some("response.completed") => completed(&value["response"]).map(Some),
        Some("response.incomplete" | "response.failed" | "error" | "response.refusal.done") => {
            Err(AgentError::new(
                ErrorKind::Provider,
                "ChatGPT plan did not complete the answer",
            ))
        }
        _ => Ok(None),
    }
}

/// The answer of a completed response.
///
/// A turn with nothing to say is an empty answer, as in the other adapters:
/// a heartbeat may end that way. Output of a type that lg does not read is
/// a `Decode` error when nothing else came, so it never looks like silence.
fn completed(response: &Value) -> Result<ChatResponse, AgentError> {
    let items = response["output"]
        .as_array()
        .ok_or_else(|| decode("completed response has no output list"))?;
    let mut content = Vec::new();
    let mut has_calls = false;
    let mut unread = false;
    for item in items {
        match item["type"].as_str() {
            Some("function_call") => {
                if item["namespace"]
                    .as_str()
                    .is_some_and(|name| name != "littleguy")
                {
                    return Err(decode("unrecognized function call namespace"));
                }
                let id = item["call_id"]
                    .as_str()
                    .filter(|id| !id.is_empty())
                    .ok_or_else(|| decode("function call has no call_id"))?;
                let name = item["name"]
                    .as_str()
                    .filter(|name| !name.is_empty())
                    .ok_or_else(|| decode("function call has no name"))?;
                let arguments: Value = item["arguments"]
                    .as_str()
                    .and_then(|raw| serde_json::from_str(raw).ok())
                    .filter(Value::is_object)
                    .ok_or_else(|| decode("function call arguments are not a JSON object"))?;
                content.push(ContentPart::ToolCall {
                    id: id.to_owned(),
                    name: name.to_owned(),
                    arguments,
                });
                has_calls = true;
            }
            Some("message") => {
                let parts = item["content"].as_array();
                unread |= parts.is_none();
                for part in parts.into_iter().flatten() {
                    match part["type"].as_str() {
                        Some("output_text") => {
                            let text = part["text"]
                                .as_str()
                                .ok_or_else(|| decode("output text is missing"))?;
                            if !text.is_empty() {
                                content.push(ContentPart::Text(text.to_owned()));
                            }
                        }
                        Some("refusal") => {
                            return Err(AgentError::new(
                                ErrorKind::Provider,
                                "ChatGPT plan model declined the request",
                            ));
                        }
                        _ => unread = true,
                    }
                }
            }
            Some("reasoning") => {}
            _ => unread = true,
        }
    }
    if content.is_empty() && unread {
        return Err(decode("ChatGPT plan returned no usable output"));
    }
    let usage = &response["usage"];
    let count = |value: &Value| u32::try_from(value.as_u64().unwrap_or(0)).unwrap_or(u32::MAX);
    let mut usage_tokens = TokenUsage::new(
        count(&usage["input_tokens"]),
        count(&usage["output_tokens"]),
    );
    usage_tokens.cache_read_tokens = count(&usage["input_tokens_details"]["cached_tokens"]);
    let stop_reason = if has_calls {
        StopReason::ToolUse
    } else {
        StopReason::EndTurn
    };
    Ok(ChatResponse {
        content,
        stop_reason,
        usage: usage_tokens,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn reads_split_events_and_rejects_truncated_or_unauthorized_streams() {
        for (status, events, succeeds) in [
            (
                "200 OK",
                concat!(
                    "data: {\"type\":\"response.output_text.delta\",\"delta\":\"hello\"}\r\n\r\n",
                    "data: {\"type\":\"response.completed\",\"response\":{\"output\":[{\"type\":\"message\",\"content\":[{\"type\":\"output_text\",\"text\":\"hello\"}]}]}}\r\n\r\n",
                ),
                true,
            ),
            (
                "200 OK",
                "data: {\"type\":\"response.output_text.delta\",\"delta\":\"partial\"}\n\n",
                false,
            ),
            ("403 Forbidden", "test secret is never surfaced", false),
            (
                "429 Too Many Requests",
                "test secret is never surfaced",
                false,
            ),
        ] {
            let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
                .await
                .unwrap();
            let addr = listener.local_addr().unwrap();
            let server = tokio::spawn(async move {
                let (mut io, _) = listener.accept().await.unwrap();
                let mut headers = [0_u8; 4096];
                let count = io.read(&mut headers).await.unwrap();
                assert!(
                    String::from_utf8_lossy(&headers[..count])
                        .to_ascii_lowercase()
                        .contains("authorization: bearer fixture")
                );
                let reply = format!(
                    "HTTP/1.1 {status}\r\ncontent-length: {}\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n",
                    events.len()
                );
                io.write_all(reply.as_bytes()).await.unwrap();
                let (first, second) = events.as_bytes().split_at(events.len() / 2);
                io.write_all(first).await.unwrap();
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                io.write_all(second).await.unwrap();
            });
            let call = credential_client()
                .unwrap()
                .post(format!("http://{addr}/responses"))
                .bearer_auth("fixture");
            let seen = std::sync::Mutex::new(String::new());
            let answer = stream(call, &|text| seen.lock().unwrap().push_str(text)).await;
            if succeeds {
                assert!(
                    matches!(&answer.unwrap().content[0], ContentPart::Text(text) if text == "hello")
                );
                assert_eq!(seen.into_inner().unwrap(), "hello");
            } else {
                assert!(!answer.unwrap_err().to_string().contains("test secret"));
            }
            server.await.unwrap();
        }
    }

    #[test]
    fn an_event_of_another_type_or_shape_changes_nothing() {
        let seen = std::sync::Mutex::new(Vec::new());
        let on_delta = |piece: &str| seen.lock().unwrap().push(piece.to_owned());
        for data in [
            json!({"type": TEXT_DELTA, "delta": "a\n", "logprobs": []}),
            json!({"type": TEXT_DELTA, "delta": {"a": 1}}),
            json!({"type": TEXT_DELTA}),
            json!({"type": "response.function_call_arguments.delta", "delta": "{"}),
            json!({"type": "response.output_item.added", "item": {"type": "message"}}),
            json!({"type": 7}),
        ] {
            assert_eq!(event(&data.to_string(), &on_delta).unwrap(), None, "{data}");
        }
        assert_eq!(event("[DONE]", &on_delta).unwrap(), None);
        assert_eq!(seen.into_inner().unwrap(), ["a\n"]);
        let junk = event("{not json", &|_| {}).unwrap_err();
        assert_eq!(junk.kind(), ErrorKind::Decode);
        for kind in ENDS {
            let end = json!({"type": kind, "delta": "x"});
            assert!(event(&end.to_string(), &|_| {}).is_err(), "{kind}");
        }
    }

    #[tokio::test]
    async fn a_relay_grant_calls_the_relay_with_its_token() {
        use autumn_harvest_agent::ChatMessage;
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut io, _) = listener.accept().await.unwrap();
            let mut head = [0_u8; 8192];
            let count = io.read(&mut head).await.unwrap();
            let head = String::from_utf8_lossy(&head[..count]).to_ascii_lowercase();
            let events = "data: {\"type\":\"response.completed\",\"response\":{\"output\":[{\"type\":\"message\",\"content\":[{\"type\":\"output_text\",\"text\":\"relayed\"}]}]}}\n\n";
            let reply = format!(
                "HTTP/1.1 200 OK\r\ncontent-length: {}\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n{events}",
                events.len()
            );
            io.write_all(reply.as_bytes()).await.unwrap();
            head
        });
        let grant = Grant::relay(
            &format!("http://{addr}/llm/chatgpt-plan/v1/"),
            "relay-token",
        )
        .unwrap();
        let model = PlanModel::new(grant, "gpt-fixture");
        let request = ChatRequest {
            messages: vec![
                ChatMessage::text(ChatRole::System, "You are littleguy."),
                ChatMessage::text(ChatRole::User, "hi"),
            ],
            tools: Vec::new(),
            max_tokens: None,
            temperature: None,
            draw: None,
        };
        let key = cache_key("gpt-fixture", &request).unwrap();
        assert!(model.body(&request, None).get("reasoning").is_none());
        let thinks = PlanModel::new(Grant::relay("http://r/v1", "t").unwrap(), "gpt-fixture")
            .reasoning(Reasoning::High);
        assert_eq!(
            thinks.body(&request, None)["reasoning"],
            json!({"effort": "high"})
        );
        let answer = model.chat(&request).await.unwrap();
        assert!(matches!(&answer.content[0], ContentPart::Text(text) if text == "relayed"));
        let head = server.await.unwrap();
        assert!(
            head.starts_with("post /llm/chatgpt-plan/v1/responses "),
            "{head}"
        );
        assert!(head.contains("authorization: bearer relay-token"));
        assert!(head.contains(&format!("session-id: {key}\r\n")), "{head}");
    }

    #[test]
    fn each_call_of_one_tier_0_carries_one_cache_key() {
        use autumn_harvest_agent::ChatMessage;
        let ask = |system: &str, user: &str| ChatRequest {
            messages: vec![
                ChatMessage::text(ChatRole::System, system),
                ChatMessage::text(ChatRole::User, user),
            ],
            tools: Vec::new(),
            max_tokens: None,
            temperature: None,
            draw: None,
        };
        let key = |request: &ChatRequest| {
            let key = cache_key("model", request);
            body(request, "model", key.as_deref())["prompt_cache_key"].clone()
        };
        let first = key(&ask("You are littleguy.", "hi"));
        assert!(first.is_string());
        assert_eq!(first, key(&ask("You are littleguy.", "what now?")));
        assert_ne!(first, key(&ask("You are bigguy.", "hi")));
        // A request with no Tier 0 has nothing to share, so it names no key.
        assert!(
            body(&ask("", "hi"), "model", None)
                .get("prompt_cache_key")
                .is_none()
        );
    }

    #[test]
    fn tool_calls_require_a_completed_response() {
        let premature =
            json!({"type":"response.output_item.done", "item":{"type":"function_call"}});
        assert!(event(&premature.to_string(), &|_| {}).unwrap().is_none());
        for kind in [
            "response.incomplete",
            "response.failed",
            "error",
            "response.refusal.done",
        ] {
            assert!(event(&json!({"type":kind}).to_string(), &|_| {}).is_err());
        }
    }

    #[test]
    fn replays_history_with_matching_tool_ids_and_omits_unsupported_fields() {
        use autumn_harvest_agent::{ChatMessage, ToolDefinition};
        let request = ChatRequest {
            messages: vec![
                ChatMessage::text(ChatRole::System, "Use a local tool."),
                ChatMessage::text(ChatRole::User, "Look it up."),
                ChatMessage {
                    role: ChatRole::Assistant,
                    content: vec![ContentPart::ToolCall {
                        id: "call_1".into(),
                        name: "lookup".into(),
                        arguments: json!({"q":1}),
                    }],
                },
                ChatMessage {
                    role: ChatRole::Tool,
                    content: vec![ContentPart::ToolResult {
                        tool_call_id: "call_1".into(),
                        content: "found".into(),
                    }],
                },
            ],
            tools: vec![ToolDefinition {
                name: "lookup".into(),
                description: "Find something.".into(),
                input_schema: json!({"type":"object"}),
            }],
            max_tokens: Some(128),
            temperature: Some(0.5),
            draw: None,
        };
        let wire = body(&request, "model", None);
        assert_eq!(wire["store"], false);
        assert_eq!(wire["stream"], true);
        assert!(wire.get("max_output_tokens").is_none());
        assert!(wire.get("temperature").is_none());
        assert_eq!(wire["input"][0]["role"], "developer");
        assert_eq!(wire["input"][2]["call_id"], wire["input"][3]["call_id"]);
        assert_eq!(wire["tools"][0]["name"], wire["input"][2]["namespace"]);
        assert_eq!(wire["input"][3]["output"], "found");
    }

    // Regression: an agent ended its heartbeats with nothing to say, and each
    // one failed as a `Decode` error.
    #[test]
    fn a_turn_with_nothing_to_say_is_an_empty_answer() {
        for output in [
            json!([]),
            json!([{"type": "reasoning", "summary": []}]),
            json!([{"type": "message", "content": []}]),
            json!([{"type": "message", "content": [{"type": "output_text", "text": ""}]}]),
        ] {
            let end = json!({
                "type": "response.completed",
                "response": {"output": output, "usage": {"input_tokens": 9, "output_tokens": 2}}
            });
            let answer = event(&end.to_string(), &|_| {}).unwrap().unwrap();
            assert_eq!(answer.content, [], "{output}");
            assert_eq!(answer.stop_reason, StopReason::EndTurn);
            assert_eq!(answer.usage.input_tokens, 9);
        }
    }

    #[test]
    fn output_that_lg_cannot_read_is_no_empty_answer() {
        for output in [
            json!([{"type": "custom_tool_call", "name": "x"}]),
            json!([{"type": "message", "content": [{"type": "output_audio"}]}]),
            json!([{"type": "message"}]),
            json!(null),
        ] {
            let end = json!({"type": "response.completed", "response": {"output": output}});
            let error = event(&end.to_string(), &|_| {}).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Decode, "{output}");
        }
    }

    /// The answer to a stream of `events`.
    async fn streamed(events: String) -> Result<ChatResponse, AgentError> {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut io, _) = listener.accept().await.unwrap();
            let _ = io.read(&mut [0_u8; 4096]).await.unwrap();
            let reply = format!(
                "HTTP/1.1 200 OK\r\ncontent-length: {}\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n{events}",
                events.len()
            );
            io.write_all(reply.as_bytes()).await.unwrap();
        });
        let call = credential_client()
            .unwrap()
            .post(format!("http://{addr}/responses"));
        let answer = stream(call, &|_| {}).await;
        server.await.unwrap();
        answer
    }

    #[tokio::test]
    async fn streamed_text_that_the_end_leaves_out_is_an_error() {
        let end = "data: {\"type\":\"response.completed\",\"response\":{\"output\":[]}}\n\n";
        let text = "data: {\"type\":\"response.output_text.delta\",\"delta\":\"hi\"}\n\n";
        let lost = streamed(format!("{text}{end}")).await.unwrap_err();
        assert_eq!(lost.kind(), ErrorKind::Decode);
        let quiet = streamed(end.to_owned()).await.unwrap();
        assert_eq!(quiet.content, []);
    }

    #[test]
    fn maps_usage_and_call_id() {
        let response = json!({
            "type":"response.completed",
            "response":{
                "output":[{"type":"function_call","id":"fc_wrong","call_id":"call_1","name":"lookup","arguments":"{\"q\":1}"}],
                "usage":{"input_tokens":7,"output_tokens":4,"input_tokens_details":{"cached_tokens":3}}
            }
        });
        let result = event(&response.to_string(), &|_| {}).unwrap().unwrap();
        assert!(
            matches!(&result.content[0], ContentPart::ToolCall { id, arguments, .. } if id == "call_1" && arguments["q"] == 1)
        );
        assert_eq!(result.stop_reason, StopReason::ToolUse);
        assert_eq!(result.usage.cache_read_tokens, 3);
    }
}
