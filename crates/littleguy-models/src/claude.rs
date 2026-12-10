//! A Claude model for the agent loop, over the Messages API.
//!
//! The adapter is a port of `examples/autoresearch/src/claude.rs` in
//! autumn-harvest. Issue autumn-harvest#2605 moves one copy into the engine.
//! littleguy adopts that copy at a later engine upgrade.
//!
//! [`ClaudeModel`] implements the provider-neutral `AgentModel`. The request
//! uses `claude-opus-5-5` by default, adaptive thinking (the model default),
//! an explicit effort, automatic prompt caching, a frozen-prefix breakpoint
//! after Tier 0 and the server-side refusal fallback. The mapping functions
//! are pure, so the tests need no network and no key.
//!
//! A model that takes a mid-conversation system message gets the memory
//! snapshot in one, right after the message that opened the op. The system
//! prompt then holds Tier 0 alone. So a memory edit, or the read-only head
//! of a tick, changes no byte before the opening of the op, and the cache
//! of the conversation before it holds. Every other model gets the snapshot
//! at the end of the system prompt (ADR
//! `the-memory-snapshot-follows-the-message`).
//!
//! `chat_stream` sends the same request with `"stream": true` and reads the
//! Server-Sent Events (issue #2268). It passes each text delta to the caller,
//! builds the message that a plain request returns, and maps that message
//! with the same code. Each tool asks for eager input streaming, so the
//! adapter parses each tool input in full and refuses one that is not JSON.
//!
//! The adapter's `ChatMessage` carries text, tool calls and tool results. It
//! has no place for a thinking block, and the API wants each thinking block
//! back unchanged in a tool loop. So the model keeps each raw assistant turn.
//! Its key is the hash of what the signature of a thinking block binds: the
//! system prompt, the tools as a set sorted by name, the model and the
//! messages before the turn. The key hashes the turn's own text and tool
//! calls too. Two turns with the same text in two conversations then keep
//! their own blocks. The next request finds the turn by the same hash and
//! sends the raw blocks (ADR `the-turn-key-binds-tools-and-model`).
//!
//! A raw turn also keeps the digest of the messages that went before it,
//! raw blocks included. It replays only after the same messages. So an
//! earlier turn that lost its blocks drops every later turn that was signed
//! after them, and the API never sees a thinking block missing from the
//! middle of the history. A response from a fallback model keeps no raw
//! blocks: another model signed them. With a turn directory, the turns
//! survive a restart, and a file older than a week goes.
//!
//! The model prices each call from its own rate table, with the exact split
//! of five-minute and one-hour cache writes (ADR
//! `the-cache-is-measured-and-priced`). On the first-party endpoint, each
//! request asks for cache diagnostics. It names the response of the newest
//! assistant turn, by the same key as the replay. A response that says why
//! the cache missed logs the reason under the target `lg::cache` and
//! records it on the span of the call as `lg.cache.miss_reason`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use autumn_harvest_agent::{
    AgentError, AgentModel, BoxFuture, ChatRequest, ChatResponse, ChatRole, ContentPart, ErrorKind,
    StopReason, TokenUsage,
};
use serde_json::{Value, json};

pub use crate::prefix::{CacheTtl, MEMORY_HEAD, prefix_blocks, split_snapshot, system_blocks};
use crate::price::{self, CacheWrites};
use crate::recent::Recent;
use crate::turn_store::Chain;

/// The default model. Only this model gets the effort and the fallback.
pub const DEFAULT_MODEL: &str = "claude-opus-5-5";
/// The Messages API endpoint.
pub const ENDPOINT: &str = "https://api.anthropic.com/v1/messages";
/// The API version header value. The requests send no sampling setting
/// and no document block, so the version changes nothing else.
pub const API_VERSION: &str = "2026-10-21";
/// The beta that turns on the server-side refusal fallback.
pub const FALLBACK_BETA: &str = "server-side-fallback-2026-07-01";
/// The most output of one turn on a current model. The API needs a number,
/// so a turn that sets none asks for the model's own maximum.
pub const MAX_OUTPUT_TOKENS: u32 = 128_000;
/// The effort of the default model.
pub const EFFORT: &str = "high";
pub use crate::http::{MAX_BODY_BYTES, SseFrames, error_kind};

/// A Claude model over the Messages API.
#[derive(Clone)]
pub struct ClaudeModel {
    api_key: String,
    endpoint: String,
    model: String,
    /// The model and every setting that changes its answers.
    id: String,
    client: crate::http::Http,
    turns: Turns,
    /// How long the provider keeps Tier 0 in its cache.
    ttl: CacheTtl,
    /// Whether each request asks for cache diagnostics. `None` asks only
    /// on [`ENDPOINT`].
    diagnostics: Option<bool>,
    /// The cost of each recent call, by its token counts.
    costs: Recent<UsageKey, Option<u64>>,
    /// The response id of each recent assistant turn, by its turn key.
    ids: Recent<String, String>,
}

/// The token counts of one call: input, output, cache reads and cache
/// writes. The engine asks for the cost of a call by its usage alone.
type UsageKey = (u32, u32, u32, u32);

/// The most calls whose cost the model keeps. The engine asks for the
/// cost right after the call, so a few suffice.
const KEPT_COSTS: usize = 256;

/// The most response ids that the model keeps. One conversation needs
/// only its newest turn, so this covers many conversations.
const KEPT_IDS: usize = 1_024;

/// The most raw turns that the model keeps in memory. The engine keeps a
/// window of 40 messages, so one conversation replays at most 20 turns.
/// A turn holds a signed thinking block of some kilobytes, so the cap
/// keeps the memory small. The turn directory holds the rest.
const KEPT_TURNS: usize = 1_024;

/// How long a turn file stays. A conversation idle for a week has a new
/// memory snapshot and a trimmed window, so its old turns miss anyway.
const TURN_FILE_AGE: Duration = Duration::from_hours(7 * 24);

/// How often the model prunes the turn directory.
const PRUNE_EVERY: Duration = Duration::from_hours(24);

/// The token counts of `usage`, as a key.
const fn usage_key(usage: &TokenUsage) -> UsageKey {
    (
        usage.input_tokens,
        usage.output_tokens,
        usage.cache_read_tokens,
        usage.cache_write_tokens,
    )
}

/// The key stays out of every log line.
impl std::fmt::Debug for ClaudeModel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClaudeModel")
            .field("api_key", &"<redacted>")
            .field("endpoint", &self.endpoint)
            .field("model", &self.model)
            .finish_non_exhaustive()
    }
}

impl ClaudeModel {
    /// A model with `api_key` and the default model. The raw turns live in
    /// memory only.
    #[must_use]
    pub fn new(api_key: impl Into<String>) -> Self {
        let client = crate::http::Http::new();
        Self {
            api_key: api_key.into(),
            endpoint: ENDPOINT.into(),
            model: DEFAULT_MODEL.into(),
            id: model_id(DEFAULT_MODEL),
            client,
            turns: Turns::default(),
            ttl: CacheTtl::default(),
            diagnostics: None,
            costs: Recent::new(KEPT_COSTS),
            ids: Recent::new(KEPT_IDS),
        }
    }

    /// Use `model` in place of the default.
    #[must_use]
    pub fn model(mut self, model: impl Into<String>) -> Self {
        self.model = model.into();
        self.id = model_id(&self.model);
        self
    }

    /// Send each request to `endpoint` in place of [`ENDPOINT`]. A test
    /// points it at a local server.
    #[must_use]
    pub fn endpoint(mut self, endpoint: impl Into<String>) -> Self {
        self.endpoint = endpoint.into();
        self
    }

    /// Ask for cache diagnostics on each request, or never. By default
    /// only a request to [`ENDPOINT`] asks, because a proxy may refuse the
    /// field. A test turns it on for a local server.
    #[must_use]
    pub const fn diagnostics(mut self, on: bool) -> Self {
        self.diagnostics = Some(on);
        self
    }

    /// Keep Tier 0 in the cache for `ttl` in place of one hour.
    #[must_use]
    pub const fn prefix_ttl(mut self, ttl: CacheTtl) -> Self {
        self.ttl = ttl;
        self
    }

    /// Keep the raw turns in `dir` too, so a restarted process can replay
    /// them.
    #[must_use]
    pub fn turn_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.turns.dir = Some(dir.into());
        self
    }
}

/// The id of `model` with its settings. A response cache keys on it.
fn model_id(model: &str) -> String {
    if model == DEFAULT_MODEL {
        format!("{model}+effort={EFFORT}+fallbacks=default")
    } else {
        model.to_string()
    }
}

impl ClaudeModel {
    /// Send `body` and return the response, or the API error.
    async fn send(&self, body: &Value) -> Result<reqwest::Response, AgentError> {
        let mut call = self
            .client
            .post(&self.endpoint)
            .header("x-api-key", &self.api_key)
            .header("anthropic-version", API_VERSION);
        if self.model == DEFAULT_MODEL {
            call = call.header("anthropic-beta", FALLBACK_BETA);
        }
        // A message changes nothing on the server, and the engine sends a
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
        let text = crate::http::read_body(response).await?;
        let detail: String = text.chars().take(500).collect();
        Err(AgentError::new(
            error_kind(status),
            format!("HTTP {status}: {detail}"),
        ))
    }

    /// The body of one request for `request`. On the first-party
    /// endpoint it asks for cache diagnostics against the response of the
    /// newest assistant turn.
    fn body(&self, request: &ChatRequest) -> Value {
        let mut body = request_body(request, &self.model, self.ttl, |before, visible| {
            self.turns.get(before, visible)
        });
        if self.diagnostics.unwrap_or(self.endpoint == ENDPOINT) {
            let previous = newest_turn_key(request, &self.model).and_then(|key| self.ids.get(&key));
            body["diagnostics"] = json!({"previous_message_id": previous});
        }
        body
    }

    /// Map a whole message body. `sent` is the body of the request that got
    /// it. Keep its raw turn for a replay, its id for the next diagnostics
    /// and its cost for the ledger.
    ///
    /// The call is paid for, so a turn that cannot reach the disk only logs
    /// a warning. The turn still replays from memory.
    fn finish(
        &self,
        request: &ChatRequest,
        sent: &Value,
        body: &Value,
    ) -> Result<ChatResponse, AgentError> {
        let response = parse_response(body)?;
        let context = turn_context(request, &self.model);
        if let Some(id) = body["id"].as_str() {
            let key = turn_key(&context, &visible(&turn_blocks(body)));
            self.ids.put(key, id.to_owned());
        }
        let messages = sent["messages"].as_array().map_or(&[][..], Vec::as_slice);
        if let Some((key, raw)) = replayable(&context, body, &self.model, messages)
            && let Err(error) = self.turns.put(key, raw)
        {
            tracing::warn!(
                %error,
                "a raw turn is not on disk, so it replays only until a restart"
            );
        }
        self.costs.put(
            usage_key(&response.usage),
            self.price(body, &response.usage),
        );
        note_cache_miss(body, &self.model);
        Ok(response)
    }

    /// The cost of the call that answered `body`, with its exact cache
    /// writes. A fallback can answer with another model, so the model that
    /// the body names sets the rates. A model the table does not know has
    /// no price.
    fn price(&self, body: &Value, usage: &TokenUsage) -> Option<u64> {
        let served = body["model"].as_str().unwrap_or(&self.model);
        price::rates(served).map(|rates| price::cost_usd_micros(rates, usage, cache_writes(body)))
    }
}

/// Log why the cache missed for the call that answered `body`, and record
/// it on the current span. The span of a model call declares the field
/// `lg.cache.miss_reason`.
fn note_cache_miss(body: &Value, model: &str) {
    let Some(reason) = cache_miss_reason(body) else {
        return;
    };
    let missed = body["diagnostics"]["cache_miss_reason"]["cache_missed_input_tokens"]
        .as_u64()
        .unwrap_or(0);
    tracing::info!(
        target: "lg::cache",
        reason,
        missed_tokens = missed,
        model,
        "the prompt cache missed"
    );
    tracing::Span::current().record("lg.cache.miss_reason", reason);
}

/// Why the prompt cache missed for the call that answered `body`, as the
/// cache diagnostics name it: `model_changed`, `system_changed`,
/// `tools_changed` or `messages_changed`.
///
/// `None` when the body has no diagnostics or no miss, or when the API
/// cannot tell: `previous_message_not_found` and `unavailable` say nothing
/// about the request.
#[must_use]
pub fn cache_miss_reason(body: &Value) -> Option<&str> {
    let reason = body["diagnostics"]["cache_miss_reason"]["type"].as_str()?;
    (!matches!(reason, "previous_message_not_found" | "unavailable")).then_some(reason)
}

/// The cache writes of the call that answered `body`, by lifetime.
///
/// The usage holds `cache_creation_input_tokens` and, nested under
/// `cache_creation`, the split into five-minute and one-hour writes. With
/// no split, every write counts as a five-minute write.
#[must_use]
pub fn cache_writes(body: &Value) -> CacheWrites {
    let usage = &body["usage"];
    let split = &usage["cache_creation"];
    let one_hour = count(&split["ephemeral_1h_input_tokens"]);
    let five_minutes = if split["ephemeral_5m_input_tokens"].is_u64() {
        count(&split["ephemeral_5m_input_tokens"])
    } else {
        count(&usage["cache_creation_input_tokens"]).saturating_sub(one_hour)
    };
    CacheWrites {
        five_minutes,
        one_hour,
    }
}

/// A token count of a usage, or 0. A count past `u32::MAX` saturates.
fn count(value: &Value) -> u32 {
    u32::try_from(value.as_u64().unwrap_or(0)).unwrap_or(u32::MAX)
}

/// The turn key of the newest assistant turn of `request` to `model`, as
/// the replay finds it. `None` when the request holds no assistant turn.
#[must_use]
pub fn newest_turn_key(request: &ChatRequest, model: &str) -> Option<String> {
    let keyed = turn_context(request, model);
    let index = keyed.iter().rposition(|m| m["role"] == "assistant")?;
    let shown = keyed[index]["content"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    Some(turn_key(&keyed[..index], &shown))
}

impl AgentModel for ClaudeModel {
    fn chat<'a>(
        &'a self,
        request: &'a ChatRequest,
    ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        Box::pin(async move {
            let sent = self.body(request);
            let text = crate::http::read_body(self.send(&sent).await?).await?;
            let body: Value = serde_json::from_str(&text)
                .map_err(|e| AgentError::new(ErrorKind::Decode, format!("not JSON: {e}")))?;
            self.finish(request, &sent, &body)
        })
    }

    fn chat_stream<'a>(
        &'a self,
        request: &'a ChatRequest,
        on_delta: &'a (dyn Fn(&str) + Send + Sync),
    ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        Box::pin(async move {
            let sent = streaming_body(self.body(request));
            let mut response = self.send(&sent).await?;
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
            let body = stream.finish()?;
            self.finish(request, &sent, &body)
        })
    }

    fn model_id(&self) -> Option<&str> {
        Some(&self.id)
    }

    /// The cost that `finish` kept for a call with `usage`. A usage the
    /// model did not see, such as the sum of two calls, gets the rates of
    /// the model with every write at the five-minute rate.
    fn cost_usd_micros(&self, usage: &TokenUsage) -> Option<u64> {
        self.costs.get(&usage_key(usage)).unwrap_or_else(|| {
            price::rates(&self.model)
                .map(|rates| price::cost_usd_micros(rates, usage, CacheWrites::default()))
        })
    }
}

/// Whether `model` takes a mid-conversation `{"role": "system"}` message.
///
/// Opus 5.5, Opus 5, Opus 4.8, each Fable 5 and Mythos 5, Sonnet 5.5 and
/// Haiku 5.5 take one with no beta. Sonnet 5 and the older models do not.
/// A dated snapshot or a settings suffix names the same model.
#[must_use]
pub fn takes_system_messages(model: &str) -> bool {
    const EXACT: [&str; 5] = [
        "claude-opus-5-5",
        "claude-opus-5",
        "claude-opus-4-8",
        "claude-sonnet-5-5",
        "claude-haiku-5-5",
    ];
    const FAMILIES: [&str; 2] = ["claude-fable-5", "claude-mythos-5"];
    let model = price::bare(model);
    EXACT.contains(&model)
        || FAMILIES.iter().any(|family| {
            model
                .strip_prefix(family)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('-'))
        })
}

/// The most output that `model` takes in one turn. The models before the
/// 4.6 line take less than [`MAX_OUTPUT_TOKENS`], and the API refuses a
/// request for more.
#[must_use]
pub fn output_cap(model: &str) -> u32 {
    const OLDER: [(&str, u32); 6] = [
        ("claude-opus-4-0", 32_000),
        ("claude-opus-4-1", 32_000),
        ("claude-opus-4-5", 64_000),
        ("claude-sonnet-4-0", 64_000),
        ("claude-sonnet-4-5", 64_000),
        ("claude-haiku-4-5", 64_000),
    ];
    OLDER
        .iter()
        .find(|(prefix, _)| model.starts_with(prefix))
        .map_or(MAX_OUTPUT_TOKENS, |(_, cap)| *cap)
}

/// The streamed form of `body`: `"stream": true`, and eager input streaming
/// on each tool. The assembler parses each tool input in full.
#[must_use]
pub fn streaming_body(mut body: Value) -> Value {
    body["stream"] = json!(true);
    if let Some(tools) = body["tools"].as_array_mut() {
        for tool in tools {
            tool["eager_input_streaming"] = json!(true);
        }
    }
    body
}

/// Builds the message of a streamed response from its events.
///
/// The result has the shape of a plain response body, so
/// [`parse_response`] and [`replayable`] read it.
#[derive(Debug, Default)]
pub struct StreamAssembler {
    message: Option<Value>,
    blocks: Vec<Value>,
    /// The input text of each tool-use block, by index.
    inputs: HashMap<usize, String>,
    stopped: bool,
}

impl StreamAssembler {
    /// Apply the data of one event. Pass each text delta to `on_delta`.
    ///
    /// Every other event passes `""` to `on_delta`. The harness joins small
    /// deltas, and it sends the text that waits only when `on_delta` runs.
    /// So the empty piece lets the text go out while the model thinks or
    /// writes a tool input.
    ///
    /// # Errors
    ///
    /// An `error` event is the error of its type. Data that is not JSON, or
    /// a delta for no block, is a `Decode` error.
    pub fn event(&mut self, data: &str, on_delta: &dyn Fn(&str)) -> Result<(), AgentError> {
        let event: Value = serde_json::from_str(data).map_err(|e| {
            AgentError::new(ErrorKind::Decode, format!("an event is not JSON: {e}"))
        })?;
        let is_text =
            event["type"] == "content_block_delta" && event["delta"]["type"] == "text_delta";
        self.apply(&event, on_delta)?;
        if !is_text {
            on_delta("");
        }
        Ok(())
    }

    /// Apply one parsed event.
    fn apply(&mut self, event: &Value, on_delta: &dyn Fn(&str)) -> Result<(), AgentError> {
        match event["type"].as_str() {
            Some("message_start") => self.message = Some(event["message"].clone()),
            Some("content_block_start") => {
                let index = block_index(event)?;
                if self.blocks.len() <= index {
                    self.blocks.resize(index + 1, Value::Null);
                }
                self.blocks[index] = event["content_block"].clone();
            }
            Some("content_block_delta") => self.delta(event, on_delta)?,
            Some("content_block_stop") => self.close_block(block_index(event)?)?,
            Some("message_delta") => {
                let message = self.message.get_or_insert_with(|| json!({}));
                if let Some(delta) = event["delta"].as_object() {
                    for (key, value) in delta {
                        message[key] = value.clone();
                    }
                }
                if let Some(usage) = event["usage"].as_object() {
                    for (key, value) in usage {
                        message["usage"][key] = value.clone();
                    }
                }
            }
            Some("message_stop") => self.stopped = true,
            Some("error") => {
                let kind = match event["error"]["type"].as_str() {
                    Some("overloaded_error" | "api_error") => ErrorKind::Unavailable,
                    Some("rate_limit_error") => ErrorKind::RateLimited,
                    _ => ErrorKind::Provider,
                };
                let detail: String = event["error"]["message"]
                    .as_str()
                    .unwrap_or("no message")
                    .chars()
                    .take(500)
                    .collect();
                return Err(AgentError::new(kind, format!("stream error: {detail}")));
            }
            // A ping, and any later event type, changes nothing.
            _ => {}
        }
        Ok(())
    }

    fn delta(&mut self, event: &Value, on_delta: &dyn Fn(&str)) -> Result<(), AgentError> {
        let index = block_index(event)?;
        let block = self
            .blocks
            .get_mut(index)
            .filter(|block| !block.is_null())
            .ok_or_else(|| AgentError::new(ErrorKind::Decode, "a delta for no block"))?;
        let delta = &event["delta"];
        let append = |block: &mut Value, key: &str, piece: &str| {
            let text = format!("{}{piece}", block[key].as_str().unwrap_or_default());
            block[key] = json!(text);
        };
        match delta["type"].as_str() {
            Some("text_delta") => {
                let piece = delta["text"].as_str().unwrap_or_default();
                append(block, "text", piece);
                on_delta(piece);
            }
            Some("thinking_delta") => {
                append(
                    block,
                    "thinking",
                    delta["thinking"].as_str().unwrap_or_default(),
                );
            }
            Some("signature_delta") => {
                append(
                    block,
                    "signature",
                    delta["signature"].as_str().unwrap_or_default(),
                );
            }
            Some("input_json_delta") => {
                self.inputs
                    .entry(index)
                    .or_default()
                    .push_str(delta["partial_json"].as_str().unwrap_or_default());
            }
            _ => {}
        }
        Ok(())
    }

    /// Parse the whole input of a tool-use block. Eager input streaming
    /// leaves the check to the client, so input that is not JSON fails.
    fn close_block(&mut self, index: usize) -> Result<(), AgentError> {
        let Some(text) = self.inputs.remove(&index) else {
            return Ok(());
        };
        let input: Value = if text.trim().is_empty() {
            json!({})
        } else {
            serde_json::from_str(&text).map_err(|e| {
                AgentError::new(
                    ErrorKind::Decode,
                    format!("a streamed tool input is not JSON: {e}"),
                )
            })?
        };
        if let Some(block) = self.blocks.get_mut(index) {
            block["input"] = input;
        }
        Ok(())
    }

    /// The whole message body.
    ///
    /// # Errors
    ///
    /// A stream with no `message_start` or no `message_stop` is a
    /// `Transport` error: it ended early, so a retry asks again.
    pub fn finish(self) -> Result<Value, AgentError> {
        let (Some(mut message), true) = (self.message, self.stopped) else {
            return Err(AgentError::new(
                ErrorKind::Transport,
                "the stream ended before the message",
            ));
        };
        message["content"] =
            Value::Array(self.blocks.into_iter().filter(|b| !b.is_null()).collect());
        Ok(message)
    }
}

/// The `index` of a content-block event.
fn block_index(event: &Value) -> Result<usize, AgentError> {
    event["index"]
        .as_u64()
        .and_then(|index| usize::try_from(index).ok())
        .filter(|index| *index < 4096)
        .ok_or_else(|| AgentError::new(ErrorKind::Decode, "a content-block event has no index"))
}

/// A raw assistant turn, kept for a replay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawTurn {
    /// The [`sent_digest`] of the messages that went before the turn, as the
    /// request that got it sent them.
    pub sent_before: String,
    /// The blocks of the turn as the API sent them.
    pub blocks: Vec<Value>,
}

impl RawTurn {
    /// The turn as a turn file holds it.
    fn to_json(&self) -> Value {
        json!({"sent_before": self.sent_before, "blocks": self.blocks})
    }

    /// The turn of a turn file. A file of another shape is a miss.
    fn from_json(value: &Value) -> Option<Self> {
        Some(Self {
            sent_before: value["sent_before"].as_str()?.to_owned(),
            blocks: value["blocks"].as_array()?.clone(),
        })
    }
}

/// The raw assistant turns that hold more than text and tool calls.
///
/// The memory keeps the newest turns and drops the oldest first. Within one
/// conversation an older turn comes earlier, so the memory drops thinking
/// from the front of a history. [`request_body`] then drops each later turn
/// that followed the lost one.
#[derive(Debug, Clone)]
struct Turns {
    dir: Option<PathBuf>,
    memory: Recent<String, RawTurn>,
    /// When the model last pruned the turn directory.
    pruned: Arc<Mutex<Option<Instant>>>,
}

impl Default for Turns {
    fn default() -> Self {
        Self::with_cap(KEPT_TURNS)
    }
}

impl Turns {
    /// A store that keeps at most `cap` turns in memory.
    fn with_cap(cap: usize) -> Self {
        Self {
            dir: None,
            memory: Recent::new(cap),
            pruned: Arc::default(),
        }
    }

    fn path(&self, key: &str) -> Option<PathBuf> {
        self.dir.as_ref().map(|dir| dir.join(format!("{key}.json")))
    }

    /// Keep `raw` under `key`, in memory and then on disk.
    ///
    /// # Errors
    ///
    /// Returns why the turn file cannot be written. The memory keeps the
    /// turn anyway.
    fn put(&self, key: String, raw: RawTurn) -> Result<(), String> {
        let bytes = raw.to_json().to_string();
        let path = self.path(&key);
        self.memory.put(key, raw);
        let (Some(dir), Some(path)) = (&self.dir, path) else {
            return Ok(());
        };
        self.prune_if_due(dir);
        std::fs::create_dir_all(dir)
            .map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        crate::turn_store::write_atomic(&path, bytes.as_bytes())
    }

    /// Prune `dir` once a day: on the first write, then each day after.
    fn prune_if_due(&self, dir: &Path) {
        {
            let mut last = self.pruned.lock().unwrap_or_else(PoisonError::into_inner);
            if last.is_some_and(|at| at.elapsed() < PRUNE_EVERY) {
                return;
            }
            *last = Some(Instant::now());
        }
        match crate::turn_store::prune(dir, TURN_FILE_AGE, SystemTime::now()) {
            Ok(0) => {}
            Ok(removed) => tracing::debug!(removed, "pruned old raw turns"),
            Err(error) => tracing::warn!(%error, "cannot prune the old raw turns"),
        }
    }

    fn get(&self, before: &[Value], visible: &[Value]) -> Option<RawTurn> {
        let key = turn_key(before, visible);
        if let Some(raw) = self.memory.get(&key) {
            return Some(raw);
        }
        let bytes = crate::turn_store::read_regular(&self.path(&key)?).ok()??;
        RawTurn::from_json(&serde_json::from_slice(&bytes).ok()?)
    }
}

/// The key of a turn: the hash of the context `before` it, as
/// [`turn_context`] gives it, and of its text and tool-call blocks.
fn turn_key(before: &[Value], visible: &[Value]) -> String {
    crate::turn_store::hashed(&json!([before, visible]).to_string())
}

/// The blocks of a response that go back to the API.
///
/// After a fallback block, a model-internal block before the boundary
/// belongs to the declined attempt, so it does not go back. A text block
/// before the boundary does. The fallback block is an audit marker only.
fn turn_blocks(body: &Value) -> Vec<Value> {
    let blocks: Vec<Value> = body["content"].as_array().cloned().unwrap_or_default();
    let Some(boundary) = blocks.iter().rposition(|b| b["type"] == "fallback") else {
        return blocks;
    };
    blocks[..boundary]
        .iter()
        .filter(|b| b["type"] == "text")
        .chain(&blocks[boundary + 1..])
        .cloned()
        .collect()
}

/// The text and tool-call blocks of `blocks`, as a request sends them.
fn visible(blocks: &[Value]) -> Vec<Value> {
    blocks
        .iter()
        .filter_map(|block| match block["type"].as_str() {
            Some("text") => Some(json!({"type": "text", "text": block["text"].as_str()?})),
            Some("tool_use") => Some(json!({
                "type": "tool_use",
                "id": block["id"].as_str()?,
                "name": block["name"].as_str()?,
                "input": block["input"],
            })),
            _ => None,
        })
        .collect()
}

/// The key and the raw turn of a response that holds more than text and
/// tool calls, such as a thinking block. `None` when nothing needs a replay.
///
/// `before` is the [`turn_context`] of the request that got the response,
/// `model` the model it asked for and `sent` the messages it sent. A body
/// from another model, after a server-side fallback, gives `None`: another
/// model signed its thinking, so it cannot go back to `model`. A dated
/// snapshot of `model` is the same model.
#[must_use]
pub fn replayable(
    before: &[Value],
    body: &Value,
    model: &str,
    sent: &[Value],
) -> Option<(String, RawTurn)> {
    if body["model"]
        .as_str()
        .is_some_and(|served| price::bare(served) != price::bare(model))
    {
        return None;
    }
    let blocks = turn_blocks(body);
    let shown = visible(&blocks);
    (blocks.len() > shown.len()).then(|| {
        let raw = RawTurn {
            sent_before: sent_digest(sent),
            blocks,
        };
        (turn_key(before, &shown), raw)
    })
}

/// The digest of `messages` as a request sends them, raw blocks included.
/// A `cache_control` mark does not count: the API ignores the marks when it
/// checks a signature.
#[must_use]
pub fn sent_digest(messages: &[Value]) -> String {
    let mut chain = Chain::default();
    for message in messages {
        push_message(&mut chain, message);
    }
    chain.digest()
}

/// Add `message` to `chain`, with no cache marks. One JSON object ends
/// where the next begins, so the pieces need no separator.
fn push_message(chain: &mut Chain, message: &Value) {
    let mut unmarked = message.clone();
    if let Some(blocks) = unmarked.get_mut("content").and_then(Value::as_array_mut) {
        for block in blocks {
            if let Some(block) = block.as_object_mut() {
                block.remove("cache_control");
            }
        }
    }
    chain.push(unmarked.to_string().as_bytes());
}

/// What a turn key hashes before a turn: a head, then the messages as
/// the request sends them, before any replay: the [`wire_messages`], with
/// the memory snapshot in its message when it moved there.
///
/// The head holds what the signature of a thinking block binds besides the
/// messages: the system prompt, the tools and `model`. The tools are the
/// bytes of [`wire_tools`], sorted by name, because the signature binds
/// them as a set. `eval` swaps the system prompt, so each prompt keeps its
/// own raw blocks.
///
/// When the memory snapshot goes in a message, the head holds Tier 0 alone
/// and the snapshot counts where the wire puts it. So the keys stay closed
/// under a prefix: a moved snapshot changes the key of each turn after it
/// and of no turn before it (ADR `the-memory-snapshot-follows-the-message`).
#[must_use]
pub fn turn_context(request: &ChatRequest, model: &str) -> Vec<Value> {
    Wire::of(request, model).context(request, model)
}

/// A request as the wire carries it: the system text that stays in the
/// system prompt, and the messages. [`request_body`] and [`turn_context`]
/// both build on it, so the request and the key never disagree.
struct Wire {
    /// The system text parts that the system prompt holds.
    system: Vec<String>,
    /// Whether the memory snapshot left the system prompt for a message.
    moved: bool,
    /// The messages, with the snapshot message at its place when it moved.
    messages: Vec<Value>,
}

impl Wire {
    /// `request` as the wire carries it to `model`.
    ///
    /// A model that takes a system message gets the memory snapshot in a
    /// message after the opening of the op, when the messages have a place
    /// for it. Every other request keeps the snapshot in the system prompt,
    /// as before.
    fn of(request: &ChatRequest, model: &str) -> Self {
        let parts = system_text(request);
        let mut messages = wire_messages(request);
        let text = parts.join("\n\n");
        let (frozen, snapshot) = split_snapshot(&text);
        let slot = (takes_system_messages(model) && !snapshot.is_empty())
            .then(|| snapshot_slot(&messages))
            .flatten();
        let Some(slot) = slot else {
            return Self {
                system: parts.into_iter().map(str::to_owned).collect(),
                moved: false,
                messages,
            };
        };
        messages.insert(slot, json!({"role": "system", "content": snapshot}));
        Self {
            system: (!frozen.is_empty())
                .then(|| frozen.to_owned())
                .into_iter()
                .collect(),
            moved: true,
            messages,
        }
    }

    /// The [`turn_context`] of these messages for `request` to `model`.
    fn context(self, request: &ChatRequest, model: &str) -> Vec<Value> {
        let mut tools = wire_tools(request);
        tools.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
        let head = json!({"system": self.system, "tools": tools, "model": model});
        std::iter::once(head).chain(self.messages).collect()
    }

    /// The system blocks of the request. Tier 0 keeps its breakpoint for
    /// `ttl`. A moved snapshot leaves Tier 0 alone in one block.
    fn system_blocks(&self, ttl: CacheTtl) -> Option<Value> {
        if self.moved {
            prefix_blocks(&self.system.concat(), "", ttl)
        } else {
            let parts: Vec<&str> = self.system.iter().map(String::as_str).collect();
            system_blocks(&parts, ttl)
        }
    }
}

/// Where a system message goes in the wire `messages`: the index to insert
/// it at, or `None` when no place obeys the rules of the API.
///
/// The op opens at the first user message that holds no tool result after
/// the last assistant message with no tool call. With no such answer, the
/// first user message opens it. This is the boundary of the mask of old
/// tool results (ADR `old-tool-results-are-masked`), so the snapshot moves
/// only when the mask moves. The place skips any user message right after
/// the opening, such as a steer or a tool result. So the system message
/// follows a user message, and an assistant message follows it, or nothing
/// does. It is never first.
#[must_use]
pub fn snapshot_slot(messages: &[Value]) -> Option<usize> {
    let is_user = |message: &Value| message["role"] == "user";
    let has = |message: &Value, kind: &str| {
        message["content"]
            .as_array()
            .is_some_and(|blocks| blocks.iter().any(|b| b["type"] == kind))
    };
    let start = messages
        .iter()
        .rposition(|m| m["role"] == "assistant" && !has(m, "tool_use"))
        .map_or(0, |answer| answer + 1);
    let opening = messages
        .iter()
        .enumerate()
        .skip(start)
        .find(|(_, m)| is_user(m) && !has(m, "tool_result"))
        .map(|(index, _)| index)?;
    Some(
        messages[opening..]
            .iter()
            .position(|m| !is_user(m))
            .map_or(messages.len(), |offset| opening + offset),
    )
}

/// The tools of `request` as the API takes them, in their order. A stream
/// adds `eager_input_streaming` to each, a delivery setting that binds
/// nothing.
#[must_use]
pub fn wire_tools(request: &ChatRequest) -> Vec<Value> {
    request
        .tools
        .iter()
        .map(|tool| {
            json!({
                "name": tool.name,
                "description": tool.description,
                "input_schema": tool.input_schema,
            })
        })
        .collect()
}

/// The system prompt of `request`: its system text parts, in order.
fn system_text(request: &ChatRequest) -> Vec<&str> {
    request
        .messages
        .iter()
        .filter(|m| m.role == ChatRole::System)
        .flat_map(|m| &m.content)
        .filter_map(|part| match part {
            ContentPart::Text(text) => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

/// The messages of `request` as the API takes them, with no system message
/// and no raw blocks. So a turn key does not change when a later request
/// replays a turn.
#[must_use]
pub fn wire_messages(request: &ChatRequest) -> Vec<Value> {
    request
        .messages
        .iter()
        .filter(|m| m.role != ChatRole::System)
        .map(|message| {
            // Tool results go back in a user turn.
            let role = if message.role == ChatRole::Assistant {
                "assistant"
            } else {
                "user"
            };
            let content: Vec<Value> = message
                .content
                .iter()
                .map(|part| match part {
                    ContentPart::Text(text) => json!({"type": "text", "text": text}),
                    ContentPart::ToolCall {
                        id,
                        name,
                        arguments,
                    } => json!({"type": "tool_use", "id": id, "name": name, "input": arguments}),
                    ContentPart::ToolResult {
                        tool_call_id,
                        content,
                    } => json!({"type": "tool_result", "tool_use_id": tool_call_id, "content": content}),
                })
                .collect();
            json!({"role": role, "content": content})
        })
        .collect()
}

/// The JSON body of one Messages API request to `model`.
///
/// `replay` returns the raw turn of an assistant turn from the
/// [`turn_context`] before it and its text and tool-call blocks. A raw turn
/// goes back only after the same messages that went before it when it was
/// kept. Tier 0 stays in the cache for `ttl`.
#[must_use]
pub fn request_body(
    request: &ChatRequest,
    model: &str,
    ttl: CacheTtl,
    replay: impl Fn(&[Value], &[Value]) -> Option<RawTurn>,
) -> Value {
    let wire = Wire::of(request, model);
    let system = wire.system_blocks(ttl);
    // The first entry is the head, so a message at `index` of the wire has
    // the context `keyed[..=index]` before it.
    let keyed = wire.context(request, model);
    // The digest of the messages sent so far, one message at a time.
    let mut chain = Chain::default();
    let mut messages = Vec::with_capacity(keyed.len().saturating_sub(1));
    for (index, message) in keyed.iter().enumerate().skip(1) {
        let sent = if message["role"] == "assistant" {
            let shown = message["content"].as_array().cloned().unwrap_or_default();
            replay(&keyed[..index], &shown)
                .filter(|raw| raw.sent_before == chain.digest())
                .map_or_else(
                    || message.clone(),
                    |raw| json!({"role": "assistant", "content": raw.blocks}),
                )
        } else {
            message.clone()
        };
        push_message(&mut chain, &sent);
        messages.push(sent);
    }
    let tools = wire_tools(request);
    // No `temperature`: the current models refuse sampling settings. No
    // `thinking`: the model default is adaptive thinking. The top-level
    // `cache_control` caches the growing transcript for five minutes. A
    // one-hour mark must come before a five-minute one, and the system
    // prompt does.
    let mut body = json!({
        "model": model,
        "max_tokens": request.max_tokens.unwrap_or_else(|| output_cap(model)),
        "messages": messages,
        "cache_control": {"type": "ephemeral"},
    });
    // Another model may not take these settings, so it gets its defaults.
    if model == DEFAULT_MODEL {
        body["output_config"] = json!({"effort": EFFORT});
        body["fallbacks"] = json!("default");
    }
    if let Some(blocks) = system {
        body["system"] = blocks;
    }
    if !tools.is_empty() {
        body["tools"] = json!(tools);
    }
    body
}

/// Map one Messages API response body to a [`ChatResponse`].
///
/// # Errors
///
/// A `refusal` stop is a `Provider` error, so the run fails and says why.
/// A body that is not a message is a `Decode` error.
pub fn parse_response(body: &Value) -> Result<ChatResponse, AgentError> {
    if body["type"] != "message" {
        return Err(AgentError::new(
            ErrorKind::Decode,
            "the response is not a message",
        ));
    }
    let stop_reason = match body["stop_reason"].as_str() {
        Some("end_turn" | "stop_sequence") => StopReason::EndTurn,
        Some("tool_use") => StopReason::ToolUse,
        Some("max_tokens") => StopReason::MaxTokens,
        Some("refusal") => {
            let category = body["stop_details"]["category"]
                .as_str()
                .unwrap_or("unknown");
            return Err(AgentError::new(
                ErrorKind::Provider,
                format!("the model declined the request (category: {category})"),
            ));
        }
        _ => StopReason::Unknown,
    };
    // Thinking and fallback blocks have no `ChatMessage` part. See the
    // module docs.
    let content = visible(&turn_blocks(body))
        .into_iter()
        .filter_map(|block| match block["type"].as_str() {
            Some("text") => Some(ContentPart::Text(block["text"].as_str()?.to_string())),
            Some("tool_use") => Some(ContentPart::ToolCall {
                id: block["id"].as_str()?.to_string(),
                name: block["name"].as_str()?.to_string(),
                arguments: block["input"].clone(),
            }),
            _ => None,
        })
        .collect();
    let count = |key: &str| count(&body["usage"][key]);
    // The adapter counts the whole prompt, cached tokens included.
    let input = count("input_tokens")
        .saturating_add(count("cache_read_input_tokens"))
        .saturating_add(count("cache_creation_input_tokens"));
    let mut usage = TokenUsage::new(input, count("output_tokens"));
    usage.cache_read_tokens = count("cache_read_input_tokens");
    usage.cache_write_tokens = count("cache_creation_input_tokens");
    Ok(ChatResponse {
        content,
        stop_reason,
        usage,
    })
}

#[cfg(test)]
mod tests {

    use autumn_harvest_agent::{ChatMessage, ChatRole, ContentPart, StopReason, ToolDefinition};
    use serde_json::json;

    use super::*;

    fn request() -> ChatRequest {
        ChatRequest {
            messages: vec![
                ChatMessage::text(ChatRole::System, "You are a researcher."),
                ChatMessage::text(ChatRole::User, "Run experiment 1."),
                ChatMessage {
                    role: ChatRole::Assistant,
                    content: vec![
                        ContentPart::Text("Reading.".into()),
                        ContentPart::ToolCall {
                            id: "toolu_1".into(),
                            name: "read_file".into(),
                            arguments: json!({"path": "train.py"}),
                        },
                    ],
                },
                ChatMessage {
                    role: ChatRole::Tool,
                    content: vec![ContentPart::ToolResult {
                        tool_call_id: "toolu_1".into(),
                        content: "DEPTH = 8".into(),
                    }],
                },
            ],
            tools: vec![ToolDefinition {
                name: "read_file".into(),
                description: "Read a file.".into(),
                input_schema: json!({"type": "object"}),
            }],
            max_tokens: None,
            temperature: Some(0.2),
            draw: None,
        }
    }

    /// The body of `request` with the raw turns of `turns`.
    fn replay_body(turns: &Turns, request: &ChatRequest) -> Value {
        request_body(
            request,
            DEFAULT_MODEL,
            CacheTtl::OneHour,
            |before, shown| turns.get(before, shown),
        )
    }

    /// Ask `request` with `turns`, as the model does, and keep the raw turn
    /// of `response`. Return the body that went out.
    fn ask_and_keep(turns: &Turns, request: &ChatRequest, response: &Value) -> Value {
        let sent = replay_body(turns, request);
        let messages = sent["messages"].as_array().unwrap();
        let context = turn_context(request, DEFAULT_MODEL);
        if let Some((key, raw)) = replayable(&context, response, DEFAULT_MODEL, messages) {
            turns.put(key, raw).unwrap();
        }
        sent
    }

    /// Finish `body` as the answer to `request`, as the model does after a
    /// call.
    fn finish(model: &ClaudeModel, request: &ChatRequest, body: &Value) -> ChatResponse {
        model.finish(request, &model.body(request), body).unwrap()
    }

    #[test]
    fn a_request_with_no_cap_asks_for_the_most_that_the_model_takes() {
        assert_eq!(output_cap(DEFAULT_MODEL), MAX_OUTPUT_TOKENS);
        assert_eq!(output_cap("claude-sonnet-5-5"), MAX_OUTPUT_TOKENS);
        assert_eq!(output_cap("claude-haiku-4-5"), 64_000);
        assert_eq!(output_cap("claude-opus-4-1-20250805"), 32_000);
        let body = request_body(&request(), "claude-haiku-4-5", CacheTtl::OneHour, |_, _| {
            None
        });
        assert_eq!(body["max_tokens"], 64_000);
        let mut capped = request();
        capped.max_tokens = Some(512);
        let body = request_body(&capped, DEFAULT_MODEL, CacheTtl::OneHour, |_, _| None);
        assert_eq!(body["max_tokens"], 512);
    }

    #[test]
    fn the_request_body_maps_roles_tools_and_settings() {
        let body = request_body(&request(), DEFAULT_MODEL, CacheTtl::OneHour, |_, _| None);
        assert_eq!(body["model"], DEFAULT_MODEL);
        assert_eq!(body["max_tokens"], MAX_OUTPUT_TOKENS);
        assert_eq!(body["system"][0]["text"], "You are a researcher.");
        assert_eq!(
            body["system"][0]["cache_control"],
            json!({"type": "ephemeral", "ttl": "1h"})
        );
        assert_eq!(body["system"].as_array().unwrap().len(), 1);
        assert_eq!(body["output_config"]["effort"], "high");
        assert_eq!(body["fallbacks"], "default");
        assert_eq!(
            body["cache_control"],
            json!({"type": "ephemeral"}),
            "the transcript keeps the five-minute default"
        );
        // Opus 5.5 refuses sampling settings and a disabled-thinking setting.
        assert!(body.get("temperature").is_none());
        assert!(body.get("thinking").is_none());
        let messages = body["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 3, "the system message is not a message");
        assert_eq!(messages[1]["role"], "assistant");
        assert_eq!(messages[1]["content"][1]["type"], "tool_use");
        assert_eq!(messages[1]["content"][1]["input"]["path"], "train.py");
        assert_eq!(messages[2]["role"], "user");
        assert_eq!(messages[2]["content"][0]["type"], "tool_result");
        assert_eq!(messages[2]["content"][0]["tool_use_id"], "toolu_1");
        assert_eq!(body["tools"][0]["name"], "read_file");
        assert_eq!(body["tools"][0]["input_schema"]["type"], "object");
    }

    #[test]
    fn a_five_minute_ttl_leaves_the_ttl_off_the_mark() {
        let body = request_body(&request(), DEFAULT_MODEL, CacheTtl::FiveMinutes, |_, _| {
            None
        });
        assert_eq!(
            body["system"][0]["cache_control"],
            json!({"type": "ephemeral"})
        );
        assert_eq!(body["cache_control"], json!({"type": "ephemeral"}));
    }

    #[test]
    fn another_model_gets_no_effort_and_no_fallback() {
        let body = request_body(&request(), "claude-haiku-5-5", CacheTtl::OneHour, |_, _| {
            None
        });
        assert!(body.get("output_config").is_none());
        assert!(body.get("fallbacks").is_none());
        assert_eq!(model_id("claude-haiku-5-5"), "claude-haiku-5-5");
        assert!(model_id(DEFAULT_MODEL).contains("effort=high"));
    }

    #[test]
    fn a_thinking_block_goes_back_unchanged_in_the_next_request() {
        let response = json!({
            "type": "message",
            "stop_reason": "tool_use",
            "content": [
                {"type": "thinking", "thinking": "", "signature": "sig"},
                {"type": "text", "text": "Reading."},
                {"type": "tool_use", "id": "toolu_1", "name": "read_file",
                 "input": {"path": "train.py"}}
            ],
            "usage": {"input_tokens": 1, "output_tokens": 1}
        });
        let turns = Turns::default();
        // The request that got the response held the messages before it.
        let mut asked = request();
        asked.messages.truncate(2);
        ask_and_keep(&turns, &asked, &response);
        // The adapter replays the turn as text and a tool call. The request
        // finds the raw turn and sends the thinking block first.
        let body = replay_body(&turns, &request());
        let assistant = &body["messages"][1]["content"];
        assert_eq!(assistant[0]["type"], "thinking");
        assert_eq!(assistant[0]["signature"], "sig");
        assert_eq!(assistant[2]["id"], "toolu_1");
        // A turn with text and tool calls only needs no replay.
        let plain = json!({"type": "message", "content": [{"type": "text", "text": "x"}]});
        assert!(replayable(&[], &plain, DEFAULT_MODEL, &[]).is_none());
    }

    /// Two conversations can end a turn with the same text and different
    /// thinking. Each conversation gets its own thinking block back.
    #[test]
    fn a_turn_with_the_same_text_in_another_conversation_keeps_its_own_block() {
        let turns = Turns::default();
        let conversation = |task: &str| ChatRequest {
            messages: vec![
                ChatMessage::text(ChatRole::System, "You are a researcher."),
                ChatMessage::text(ChatRole::User, task),
            ],
            ..request()
        };
        for (task, signature) in [("Run experiment 1.", "one"), ("Run experiment 2.", "two")] {
            let response = json!({
                "type": "message",
                "stop_reason": "end_turn",
                "content": [
                    {"type": "thinking", "thinking": "", "signature": signature},
                    {"type": "text", "text": "Done."}
                ],
                "usage": {"input_tokens": 1, "output_tokens": 1}
            });
            ask_and_keep(&turns, &conversation(task), &response);
        }
        for (task, signature) in [("Run experiment 1.", "one"), ("Run experiment 2.", "two")] {
            let mut next = conversation(task);
            next.messages
                .push(ChatMessage::text(ChatRole::Assistant, "Done."));
            next.messages
                .push(ChatMessage::text(ChatRole::User, "And now?"));
            let body = replay_body(&turns, &next);
            assert_eq!(body["messages"][1]["content"][0]["signature"], signature);
        }
    }

    /// `eval` asks again under a candidate `program.md`, with the same
    /// messages. Each system prompt gets its own thinking block back.
    #[test]
    fn a_turn_under_another_system_prompt_keeps_its_own_block() {
        let turns = Turns::default();
        let conversation = |system: &str| ChatRequest {
            messages: vec![
                ChatMessage::text(ChatRole::System, system),
                ChatMessage::text(ChatRole::User, "Run experiment 1."),
            ],
            ..request()
        };
        let prompts = [("Program A.", "a"), ("Program B.", "b")];
        for (system, signature) in prompts {
            let response = json!({
                "type": "message",
                "stop_reason": "end_turn",
                "content": [
                    {"type": "thinking", "thinking": "", "signature": signature},
                    {"type": "text", "text": "Done."}
                ],
                "usage": {"input_tokens": 1, "output_tokens": 1}
            });
            ask_and_keep(&turns, &conversation(system), &response);
        }
        for (system, signature) in prompts {
            let mut next = conversation(system);
            next.messages
                .push(ChatMessage::text(ChatRole::Assistant, "Done."));
            next.messages
                .push(ChatMessage::text(ChatRole::User, "And now?"));
            let body = replay_body(&turns, &next);
            assert_eq!(body["messages"][1]["content"][0]["signature"], signature);
        }
    }

    #[test]
    fn a_turn_survives_in_the_turn_directory() {
        let dir = tempfile::tempdir().unwrap();
        let turns = Turns {
            dir: Some(dir.path().to_path_buf()),
            ..Turns::default()
        };
        let raw = RawTurn {
            sent_before: sent_digest(&[]),
            blocks: vec![json!({"type": "thinking", "thinking": "", "signature": "s"})],
        };
        let shown = vec![json!({"type": "text", "text": "a"})];
        turns.put(turn_key(&[], &shown), raw.clone()).unwrap();
        let restarted = Turns {
            dir: Some(dir.path().to_path_buf()),
            ..Turns::default()
        };
        assert_eq!(restarted.get(&[], &shown), Some(raw));
    }

    #[test]
    fn blocks_before_a_fallback_boundary_keep_only_their_text() {
        let body = json!({"content": [
            {"type": "thinking", "thinking": "", "signature": "declined"},
            {"type": "text", "text": "partial"},
            {"type": "fallback"},
            {"type": "thinking", "thinking": "", "signature": "kept"},
            {"type": "text", "text": "answer"}
        ]});
        let blocks = turn_blocks(&body);
        let types: Vec<&str> = blocks.iter().filter_map(|b| b["type"].as_str()).collect();
        assert_eq!(types, ["text", "thinking", "text"]);
        assert_eq!(blocks[1]["signature"], "kept");
    }

    #[test]
    fn the_key_stays_out_of_debug_output() {
        let model = ClaudeModel::new("sk-ant-secret");
        let shown = format!("{model:?}");
        assert!(!shown.contains("sk-ant-secret"), "{shown}");
        assert!(shown.contains("redacted"));
    }

    #[test]
    fn a_tool_use_response_maps_to_calls_and_usage() {
        let body = json!({
            "type": "message",
            "role": "assistant",
            "model": "claude-opus-5-5",
            "stop_reason": "tool_use",
            "content": [
                {"type": "thinking", "thinking": "", "signature": "sig"},
                {"type": "text", "text": "Editing."},
                {"type": "tool_use", "id": "toolu_2", "name": "edit_train",
                 "input": {"old": "a", "new": "b"}}
            ],
            "usage": {"input_tokens": 100, "output_tokens": 20,
                      "cache_read_input_tokens": 30, "cache_creation_input_tokens": 5}
        });
        let response = parse_response(&body).unwrap();
        assert_eq!(response.stop_reason, StopReason::ToolUse);
        assert_eq!(
            response.content.len(),
            2,
            "thinking is not a ChatMessage part"
        );
        assert!(matches!(&response.content[1],
            ContentPart::ToolCall { name, .. } if name == "edit_train"));
        // The adapter counts the whole prompt in `input_tokens`.
        assert_eq!(response.usage.input_tokens, 135);
        assert_eq!(response.usage.output_tokens, 20);
    }

    #[test]
    fn stop_reasons_map_and_a_refusal_is_an_error() {
        let body = |stop: &str| {
            json!({"type": "message", "stop_reason": stop,
                   "content": [{"type": "text", "text": "x"}],
                   "usage": {"input_tokens": 1, "output_tokens": 1}})
        };
        assert_eq!(
            parse_response(&body("end_turn")).unwrap().stop_reason,
            StopReason::EndTurn
        );
        assert_eq!(
            parse_response(&body("max_tokens")).unwrap().stop_reason,
            StopReason::MaxTokens
        );
        assert_eq!(
            parse_response(&body("pause_turn")).unwrap().stop_reason,
            StopReason::Unknown
        );
        let refused = parse_response(&body("refusal")).unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::Provider);
        let junk = parse_response(&json!({"type": "error"})).unwrap_err();
        assert_eq!(junk.kind(), ErrorKind::Decode);
    }

    /// One SSE event with `data`.
    fn sse(data: &Value) -> String {
        format!("event: x\ndata: {data}\n\n")
    }

    fn streamed(events: &[Value]) -> Result<(Value, Vec<String>), AgentError> {
        streamed_in(events, 7)
    }

    /// Stream `events` in network chunks of `size` bytes.
    fn streamed_in(events: &[Value], size: usize) -> Result<(Value, Vec<String>), AgentError> {
        let wire: String = events.iter().map(sse).collect();
        let mut frames = SseFrames::default();
        let mut stream = StreamAssembler::default();
        let seen = Mutex::new(Vec::new());
        let on_delta = |piece: &str| seen.lock().unwrap().push(piece.to_owned());
        // Split the wire in odd places, as a network does.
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

    fn start() -> Value {
        json!({"type": "message_start", "message": {"type": "message", "role": "assistant",
            "content": [], "stop_reason": null, "usage": {"input_tokens": 40, "output_tokens": 1}}})
    }

    #[test]
    fn a_stream_builds_the_message_of_a_plain_response() {
        let (body, deltas) = streamed(&[
            start(),
            json!({"type": "content_block_start", "index": 0,
                   "content_block": {"type": "thinking", "thinking": "", "signature": ""}}),
            json!({"type": "content_block_delta", "index": 0,
                   "delta": {"type": "signature_delta", "signature": "sig"}}),
            json!({"type": "content_block_stop", "index": 0}),
            json!({"type": "content_block_start", "index": 1,
                   "content_block": {"type": "text", "text": ""}}),
            json!({"type": "content_block_delta", "index": 1,
                   "delta": {"type": "text_delta", "text": "Hel"}}),
            json!({"type": "ping"}),
            json!({"type": "content_block_delta", "index": 1,
                   "delta": {"type": "text_delta", "text": "lo"}}),
            json!({"type": "content_block_stop", "index": 1}),
            json!({"type": "content_block_start", "index": 2,
                   "content_block": {"type": "tool_use", "id": "toolu_1", "name": "search",
                                     "input": {}}}),
            json!({"type": "content_block_delta", "index": 2,
                   "delta": {"type": "input_json_delta", "partial_json": "{\"q\": \"a"}}),
            json!({"type": "content_block_delta", "index": 2,
                   "delta": {"type": "input_json_delta", "partial_json": "b\"}"}}),
            json!({"type": "content_block_stop", "index": 2}),
            json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"},
                   "usage": {"output_tokens": 12}}),
            json!({"type": "message_stop"}),
        ])
        .unwrap();
        let text: Vec<&String> = deltas.iter().filter(|d| !d.is_empty()).collect();
        assert_eq!(text, ["Hel", "lo"]);
        let response = parse_response(&body).unwrap();
        assert_eq!(response.stop_reason, StopReason::ToolUse);
        assert_eq!(response.content[0], ContentPart::Text("Hello".into()));
        assert!(matches!(&response.content[1],
            ContentPart::ToolCall { arguments, .. } if arguments["q"] == "ab"));
        assert_eq!(
            (response.usage.input_tokens, response.usage.output_tokens),
            (40, 12)
        );
        // The thinking block keeps its signature for the replay.
        let (_, raw) = replayable(&[], &body, DEFAULT_MODEL, &[]).unwrap();
        assert_eq!(raw.blocks[0]["signature"], "sig");
    }

    #[test]
    fn a_stream_that_breaks_off_or_fails_is_an_error() {
        let early = streamed(&[start()]).unwrap_err();
        assert_eq!(early.kind(), ErrorKind::Transport);
        let overloaded = streamed(&[
            start(),
            json!({"type": "error", "error": {"type": "overloaded_error", "message": "busy"}}),
        ])
        .unwrap_err();
        assert_eq!(overloaded.kind(), ErrorKind::Unavailable);
        let bad_input = streamed(&[
            start(),
            json!({"type": "content_block_start", "index": 0,
                   "content_block": {"type": "tool_use", "id": "t", "name": "n", "input": {}}}),
            json!({"type": "content_block_delta", "index": 0,
                   "delta": {"type": "input_json_delta", "partial_json": "{\"q\": "}}),
            json!({"type": "content_block_stop", "index": 0}),
        ])
        .unwrap_err();
        assert_eq!(bad_input.kind(), ErrorKind::Decode);
        let orphan = streamed(&[
            start(),
            json!({"type": "content_block_delta", "index": 3,
                   "delta": {"type": "text_delta", "text": "x"}}),
        ])
        .unwrap_err();
        assert_eq!(orphan.kind(), ErrorKind::Decode);
    }

    #[test]
    fn a_streamed_request_asks_for_eager_tool_input() {
        let body = streaming_body(request_body(
            &request(),
            DEFAULT_MODEL,
            CacheTtl::OneHour,
            |_, _| None,
        ));
        assert_eq!(body["stream"], true);
        assert_eq!(body["tools"][0]["eager_input_streaming"], true);
        assert_eq!(API_VERSION, "2026-10-21");
    }

    #[test]
    fn a_character_split_across_chunks_stays_whole() {
        let text = "h\u{e9}llo \u{1f642}";
        let events = [
            start(),
            json!({"type": "content_block_start", "index": 0,
                   "content_block": {"type": "text", "text": ""}}),
            json!({"type": "content_block_delta", "index": 0,
                   "delta": {"type": "text_delta", "text": text}}),
            json!({"type": "content_block_stop", "index": 0}),
            json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}}),
            json!({"type": "message_stop"}),
        ];
        // One byte per chunk splits each character of more than one byte.
        let (body, deltas) = streamed_in(&events, 1).unwrap();
        assert_eq!(deltas.concat(), text);
        assert_eq!(body["content"][0]["text"], text);
    }

    #[test]
    fn every_event_that_is_not_text_passes_an_empty_piece() {
        let (_, deltas) = streamed(&[
            start(),
            json!({"type": "content_block_start", "index": 0,
                   "content_block": {"type": "text", "text": ""}}),
            json!({"type": "content_block_delta", "index": 0,
                   "delta": {"type": "text_delta", "text": "a"}}),
            json!({"type": "content_block_stop", "index": 0}),
            json!({"type": "content_block_start", "index": 1,
                   "content_block": {"type": "thinking", "thinking": "", "signature": ""}}),
            json!({"type": "content_block_delta", "index": 1,
                   "delta": {"type": "thinking_delta", "thinking": "hm"}}),
            json!({"type": "ping"}),
            json!({"type": "content_block_stop", "index": 1}),
            json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}}),
            json!({"type": "message_stop"}),
        ])
        .unwrap();
        // The harness sends the text that waits at each empty piece.
        assert_eq!(deltas, ["", "", "a", "", "", "", "", "", "", ""]);
    }

    /// An Opus 5.5 answer with each kind of token: 2000 uncached, 25000
    /// read, 3000 written for five minutes and 8000 for an hour.
    fn priced_body() -> Value {
        json!({
            "type": "message",
            "id": "msg_priced",
            "model": "claude-opus-5-5",
            "stop_reason": "end_turn",
            "content": [{"type": "text", "text": "Done."}],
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

    #[test]
    fn the_split_of_cache_writes_is_read_from_the_usage() {
        let body = priced_body();
        assert_eq!(
            cache_writes(&body),
            CacheWrites {
                five_minutes: 3_000,
                one_hour: 8_000,
            }
        );
        // The totals stay in the usage as before.
        let usage = parse_response(&body).unwrap().usage;
        assert_eq!(usage.input_tokens, 38_000);
        assert_eq!(usage.cache_read_tokens, 25_000);
        assert_eq!(usage.cache_write_tokens, 11_000);
        // With no split, each write is a five-minute write.
        let mut plain = body;
        plain["usage"]
            .as_object_mut()
            .unwrap()
            .remove("cache_creation");
        assert_eq!(
            cache_writes(&plain),
            CacheWrites {
                five_minutes: 11_000,
                one_hour: 0,
            }
        );
        assert_eq!(cache_writes(&json!({})), CacheWrites::default());
    }

    #[test]
    fn a_call_is_priced_with_its_exact_cache_writes() {
        let model = ClaudeModel::new("sk-test");
        let clone = model.clone();
        let usage = finish(&model, &request(), &priced_body()).usage;
        // 8000 + 5000 + 15000 + 64000 + 20000 micro dollars.
        assert_eq!(model.cost_usd_micros(&usage), Some(112_000));
        // A usage the model did not answer prices every write at the
        // five-minute rate.
        let other = TokenUsage {
            output_tokens: 999,
            ..usage
        };
        assert_eq!(
            model.cost_usd_micros(&other),
            Some(8_000 + 5_000 + 55_000 + 19_980)
        );
        // A clone shares what the model kept.
        assert_eq!(clone.cost_usd_micros(&usage), Some(112_000));
    }

    #[test]
    fn the_default_model_is_priced_though_its_id_names_its_settings() {
        let model = ClaudeModel::new("sk-test");
        assert!(model.model_id().unwrap().contains("+effort="));
        assert_eq!(
            model.cost_usd_micros(&TokenUsage::new(1_000, 1_000)),
            Some(4_000 + 20_000)
        );
    }

    #[test]
    fn a_model_the_table_does_not_know_has_no_price() {
        let model = ClaudeModel::new("sk-test").model("claude-haiku-9");
        assert_eq!(model.cost_usd_micros(&TokenUsage::new(1, 1)), None);
        let mut body = priced_body();
        body["model"] = json!("claude-haiku-9");
        let usage = finish(&model, &request(), &body).usage;
        assert_eq!(model.cost_usd_micros(&usage), None);
    }

    #[test]
    fn a_fallback_to_another_model_is_priced_at_the_rates_of_that_model() {
        let model = ClaudeModel::new("sk-test");
        let mut body = priced_body();
        body["model"] = json!("claude-sonnet-5-5");
        let usage = finish(&model, &request(), &body).usage;
        // Half the Opus rates: 4000 + 2500 + 7500 + 32000 + 10000.
        assert_eq!(model.cost_usd_micros(&usage), Some(56_000));
        // A model the table does not know leaves the call unpriced, not
        // priced at the rates of the model that was asked.
        body["model"] = json!("claude-unknown-1");
        body["usage"]["output_tokens"] = json!(7);
        let usage = finish(&model, &request(), &body).usage;
        assert_eq!(model.cost_usd_micros(&usage), None);
    }

    /// A conversation of one user message.
    fn first_turn() -> ChatRequest {
        ChatRequest {
            messages: vec![
                ChatMessage::text(ChatRole::System, "You are a researcher."),
                ChatMessage::text(ChatRole::User, "Run experiment 1."),
            ],
            ..request()
        }
    }

    #[test]
    fn the_first_turn_asks_for_diagnostics_with_no_previous_message() {
        let model = ClaudeModel::new("sk-test");
        let body = model.body(&first_turn());
        assert_eq!(body["diagnostics"], json!({"previous_message_id": null}));
    }

    #[test]
    fn the_next_step_names_the_response_of_the_newest_assistant_turn() {
        let model = ClaudeModel::new("sk-test");
        // A plain answer with no thinking block keeps its id too.
        let answer = json!({
            "type": "message",
            "id": "msg_1",
            "stop_reason": "end_turn",
            "content": [{"type": "text", "text": "Done."}],
            "usage": {"input_tokens": 1, "output_tokens": 1}
        });
        finish(&model, &first_turn(), &answer);
        let mut next = first_turn();
        next.messages
            .push(ChatMessage::text(ChatRole::Assistant, "Done."));
        next.messages
            .push(ChatMessage::text(ChatRole::User, "And now?"));
        let body = model.body(&next);
        assert_eq!(body["diagnostics"]["previous_message_id"], "msg_1");
        // Another conversation with the same answer text finds no id.
        let mut other = next.clone();
        other.messages[1] = ChatMessage::text(ChatRole::User, "Run experiment 2.");
        assert_eq!(
            model.body(&other)["diagnostics"]["previous_message_id"],
            Value::Null
        );
    }

    #[test]
    fn a_proxy_endpoint_gets_no_diagnostics_unless_asked() {
        let proxy = ClaudeModel::new("sk-test").endpoint("http://127.0.0.1:1/v1/messages");
        assert!(proxy.body(&first_turn()).get("diagnostics").is_none());
        let forced = ClaudeModel::new("sk-test")
            .endpoint("http://127.0.0.1:1/v1/messages")
            .diagnostics(true);
        assert!(forced.body(&first_turn()).get("diagnostics").is_some());
        let off = ClaudeModel::new("sk-test").diagnostics(false);
        assert!(off.body(&first_turn()).get("diagnostics").is_none());
    }

    #[test]
    fn the_miss_reason_is_read_from_the_body() {
        let miss = |reason: Value| json!({"diagnostics": {"cache_miss_reason": reason}});
        let changed = miss(json!({"type": "messages_changed", "cache_missed_input_tokens": 900}));
        assert_eq!(cache_miss_reason(&changed), Some("messages_changed"));
        assert_eq!(
            cache_miss_reason(&miss(json!({"type": "system_changed"}))),
            Some("system_changed")
        );
        for silent in ["previous_message_not_found", "unavailable"] {
            assert_eq!(cache_miss_reason(&miss(json!({"type": silent}))), None);
        }
        assert_eq!(cache_miss_reason(&miss(Value::Null)), None);
        assert_eq!(cache_miss_reason(&json!({"diagnostics": null})), None);
        assert_eq!(cache_miss_reason(&json!({})), None);
    }

    #[test]
    fn the_miss_reason_is_read_from_the_start_of_a_stream() {
        let (body, _) = streamed(&[
            json!({"type": "message_start", "message": {"type": "message", "role": "assistant",
                "id": "msg_s", "content": [], "stop_reason": null,
                "usage": {"input_tokens": 40, "output_tokens": 1},
                "diagnostics": {"cache_miss_reason":
                    {"type": "tools_changed", "cache_missed_input_tokens": 40}}}}),
            json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}}),
            json!({"type": "message_stop"}),
        ])
        .unwrap();
        assert_eq!(cache_miss_reason(&body), Some("tools_changed"));
        assert_eq!(body["id"], "msg_s");
    }

    #[test]
    fn a_timeout_a_conflict_a_rate_limit_or_a_server_fault_retries() {
        assert_eq!(error_kind(429), ErrorKind::RateLimited);
        assert_eq!(error_kind(529), ErrorKind::Unavailable);
        assert_eq!(error_kind(500), ErrorKind::Unavailable);
        assert_eq!(error_kind(401), ErrorKind::Authentication);
        assert_eq!(error_kind(400), ErrorKind::Provider);
        assert_eq!(error_kind(408), ErrorKind::Unavailable);
        assert_eq!(error_kind(409), ErrorKind::Unavailable);
        assert!(error_kind(503).is_retryable());
        assert!(!error_kind(400).is_retryable());
    }

    // The turn key binds what the signature binds (ADR
    // `the-turn-key-binds-tools-and-model`).

    /// A conversation of `answers` exchanges under the tools of
    /// [`request`]. Exchange `n` is the answer `answer n` and the user
    /// message `next n`.
    fn talk(answers: usize) -> ChatRequest {
        let mut talk = first_turn();
        for n in 0..answers {
            talk.messages.push(ChatMessage::text(
                ChatRole::Assistant,
                format!("answer {n}"),
            ));
            talk.messages
                .push(ChatMessage::text(ChatRole::User, format!("next {n}")));
        }
        talk
    }

    /// An answer of `model` with a thinking block signed `signature` and the
    /// text `text`.
    fn thought(signature: &str, text: &str, model: &str) -> Value {
        json!({
            "type": "message",
            "model": model,
            "stop_reason": "end_turn",
            "content": [
                {"type": "thinking", "thinking": "", "signature": signature},
                {"type": "text", "text": text}
            ],
            "usage": {"input_tokens": 1, "output_tokens": 1}
        })
    }

    /// Whether each assistant message of `body` sends a thinking block.
    fn replayed(body: &Value) -> Vec<bool> {
        body["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["role"] == "assistant")
            .map(|m| m["content"][0]["type"] == "thinking")
            .collect()
    }

    /// Keep `n` thinking turns of [`talk`] in `turns`. Return their keys.
    fn keep_turns(turns: &Turns, n: usize) -> Vec<String> {
        (0..n)
            .map(|j| {
                let answer = thought(&format!("sig {j}"), &format!("answer {j}"), DEFAULT_MODEL);
                ask_and_keep(turns, &talk(j), &answer);
                newest_turn_key(&talk(j + 1), DEFAULT_MODEL).unwrap()
            })
            .collect()
    }

    fn tool(name: &str, description: &str) -> ToolDefinition {
        ToolDefinition {
            name: name.into(),
            description: description.into(),
            input_schema: json!({"type": "object"}),
        }
    }

    #[test]
    fn changing_the_tools_or_the_model_drops_every_replayed_turn() {
        let turns = Turns::default();
        keep_turns(&turns, 2);
        let next = talk(2);
        assert_eq!(replayed(&replay_body(&turns, &next)), [true, true]);
        let mut more = next.clone();
        more.tools.push(tool("write_file", "Write a file."));
        assert_eq!(replayed(&replay_body(&turns, &more)), [false, false]);
        let mut described = next.clone();
        described.tools[0].description = "Read one file.".into();
        assert_eq!(replayed(&replay_body(&turns, &described)), [false, false]);
        let other = request_body(&next, "claude-sonnet-5-5", CacheTtl::OneHour, |b, v| {
            turns.get(b, v)
        });
        assert_eq!(replayed(&other), [false, false]);
    }

    #[test]
    fn the_same_tools_in_another_order_keep_the_key() {
        let turns = Turns::default();
        let with_tools = |names: [&str; 2]| {
            let mut talk = talk(1);
            talk.tools = names.iter().map(|name| tool(name, "A tool.")).collect();
            talk
        };
        let answer = thought("sig", "answer 0", DEFAULT_MODEL);
        let mut first = with_tools(["search", "read_file"]);
        first.messages.truncate(2);
        ask_and_keep(&turns, &first, &answer);
        let forward = with_tools(["search", "read_file"]);
        let backward = with_tools(["read_file", "search"]);
        assert_eq!(
            turn_context(&forward, DEFAULT_MODEL)[0],
            turn_context(&backward, DEFAULT_MODEL)[0]
        );
        assert_eq!(
            newest_turn_key(&forward, DEFAULT_MODEL),
            newest_turn_key(&backward, DEFAULT_MODEL)
        );
        assert_eq!(replayed(&replay_body(&turns, &backward)), [true]);
    }

    #[test]
    fn the_key_hashes_the_tools_as_sent() {
        let mut asked = talk(1);
        asked.tools = vec![
            tool("search", "Search the web."),
            tool("read_file", "Read a file."),
        ];
        let head = &turn_context(&asked, DEFAULT_MODEL)[0];
        assert_eq!(head["system"], json!(["You are a researcher."]));
        assert_eq!(head["model"], DEFAULT_MODEL);
        // The head holds the tools of the body, sorted by name.
        let sent = streaming_body(replay_body(&Turns::default(), &asked));
        let mut tools = sent["tools"].as_array().unwrap().clone();
        for tool in &mut tools {
            assert_eq!(tool["eager_input_streaming"], true);
            tool.as_object_mut()
                .unwrap()
                .remove("eager_input_streaming");
        }
        tools.reverse();
        assert_eq!(head["tools"], json!(tools));
        assert_eq!(wire_tools(&asked), sent_tools(&asked));
        // Each part of a tool changes the key.
        let key = newest_turn_key(&asked, DEFAULT_MODEL);
        let mut schema = asked.clone();
        schema.tools[1].input_schema = json!({"type": "object", "required": ["path"]});
        assert_ne!(newest_turn_key(&schema, DEFAULT_MODEL), key);
        let mut renamed = asked.clone();
        renamed.tools[1].name = "open_file".into();
        assert_ne!(newest_turn_key(&renamed, DEFAULT_MODEL), key);
        assert_ne!(newest_turn_key(&asked, "claude-opus-5"), key);
    }

    /// The tools of the plain body of `request`.
    fn sent_tools(request: &ChatRequest) -> Vec<Value> {
        replay_body(&Turns::default(), request)["tools"]
            .as_array()
            .unwrap()
            .clone()
    }

    #[test]
    fn a_fallback_answer_keeps_nothing_replayable() {
        let mut answer = thought("other", "answer 0", "claude-sonnet-5-5");
        answer["stop_reason"] = json!("tool_use");
        answer["content"].as_array_mut().unwrap().push(json!({
            "type": "tool_use", "id": "toolu_9", "name": "read_file", "input": {"path": "a"}
        }));
        let context = turn_context(&first_turn(), DEFAULT_MODEL);
        assert!(replayable(&context, &answer, DEFAULT_MODEL, &[]).is_none());
        // The text and the tool call still map.
        let response = parse_response(&answer).unwrap();
        assert_eq!(response.content.len(), 2);
        assert_eq!(response.stop_reason, StopReason::ToolUse);
        // A dated snapshot of the model asked for is the same model.
        answer["model"] = json!("claude-opus-5-5-20261101");
        assert!(replayable(&context, &answer, DEFAULT_MODEL, &[]).is_some());
        // The model keeps no raw turn of a fallback answer.
        let model = ClaudeModel::new("sk-test");
        finish(
            &model,
            &talk(0),
            &thought("other", "answer 0", "claude-sonnet-5-5"),
        );
        assert_eq!(replayed(&model.body(&talk(1))), [false]);
        finish(&model, &talk(0), &thought("own", "answer 0", DEFAULT_MODEL));
        assert_eq!(replayed(&model.body(&talk(1))), [true]);
    }

    #[test]
    fn a_turn_dir_that_cannot_be_written_does_not_fail_the_call() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a-file");
        std::fs::write(&file, b"x").unwrap();
        let model = ClaudeModel::new("sk-test").turn_dir(file.join("turns"));
        let sent = model.body(&talk(0));
        let answer = thought("sig", "answer 0", DEFAULT_MODEL);
        assert!(model.finish(&talk(0), &sent, &answer).is_ok());
        // The memory keeps the turn.
        assert_eq!(replayed(&model.body(&talk(1))), [true]);
    }

    #[test]
    fn the_memory_drops_the_oldest_turn_first() {
        let turns = Turns::with_cap(2);
        let shown = |n: u8| vec![json!({"type": "text", "text": n.to_string()})];
        let raw = RawTurn {
            sent_before: sent_digest(&[]),
            blocks: vec![json!({"type": "thinking"})],
        };
        for n in 0..3 {
            turns.put(turn_key(&[], &shown(n)), raw.clone()).unwrap();
        }
        assert_eq!(turns.get(&[], &shown(0)), None);
        assert_eq!(turns.get(&[], &shown(1)), Some(raw.clone()));
        assert_eq!(turns.get(&[], &shown(2)), Some(raw));
        // The oldest turns of a conversation go first, so the rest replay.
        let turns = Turns::with_cap(2);
        keep_turns(&turns, 3);
        assert_eq!(
            replayed(&replay_body(&turns, &talk(3))),
            [false, false, false]
        );
        let turns = Turns::with_cap(3);
        keep_turns(&turns, 3);
        assert_eq!(replayed(&replay_body(&turns, &talk(3))), [true, true, true]);
    }

    #[test]
    fn a_turn_replays_only_after_the_messages_it_followed() {
        let lose = |lost: usize| {
            let turns = Turns::default();
            let keys = keep_turns(&turns, 3);
            turns.memory.remove(&keys[lost]);
            replayed(&replay_body(&turns, &talk(3)))
        };
        // A lost turn drops every turn after it, never one in the middle.
        assert_eq!(lose(0), [false, false, false]);
        assert_eq!(lose(1), [true, false, false]);
        assert_eq!(lose(2), [true, true, false]);
    }

    #[test]
    fn a_cache_mark_does_not_change_the_sent_digest() {
        let plain = [json!({"role": "user", "content": [{"type": "text", "text": "a"}]})];
        let marked = [json!({"role": "user", "content": [
            {"type": "text", "text": "a", "cache_control": {"type": "ephemeral"}}
        ]})];
        assert_eq!(sent_digest(&plain), sent_digest(&marked));
        let other = [json!({"role": "user", "content": [{"type": "text", "text": "b"}]})];
        assert_ne!(sent_digest(&plain), sent_digest(&other));
    }

    #[test]
    fn a_turn_file_of_the_old_shape_is_a_miss() {
        let dir = tempfile::tempdir().unwrap();
        let turns = Turns {
            dir: Some(dir.path().to_path_buf()),
            ..Turns::default()
        };
        let shown = vec![json!({"type": "text", "text": "a"})];
        let key = turn_key(&[], &shown);
        let old = json!([{"type": "thinking", "thinking": "", "signature": "s"}]);
        std::fs::write(dir.path().join(format!("{key}.json")), old.to_string()).unwrap();
        assert_eq!(turns.get(&[], &shown), None);
    }

    #[test]
    fn a_write_prunes_the_old_turn_files_once_a_day() {
        let dir = tempfile::tempdir().unwrap();
        let turns = Turns {
            dir: Some(dir.path().to_path_buf()),
            ..Turns::default()
        };
        let age = TURN_FILE_AGE + Duration::from_secs(60);
        let old = |name: &str| {
            let file = std::fs::File::create(dir.path().join(name)).unwrap();
            file.set_modified(SystemTime::now() - age).unwrap();
        };
        old("stale.json");
        let raw = RawTurn {
            sent_before: sent_digest(&[]),
            blocks: Vec::new(),
        };
        turns.put("a".into(), raw.clone()).unwrap();
        assert!(!dir.path().join("stale.json").exists());
        assert!(dir.path().join("a.json").exists());
        // The next prune waits a day.
        old("later.json");
        turns.put("b".into(), raw).unwrap();
        assert!(dir.path().join("later.json").exists());
    }

    /// A memory snapshot as the engine renders it, with the head of
    /// `access` and one entry.
    fn memory(access: autumn_harvest_agent::memory::SnapshotAccess, entry: &str) -> String {
        let mut block = autumn_harvest_agent::MemoryBlock::defaults().remove(0);
        block.entries.push(entry.to_owned());
        autumn_harvest_agent::memory::render_snapshot(&[block], access)
    }

    /// The Tier 0 of [`remembering`].
    const TIER_0: &str = "You are littleguy.\n\n## Skills\n\n- `x`: Do x.";

    /// A request with the engine system prompt that ends in `snapshot`, and
    /// `history` after it.
    fn remembering(snapshot: &str, history: Vec<ChatMessage>) -> ChatRequest {
        let mut messages = vec![ChatMessage::text(
            ChatRole::System,
            format!("{TIER_0}\n\n{snapshot}"),
        )];
        messages.extend(history);
        ChatRequest {
            messages,
            ..request()
        }
    }

    fn user(text: &str) -> ChatMessage {
        ChatMessage::text(ChatRole::User, text)
    }

    fn answer(text: &str) -> ChatMessage {
        ChatMessage::text(ChatRole::Assistant, text)
    }

    /// An assistant message that calls `name` with the call id `id`, and
    /// the result of the call.
    fn round(id: &str, name: &str) -> [ChatMessage; 2] {
        [
            ChatMessage {
                role: ChatRole::Assistant,
                content: vec![ContentPart::ToolCall {
                    id: id.into(),
                    name: name.into(),
                    arguments: json!({}),
                }],
            },
            ChatMessage {
                role: ChatRole::Tool,
                content: vec![ContentPart::ToolResult {
                    tool_call_id: id.into(),
                    content: "ok".into(),
                }],
            },
        ]
    }

    /// The plain body of `request` to `model`.
    fn plain(request: &ChatRequest, model: &str) -> Value {
        request_body(request, model, CacheTtl::OneHour, |_, _| None)
    }

    /// The messages of `body`.
    fn sent(body: &Value) -> Vec<Value> {
        body["messages"].as_array().unwrap().clone()
    }

    /// The index of the snapshot message of `body`, if any.
    fn snapshot_at(body: &Value) -> Option<usize> {
        sent(body).iter().position(|m| m["role"] == "system")
    }

    /// `value` with each `cache_control` mark removed.
    fn unmarked(value: &Value) -> Value {
        match value {
            Value::Object(map) => Value::Object(
                map.iter()
                    .filter(|(key, _)| *key != "cache_control")
                    .map(|(key, value)| (key.clone(), unmarked(value)))
                    .collect(),
            ),
            Value::Array(items) => Value::Array(items.iter().map(unmarked).collect()),
            other => other.clone(),
        }
    }

    /// Check the placement rules of the API on a body: at most one
    /// system message, never first, right after a user message, and
    /// followed by an assistant message or last.
    fn assert_placed(body: &Value) {
        let messages = sent(body);
        let at: Vec<usize> = messages
            .iter()
            .enumerate()
            .filter(|(_, m)| m["role"] == "system")
            .map(|(index, _)| index)
            .collect();
        assert!(at.len() <= 1, "{at:?}");
        for index in at {
            assert!(index > 0, "the snapshot is first");
            assert_eq!(messages[index - 1]["role"], "user");
            assert!(
                messages
                    .get(index + 1)
                    .is_none_or(|next| next["role"] == "assistant"),
                "the snapshot is followed by {}",
                messages[index + 1]
            );
        }
    }

    #[test]
    fn the_models_that_take_a_system_message_are_listed() {
        for model in [
            DEFAULT_MODEL,
            "claude-opus-5-5-20261101",
            "claude-opus-5",
            "claude-opus-4-8",
            "claude-fable-5",
            "claude-fable-5-2",
            "claude-mythos-5",
            "claude-mythos-5-1",
            "claude-sonnet-5-5",
            "claude-haiku-5-5",
        ] {
            assert!(takes_system_messages(model), "{model}");
        }
        for model in [
            "claude-sonnet-5",
            "claude-sonnet-5-20260101",
            "claude-opus-4-7",
            "claude-haiku-4-5",
            "claude-fable-50",
            "claude-opus-5-1",
            "gpt-x",
        ] {
            assert!(!takes_system_messages(model), "{model}");
        }
    }

    #[test]
    fn tier_0_alone_goes_in_the_system_prompt_with_the_mark() {
        use autumn_harvest_agent::memory::SnapshotAccess;
        let snapshot = memory(SnapshotAccess::Edit, "Mark likes tea.");
        let body = plain(&remembering(&snapshot, vec![user("Hi.")]), DEFAULT_MODEL);
        assert_eq!(
            body["system"],
            json!([{"type": "text", "text": TIER_0,
                    "cache_control": {"type": "ephemeral", "ttl": "1h"}}])
        );
        assert_eq!(
            sent(&body),
            [
                json!({"role": "user", "content": [{"type": "text", "text": "Hi."}]}),
                json!({"role": "system", "content": snapshot}),
            ],
            "the first op of an empty history ends with the snapshot"
        );
        assert_placed(&body);
    }

    #[test]
    fn the_snapshot_follows_the_opening_of_the_op_and_comes_before_an_answer() {
        use autumn_harvest_agent::memory::SnapshotAccess;
        let snapshot = memory(SnapshotAccess::Edit, "x");
        let [call, result] = round("toolu_1", "read_file");
        let history = vec![user("one"), answer("done one"), user("two"), call, result];
        let body = plain(&remembering(&snapshot, history), DEFAULT_MODEL);
        let messages = sent(&body);
        assert_eq!(snapshot_at(&body), Some(3));
        assert_eq!(messages[2]["content"][0]["text"], "two");
        assert_eq!(messages[3], json!({"role": "system", "content": snapshot}));
        assert_eq!(messages[4]["role"], "assistant");
        assert_eq!(messages.len(), 6);
        assert_placed(&body);
    }

    #[test]
    fn user_messages_right_after_the_opening_go_before_the_snapshot() {
        use autumn_harvest_agent::memory::SnapshotAccess;
        let snapshot = memory(SnapshotAccess::Edit, "x");
        let [call, result] = round("toolu_1", "read_file");
        let history = vec![user("two"), user("a steer"), call, result];
        let body = plain(&remembering(&snapshot, history), DEFAULT_MODEL);
        assert_eq!(snapshot_at(&body), Some(2));
        assert_placed(&body);
        // A steer after the answer of the op is the next opening.
        let history = vec![user("two"), answer("done"), user("a steer")];
        let body = plain(&remembering(&snapshot, history), DEFAULT_MODEL);
        assert_eq!(snapshot_at(&body), Some(3));
        assert_placed(&body);
    }

    #[test]
    fn the_request_and_the_key_carry_the_same_messages() {
        use autumn_harvest_agent::memory::SnapshotAccess;
        let snapshot = memory(SnapshotAccess::Edit, "x");
        let [call, result] = round("toolu_1", "read_file");
        let asked = remembering(&snapshot, vec![user("one"), call, result]);
        let body = plain(&asked, DEFAULT_MODEL);
        let keyed = turn_context(&asked, DEFAULT_MODEL);
        assert_eq!(keyed[1..], sent(&body)[..]);
        // The head holds Tier 0 alone, so the snapshot counts only where
        // the wire puts it.
        assert_eq!(keyed[0]["system"], json!([TIER_0]));
    }

    #[test]
    fn a_memory_edit_between_two_ops_keeps_every_byte_through_the_previous_opening() {
        use autumn_harvest_agent::memory::SnapshotAccess;
        let before = memory(SnapshotAccess::Edit, "before");
        let after = memory(SnapshotAccess::Edit, "after");
        let model = ClaudeModel::new("sk-test");
        let thinks = |text: &str| thought(&format!("sig {text}"), text, DEFAULT_MODEL);
        let calls = |text: &str| {
            let mut body = thinks(text);
            body["stop_reason"] = json!("tool_use");
            body["content"].as_array_mut().unwrap().push(json!({
                "type": "tool_use", "id": "toolu_1", "name": "read_file", "input": {}
            }));
            body
        };
        // Op 0 asks once and answers.
        let op_0 = vec![user("zero")];
        finish(
            &model,
            &remembering(&before, op_0.clone()),
            &thinks("done zero"),
        );
        // Op 1 calls a tool, then answers.
        let mut op_1 = op_0;
        op_1.extend([answer("done zero"), user("one")]);
        let first = remembering(&before, op_1.clone());
        let first_body = model.body(&first);
        finish(&model, &first, &calls("reading"));
        let [mut call, result] = round("toolu_1", "read_file");
        call.content.insert(0, ContentPart::Text("reading".into()));
        op_1.extend([call, result]);
        let second = remembering(&before, op_1.clone());
        // Inside an op the snapshot stays, so the thinking replays.
        assert_eq!(replayed(&model.body(&second)), [false, true]);
        finish(&model, &second, &thinks("done one"));
        // The memory changes, and op 2 starts.
        let mut op_2 = op_1;
        op_2.extend([answer("done one"), user("two")]);
        let next = model.body(&remembering(&after, op_2));
        let opening = 2;
        assert_eq!(sent(&first_body)[opening]["content"][0]["text"], "one");
        assert_eq!(unmarked(&next["system"]), unmarked(&first_body["system"]));
        assert_eq!(next["tools"], first_body["tools"]);
        assert_eq!(
            unmarked(&json!(sent(&next)[..=opening])),
            unmarked(&json!(sent(&first_body)[..=opening]))
        );
        // The thinking after the previous opening drops, all of it.
        assert_eq!(replayed(&next), [false, false, false]);
        assert_eq!(snapshot_at(&next), Some(sent(&next).len() - 1));
        assert_placed(&next);
    }

    #[test]
    fn the_read_head_and_the_edit_head_change_only_the_snapshot_message() {
        use autumn_harvest_agent::memory::SnapshotAccess;
        let edit = memory(SnapshotAccess::Edit, "x");
        let read = memory(SnapshotAccess::Read, "x");
        assert_ne!(edit, read);
        let [call, result] = round("toolu_1", "read_file");
        let history = vec![user("one"), answer("done"), user("tick"), call, result];
        let chat = plain(&remembering(&edit, history.clone()), DEFAULT_MODEL);
        let tick = plain(&remembering(&read, history), DEFAULT_MODEL);
        assert_eq!(chat["system"], tick["system"]);
        let (chat, tick) = (sent(&chat), sent(&tick));
        assert_eq!(chat.len(), tick.len());
        let differ: Vec<usize> = (0..chat.len()).filter(|&i| chat[i] != tick[i]).collect();
        assert_eq!(differ, [3], "only the snapshot after the opening differs");
        assert_eq!(chat[2]["content"][0]["text"], "tick");
    }

    #[test]
    fn the_restored_notes_after_the_opening_keep_the_placement_valid() {
        use autumn_harvest_agent::context_reset::{RESTORED_CALL_ID, SAVE_PROGRESS_TOOL};
        use autumn_harvest_agent::memory::SnapshotAccess;
        let snapshot = memory(SnapshotAccess::Edit, "x");
        let [notes, restored] = round(RESTORED_CALL_ID, SAVE_PROGRESS_TOOL);
        let body = plain(
            &remembering(&snapshot, vec![user("task"), notes, restored]),
            DEFAULT_MODEL,
        );
        assert_eq!(snapshot_at(&body), Some(1));
        assert_eq!(sent(&body)[2]["content"][0]["id"], RESTORED_CALL_ID);
        assert_placed(&body);
    }

    #[test]
    fn a_window_after_a_context_reset_puts_the_snapshot_after_the_task() {
        use autumn_harvest_agent::context_reset::{RESTORED_CALL_ID, SAVE_PROGRESS_TOOL};
        use autumn_harvest_agent::memory::SnapshotAccess;
        let snapshot = memory(SnapshotAccess::Read, "x");
        // The task, the booking that woke the segment, the wake message,
        // the booking of the segment, a kept round, the notes, a steer.
        let mut window = vec![user("task")];
        window.extend(round("toolu_w", "schedule_followup"));
        window.push(user("wake"));
        window.extend(round("toolu_b", "schedule_followup"));
        window.extend(round("toolu_k", "read_file"));
        window.extend(round(RESTORED_CALL_ID, SAVE_PROGRESS_TOOL));
        window.push(user("a steer"));
        let body = plain(&remembering(&snapshot, window), DEFAULT_MODEL);
        assert_eq!(snapshot_at(&body), Some(1));
        assert_placed(&body);
    }

    #[test]
    fn a_history_with_no_opening_keeps_the_snapshot_in_the_system_prompt() {
        use autumn_harvest_agent::memory::SnapshotAccess;
        let snapshot = memory(SnapshotAccess::Edit, "x");
        for history in [vec![], vec![user("one"), answer("done")]] {
            let asked = remembering(&snapshot, history);
            let body = plain(&asked, DEFAULT_MODEL);
            assert_eq!(snapshot_at(&body), None);
            assert_eq!(body["system"][1]["text"], snapshot.as_str());
            assert_eq!(body["messages"], json!(wire_messages(&asked)));
            assert_eq!(
                turn_context(&asked, DEFAULT_MODEL)[0]["system"],
                json!(system_text(&asked))
            );
        }
    }

    #[test]
    fn a_model_with_no_system_messages_gets_the_body_of_before() {
        use autumn_harvest_agent::memory::SnapshotAccess;
        let snapshot = memory(SnapshotAccess::Edit, "x");
        let [call, result] = round("toolu_1", "read_file");
        let asked = remembering(&snapshot, vec![user("one"), call, result]);
        let body = plain(&asked, "claude-sonnet-5");
        assert_eq!(
            body["system"],
            system_blocks(&system_text(&asked), CacheTtl::OneHour).unwrap()
        );
        assert_eq!(body["system"][1]["text"], snapshot.as_str());
        assert_eq!(body["messages"], json!(wire_messages(&asked)));
        let keyed = turn_context(&asked, "claude-sonnet-5");
        assert_eq!(keyed[0]["system"], json!(system_text(&asked)));
        assert_eq!(keyed[1..], wire_messages(&asked)[..]);
    }

    proptest::proptest! {
        /// On any history the snapshot obeys the placement rules of the
        /// API, the request and the key agree, and the messages are the
        /// plain wire messages with at most the snapshot added.
        #[test]
        fn the_snapshot_obeys_the_placement_rules_on_any_history(
            kinds in proptest::collection::vec(0_u8..4, 0..12),
            edit in proptest::bool::ANY,
        ) {
            use autumn_harvest_agent::context_reset::{RESTORED_CALL_ID, SAVE_PROGRESS_TOOL};
            use autumn_harvest_agent::memory::SnapshotAccess;
            let access = if edit { SnapshotAccess::Edit } else { SnapshotAccess::Read };
            let snapshot = memory(access, "x");
            let mut history = Vec::new();
            for (n, kind) in kinds.iter().enumerate() {
                match kind {
                    0 => history.push(user(&format!("ask {n}"))),
                    1 => history.push(answer(&format!("answer {n}"))),
                    2 => history.extend(round(&format!("toolu_{n}"), "read_file")),
                    _ => history.extend(round(RESTORED_CALL_ID, SAVE_PROGRESS_TOOL)),
                }
            }
            // An opening is a user message after the last plain answer.
            let last_answer = kinds.iter().rposition(|kind| *kind == 1);
            let opens = kinds
                .iter()
                .enumerate()
                .any(|(n, kind)| *kind == 0 && last_answer.is_none_or(|at| n > at));
            let asked = remembering(&snapshot, history);
            let body = plain(&asked, DEFAULT_MODEL);
            assert_placed(&body);
            let mut messages = sent(&body);
            let keyed = turn_context(&asked, DEFAULT_MODEL);
            proptest::prop_assert_eq!(&keyed[1..], &messages[..]);
            let at = snapshot_at(&body);
            proptest::prop_assert_eq!(at.is_some(), opens);
            if let Some(at) = at {
                proptest::prop_assert_eq!(&messages[at]["content"], &json!(snapshot));
                proptest::prop_assert_eq!(body["system"].as_array().unwrap().len(), 1);
                proptest::prop_assert_eq!(&body["system"][0]["text"], TIER_0);
                messages.remove(at);
            } else {
                proptest::prop_assert_eq!(&body["system"][1]["text"], &json!(snapshot));
            }
            proptest::prop_assert_eq!(messages, wire_messages(&asked));
        }
    }

    proptest::proptest! {
        /// Whatever turns the store loses, a turn that replays follows
        /// exactly the decisions that came before it when it was kept.
        #[test]
        fn replay_decisions_are_prefix_closed(
            answers in proptest::collection::vec(
                (proptest::bool::weighted(0.8), proptest::bool::weighted(0.2)),
                1..7,
            ),
            losses in proptest::collection::vec(
                proptest::collection::vec(proptest::bool::weighted(0.15), 7),
                8,
            ),
        ) {
            let turns = Turns::default();
            // The decisions of the earlier turns in the request of each turn.
            let mut decided: Vec<Vec<bool>> = Vec::new();
            let mut keys: Vec<Option<String>> = Vec::new();
            for (step, lost_now) in losses.iter().enumerate().take(answers.len() + 1) {
                for (key, lost) in keys.iter().zip(lost_now) {
                    if let (Some(key), true) = (key, lost) {
                        turns.memory.remove(key);
                    }
                }
                let asked = talk(step);
                let body = replay_body(&turns, &asked);
                let now = replayed(&body);
                for (j, replays) in now.iter().enumerate() {
                    if *replays {
                        proptest::prop_assert_eq!(&now[..j], &decided[j][..]);
                        proptest::prop_assert!(keys[j].is_some());
                    }
                }
                let Some((thinks, falls_back)) = answers.get(step) else {
                    break;
                };
                let text = format!("answer {step}");
                let model = if *falls_back { "claude-sonnet-5-5" } else { DEFAULT_MODEL };
                let answer = if *thinks {
                    thought(&format!("sig {step}"), &text, model)
                } else {
                    json!({"type": "message", "model": model, "stop_reason": "end_turn",
                           "content": [{"type": "text", "text": text}]})
                };
                let sent = body["messages"].as_array().unwrap();
                let context = turn_context(&asked, DEFAULT_MODEL);
                let kept = replayable(&context, &answer, DEFAULT_MODEL, sent);
                proptest::prop_assert_eq!(kept.is_some(), *thinks && !*falls_back);
                keys.push(kept.map(|(key, raw)| {
                    turns.put(key.clone(), raw).unwrap();
                    key
                }));
                decided.push(now);
            }
        }
    }
}
