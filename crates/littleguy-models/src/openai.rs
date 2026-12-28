//! A model over the OpenAI Chat Completions API, for OpenAI and OpenRouter.
//!
//! OpenRouter speaks the same wire as OpenAI, so one adapter serves both.
//! [`Provider`] picks the base URL, the key variable and the cap field.
//! [`OpenAiModel::base_url`] points it at any other server that speaks the
//! API, such as a local one. The mapping functions are pure, so the tests
//! need no network and no key.
//!
//! The harness's `ChatMessage` maps to this API with no loss. A tool call
//! carries its arguments as a JSON string here, so the adapter encodes them
//! on the way out and parses them on the way back. Arguments that are not
//! JSON fail as a `Decode` error, so the harness never runs a tool on them.
//!
//! `chat_stream` sends the same request with `"stream": true` and reads the
//! Server-Sent Events. It passes each text delta to the caller. It joins
//! the chunks into the body that a plain request returns, and maps that
//! body with the same code.
//!
//! OpenAI and most OpenRouter vendors cache a prompt prefix by themselves.
//! Claude and Qwen on OpenRouter cache only at a `cache_control` mark. So
//! [`cache_marks`] gives those routes a mark after the frozen prefix of the
//! system prompt, and Claude a top-level mark for the conversation too
//! (ADR `a-frozen-prefix-for-the-cache`). A one-shot request gets no
//! top-level mark (ADR `the-conversation-is-cached-across-messages`).
//!
//! A live request carries a key that routes it to the machine that holds
//! its cache: `session_id` on OpenRouter, and `prompt_cache_key` at the URL
//! of OpenAI (ADR `requests-stick-to-a-warm-cache`). A batch carries none.
//!
//! OpenRouter reports what each call cost in `usage.cost`. The model keeps
//! that cost by the token counts of the call, so the cost ledger of the
//! engine records it (ADR `openrouter-reports-its-cost`). A server that
//! reports no cost, such as OpenAI, leaves the call unpriced.

use autumn_harvest_agent::{
    AgentError, AgentModel, BoxFuture, ChatRequest, ChatResponse, ChatRole, ContentPart, ErrorKind,
    StopReason, TokenUsage,
};
use serde::Deserialize;
use serde::de::IgnoredAny;
use serde_json::{Value, json};

use crate::empty_turn::{NO_ANSWER, is_blank};
use crate::http::{Http, MAX_BODY_BYTES, SseFrames, Text, error_kind, read_body};
use crate::prefix::{CacheTtl, system_blocks};
use crate::price::{UsageKey, usage_key};
use crate::recent::Recent;

mod sticky;

pub use sticky::{cache_key, route_field};

/// The base URL of the OpenAI API.
pub const OPENAI_BASE_URL: &str = "https://api.openai.com/v1";
/// The base URL of the OpenRouter API.
pub const OPENROUTER_BASE_URL: &str = "https://openrouter.ai/api/v1";
/// The name that OpenRouter shows for this app.
pub const APP_TITLE: &str = "littleguy";

/// Who serves the API. Each provider has its own defaults.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    /// OpenAI, or a server that copies its API.
    OpenAi,
    /// OpenRouter, which routes to many vendors.
    OpenRouter,
}

impl Provider {
    /// The default base URL.
    #[must_use]
    pub const fn base_url(self) -> &'static str {
        match self {
            Self::OpenAi => OPENAI_BASE_URL,
            Self::OpenRouter => OPENROUTER_BASE_URL,
        }
    }

    /// The environment variable that holds the key.
    #[must_use]
    pub const fn key_var(self) -> &'static str {
        match self {
            Self::OpenAi => "OPENAI_API_KEY",
            Self::OpenRouter => "OPENROUTER_API_KEY",
        }
    }

    /// The name of the output cap. OpenAI reasoning models refuse the old
    /// `max_tokens`. OpenRouter documents `max_tokens` for every vendor.
    #[must_use]
    pub const fn cap_field(self) -> &'static str {
        match self {
            Self::OpenAi => "max_completion_tokens",
            Self::OpenRouter => "max_tokens",
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::OpenAi => "openai",
            Self::OpenRouter => "openrouter",
        }
    }
}

/// A model over the Chat Completions API.
#[derive(Clone)]
pub struct OpenAiModel {
    provider: Provider,
    api_key: String,
    base_url: String,
    model: String,
    /// How hard a reasoning model thinks before it answers. `None` leaves
    /// the provider default.
    reasoning: Option<Reasoning>,
    /// The provider and the model, so a response cache keeps them apart.
    id: String,
    client: Http,
    /// How long a route that takes a `ttl` keeps Tier 0 in its cache.
    ttl: CacheTtl,
    /// The cost that the server reported for each recent call, by its
    /// token counts. Clones share it.
    costs: Recent<UsageKey, u64>,
}

/// The most calls whose cost the model keeps. The engine asks for the
/// cost right after the call, so a few suffice.
const KEPT_COSTS: usize = 256;

/// The key stays out of every log line.
impl std::fmt::Debug for OpenAiModel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenAiModel")
            .field("provider", &self.provider)
            .field("api_key", &"<redacted>")
            .field("base_url", &self.base_url)
            .field("model", &self.model)
            .field("reasoning", &self.reasoning)
            .finish_non_exhaustive()
    }
}

impl OpenAiModel {
    /// A model `model` of `provider`, with `api_key`.
    #[must_use]
    ///
    /// OpenRouter lists the batch price of a model under the name with
    /// `:batch`, and that name answers 404 on the live endpoint. The batch
    /// endpoint takes the base name too. So an OpenRouter model drops the
    /// suffix, and `[model] batch` turns the batch API on (ADR
    /// `unhurried-turns-go-by-batch`). Another provider keeps its name as
    /// it is, since `:batch` can be a real tag there.
    pub fn new(provider: Provider, api_key: impl Into<String>, model: impl Into<String>) -> Self {
        let model = model.into();
        let model = if provider == Provider::OpenRouter {
            base_name(model)
        } else {
            model
        };
        Self {
            provider,
            api_key: api_key.into(),
            base_url: provider.base_url().into(),
            id: ledger_id(provider, &model),
            model,
            reasoning: None,
            client: Http::new(),
            ttl: CacheTtl::default(),
            costs: Recent::new(KEPT_COSTS),
        }
    }

    /// Ask a reasoning model for `effort`. Hidden reasoning is output that
    /// the model writes before its answer, so less of it answers sooner.
    #[must_use]
    pub const fn reasoning(mut self, effort: Reasoning) -> Self {
        self.reasoning = Some(effort);
        self
    }

    /// Keep Tier 0 in the cache for `ttl` in place of one hour, on a
    /// route that takes a `ttl`. Only Claude on OpenRouter does.
    #[must_use]
    pub const fn prefix_ttl(mut self, ttl: CacheTtl) -> Self {
        self.ttl = ttl;
        self
    }

    /// The JSON body of `request` for this model.
    pub(crate) fn body(&self, request: &ChatRequest) -> Value {
        let mut body = request_body(request, &self.model, self.provider, self.ttl);
        with_reasoning(&mut body, self.provider, self.reasoning);
        body
    }

    /// The JSON body of a live call of `request`: [`Self::body`] and the
    /// key that routes it to a warm cache.
    ///
    /// The key goes in a live call only. A batch runs where the provider
    /// likes, and the batch book keys each request by its body (ADR
    /// `requests-stick-to-a-warm-cache`).
    fn live_body(&self, request: &ChatRequest) -> Value {
        let mut body = self.body(request);
        if let Some(field) = route_field(self.provider, &self.base_url)
            && let Some(key) = cache_key(&self.model, request)
        {
            body[field] = json!(key);
        }
        body
    }

    /// The JSON body of a streamed live call of `request`.
    fn stream_body(&self, request: &ChatRequest) -> Value {
        streaming_body(self.live_body(request))
    }

    /// Send each request under `base_url` in place of the provider default.
    #[must_use]
    pub fn base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = base_url.into();
        self
    }

    /// The URL of the completions endpoint.
    fn endpoint(&self) -> String {
        format!("{}/chat/completions", self.base_url.trim_end_matches('/'))
    }

    /// The URL of `path` under the base URL.
    #[cfg(feature = "batch")]
    pub(crate) fn url(&self, path: &str) -> String {
        format!("{}/{path}", self.base_url.trim_end_matches('/'))
    }

    /// A request builder for `method` at `url`, with the key and the name
    /// of the app.
    ///
    /// # Errors
    ///
    /// The `Config` error of an HTTP client that did not build.
    #[cfg(feature = "batch")]
    pub(crate) fn call(
        &self,
        method: reqwest::Method,
        url: &str,
    ) -> Result<reqwest::RequestBuilder, AgentError> {
        let mut call = self.client.request(method, url)?.bearer_auth(&self.api_key);
        if self.provider == Provider::OpenRouter {
            call = call.header("X-Title", APP_TITLE);
        }
        Ok(call)
    }

    /// Sends `call`. A call that breaks before any answer goes once more
    /// on a fresh connection, when `repeatable`.
    #[cfg(feature = "batch")]
    pub(crate) async fn dispatch(
        &self,
        call: reqwest::RequestBuilder,
        repeatable: bool,
    ) -> reqwest::Result<reqwest::Response> {
        self.client.send(call, repeatable).await
    }

    /// The name of the model.
    #[cfg(feature = "batch")]
    pub(crate) fn model_name(&self) -> &str {
        &self.model
    }

    /// The provider of the model.
    #[cfg(feature = "batch")]
    pub(crate) const fn provider(&self) -> Provider {
        self.provider
    }

    /// The answer in the response `body`. The cost that `body` reports
    /// stays under the token counts of the answer, for
    /// [`AgentModel::cost_usd_micros`].
    ///
    /// # Errors
    ///
    /// The errors of [`parse_response`].
    pub(crate) fn finish(&self, body: &Value) -> Result<ChatResponse, AgentError> {
        let response = parse_response(body)?;
        self.keep_cost(&response.usage, reported_cost(&body["usage"]));
        Ok(response)
    }

    /// Keeps `cost` for the call with `usage`. With no cost, an earlier
    /// call with the same counts keeps no price: the newest call wins.
    pub(crate) fn keep_cost(&self, usage: &TokenUsage, cost: Option<u64>) {
        let key = usage_key(usage);
        match cost {
            Some(cost) => self.costs.put(key, cost),
            None => self.costs.forget(&key),
        }
    }
}

/// The suffix of a model name that names the batch price on OpenRouter.
pub const BATCH_SUFFIX: &str = ":batch";

/// `name` without [`BATCH_SUFFIX`].
#[must_use]
pub fn base_name(name: String) -> String {
    if let Some(base) = name.strip_suffix(BATCH_SUFFIX) {
        return base.to_owned();
    }
    name
}

impl OpenAiModel {
    /// Send `body` and return the response, or the API error.
    async fn send(&self, body: &Value) -> Result<reqwest::Response, AgentError> {
        let mut call = self
            .client
            .post(&self.endpoint())?
            .bearer_auth(&self.api_key);
        if self.provider == Provider::OpenRouter {
            call = call.header("X-Title", APP_TITLE);
        }
        // A completion changes nothing on the server, and the engine sends a
        // failed one again anyway. So a broken call goes once more at once.
        let response =
            self.client.send(call.json(body), true).await.map_err(|e| {
                AgentError::new(ErrorKind::Transport, format!("request failed: {e}"))
            })?;
        let status = response.status().as_u16();
        if (200..300).contains(&status) {
            return Ok(response);
        }
        // The body names the error. It holds no secret: the key is a header.
        let text = read_body(response).await?;
        // A request over the window ends the op as `window_full`.
        Err(crate::windows::refusal(status, &text, error_kind(status)))
    }
}

impl AgentModel for OpenAiModel {
    fn chat<'a>(
        &'a self,
        request: &'a ChatRequest,
    ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        Box::pin(async move {
            let body = self.live_body(request);
            let text = read_body(self.send(&body).await?).await?;
            let body: Value = serde_json::from_str(&text)
                .map_err(|e| AgentError::new(ErrorKind::Decode, format!("not JSON: {e}")))?;
            self.finish(&body)
        })
    }

    fn chat_stream<'a>(
        &'a self,
        request: &'a ChatRequest,
        on_delta: &'a (dyn Fn(&str) + Send + Sync),
    ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        Box::pin(async move {
            let body = self.stream_body(request);
            let mut response = self.send(&body).await?;
            let mut stream = StreamAssembler::default();
            let mut frames = SseFrames::default();
            let mut read = 0_usize;
            while let Some(chunk) = response
                .chunk()
                .await
                .map_err(|e| AgentError::new(ErrorKind::Transport, format!("stream lost: {e}")))?
            {
                read = read.saturating_add(chunk.len());
                if read > MAX_BODY_BYTES {
                    return Err(AgentError::new(
                        ErrorKind::Decode,
                        format!("the stream is over {MAX_BODY_BYTES} bytes"),
                    ));
                }
                for data in frames.push(&chunk) {
                    stream.event(&data, on_delta)?;
                }
            }
            for data in frames.end() {
                stream.event(&data, on_delta)?;
            }
            self.finish(&stream.finish()?)
        })
    }

    fn model_id(&self) -> Option<&str> {
        Some(&self.id)
    }

    /// The cost that the server reported for the call with `usage`. A
    /// call with no reported cost, or one the model no longer keeps, has
    /// no price.
    fn cost_usd_micros(&self, usage: &TokenUsage) -> Option<u64> {
        self.costs.get(&usage_key(usage))
    }
}

/// The cost of a call in millionths of a US dollar, from the `usage` of
/// its response, or `None` when the response names no cost.
///
/// OpenRouter puts the charge of the call in `usage.cost`, in US dollars.
/// With a key of the owner at the vendor (`is_byok`), that charge is only
/// the fee of OpenRouter, and the vendor bills
/// `cost_details.upstream_inference_cost` on top. Such a call with no
/// upstream cost has no price, so the sum stays a floor.
#[must_use]
pub fn reported_cost(usage: &Value) -> Option<u64> {
    let charged = usd_micros(&usage["cost"])?;
    if usage["is_byok"].as_bool() != Some(true) {
        return Some(charged);
    }
    let upstream = usd_micros(&usage["cost_details"]["upstream_inference_cost"])?;
    Some(charged.saturating_add(upstream))
}

/// `value`, a count of US dollars, in millionths of a dollar, rounded to
/// the nearest. A value that is not a finite number of zero or more is
/// `None`.
fn usd_micros(value: &Value) -> Option<u64> {
    let usd = value
        .as_f64()
        .filter(|usd| usd.is_finite() && *usd >= 0.0)?;
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "the value is finite and not negative, and a float cast saturates at u64::MAX"
    )]
    let micros = (usd * 1_000_000.0).round() as u64;
    Some(micros)
}

/// The id of `model` of `provider` for the engine cost ledger. A moving
/// OpenRouter alias keeps its `~`, such as `~google/gemini-neon-latest`.
/// The ledger accepts it since autumn-harvest 0.12 (autumn-harvest#2933).
fn ledger_id(provider: Provider, model: &str) -> String {
    format!("{}:{model}", provider.label())
}

/// The text parts of `parts`, joined.
fn text_of(parts: &[ContentPart]) -> String {
    parts
        .iter()
        .filter_map(|part| match part {
            ContentPart::Text(text) => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// The messages of `request` as the API takes them.
///
/// One harness message can become many here. Each tool result is its own
/// `tool` message, and the API wants them in the order of the calls.
#[must_use]
pub fn wire_messages(request: &ChatRequest) -> Vec<Value> {
    let mut out = Vec::new();
    for message in &request.messages {
        match message.role {
            ChatRole::System => {
                out.push(json!({"role": "system", "content": text_of(&message.content)}));
            }
            ChatRole::User => {
                out.push(json!({"role": "user", "content": text_of(&message.content)}));
            }
            ChatRole::Assistant => out.push(assistant_message(&message.content)),
            ChatRole::Tool => {
                for part in &message.content {
                    if let ContentPart::ToolResult {
                        tool_call_id,
                        content,
                    } = part
                    {
                        out.push(json!({
                            "role": "tool",
                            "tool_call_id": tool_call_id,
                            "content": content,
                        }));
                    }
                }
            }
        }
    }
    out
}

/// One assistant message. A turn with only tool calls has `null` content.
/// A turn with no text and no call has [`NO_ANSWER`]: a provider behind
/// OpenRouter can map the request to an API that refuses an empty message.
fn assistant_message(parts: &[ContentPart]) -> Value {
    let text = text_of(parts);
    let calls: Vec<Value> = parts
        .iter()
        .filter_map(|part| match part {
            ContentPart::ToolCall {
                id,
                name,
                arguments,
            } => Some(json!({
                "id": id,
                "type": "function",
                "function": {"name": name, "arguments": arguments.to_string()},
            })),
            _ => None,
        })
        .collect();
    let content = match (is_blank(&text), calls.is_empty()) {
        (false, _) => json!(text),
        (true, true) => json!(NO_ANSWER),
        (true, false) => Value::Null,
    };
    let mut message = json!({"role": "assistant", "content": content});
    if !calls.is_empty() {
        message["tool_calls"] = json!(calls);
    }
    message
}

/// How hard a reasoning model thinks before it answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reasoning {
    /// No reasoning.
    None,
    /// The least reasoning that the model offers.
    Minimal,
    /// Little reasoning.
    Low,
    /// The middle.
    Medium,
    /// The most reasoning.
    High,
}

impl Reasoning {
    /// The name of the effort, as the APIs and the flag spell it.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Minimal => "minimal",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }
}

/// Puts `effort` into `body` in the field of `provider`. OpenAI takes
/// `reasoning_effort`. OpenRouter takes a `reasoning` object, and turns
/// reasoning off with `enabled: false`. No effort sends nothing.
pub fn with_reasoning(body: &mut Value, provider: Provider, effort: Option<Reasoning>) {
    let Some(effort) = effort else {
        return;
    };
    match (provider, effort) {
        (Provider::OpenAi, effort) => body["reasoning_effort"] = json!(effort.as_str()),
        (Provider::OpenRouter, Reasoning::None) => body["reasoning"] = json!({"enabled": false}),
        (Provider::OpenRouter, effort) => {
            body["reasoning"] = json!({"effort": effort.as_str()});
        }
    }
}

/// The cache marks that a route needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheMarks {
    /// The vendor caches a prefix by itself, so the request carries no mark.
    None,
    /// A mark after the frozen prefix of the system prompt.
    Prefix,
    /// The prefix mark, and a top-level mark that caches the conversation.
    PrefixAndConversation,
}

/// The cache marks of `model` on `provider`.
///
/// OpenRouter documents that Anthropic and Alibaba (Qwen) cache only at a
/// `cache_control` mark, and that only Anthropic of the two takes a
/// top-level mark. Every other vendor gets no mark, because OpenRouter does
/// not document what it does with one there. A server that copies the
/// OpenAI API gets none either, whatever its model is called. A leading `~`
/// is an OpenRouter alias of the latest model of a vendor.
#[must_use]
pub fn cache_marks(provider: Provider, model: &str) -> CacheMarks {
    if provider != Provider::OpenRouter {
        return CacheMarks::None;
    }
    let vendor = model
        .trim_start_matches('~')
        .split('/')
        .next()
        .unwrap_or_default();
    if vendor.eq_ignore_ascii_case("anthropic") {
        CacheMarks::PrefixAndConversation
    } else if vendor.eq_ignore_ascii_case("qwen") {
        CacheMarks::Prefix
    } else {
        CacheMarks::None
    }
}

/// Join the leading system messages into one, with the frozen prefix in a
/// block that carries a cache mark and the memory snapshot in a block after
/// it. A system message after the first other message stays as it is.
fn mark_the_prefix(messages: &mut Vec<Value>, ttl: CacheTtl) {
    let leading = messages
        .iter()
        .take_while(|message| message["role"] == "system")
        .count();
    let texts: Vec<&str> = messages[..leading]
        .iter()
        .filter_map(|message| message["content"].as_str())
        .collect();
    if let Some(blocks) = system_blocks(&texts, ttl) {
        let system = json!({"role": "system", "content": blocks});
        messages.splice(..leading, [system]);
    }
}

/// The JSON body of one request. A route that caches the conversation
/// keeps Tier 0 for `ttl`.
///
/// OpenRouter documents the one-hour `ttl` for Anthropic only. So Qwen
/// keeps the five-minute default, whatever `ttl` says.
#[must_use]
pub fn request_body(
    request: &ChatRequest,
    model: &str,
    provider: Provider,
    ttl: CacheTtl,
) -> Value {
    let mut messages = wire_messages(request);
    let marks = cache_marks(provider, model);
    match marks {
        CacheMarks::None => {}
        CacheMarks::Prefix => mark_the_prefix(&mut messages, CacheTtl::FiveMinutes),
        CacheMarks::PrefixAndConversation => mark_the_prefix(&mut messages, ttl),
    }
    let mut body = json!({
        "model": model,
        "messages": messages,
    });
    // A one-shot request gets no conversation mark: nothing reads it
    // (ADR `the-conversation-is-cached-across-messages`).
    if marks == CacheMarks::PrefixAndConversation && crate::prefix::extendable(request) {
        body["cache_control"] = CacheTtl::FiveMinutes.mark();
    }
    if let Some(cap) = request.max_tokens {
        body[provider.cap_field()] = json!(cap);
    }
    if let Some(temperature) = request.temperature {
        body["temperature"] = json!(temperature);
    }
    if !request.tools.is_empty() {
        let tools: Vec<Value> = request
            .tools
            .iter()
            .map(|tool| {
                json!({
                    "type": "function",
                    "function": {
                        "name": tool.name,
                        "description": tool.description,
                        "parameters": tool.input_schema,
                    },
                })
            })
            .collect();
        body["tools"] = json!(tools);
    }
    body
}

/// The error of an `error` object in a body. OpenRouter can send one with
/// status 200, when the upstream vendor fails mid-request.
fn body_error(error: &Value) -> AgentError {
    let code = error["code"]
        .as_u64()
        .and_then(|code| u16::try_from(code).ok());
    let kind = code.map_or(ErrorKind::Provider, error_kind);
    let detail: String = error["message"]
        .as_str()
        .unwrap_or("no message")
        .chars()
        .take(500)
        .collect();
    AgentError::new(kind, format!("provider error: {detail}"))
}

/// Map one response body to a [`ChatResponse`].
///
/// # Errors
///
/// - An `error` object is the error of its code.
/// - A refusal or a `content_filter` stop is a `Provider` error, so the run
///   fails and says why.
/// - A body with no choice, or tool arguments that are not JSON, is a
///   `Decode` error.
pub fn parse_response(body: &Value) -> Result<ChatResponse, AgentError> {
    if body["error"].is_object() {
        return Err(body_error(&body["error"]));
    }
    let choice = &body["choices"][0];
    let message = &choice["message"];
    if !message.is_object() {
        return Err(AgentError::new(
            ErrorKind::Decode,
            "the response has no message",
        ));
    }
    if let Some(refusal) = message["refusal"].as_str() {
        let detail: String = refusal.chars().take(500).collect();
        return Err(AgentError::new(
            ErrorKind::Provider,
            format!("the model declined the request: {detail}"),
        ));
    }
    let stop_reason = match choice["finish_reason"].as_str() {
        Some("stop") => StopReason::EndTurn,
        Some("tool_calls" | "function_call") => StopReason::ToolUse,
        Some("length") => StopReason::MaxTokens,
        Some("content_filter") => {
            return Err(AgentError::new(
                ErrorKind::Provider,
                "the provider filtered the answer",
            ));
        }
        _ => StopReason::Unknown,
    };
    let mut content = Vec::new();
    if let Some(text) = message["content"].as_str()
        && !text.is_empty()
    {
        content.push(ContentPart::Text(text.to_owned()));
    }
    for call in message["tool_calls"].as_array().into_iter().flatten() {
        match tool_call(call) {
            Ok(part) => content.push(part),
            // A turn cut at the cap can end inside a call. The engine runs
            // no call of a capped turn, so the cut call goes, as in the
            // engine adapter.
            Err(_) if stop_reason == StopReason::MaxTokens => {}
            Err(e) => return Err(e),
        }
    }
    // The engine runs no call of a capped turn, and it drops the whole turn
    // when one is there. So the calls go, and the text reaches the person
    // (issue #463). A turn with no text keeps its calls: an empty turn has
    // no place in a transcript.
    if stop_reason == StopReason::MaxTokens
        && matches!(content.first(), Some(ContentPart::Text(text)) if !text.trim().is_empty())
    {
        content.truncate(1);
    }
    let count = |value: &Value| u32::try_from(value.as_u64().unwrap_or(0)).unwrap_or(u32::MAX);
    let usage = &body["usage"];
    // The prompt count holds the cached tokens already.
    let mut tokens = TokenUsage::new(
        count(&usage["prompt_tokens"]),
        count(&usage["completion_tokens"]),
    );
    tokens.cache_read_tokens = count(&usage["prompt_tokens_details"]["cached_tokens"]);
    // OpenRouter counts the prompt tokens that a call wrote to the cache of
    // a provider that caches at a mark, such as Anthropic.
    tokens.cache_write_tokens = count(&usage["prompt_tokens_details"]["cache_write_tokens"]);
    Ok(ChatResponse {
        content,
        stop_reason,
        usage: tokens,
    })
}

/// One tool call of a response.
fn tool_call(call: &Value) -> Result<ContentPart, AgentError> {
    let missing =
        |what: &str| AgentError::new(ErrorKind::Decode, format!("a tool call has no {what}"));
    let id = call["id"].as_str().ok_or_else(|| missing("id"))?;
    let name = call["function"]["name"]
        .as_str()
        .ok_or_else(|| missing("name"))?;
    // The API sends the arguments as JSON text. Some providers send an
    // object. Each other form is an error: a call never runs with `{}` in
    // place of arguments that it could not read.
    let arguments = match &call["function"]["arguments"] {
        Value::Null => json!({}),
        Value::String(raw) if raw.trim().is_empty() => json!({}),
        Value::String(raw) => serde_json::from_str(raw).map_err(|e| {
            AgentError::new(
                ErrorKind::Decode,
                format!("the arguments of {name} are not JSON: {e}"),
            )
        })?,
        object @ Value::Object(_) => object.clone(),
        _ => {
            return Err(AgentError::new(
                ErrorKind::Decode,
                format!("the arguments of {name} are not a JSON object"),
            ));
        }
    };
    Ok(ContentPart::ToolCall {
        id: id.to_owned(),
        name: name.to_owned(),
        arguments,
    })
}

/// The streamed form of `body`. The last chunk then carries the usage.
#[must_use]
pub fn streaming_body(mut body: Value) -> Value {
    body["stream"] = json!(true);
    body["stream_options"] = json!({"include_usage": true});
    body
}

/// One tool call of a stream, as its pieces arrive.
#[derive(Debug, Default)]
struct CallParts {
    id: String,
    name: String,
    arguments: String,
}

/// The fields of a streamed chunk that the assembler reads.
///
/// A chunk with another shape, such as a choice with no `delta`, does not
/// parse as one. [`Chunk::of`] then reads it from its value.
#[derive(Debug, Deserialize)]
struct Chunk<'a> {
    #[serde(borrow, default)]
    choices: Vec<Choice<'a>>,
    error: Option<IgnoredAny>,
    usage: Option<Value>,
}

/// One choice of a [`Chunk`].
#[derive(Debug, Default, Deserialize)]
struct Choice<'a> {
    #[serde(borrow)]
    finish_reason: Option<Text<'a>>,
    #[serde(borrow)]
    delta: Delta<'a>,
}

/// The pieces of a [`Choice`].
#[derive(Debug, Default, Deserialize)]
struct Delta<'a> {
    #[serde(borrow)]
    content: Option<Text<'a>>,
    #[serde(borrow)]
    refusal: Option<Text<'a>>,
    #[serde(borrow)]
    tool_calls: Option<Vec<CallPiece<'a>>>,
}

/// A piece of one tool call.
#[derive(Debug, Deserialize)]
struct CallPiece<'a> {
    index: Option<u64>,
    #[serde(borrow)]
    id: Option<Text<'a>>,
    #[serde(borrow)]
    function: Option<FunctionPiece<'a>>,
}

/// A piece of the function of a tool call.
#[derive(Debug, Deserialize)]
struct FunctionPiece<'a> {
    #[serde(borrow)]
    name: Option<Text<'a>>,
    #[serde(borrow)]
    arguments: Option<Text<'a>>,
}

impl<'a> Chunk<'a> {
    /// The chunk of any JSON value. A field of another type than the API
    /// names counts as absent.
    fn of(value: &'a Value) -> Self {
        Self {
            choices: value["choices"]
                .get(0)
                .map(Choice::of)
                .into_iter()
                .collect(),
            error: None,
            usage: value.get("usage").cloned(),
        }
    }
}

impl<'a> Choice<'a> {
    fn of(value: &'a Value) -> Self {
        let delta = &value["delta"];
        Self {
            finish_reason: Text::of(&value["finish_reason"]),
            delta: Delta {
                content: Text::of(&delta["content"]),
                refusal: Text::of(&delta["refusal"]),
                tool_calls: delta["tool_calls"]
                    .as_array()
                    .map(|calls| calls.iter().map(CallPiece::of).collect()),
            },
        }
    }
}

impl<'a> CallPiece<'a> {
    fn of(value: &'a Value) -> Self {
        let function = &value["function"];
        Self {
            index: value["index"].as_u64(),
            id: Text::of(&value["id"]),
            function: Some(FunctionPiece {
                name: Text::of(&function["name"]),
                // A piece is JSON text. A provider that sends an object
                // sends it whole, so its text joins the call as one piece.
                arguments: match &function["arguments"] {
                    object @ Value::Object(_) => Some(object.to_string().into()),
                    other => Text::of(other),
                },
            }),
        }
    }
}

/// Builds the body of a streamed completion from its chunks.
///
/// The result has the shape of a plain response body, so
/// [`parse_response`] reads it. A chunk carries a piece of the text, of a
/// refusal or of a tool call. A tool call names its place with `index`,
/// and its arguments arrive in pieces.
#[derive(Debug, Default)]
pub struct StreamAssembler {
    /// A chunk with a choice came.
    seen: bool,
    /// `[DONE]` came.
    done: bool,
    text: String,
    refusal: String,
    calls: Vec<CallParts>,
    finish_reason: Option<String>,
    usage: Value,
}

impl StreamAssembler {
    /// Apply the data of one event. Each text piece goes to `on_delta`. An
    /// event with no text passes `""`, so the harness sends the text that
    /// waits.
    ///
    /// # Errors
    ///
    /// Data that is not JSON is a `Decode` error. An `error` object is the
    /// error of its code.
    pub fn event(&mut self, data: &str, on_delta: &dyn Fn(&str)) -> Result<(), AgentError> {
        if data.trim() == "[DONE]" {
            self.done = true;
            return Ok(());
        }
        // Nearly each event of an answer has the shape of `Chunk`. Any other
        // event goes through a value, which takes each field for what it is.
        let value: Value;
        let chunk = match serde_json::from_str::<Chunk<'_>>(data) {
            Ok(chunk) if chunk.error.is_none() => chunk,
            _ => {
                value = serde_json::from_str(data).map_err(|e| {
                    AgentError::new(
                        ErrorKind::Decode,
                        format!("a stream event is not JSON: {e}"),
                    )
                })?;
                if value["error"].is_object() {
                    return Err(body_error(&value["error"]));
                }
                Chunk::of(&value)
            }
        };
        self.apply(chunk, on_delta)
    }

    /// Apply one chunk that holds no error.
    fn apply(&mut self, chunk: Chunk<'_>, on_delta: &dyn Fn(&str)) -> Result<(), AgentError> {
        if let Some(usage) = chunk.usage.filter(Value::is_object) {
            self.usage = usage;
        }
        let choice = chunk.choices.into_iter().next();
        self.seen |= choice.is_some();
        let Choice {
            finish_reason,
            delta,
        } = choice.unwrap_or_default();
        if let Some(reason) = finish_reason {
            self.finish_reason = Some(reason.to_owned());
        }
        let text = delta.content.as_deref().unwrap_or_default();
        self.text.push_str(text);
        self.refusal
            .push_str(delta.refusal.as_deref().unwrap_or_default());
        for call in delta.tool_calls.iter().flatten() {
            self.call(call)?;
        }
        on_delta(text);
        Ok(())
    }

    /// Add the piece of one tool call.
    fn call(&mut self, piece: &CallPiece<'_>) -> Result<(), AgentError> {
        let index = piece
            .index
            .and_then(|index| usize::try_from(index).ok())
            .ok_or_else(|| AgentError::new(ErrorKind::Decode, "a tool call has no index"))?;
        // A provider numbers the calls from 0, so a gap is a broken stream.
        if index > self.calls.len() {
            return Err(AgentError::new(
                ErrorKind::Decode,
                format!("tool call {index} came before call {}", self.calls.len()),
            ));
        }
        if index == self.calls.len() {
            self.calls.push(CallParts::default());
        }
        let parts = &mut self.calls[index];
        if let Some(id) = piece.id.as_deref() {
            id.clone_into(&mut parts.id);
        }
        if let Some(function) = &piece.function {
            parts
                .name
                .push_str(function.name.as_deref().unwrap_or_default());
            parts
                .arguments
                .push_str(function.arguments.as_deref().unwrap_or_default());
        }
        Ok(())
    }

    /// The body of a plain response with the same message.
    ///
    /// # Errors
    ///
    /// A stream with no choice, or one that stops before its finish reason
    /// and before `[DONE]`, is a `Transport` error: the answer is not whole.
    pub fn finish(self) -> Result<Value, AgentError> {
        if !self.seen || (self.finish_reason.is_none() && !self.done) {
            return Err(AgentError::new(
                ErrorKind::Transport,
                "the stream ended before the answer did",
            ));
        }
        let calls: Vec<Value> = self
            .calls
            .into_iter()
            .map(|call| {
                json!({
                    "id": call.id,
                    "type": "function",
                    "function": {"name": call.name, "arguments": call.arguments},
                })
            })
            .collect();
        let mut message = json!({"role": "assistant", "content": self.text});
        if !self.refusal.is_empty() {
            message["refusal"] = json!(self.refusal);
        }
        if !calls.is_empty() {
            message["tool_calls"] = json!(calls);
        }
        Ok(json!({
            "choices": [{"message": message, "finish_reason": self.finish_reason}],
            "usage": self.usage,
        }))
    }
}

#[cfg(test)]
mod tests {
    use autumn_harvest_agent::{ChatMessage, ToolDefinition};
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn the_reported_cost_is_in_millionths_of_a_dollar() {
        // What OpenRouter sent for a short call of `google/gemini-4-neon`.
        let usage = json!({"prompt_tokens": 36, "completion_tokens": 5, "cost": 0.000_183,
            "is_byok": false, "cost_details": {"upstream_inference_cost": 0.000_183}});
        assert_eq!(reported_cost(&usage), Some(183));
        assert_eq!(reported_cost(&json!({"cost": 0})), Some(0));
        assert_eq!(
            reported_cost(&json!({"cost": 12.345_678_9})),
            Some(12_345_679)
        );
        assert_eq!(reported_cost(&json!({"cost": 1e30})), Some(u64::MAX));
    }

    #[test]
    fn a_missing_or_odd_cost_has_no_price() {
        assert_eq!(reported_cost(&json!({"prompt_tokens": 3})), None);
        assert_eq!(reported_cost(&Value::Null), None);
        assert_eq!(reported_cost(&json!({"cost": -0.5})), None);
        assert_eq!(reported_cost(&json!({"cost": "0.5"})), None);
    }

    #[test]
    fn a_byok_call_adds_the_upstream_cost_or_has_no_price() {
        let byok = json!({"cost": 0.000_1, "is_byok": true,
            "cost_details": {"upstream_inference_cost": 0.002}});
        assert_eq!(reported_cost(&byok), Some(2_100));
        assert_eq!(
            reported_cost(&json!({"cost": 0.000_1, "is_byok": true})),
            None
        );
    }

    #[test]
    fn a_batch_name_calls_the_base_model() {
        assert_eq!(
            base_name(String::from("google/gemini-4-neon:batch")),
            "google/gemini-4-neon"
        );
        assert_eq!(
            base_name(String::from("~google/gemini-neon-latest")),
            "~google/gemini-neon-latest"
        );
        let model = OpenAiModel::new(Provider::OpenRouter, "k", "vendor/m:batch");
        assert_eq!(model.body(&request())["model"], "vendor/m");
        // `:batch` is a convention of OpenRouter alone.
        let local = OpenAiModel::new(Provider::OpenAi, "k", "local-model:batch");
        assert_eq!(local.body(&request())["model"], "local-model:batch");
    }

    fn request() -> ChatRequest {
        ChatRequest {
            messages: vec![
                ChatMessage::text(ChatRole::System, "You are littleguy."),
                ChatMessage::text(ChatRole::User, "Read the file."),
                ChatMessage {
                    role: ChatRole::Assistant,
                    content: vec![
                        ContentPart::ToolCall {
                            id: "call_1".into(),
                            name: "read_file".into(),
                            arguments: json!({"path": "a.txt"}),
                        },
                        ContentPart::ToolCall {
                            id: "call_2".into(),
                            name: "read_file".into(),
                            arguments: json!({"path": "b.txt"}),
                        },
                    ],
                },
                ChatMessage {
                    role: ChatRole::Tool,
                    content: vec![
                        ContentPart::ToolResult {
                            tool_call_id: "call_1".into(),
                            content: "A".into(),
                        },
                        ContentPart::ToolResult {
                            tool_call_id: "call_2".into(),
                            content: "B".into(),
                        },
                    ],
                },
            ],
            tools: vec![ToolDefinition {
                name: "read_file".into(),
                description: "Read a file.".into(),
                input_schema: json!({"type": "object"}),
            }],
            max_tokens: Some(512),
            temperature: Some(0.5),
            draw: None,
        }
    }

    /// `request` with an owner profile and an engine prompt that ends in a
    /// memory snapshot.
    fn with_memory() -> ChatRequest {
        let mut request = request();
        request.messages[0] = ChatMessage::text(
            ChatRole::System,
            "You are littleguy.\n\n## Memory\nYour own notes, as they were.",
        );
        request
            .messages
            .insert(0, ChatMessage::text(ChatRole::System, "Owner: Mark."));
        request
    }

    #[test]
    fn claude_and_qwen_on_openrouter_get_cache_marks_and_others_none() {
        let cases = [
            (
                Provider::OpenRouter,
                "anthropic/claude-opus-5-5",
                CacheMarks::PrefixAndConversation,
            ),
            (
                Provider::OpenRouter,
                "~anthropic/claude-opus-latest",
                CacheMarks::PrefixAndConversation,
            ),
            (
                Provider::OpenRouter,
                "Anthropic/claude-sonnet-5-5",
                CacheMarks::PrefixAndConversation,
            ),
            (Provider::OpenRouter, "qwen/qwen3-max", CacheMarks::Prefix),
            (
                Provider::OpenRouter,
                "google/gemini-4-neon",
                CacheMarks::None,
            ),
            (Provider::OpenRouter, "openai/gpt-5.5", CacheMarks::None),
            (Provider::OpenRouter, "anthropicish/model", CacheMarks::None),
            (Provider::OpenRouter, "", CacheMarks::None),
            (
                Provider::OpenAi,
                "anthropic/claude-opus-5-5",
                CacheMarks::None,
            ),
            (Provider::OpenAi, "gpt-5.5", CacheMarks::None),
        ];
        for (provider, model, marks) in cases {
            assert_eq!(cache_marks(provider, model), marks, "{provider:?} {model}");
        }
    }

    #[test]
    fn claude_on_openrouter_marks_the_frozen_prefix_and_the_conversation() {
        let body = request_body(
            &with_memory(),
            "anthropic/claude-opus-5-5",
            Provider::OpenRouter,
            CacheTtl::OneHour,
        );
        assert_eq!(body["cache_control"]["type"], "ephemeral");
        let messages = body["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 5, "the two system messages are one");
        assert_eq!(messages[0]["role"], "system");
        let blocks = messages[0]["content"].as_array().unwrap();
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0]["text"], "Owner: Mark.\n\nYou are littleguy.");
        assert_eq!(
            blocks[0]["cache_control"],
            json!({"type": "ephemeral", "ttl": "1h"})
        );
        assert!(
            blocks[1]["text"]
                .as_str()
                .unwrap()
                .starts_with("## Memory\n")
        );
        assert!(blocks[1].get("cache_control").is_none());
        assert_eq!(messages[1]["role"], "user");
        assert_eq!(messages[1]["content"], "Read the file.");
    }

    #[test]
    fn qwen_on_openrouter_marks_only_the_frozen_prefix() {
        let body = request_body(
            &with_memory(),
            "qwen/qwen3-max",
            Provider::OpenRouter,
            CacheTtl::OneHour,
        );
        assert!(body.get("cache_control").is_none());
        let blocks = body["messages"][0]["content"].as_array().unwrap();
        assert_eq!(
            blocks[0]["cache_control"],
            json!({"type": "ephemeral"}),
            "OpenRouter documents the hour for Anthropic only"
        );
    }

    #[test]
    fn claude_on_openrouter_keeps_a_five_minute_ttl_when_asked() {
        let body = request_body(
            &with_memory(),
            "anthropic/claude-opus-5-5",
            Provider::OpenRouter,
            CacheTtl::FiveMinutes,
        );
        let blocks = body["messages"][0]["content"].as_array().unwrap();
        assert_eq!(blocks[0]["cache_control"], json!({"type": "ephemeral"}));
        assert_eq!(body["cache_control"], json!({"type": "ephemeral"}));
    }

    #[test]
    fn claude_on_openrouter_marks_no_conversation_that_nothing_extends() {
        let one_shot = ChatRequest {
            messages: vec![
                ChatMessage::text(ChatRole::System, "Review the plan."),
                ChatMessage::text(ChatRole::User, "The plan."),
            ],
            tools: Vec::new(),
            max_tokens: None,
            temperature: None,
            draw: None,
        };
        let claude = "anthropic/claude-opus-5-5";
        let body = request_body(&one_shot, claude, Provider::OpenRouter, CacheTtl::OneHour);
        assert!(
            body.get("cache_control").is_none(),
            "a write that nothing reads costs 1.25 times the input"
        );
        assert_eq!(
            body["messages"][0]["content"][0]["cache_control"],
            json!({"type": "ephemeral", "ttl": "1h"}),
            "Tier 0 keeps its mark"
        );
        // A draw shares its prefix with its sibling draws.
        let drawn = ChatRequest {
            draw: Some(autumn_harvest_agent::DrawId::new(1)),
            ..one_shot
        };
        let body = request_body(&drawn, claude, Provider::OpenRouter, CacheTtl::OneHour);
        assert_eq!(body["cache_control"], json!({"type": "ephemeral"}));
    }

    #[test]
    fn a_vendor_that_caches_by_itself_gets_the_plain_request() {
        for (model, provider) in [
            ("google/gemini-4-neon", Provider::OpenRouter),
            ("anthropic/claude-opus-5-5", Provider::OpenAi),
        ] {
            let body = request_body(&with_memory(), model, provider, CacheTtl::OneHour);
            assert!(body.get("cache_control").is_none());
            let messages = body["messages"].as_array().unwrap();
            assert_eq!(messages.len(), 6, "{model}: the system messages stay apart");
            assert_eq!(messages[0]["content"], "Owner: Mark.");
        }
    }

    #[test]
    fn a_later_system_message_and_an_empty_prompt_stay_as_they_are() {
        let mut request = request();
        request.messages[0] = ChatMessage::text(ChatRole::System, "");
        request
            .messages
            .push(ChatMessage::text(ChatRole::System, "A later note."));
        let body = request_body(
            &request,
            "anthropic/claude-opus-5-5",
            Provider::OpenRouter,
            CacheTtl::OneHour,
        );
        let messages = body["messages"].as_array().unwrap();
        assert_eq!(messages[0]["content"], "", "an empty prompt has no block");
        assert_eq!(messages.last().unwrap()["content"], "A later note.");
    }

    #[test]
    fn the_request_maps_roles_calls_results_and_tools() {
        let body = request_body(&request(), "gpt-x", Provider::OpenAi, CacheTtl::OneHour);
        assert_eq!(body["model"], "gpt-x");
        assert_eq!(body["max_completion_tokens"], 512);
        assert!(body.get("max_tokens").is_none());
        assert_eq!(body["temperature"], 0.5);
        let messages = body["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 5, "each tool result is its own message");
        assert_eq!(messages[0]["role"], "system");
        assert_eq!(messages[0]["content"], "You are littleguy.");
        assert_eq!(messages[1]["role"], "user");
        assert_eq!(messages[2]["role"], "assistant");
        assert!(messages[2]["content"].is_null());
        let call = &messages[2]["tool_calls"][1];
        assert_eq!(call["id"], "call_2");
        assert_eq!(call["type"], "function");
        assert_eq!(call["function"]["arguments"], "{\"path\":\"b.txt\"}");
        assert_eq!(messages[3]["role"], "tool");
        assert_eq!(messages[3]["tool_call_id"], "call_1");
        assert_eq!(messages[4]["content"], "B");
        assert_eq!(body["tools"][0]["type"], "function");
        assert_eq!(body["tools"][0]["function"]["parameters"]["type"], "object");
    }

    // Issue #462: a provider behind OpenRouter can map the request to an API
    // that refuses an empty assistant message.
    #[test]
    fn an_empty_answer_goes_back_with_a_note() {
        for content in [vec![], vec![ContentPart::Text("\n".into())]] {
            let message = assistant_message(&content);
            assert_eq!(message, json!({"role": "assistant", "content": NO_ANSWER}));
        }
    }

    #[test]
    fn the_reasoning_effort_goes_in_the_field_of_each_provider() {
        let openrouter = |effort| {
            let mut body = request_body(&request(), "x/y", Provider::OpenRouter, CacheTtl::OneHour);
            with_reasoning(&mut body, Provider::OpenRouter, effort);
            body
        };
        assert_eq!(
            openrouter(Some(Reasoning::Low))["reasoning"],
            json!({"effort": "low"})
        );
        assert_eq!(
            openrouter(Some(Reasoning::None))["reasoning"],
            json!({"enabled": false}),
            "OpenRouter turns reasoning off with enabled"
        );
        assert!(
            openrouter(None).get("reasoning").is_none(),
            "no setting sends nothing"
        );
        let mut openai = request_body(&request(), "gpt-x", Provider::OpenAi, CacheTtl::OneHour);
        with_reasoning(&mut openai, Provider::OpenAi, Some(Reasoning::Minimal));
        assert_eq!(openai["reasoning_effort"], "minimal");
        assert!(openai.get("reasoning").is_none());
        assert_eq!(
            [
                Reasoning::None,
                Reasoning::Minimal,
                Reasoning::Low,
                Reasoning::Medium,
                Reasoning::High
            ]
            .map(Reasoning::as_str),
            ["none", "minimal", "low", "medium", "high"]
        );
    }

    #[test]
    fn openrouter_takes_max_tokens_and_a_bare_request_sends_no_settings() {
        let body = request_body(&request(), "x/y", Provider::OpenRouter, CacheTtl::OneHour);
        assert_eq!(body["max_tokens"], 512);
        assert!(body.get("max_completion_tokens").is_none());
        let bare = ChatRequest {
            messages: vec![ChatMessage::text(ChatRole::User, "hi")],
            tools: Vec::new(),
            max_tokens: None,
            temperature: None,
            draw: None,
        };
        let body = request_body(&bare, "x/y", Provider::OpenRouter, CacheTtl::OneHour);
        assert!(body.get("max_tokens").is_none());
        assert!(body.get("temperature").is_none());
        assert!(body.get("tools").is_none());
    }

    #[test]
    fn an_assistant_text_with_a_call_keeps_both() {
        let message = assistant_message(&[
            ContentPart::Text("Looking.".into()),
            ContentPart::ToolCall {
                id: "c".into(),
                name: "t".into(),
                arguments: json!({}),
            },
        ]);
        assert_eq!(message["content"], "Looking.");
        assert_eq!(message["tool_calls"][0]["id"], "c");
        let plain = assistant_message(&[ContentPart::Text("Hi.".into())]);
        assert_eq!(plain["content"], "Hi.");
        assert!(plain.get("tool_calls").is_none());
    }

    /// Arguments that nest past the depth limit of `serde_json` through its
    /// private `RawValue` key (RUSTSEC-2026-0650). This is the payload of
    /// the advisory.
    fn raw_value_bomb(layers: usize) -> String {
        let mut nested = "1".to_owned();
        for _ in 0..layers {
            let text = format!("{}{nested}{}", "[".repeat(120), "]".repeat(120))
                .replace('\\', "\\u005c")
                .replace('"', "\\u0022");
            nested = format!(r#"{{"$serde_json::private::RawValue":"{text}"}}"#);
        }
        nested
    }

    #[test]
    fn tool_call_arguments_that_nest_through_raw_value_do_not_overflow_the_stack() {
        // The model writes the arguments, and outside text can steer it.
        // A stack overflow aborts the daemon, so the parse must fail
        // instead. The test thread has the 2 MiB stack of the advisory.
        let call = json!({
            "id": "call_1",
            "function": {"name": "read_file", "arguments": raw_value_bomb(400)},
        });
        let parsed = std::thread::Builder::new()
            .stack_size(2 * 1024 * 1024)
            .spawn(move || tool_call(&call).is_err())
            .unwrap()
            .join()
            .unwrap();
        assert!(parsed, "the arguments nest too deep to be JSON");
    }

    #[test]
    fn a_tool_call_response_maps_to_calls_and_usage() {
        let body = json!({
            "choices": [{
                "finish_reason": "tool_calls",
                "message": {
                    "role": "assistant",
                    "content": null,
                    "tool_calls": [{
                        "id": "call_9",
                        "type": "function",
                        "function": {"name": "read_file", "arguments": "{\"path\":\"a\"}"},
                    }, {
                        "id": "call_10",
                        "type": "function",
                        "function": {"name": "now", "arguments": ""},
                    }],
                },
            }],
            "usage": {"prompt_tokens": 30, "completion_tokens": 7, "prompt_tokens_details": {"cached_tokens": 20}},
        });
        let response = parse_response(&body).unwrap();
        assert_eq!(response.stop_reason, StopReason::ToolUse);
        assert_eq!(
            response.content,
            vec![
                ContentPart::ToolCall {
                    id: "call_9".into(),
                    name: "read_file".into(),
                    arguments: json!({"path": "a"}),
                },
                ContentPart::ToolCall {
                    id: "call_10".into(),
                    name: "now".into(),
                    arguments: json!({}),
                },
            ]
        );
        assert_eq!(response.usage.input_tokens, 30);
        assert_eq!(response.usage.output_tokens, 7);
        assert_eq!(response.usage.cache_read_tokens, 20);
        assert_eq!(response.usage.cache_write_tokens, 0);
    }

    #[test]
    fn openrouter_cache_writes_are_read_from_the_prompt_details() {
        let body = json!({
            "choices": [{"finish_reason": "stop", "message": {"role": "assistant", "content": "ok"}}],
            "usage": {"prompt_tokens": 3_000, "completion_tokens": 5,
                      "prompt_tokens_details": {"cached_tokens": 1_000, "cache_write_tokens": 1_800}},
        });
        let usage = parse_response(&body).unwrap().usage;
        assert_eq!(usage.input_tokens, 3_000);
        assert_eq!(usage.cache_read_tokens, 1_000);
        assert_eq!(usage.cache_write_tokens, 1_800);
    }

    #[test]
    fn finish_reasons_map() {
        let with = |reason: &str| json!({"choices": [{"finish_reason": reason, "message": {"content": "x"}}]});
        assert_eq!(
            parse_response(&with("stop")).unwrap().stop_reason,
            StopReason::EndTurn
        );
        assert_eq!(
            parse_response(&with("length")).unwrap().stop_reason,
            StopReason::MaxTokens
        );
        assert_eq!(
            parse_response(&with("odd")).unwrap().stop_reason,
            StopReason::Unknown
        );
        let filtered = parse_response(&with("content_filter")).unwrap_err();
        assert_eq!(filtered.kind(), ErrorKind::Provider);
    }

    // Regression: a provider that sends the arguments as an object, not as
    // JSON text, got its call run with `{}`. The engine adapter keeps the
    // object, and so does this one.
    #[test]
    fn arguments_as_an_object_are_kept() {
        let body = json!({"choices": [{"finish_reason": "tool_calls", "message": {"tool_calls": [
            {"id": "a", "function": {"name": "run_code",
                                     "arguments": {"runtime": "python3", "code": "print(1)"}}},
            {"id": "b", "function": {"name": "now", "arguments": null}},
        ]}}]});
        let response = parse_response(&body).unwrap();
        assert_eq!(
            response.content,
            vec![
                ContentPart::ToolCall {
                    id: "a".into(),
                    name: "run_code".into(),
                    arguments: json!({"runtime": "python3", "code": "print(1)"}),
                },
                ContentPart::ToolCall {
                    id: "b".into(),
                    name: "now".into(),
                    arguments: json!({}),
                },
            ]
        );
        let odd = json!({"choices": [{"finish_reason": "tool_calls", "message": {"tool_calls": [
            {"id": "a", "function": {"name": "t", "arguments": 7}},
        ]}}]});
        assert_eq!(parse_response(&odd).unwrap_err().kind(), ErrorKind::Decode);
    }

    // Regression: a turn cut at the cap inside a call failed as a `Decode`
    // error. Now the cut call goes, as in the engine adapter, and the
    // engine ends the turn as capped. A whole call kept the engine from
    // using the text of the turn (issue #463), so with text it goes too.
    #[test]
    fn a_capped_turn_keeps_its_text_and_no_call() {
        let capped = |text: &str| {
            let body = json!({"choices": [{"finish_reason": "length", "message": {
            "content": text,
            "tool_calls": [
                {"id": "a", "function": {"name": "now", "arguments": "{}"}},
                {"id": "b", "function": {"name": "run_code", "arguments": "{\"code\": \"pri"}},
            ]}}]});
            let response = parse_response(&body).unwrap();
            assert_eq!(response.stop_reason, StopReason::MaxTokens);
            response.content
        };
        assert_eq!(
            capped("Running it."),
            vec![ContentPart::Text("Running it.".into())]
        );
        // With no text, the whole call stays, so the turn is not empty.
        assert_eq!(
            capped(""),
            vec![ContentPart::ToolCall {
                id: "a".into(),
                name: "now".into(),
                arguments: json!({}),
            }]
        );
    }

    #[test]
    fn a_streamed_object_argument_is_kept() {
        let piece = json!({"index": 0, "id": "c", "type": "function",
            "function": {"name": "run_code", "arguments": {"runtime": "bash", "code": "ls"}}});
        let chunks = [
            delta(&json!({"tool_calls": [piece]}), None),
            delta(&json!({}), Some("tool_calls")),
        ];
        let (body, _) = streamed_in(&chunks, 7).unwrap();
        let response = parse_response(&body).unwrap();
        assert_eq!(
            response.content,
            vec![ContentPart::ToolCall {
                id: "c".into(),
                name: "run_code".into(),
                arguments: json!({"runtime": "bash", "code": "ls"}),
            }]
        );
    }

    #[test]
    fn a_refusal_an_error_body_and_bad_arguments_are_errors() {
        let refused = json!({"choices": [{"finish_reason": "stop", "message": {"content": null, "refusal": "no"}}]});
        assert_eq!(
            parse_response(&refused).unwrap_err().kind(),
            ErrorKind::Provider
        );
        let upstream = json!({"error": {"code": 502, "message": "upstream down"}});
        let error = parse_response(&upstream).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Unavailable);
        assert!(error.message().contains("upstream down"));
        let odd = json!({"error": {"code": "bad", "message": "x"}});
        assert_eq!(
            parse_response(&odd).unwrap_err().kind(),
            ErrorKind::Provider
        );
        let bad = json!({"choices": [{"finish_reason": "tool_calls", "message": {"tool_calls": [
            {"id": "c", "function": {"name": "t", "arguments": "{not json"}}
        ]}}]});
        assert_eq!(parse_response(&bad).unwrap_err().kind(), ErrorKind::Decode);
        let nameless =
            json!({"choices": [{"message": {"tool_calls": [{"id": "c", "function": {}}]}}]});
        assert_eq!(
            parse_response(&nameless).unwrap_err().kind(),
            ErrorKind::Decode
        );
        let idless =
            json!({"choices": [{"message": {"tool_calls": [{"function": {"name": "t"}}]}}]});
        assert_eq!(
            parse_response(&idless).unwrap_err().kind(),
            ErrorKind::Decode
        );
        assert_eq!(
            parse_response(&json!({"choices": []})).unwrap_err().kind(),
            ErrorKind::Decode
        );
    }

    #[test]
    fn the_provider_sets_the_defaults_and_the_id() {
        let model = OpenAiModel::new(Provider::OpenRouter, "k", "anthropic/claude-opus-5.5");
        assert_eq!(
            model.endpoint(),
            "https://openrouter.ai/api/v1/chat/completions"
        );
        assert_eq!(
            model.model_id(),
            Some("openrouter:anthropic/claude-opus-5.5")
        );
        let alias = OpenAiModel::new(Provider::OpenRouter, "k", "~google/gemini-neon-latest");
        assert_eq!(
            alias.model_id(),
            Some("openrouter:~google/gemini-neon-latest"),
            "the ledger takes the alias as it is"
        );
        let id = alias.model_id().unwrap_or_default();
        assert!(
            autumn_harvest::llm_ledger::LlmCall::new(id, 0, 0)
                .validate()
                .is_ok(),
            "the engine ledger accepts `~`"
        );

        assert_eq!(
            alias.model, "~google/gemini-neon-latest",
            "the request keeps the alias"
        );
        let local = OpenAiModel::new(Provider::OpenAi, "k", "m").base_url("http://h:1/v1/");
        assert_eq!(local.endpoint(), "http://h:1/v1/chat/completions");
        assert_eq!(Provider::OpenAi.key_var(), "OPENAI_API_KEY");
        assert_eq!(Provider::OpenRouter.key_var(), "OPENROUTER_API_KEY");
    }

    #[test]
    fn the_key_stays_out_of_debug_output() {
        let model = OpenAiModel::new(Provider::OpenAi, "sk-secret", "m");
        assert!(!format!("{model:?}").contains("sk-secret"));
    }

    /// Stream `chunks` as events in network chunks of `size` bytes, then
    /// `[DONE]`. Returns the body and each piece that reached `on_delta`.
    fn streamed_in(chunks: &[Value], size: usize) -> Result<(Value, Vec<String>), AgentError> {
        let mut wire = chunks.iter().fold(String::new(), |mut wire, chunk| {
            use std::fmt::Write as _;
            let _ = write!(wire, "data: {chunk}\n\n");
            wire
        });
        wire.push_str(": done soon\n\ndata: [DONE]\n\n");
        let mut frames = SseFrames::default();
        let mut stream = StreamAssembler::default();
        let seen = std::sync::Mutex::new(Vec::new());
        let on_delta = |piece: &str| seen.lock().unwrap().push(piece.to_owned());
        for chunk in wire.as_bytes().chunks(size) {
            for data in frames.push(chunk) {
                stream.event(&data, &on_delta)?;
            }
        }
        for data in frames.end() {
            stream.event(&data, &on_delta)?;
        }
        Ok((stream.finish()?, seen.into_inner().unwrap()))
    }

    fn delta(delta: &Value, finish: Option<&str>) -> Value {
        json!({"choices": [{"index": 0, "delta": delta, "finish_reason": finish}]})
    }

    /// A field of a chunk: a string, with or without an escape, or a value
    /// of another type.
    fn field() -> impl Strategy<Value = Value> {
        prop_oneof![
            4 => "[a-z\"\n\u{e9}]{0,6}".prop_map(Value::from),
            2 => Just(Value::Null),
            1 => Just(json!(7)),
            1 => Just(json!({"a": "b"})),
        ]
    }

    /// An object with some of `keys`, each a [`field`].
    fn object(keys: &'static [&'static str]) -> impl Strategy<Value = Value> {
        prop::collection::hash_map(prop::sample::select(keys), field(), 0..=keys.len())
            .prop_map(|fields| json!(fields))
    }

    proptest! {
        /// An event that parses as a `Chunk` does what its value does.
        #[test]
        fn a_typed_chunk_does_what_its_value_does(
            mut chunk in object(&["id", "usage", "choices"]),
            mut choice in object(&["finish_reason", "delta", "logprobs"]),
            mut delta in object(&["content", "refusal", "role", "tool_calls"]),
            mut call in object(&["id", "type", "function"]),
            function in object(&["name", "arguments"]),
            index in prop_oneof![
                2 => Just(json!(0)), 1 => Just(json!(1)), 1 => Just(json!(2)), 1 => field(),
            ],
            nested in prop::array::uniform4(prop::bool::weighted(0.8)),
        ) {
            call["index"] = index;
            if nested[0] {
                call["function"] = function;
            }
            if nested[1] {
                delta["tool_calls"] = json!([call]);
            }
            if nested[2] {
                choice["delta"] = delta;
            }
            if nested[3] {
                chunk["choices"] = json!([choice]);
            }
            let read = |typed: bool| {
                let mut stream = StreamAssembler {
                    calls: vec![CallParts::default()],
                    ..StreamAssembler::default()
                };
                let seen = std::sync::Mutex::new(Vec::new());
                let on_delta = |piece: &str| seen.lock().unwrap().push(piece.to_owned());
                let done = if typed {
                    stream.event(&chunk.to_string(), &on_delta)
                } else {
                    stream.apply(Chunk::of(&chunk), &on_delta)
                };
                (format!("{done:?} {stream:?}"), seen.into_inner().unwrap())
            };
            prop_assert_eq!(read(true), read(false));
        }
    }

    #[test]
    fn a_stream_builds_the_body_of_a_plain_response() {
        let text = "h\u{e9}llo \u{1f642}";
        let chunks = [
            delta(&json!({"role": "assistant", "content": ""}), None),
            delta(&json!({"content": &text[..3]}), None),
            delta(&json!({"content": &text[3..]}), None),
            delta(&json!({"reasoning": "hm"}), None),
            delta(&json!({}), Some("stop")),
            json!({"choices": [], "usage": {"prompt_tokens": 9, "completion_tokens": 4}}),
        ];
        // One byte per chunk splits each character of more than one byte.
        let (body, pieces) = streamed_in(&chunks, 1).unwrap();
        assert_eq!(pieces.concat(), text);
        // The harness sends the text that waits at each empty piece.
        assert_eq!(pieces, ["", &text[..3], &text[3..], "", "", ""]);
        let response = parse_response(&body).unwrap();
        assert_eq!(response.content, vec![ContentPart::Text(text.into())]);
        assert_eq!(response.stop_reason, StopReason::EndTurn);
        assert_eq!(response.usage.input_tokens, 9);
        assert_eq!(response.usage.output_tokens, 4);
    }

    #[test]
    fn tool_calls_join_their_pieces_by_index() {
        let call = |index: u64, id: Option<&str>, name: Option<&str>, args: &str| {
            let mut piece = json!({"index": index, "function": {"arguments": args}});
            if let Some(id) = id {
                piece["id"] = json!(id);
                piece["type"] = json!("function");
            }
            if let Some(name) = name {
                piece["function"]["name"] = json!(name);
            }
            delta(&json!({"tool_calls": [piece]}), None)
        };
        let chunks = [
            delta(&json!({"content": "let me look"}), None),
            call(0, Some("c1"), Some("read_file"), ""),
            call(0, None, None, "{\"path\":"),
            call(1, Some("c2"), Some("web_search"), "{}"),
            call(0, None, None, "\"a.md\"}"),
            delta(&json!({}), Some("tool_calls")),
        ];
        let (body, _) = streamed_in(&chunks, 5).unwrap();
        let response = parse_response(&body).unwrap();
        assert_eq!(response.stop_reason, StopReason::ToolUse);
        assert_eq!(
            response.content,
            vec![
                ContentPart::Text("let me look".into()),
                ContentPart::ToolCall {
                    id: "c1".into(),
                    name: "read_file".into(),
                    arguments: json!({"path": "a.md"}),
                },
                ContentPart::ToolCall {
                    id: "c2".into(),
                    name: "web_search".into(),
                    arguments: json!({}),
                },
            ]
        );
        let gap = streamed_in(&[call(1, Some("c"), Some("x"), "{}")], 64).unwrap_err();
        assert_eq!(gap.kind(), ErrorKind::Decode);
    }

    #[test]
    fn a_number_out_of_range_in_a_field_with_no_reader_is_skipped() {
        let mut stream = StreamAssembler::default();
        let event = r#"{"created": 1e999, "choices": [{"delta": {"content": "a"}}]}"#;
        stream.event(event, &|_| {}).unwrap();
        assert_eq!(stream.text, "a");
    }

    #[test]
    fn a_stream_that_fails_breaks_off_or_refuses_is_an_error() {
        let upstream = json!({"error": {"code": 502, "message": "upstream down"}});
        let error =
            streamed_in(&[delta(&json!({"content": "a"}), None), upstream], 64).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Unavailable);
        assert!(error.message().contains("upstream down"));

        let mut cut = StreamAssembler::default();
        cut.event(&delta(&json!({"content": "a"}), None).to_string(), &|_| {})
            .unwrap();
        assert_eq!(cut.finish().unwrap_err().kind(), ErrorKind::Transport);
        assert_eq!(
            StreamAssembler::default().finish().unwrap_err().kind(),
            ErrorKind::Transport
        );

        let mut junk = StreamAssembler::default();
        assert_eq!(
            junk.event("{not json", &|_| {}).unwrap_err().kind(),
            ErrorKind::Decode
        );

        let refused = [delta(&json!({"refusal": "no"}), Some("stop"))];
        let (body, _) = streamed_in(&refused, 64).unwrap();
        assert_eq!(
            parse_response(&body).unwrap_err().kind(),
            ErrorKind::Provider
        );
    }

    #[test]
    fn a_streamed_request_asks_for_the_usage() {
        let body = streaming_body(request_body(
            &request(),
            "m",
            Provider::OpenRouter,
            CacheTtl::OneHour,
        ));
        assert_eq!(body["stream"], true);
        assert_eq!(body["stream_options"]["include_usage"], true);
    }
}
