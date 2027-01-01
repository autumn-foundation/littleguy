//! A Claude model for the agent loop, over the Messages API.
//!
//! The adapter is a port of `examples/autoresearch/src/claude.rs` in
//! autumn-harvest. autumn-harvest-agent 0.12 ships that port as
//! `anthropic::ClaudeModel` (autumn-harvest#2605). It does not have the
//! cache marks, the output cap, the cache diagnostics, the pricing or the
//! replay rules below. So this adapter stays until the engine has hooks for
//! them (roadmap entry `the-engine-claude-model`).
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
//! The opening of each op carries a cache mark, so the next op reads the
//! conversation through it for the lifetime of Tier 0. A request inside an
//! op marks where the previous request ended. A one-shot request carries
//! the Tier 0 mark alone ([`message_marks`], ADR
//! `the-conversation-is-cached-across-messages`).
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

use autumn_harvest_agent::answer_check::RETRY_NOTE;
use autumn_harvest_agent::{
    AgentError, AgentModel, BoxFuture, ChatRequest, ChatResponse, ChatRole, ContentPart, ErrorKind,
    StopReason, TokenUsage,
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::empty_turn::{NO_ANSWER, is_blank};
use crate::http::Text;
pub use crate::prefix::{CacheTtl, MEMORY_HEAD, prefix_blocks, split_snapshot, system_blocks};
use crate::price::{self, CacheWrites, UsageKey, usage_key};
use crate::reasoning::Reasoning;
use crate::recent::Recent;
use crate::turn_store::Chain;

/// The default model. Only this model gets the fallback, and an effort that
/// the owner did not ask for.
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
/// The effort of the default model, when the owner asks for none.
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
    /// The effort that the owner asked for. `None` sends [`EFFORT`] to the
    /// default model, and nothing to another one.
    reasoning: Option<Reasoning>,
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

/// The most calls whose cost the model keeps. The engine asks for the
/// cost right after the call, so a few suffice.
const KEPT_COSTS: usize = 256;

/// The most response ids that the model keeps. One conversation needs
/// only its newest turn, so this covers many conversations.
const KEPT_IDS: usize = 1_024;

/// The most raw turns that the model keeps in memory. The default window
/// of 80 messages holds about 40 turns of one conversation, more inside one
/// long tool loop.
/// A turn holds a signed thinking block of some kilobytes, so the cap
/// keeps the memory small. The turn directory holds the rest.
const KEPT_TURNS: usize = 1_024;

/// How long a turn file stays. A conversation idle for a week has a new
/// memory snapshot and a trimmed window, so its old turns miss anyway.
const TURN_FILE_AGE: Duration = Duration::from_hours(7 * 24);

/// How often the model prunes the turn directory.
const PRUNE_EVERY: Duration = Duration::from_hours(24);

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
            id: model_id(DEFAULT_MODEL, None),
            reasoning: None,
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
        self.id = model_id(&self.model, self.reasoning);
        self
    }

    /// Ask the model for `effort`. Claude takes `low` and up: its thinking
    /// has no off switch on the current models.
    #[must_use]
    pub fn reasoning(mut self, effort: Reasoning) -> Self {
        self.reasoning = Some(effort);
        self.id = model_id(&self.model, self.reasoning);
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

/// The id of `model` with its settings. A response cache keys on it, and the
/// cost ledger keeps it. The ledger takes no `=`, so a setting has a `:`.
fn model_id(model: &str, reasoning: Option<Reasoning>) -> String {
    let effort = reasoning.map(Reasoning::as_str);
    if model == DEFAULT_MODEL {
        format!(
            "{model}+effort:{}+fallbacks:default",
            effort.unwrap_or(EFFORT)
        )
    } else {
        effort.map_or_else(
            || model.to_string(),
            |effort| format!("{model}+effort:{effort}"),
        )
    }
}

impl ClaudeModel {
    /// Send `body` and return the response, or the API error.
    async fn send(&self, body: &Value) -> Result<reqwest::Response, AgentError> {
        let mut call = self
            .client
            .post(&self.endpoint)?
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
        // A request over the window ends the op as `window_full`.
        Err(crate::windows::refusal(status, &text, error_kind(status)))
    }

    /// The body of one request for `request`. On the first-party
    /// endpoint it asks for cache diagnostics against the response of the
    /// newest assistant turn.
    fn body(&self, request: &ChatRequest) -> Value {
        let mut body = request_body(request, &self.model, self.ttl, |before, visible| {
            self.turns.get(before, visible)
        });
        if let Some(effort) = self.reasoning {
            body["output_config"] = json!({"effort": effort.as_str()});
        }
        if self.diagnostics.unwrap_or(self.endpoint == ENDPOINT) {
            let previous =
                newest_answer_key(request, &self.model).and_then(|key| self.ids.get(&key));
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
            let shown = or_note(visible(&turn_blocks(body)));
            let key = answer_key(request, &self.model, &shown);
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

/// The key of the response id of an answer: `model`, the Tier 0 of
/// `request`, and the text and tool-call blocks of the answer.
///
/// It is looser than the [`turn_key`] on purpose. The next op masks old
/// tool results and moves the memory snapshot, so the context before an
/// answer changes, but the answer stays the same answer. Two answers with
/// the same blocks in one Tier 0 share a key. The later id then wins, and
/// a diagnostic compares against that response. No request fails for it.
fn answer_key(request: &ChatRequest, model: &str, shown: &[Value]) -> String {
    let text = system_text(request).join("\n\n");
    let (tier_0, _) = split_snapshot(&text);
    crate::turn_store::hashed(&json!([model, tier_0, shown]).to_string())
}

/// The [`answer_key`] of the newest assistant message of `request` to
/// `model`. `None` when the request holds no assistant message.
fn newest_answer_key(request: &ChatRequest, model: &str) -> Option<String> {
    let messages = wire_messages(request);
    let newest = messages.iter().rev().find(|m| m["role"] == "assistant")?;
    let shown = newest["content"].as_array().cloned().unwrap_or_default();
    Some(answer_key(request, model, &shown))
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

/// Whether the API stop reason `stop` says that a limit cut the turn: the
/// output cap, or the context window of the model. A cut turn can end
/// inside a tool input. The engine runs no call of a turn that stops at
/// `MaxTokens`, so each cut maps to it. A cut call never runs with an
/// empty input.
fn capped(stop: &str) -> bool {
    matches!(stop, "max_tokens" | "model_context_window_exceeded")
}

/// The type of an event that carries a piece of a block.
const BLOCK_DELTA: &str = "content_block_delta";

/// An event that carries a piece of a content block: the fields that the
/// assembler reads.
///
/// An event with another shape does not parse as one. [`BlockDelta::of`]
/// then reads it from its value.
#[derive(Debug, Deserialize)]
struct BlockDelta<'a> {
    #[serde(borrow, rename = "type")]
    kind: Option<Text<'a>>,
    index: Option<u64>,
    #[serde(borrow)]
    delta: Delta<'a>,
}

/// The piece of a [`BlockDelta`].
#[derive(Debug, Deserialize)]
struct Delta<'a> {
    #[serde(borrow, rename = "type")]
    kind: Option<Text<'a>>,
    #[serde(borrow)]
    text: Option<Text<'a>>,
    #[serde(borrow)]
    thinking: Option<Text<'a>>,
    #[serde(borrow)]
    signature: Option<Text<'a>>,
    #[serde(borrow)]
    partial_json: Option<Text<'a>>,
}

impl<'a> BlockDelta<'a> {
    /// The delta of any JSON value. A field of another type than the API
    /// names counts as absent.
    fn of(value: &'a Value) -> Self {
        let delta = &value["delta"];
        Self {
            kind: Text::of(&value["type"]),
            index: value["index"].as_u64(),
            delta: Delta {
                kind: Text::of(&delta["type"]),
                text: Text::of(&delta["text"]),
                thinking: Text::of(&delta["thinking"]),
                signature: Text::of(&delta["signature"]),
                partial_json: Text::of(&delta["partial_json"]),
            },
        }
    }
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
    /// The tool-use blocks whose input is not JSON. Only a cut turn keeps
    /// them, and it drops them.
    broken: Vec<usize>,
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
        // Nearly each event of an answer is a delta. Any other event, or a
        // delta of another shape, goes through a value.
        if let Ok(delta) = serde_json::from_str::<BlockDelta<'_>>(data)
            && delta.kind.as_deref() == Some(BLOCK_DELTA)
        {
            return self.delta(&delta, on_delta);
        }
        let event: Value = serde_json::from_str(data).map_err(|e| {
            AgentError::new(ErrorKind::Decode, format!("an event is not JSON: {e}"))
        })?;
        if event["type"] == BLOCK_DELTA {
            return self.delta(&BlockDelta::of(&event), on_delta);
        }
        self.apply(&event)?;
        on_delta("");
        Ok(())
    }

    /// Apply one parsed event that is no delta of a block.
    fn apply(&mut self, event: &Value) -> Result<(), AgentError> {
        match event["type"].as_str() {
            Some("message_start") => self.message = Some(event["message"].clone()),
            Some("content_block_start") => {
                let index = block_index(event)?;
                if self.blocks.len() <= index {
                    self.blocks.resize(index + 1, Value::Null);
                }
                self.blocks[index] = event["content_block"].clone();
            }
            Some("content_block_stop") => self.close_block(block_index(event)?),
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

    /// Add the piece of `event` to its block.
    fn delta(&mut self, event: &BlockDelta<'_>, on_delta: &dyn Fn(&str)) -> Result<(), AgentError> {
        let index = checked_index(event.index)?;
        let block = self
            .blocks
            .get_mut(index)
            .filter(|block| !block.is_null())
            .ok_or_else(|| AgentError::new(ErrorKind::Decode, "a delta for no block"))?;
        let delta = &event.delta;
        // The text grows in place. A copy for each piece would make the
        // cost of an answer grow with the square of its length.
        let append = |block: &mut Value, key: &str, piece: &str| match &mut block[key] {
            Value::String(text) => text.push_str(piece),
            other => *other = json!(piece),
        };
        let mut shown = "";
        match delta.kind.as_deref() {
            Some("text_delta") => {
                shown = delta.text.as_deref().unwrap_or_default();
                append(block, "text", shown);
            }
            Some("thinking_delta") => {
                append(
                    block,
                    "thinking",
                    delta.thinking.as_deref().unwrap_or_default(),
                );
            }
            Some("signature_delta") => {
                append(
                    block,
                    "signature",
                    delta.signature.as_deref().unwrap_or_default(),
                );
            }
            Some("input_json_delta") => {
                self.inputs
                    .entry(index)
                    .or_default()
                    .push_str(delta.partial_json.as_deref().unwrap_or_default());
            }
            _ => {}
        }
        on_delta(shown);
        Ok(())
    }

    /// Parse the whole input of a tool-use block. Eager input streaming
    /// leaves the check to the client.
    ///
    /// The stop reason comes after the last block stops. So input that is
    /// not JSON is only noted here, and [`Self::finish`] decides: a cut
    /// turn drops the block, and any other turn fails.
    fn close_block(&mut self, index: usize) {
        let Some(text) = self.inputs.remove(&index) else {
            return;
        };
        let input: Value = if text.trim().is_empty() {
            json!({})
        } else if let Ok(input) = serde_json::from_str(&text) {
            input
        } else {
            self.broken.push(index);
            return;
        };
        if let Some(block) = self.blocks.get_mut(index) {
            block["input"] = input;
        }
    }

    /// The whole message body.
    ///
    /// # Errors
    ///
    /// A stream with no `message_start` or no `message_stop` is a
    /// `Transport` error: it ended early, so a retry asks again.
    ///
    /// A tool input that is not JSON is a `Decode` error, unless a limit
    /// cut the turn. A cut turn drops that block, so no cut call runs.
    pub fn finish(mut self) -> Result<Value, AgentError> {
        // A block that never stopped still has its input text.
        let open: Vec<usize> = self.inputs.keys().copied().collect();
        for index in open {
            self.close_block(index);
        }
        let (Some(mut message), true) = (self.message, self.stopped) else {
            return Err(AgentError::new(
                ErrorKind::Transport,
                "the stream ended before the message",
            ));
        };
        if !self.broken.is_empty() {
            if !message["stop_reason"].as_str().is_some_and(capped) {
                return Err(AgentError::new(
                    ErrorKind::Decode,
                    "a streamed tool input is not JSON",
                ));
            }
            for index in &self.broken {
                if let Some(block) = self.blocks.get_mut(*index) {
                    *block = Value::Null;
                }
            }
        }
        message["content"] =
            Value::Array(self.blocks.into_iter().filter(|b| !b.is_null()).collect());
        Ok(message)
    }
}

/// The `index` of a content-block event.
fn block_index(event: &Value) -> Result<usize, AgentError> {
    checked_index(event["index"].as_u64())
}

/// `index` as the place of a content block.
fn checked_index(index: Option<u64>) -> Result<usize, AgentError> {
    index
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
        crate::turn_store::private_dir(dir)?;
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
///
/// A blank text block does not go back either: the API refuses it.
///
/// A cut turn with text ends at its last text and holds no call. The engine
/// runs no call of a cut turn, and it drops the whole turn when one is
/// there, so the person would not see the text (issue #463). The API takes
/// no turn that ends in a thinking block, so what came after the text goes
/// too. A cut turn with no text stays as it is.
fn turn_blocks(body: &Value) -> Vec<Value> {
    let mut blocks: Vec<Value> = body["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|b| b["type"] != "text" || !b["text"].as_str().is_some_and(is_blank))
        .cloned()
        .collect();
    if let Some(boundary) = blocks.iter().rposition(|b| b["type"] == "fallback") {
        blocks = blocks[..boundary]
            .iter()
            .filter(|b| b["type"] == "text")
            .chain(&blocks[boundary + 1..])
            .cloned()
            .collect();
    }
    if body["stop_reason"].as_str().is_some_and(capped)
        && let Some(last) = blocks.iter().rposition(|b| b["type"] == "text")
    {
        blocks.truncate(last + 1);
        blocks.retain(|block| block["type"] != "tool_use");
    }
    blocks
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

/// The `blocks` of an assistant message, or [`NO_ANSWER`] when it has none.
/// The API refuses an empty message, and with it each later request of the
/// conversation (issue #462).
fn or_note(blocks: Vec<Value>) -> Vec<Value> {
    if blocks.is_empty() {
        vec![json!({"type": "text", "text": NO_ANSWER})]
    } else {
        blocks
    }
}

/// The key and the raw turn of a response that holds more than text and
/// tool calls, such as a thinking block. `None` when nothing needs a replay.
///
/// A turn with no text and no tool call also gives `None`. The API refuses
/// a message of thinking alone, and a cut can leave the thinking unsigned.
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
    (!shown.is_empty() && blocks.len() > shown.len()).then(|| {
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
/// The snapshot follows the [`opening`] of the op. The place skips any
/// user message right after the opening, such as a steer or a tool result.
/// So the system message follows a user message, and an assistant message
/// follows it, or nothing does. It is never first.
#[must_use]
pub fn snapshot_slot(messages: &[Value]) -> Option<usize> {
    let opening = opening(messages)?;
    Some(
        messages[opening..]
            .iter()
            .position(|m| m["role"] != "user")
            .map_or(messages.len(), |offset| opening + offset),
    )
}

/// The index of the message that opens the current op in the wire
/// `messages`, or `None` when no message opens one.
///
/// The op opens at the first user message that holds no tool result after
/// the last assistant message with no tool call. With no such answer, the
/// first user message opens it. This is the boundary of the mask of old
/// tool results (ADR `old-tool-results-are-masked`), so the snapshot and
/// the marks move only when the mask moves.
#[must_use]
pub fn opening(messages: &[Value]) -> Option<usize> {
    let start = last_answer(messages).map_or(0, |answer| answer + 1);
    messages
        .iter()
        .enumerate()
        .skip(start)
        .find(|(_, m)| m["role"] == "user" && !holds(m, "tool_result"))
        .map(|(index, _)| index)
}

/// The index of the last assistant message with no tool call: the answer
/// that ended the previous op. An answer that the answer check rejected
/// ended no op.
///
/// `window_cap::history_end` of the `littleguy` crate is the same rule over
/// the messages of the engine. Its test `window_cap::readers` fails when
/// the two drift.
fn last_answer(messages: &[Value]) -> Option<usize> {
    messages.iter().enumerate().rposition(|(at, m)| {
        m["role"] == "assistant"
            && !holds(m, "tool_use")
            && !messages.get(at + 1).is_some_and(is_retry)
    })
}

/// Whether `message` is the note of the engine after a rejected answer.
fn is_retry(message: &Value) -> bool {
    message["role"] == "user"
        && message["content"][0]["text"]
            .as_str()
            .is_some_and(|text| text.starts_with(RETRY_NOTE))
}

/// Whether `message` holds a content block of the type `kind`.
fn holds(message: &Value, kind: &str) -> bool {
    message["content"]
        .as_array()
        .is_some_and(|blocks| blocks.iter().any(|b| b["type"] == kind))
}

/// The messages of the wire `messages` that carry an explicit cache mark,
/// each with its mark, in order (ADR
/// `the-conversation-is-cached-across-messages`).
///
/// The top-level mark caches the request through its last block, but a
/// breakpoint looks back at most 20 blocks for an entry, and a five-minute
/// entry dies while the owner reads. So the next op could read the
/// conversation only when it came soon and the previous request was short.
/// These marks stand at places that the next request sends again:
///
/// - The first request of an op marks the opening of the previous op and
///   its own opening for `ttl`. The next op marks the same two places, one
///   op on, so it reads the previous op through its opening.
/// - A request inside an op marks its opening for `ttl`, and for five
///   minutes the last user message of the previous request. That one
///   reads what the previous request wrote, however many blocks a wide
///   round of parallel calls added since.
///
/// The previous request ended at the last user message before the newest
/// assistant message. The snapshot message after the opening does not
/// count, so the request after the first call of an op is still a first
/// request. A system message never carries a mark. Each one-hour mark
/// comes before each five-minute mark, and with the Tier 0 mark and the
/// top-level mark the request carries four at most.
#[must_use]
pub fn message_marks(messages: &[Value], ttl: CacheTtl) -> Vec<(usize, Value)> {
    let Some(current) = opening(messages) else {
        return Vec::new();
    };
    let ended = messages
        .iter()
        .rposition(|m| m["role"] == "assistant")
        .and_then(|newest| messages[..newest].iter().rposition(|m| m["role"] == "user"))
        .filter(|&ended| ended > current);
    ended.map_or_else(
        || {
            let previous = last_answer(messages).and_then(|answer| opening(&messages[..answer]));
            previous
                .into_iter()
                .chain([current])
                .map(|index| (index, ttl.mark()))
                .collect()
        },
        |ended| vec![(current, ttl.mark()), (ended, CacheTtl::FiveMinutes.mark())],
    )
}

/// Put `mark` on the last content block of `message`. A message with no
/// block list keeps no mark.
fn mark_last_block(message: &mut Value, mark: Value) {
    if let Some(block) = message["content"]
        .as_array_mut()
        .and_then(|blocks| blocks.last_mut())
        && let Some(block) = block.as_object_mut()
    {
        block.insert("cache_control".to_owned(), mark);
    }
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
            let assistant = message.role == ChatRole::Assistant;
            let role = if assistant { "assistant" } else { "user" };
            let content: Vec<Value> = message
                .content
                .iter()
                .filter(|part| {
                    !(assistant && matches!(part, ContentPart::Text(text) if is_blank(text)))
                })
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
            let content = if assistant { or_note(content) } else { content };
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
    // A one-shot request marks only Tier 0, so it pays for no write that
    // nothing reads.
    if crate::prefix::converses(request) {
        for (index, mark) in message_marks(&messages, ttl) {
            mark_last_block(&mut messages[index], mark);
        }
    }
    // The top-level mark caches the growing transcript for five minutes. A
    // one-hour mark must come before a five-minute one, and the system
    // prompt and the message marks do. With an explicit mark on the last
    // block, the top-level mark adds nothing, and the API refuses the two
    // when their lifetimes differ.
    let last_marked = messages
        .last()
        .and_then(|message| message["content"].as_array())
        .and_then(|blocks| blocks.last())
        .is_some_and(|block| block.get("cache_control").is_some());
    let top = crate::prefix::extendable(request) && !last_marked;
    let tools = wire_tools(request);
    // No `temperature`: the current models refuse sampling settings. No
    // `thinking`: the model default is adaptive thinking.
    let mut body = json!({
        "model": model,
        "max_tokens": request.max_tokens.unwrap_or_else(|| output_cap(model)),
        "messages": messages,
    });
    if top {
        body["cache_control"] = CacheTtl::FiveMinutes.mark();
    }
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
        Some(stop) if capped(stop) => StopReason::MaxTokens,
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
    use proptest::prelude::*;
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
        assert_eq!(model_id("claude-haiku-5-5", None), "claude-haiku-5-5");
        assert!(model_id(DEFAULT_MODEL, None).contains("effort:high"));
    }

    /// Issue 812: the ledger recorded an id that it refused as `unknown`.
    #[test]
    fn the_ledger_takes_each_model_id() {
        for effort in [None, Some(Reasoning::Low), Some(Reasoning::Max)] {
            for model in [DEFAULT_MODEL, "claude-sonnet-5-5"] {
                let id = model_id(model, effort);
                let call = autumn_harvest::llm_ledger::LlmCall::new(&id, 0, 0);
                assert!(call.validate().is_ok(), "{id}");
                assert_eq!(littleguy_core::thread_spend::model_name(&id), model);
            }
        }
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

    // Regression: a turn that the context window cut was `Unknown`, so the
    // engine ran its cut tool call with an empty input.
    #[test]
    fn a_turn_that_the_window_cut_is_capped() {
        let body = json!({"type": "message", "stop_reason": "model_context_window_exceeded",
               "content": [{"type": "tool_use", "id": "t", "name": "run_code", "input": {}}],
               "usage": {"input_tokens": 1, "output_tokens": 1}});
        assert_eq!(
            parse_response(&body).unwrap().stop_reason,
            StopReason::MaxTokens
        );
    }

    // Regression for issue #463: a whole call in a cut turn kept the engine
    // from using the text of the turn, so the person never saw it.
    #[test]
    fn a_capped_turn_ends_at_its_text_and_holds_no_call() {
        let thinking = |text: &str| json!({"type": "thinking", "thinking": text, "signature": "s"});
        let text = json!({"type": "text", "text": "Running it."});
        let call = json!({"type": "tool_use", "id": "t", "name": "now", "input": {}});
        let body = |stop: &str, content: Vec<Value>| {
            json!({"type": "message", "stop_reason": stop, "content": content,
                   "usage": {"input_tokens": 1, "output_tokens": 1}})
        };
        let blocks = vec![thinking("a"), text.clone(), thinking("b"), call.clone()];
        for stop in ["max_tokens", "model_context_window_exceeded"] {
            let cut = body(stop, blocks.clone());
            assert_eq!(
                parse_response(&cut).unwrap().content,
                vec![ContentPart::Text("Running it.".into())],
                "{stop}"
            );
            // The raw turn that a later request replays matches it.
            let (_, raw) = replayable(&[], &cut, DEFAULT_MODEL, &[]).unwrap();
            assert_eq!(raw.blocks, vec![thinking("a"), text.clone()], "{stop}");
            // With no text, the call stays, so the turn is not empty.
            let silent = body(stop, vec![call.clone()]);
            assert_eq!(parse_response(&silent).unwrap().content.len(), 1, "{stop}");
        }
        let whole = body("tool_use", blocks);
        assert_eq!(parse_response(&whole).unwrap().content.len(), 2);
    }

    /// The events of a stream whose last tool input stops at `stop`, cut
    /// inside its JSON.
    fn cut_stream(stop: &str) -> Vec<Value> {
        vec![
            start(),
            json!({"type": "content_block_start", "index": 0,
                   "content_block": {"type": "text", "text": ""}}),
            json!({"type": "content_block_delta", "index": 0,
                   "delta": {"type": "text_delta", "text": "Running it."}}),
            json!({"type": "content_block_stop", "index": 0}),
            json!({"type": "content_block_start", "index": 1,
                   "content_block": {"type": "tool_use", "id": "t", "name": "run_code", "input": {}}}),
            json!({"type": "content_block_delta", "index": 1,
                   "delta": {"type": "input_json_delta",
                             "partial_json": "{\"runtime\": \"python3\", \"code\": \"print("}}),
            json!({"type": "content_block_stop", "index": 1}),
            json!({"type": "message_delta", "delta": {"stop_reason": stop},
                   "usage": {"output_tokens": 9}}),
            json!({"type": "message_stop"}),
        ]
    }

    // Regression: a stream cut inside a tool input failed the whole turn as
    // a `Decode` error. A capped turn now drops the cut call and keeps the
    // rest, so the engine ends it as capped and runs nothing.
    #[test]
    fn a_capped_stream_drops_the_cut_tool_call() {
        for stop in ["max_tokens", "model_context_window_exceeded"] {
            let (body, _) = streamed(&cut_stream(stop)).unwrap();
            let response = parse_response(&body).unwrap();
            assert_eq!(response.stop_reason, StopReason::MaxTokens, "{stop}");
            assert_eq!(
                response.content,
                vec![ContentPart::Text("Running it.".into())],
                "{stop}"
            );
        }
    }

    /// `request` after the answer `content` and the next message.
    fn after_answer(mut request: ChatRequest, content: Vec<ContentPart>) -> ChatRequest {
        request.messages.push(ChatMessage {
            role: ChatRole::Assistant,
            content,
        });
        request
            .messages
            .push(ChatMessage::text(ChatRole::User, "next"));
        request
    }

    // Regression for issue #462: a turn cut inside its only call is empty.
    // The API refuses an empty message, so each later message failed.
    #[test]
    fn a_turn_cut_inside_its_only_call_goes_back_with_a_note() {
        for stop in ["max_tokens", "model_context_window_exceeded"] {
            // The first text block starts empty, so a cut can leave it blank.
            for blank in [None, Some(""), Some("\n\n")] {
                let mut events = cut_stream(stop);
                match blank {
                    None => drop(events.drain(1..4)),
                    Some(text) => events[2]["delta"]["text"] = json!(text),
                }
                let (body, _) = streamed(&events).unwrap();
                let response = parse_response(&body).unwrap();
                assert_eq!(response.stop_reason, StopReason::MaxTokens);
                assert_eq!(response.content, vec![], "{stop} {blank:?}");
                let sent = wire_messages(&after_answer(request(), response.content));
                assert_eq!(
                    sent[sent.len() - 2],
                    json!({"role": "assistant",
                           "content": [{"type": "text", "text": NO_ANSWER}]})
                );
            }
        }
    }

    // A stored transcript can hold a blank text block from an older release.
    #[test]
    fn a_blank_text_block_stays_off_the_wire() {
        let call = ContentPart::ToolCall {
            id: "t".into(),
            name: "read_file".into(),
            arguments: json!({}),
        };
        let sent = wire_messages(&after_answer(
            request(),
            vec![ContentPart::Text(" \n".into()), call],
        ));
        let blocks = sent[sent.len() - 2]["content"].as_array().unwrap();
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0]["type"], "tool_use");
    }

    // An assistant message cannot hold thinking alone. A cut can also leave
    // the thinking with no signature.
    #[test]
    fn a_turn_with_thinking_alone_is_not_replayed() {
        let turns = Turns::default();
        let cut = json!({"type": "message", "model": DEFAULT_MODEL,
            "stop_reason": "max_tokens",
            "content": [{"type": "thinking", "thinking": "hm", "signature": ""}]});
        ask_and_keep(&turns, &request(), &cut);
        let content = parse_response(&cut).unwrap().content;
        let next = replay_body(&turns, &after_answer(request(), content));
        let messages = next["messages"].as_array().unwrap();
        assert_eq!(
            messages[messages.len() - 2]["content"],
            json!([{"type": "text", "text": NO_ANSWER}])
        );
    }

    // The thinking of a turn still goes back when the turn has a blank text
    // block, and the blank block does not.
    #[test]
    fn a_replayed_turn_loses_its_blank_text_block() {
        let turns = Turns::default();
        let answer = json!({"type": "message", "model": DEFAULT_MODEL,
        "stop_reason": "end_turn",
        "content": [
            {"type": "thinking", "thinking": "hm", "signature": "s"},
            {"type": "text", "text": "\n\n"},
            {"type": "text", "text": "Done."},
        ]});
        ask_and_keep(&turns, &request(), &answer);
        let content = parse_response(&answer).unwrap().content;
        let next = replay_body(&turns, &after_answer(request(), content));
        let messages = next["messages"].as_array().unwrap();
        let blocks = messages[messages.len() - 2]["content"].as_array().unwrap();
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0]["signature"], "s");
        assert_eq!(blocks[1]["text"], "Done.");
    }

    // The next request still names the response of an empty turn.
    #[test]
    fn an_empty_turn_keeps_its_response_id() {
        let model = ClaudeModel::new("key").diagnostics(true);
        let cut = json!({"type": "message", "id": "msg_cut", "model": DEFAULT_MODEL,
            "stop_reason": "max_tokens", "content": []});
        let content = finish(&model, &request(), &cut).content;
        let next = model.body(&after_answer(request(), content));
        assert_eq!(next["diagnostics"]["previous_message_id"], "msg_cut");
    }

    #[test]
    fn a_broken_tool_input_in_a_turn_that_ended_is_an_error() {
        let error = streamed(&cut_stream("tool_use")).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Decode);
    }

    // A block that the stream never closed keeps no empty input either.
    #[test]
    fn an_unclosed_tool_input_is_parsed_at_the_end() {
        let mut events = cut_stream("max_tokens");
        events.remove(6);
        let (body, _) = streamed(&events).unwrap();
        assert_eq!(body["content"].as_array().unwrap().len(), 1);
        let mut whole = cut_stream("tool_use");
        whole[5] = json!({"type": "content_block_delta", "index": 1,
            "delta": {"type": "input_json_delta",
                      "partial_json": "{\"runtime\": \"python3\", \"code\": \"1\"}"}});
        whole.remove(6);
        let (body, _) = streamed(&whole).unwrap();
        assert_eq!(body["content"][1]["input"]["code"], "1");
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

    /// A field of an event: a string, with or without an escape, or a value
    /// of another type.
    fn field() -> impl Strategy<Value = Value> {
        prop_oneof![
            4 => "[a-z\"\n\u{e9}]{0,6}".prop_map(Value::from),
            1 => Just(Value::Null),
            1 => Just(json!(7)),
            1 => Just(json!({"a": [1]})),
        ]
    }

    proptest! {
        /// An event that parses as a `BlockDelta` does what its value does.
        #[test]
        fn a_typed_delta_does_what_its_value_does(
            kind in prop_oneof![
                4 => prop::sample::select(vec![
                    "text_delta", "thinking_delta", "signature_delta", "input_json_delta", "later",
                ]).prop_map(Value::from),
                1 => field(),
            ],
            index in prop_oneof![
                3 => Just(json!(0)), 1 => Just(json!(1)), 1 => Just(json!(9000)), 1 => field(),
            ],
            fields in prop::collection::hash_map(
                prop::sample::select(vec!["text", "thinking", "signature", "partial_json"]),
                field(), 0..5),
        ) {
            let mut delta = json!({"type": kind});
            for (key, value) in fields {
                delta[key] = value;
            }
            let event = json!({"type": BLOCK_DELTA, "index": index, "delta": delta});
            let read = |typed: bool| {
                let mut stream = StreamAssembler {
                    blocks: vec![json!({"type": "text", "text": "so far"})],
                    ..StreamAssembler::default()
                };
                let seen = Mutex::new(Vec::new());
                let on_delta = |piece: &str| seen.lock().unwrap().push(piece.to_owned());
                let done = if typed {
                    stream.event(&event.to_string(), &on_delta)
                } else {
                    stream.delta(&BlockDelta::of(&event), &on_delta)
                };
                (format!("{done:?} {stream:?}"), seen.into_inner().unwrap())
            };
            prop_assert_eq!(read(true), read(false));
        }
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
            json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"}}),
            json!({"type": "message_stop"}),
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
        assert!(model.model_id().unwrap().contains("+effort:"));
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
        // Another system prompt with the same answer text finds no id.
        let mut other = next.clone();
        other.messages[0] = ChatMessage::text(ChatRole::System, "You are a critic.");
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

    /// A raw turn holds what the assistant says to the owner.
    #[cfg(unix)]
    #[test]
    fn another_user_reads_no_turn_file() {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let dir = tempfile::tempdir().unwrap();
        let turns = dir.path().join("turns");
        let model = ClaudeModel::new("sk-test").turn_dir(turns.clone());
        finish(&model, &talk(0), &thought("s0", "answer 0", DEFAULT_MODEL));
        assert_eq!(std::fs::read_dir(&turns).unwrap().count(), 1);
        assert_eq!(mode(&turns), 0o700, "a new folder");
        // An older daemon left the folder open to every user.
        std::fs::set_permissions(&turns, std::fs::Permissions::from_mode(0o755)).unwrap();
        finish(&model, &talk(1), &thought("s1", "answer 1", DEFAULT_MODEL));
        assert_eq!(std::fs::read_dir(&turns).unwrap().count(), 2);
        assert_eq!(mode(&turns), 0o700, "an old folder");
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
            turns.memory.forget(&keys[lost]);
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
                json!({"role": "user", "content": [{"type": "text", "text": "Hi.",
                        "cache_control": {"type": "ephemeral", "ttl": "1h"}}]}),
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

    /// The engine asks again in the same op, so the snapshot and the marks
    /// stay where the first request of the op put them.
    #[test]
    fn a_rejected_answer_does_not_move_the_opening() {
        use autumn_harvest_agent::answer_check::RETRY_NOTE;
        use autumn_harvest_agent::memory::SnapshotAccess;
        let snapshot = memory(SnapshotAccess::Edit, "x");
        let mut history = vec![user("one"), answer("1"), user("two")];
        let first = plain(&remembering(&snapshot, history.clone()), DEFAULT_MODEL);
        history.push(answer("a bad answer"));
        history.push(user(&format!("{RETRY_NOTE}\nTry again.")));
        let again = plain(&remembering(&snapshot, history), DEFAULT_MODEL);
        assert_eq!(snapshot_at(&first), Some(3));
        assert_eq!(snapshot_at(&again), Some(3));
        assert_placed(&again);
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
        assert_eq!(json!(keyed[1..]), unmarked(&body["messages"]));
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
    fn a_new_op_names_the_previous_answer_after_the_snapshot_moves() {
        use autumn_harvest_agent::memory::SnapshotAccess;
        let before = memory(SnapshotAccess::Edit, "before");
        let after = memory(SnapshotAccess::Edit, "after");
        let model = ClaudeModel::new("sk-test");
        let mut history = vec![user("one")];
        history.extend(round("toolu_1", "read_file"));
        let mut done = thought("sig", "done one", DEFAULT_MODEL);
        done["id"] = json!("msg_1");
        finish(&model, &remembering(&before, history.clone()), &done);
        // The next op masks the old result, edits the memory and moves the
        // snapshot past its own opening. The answer is the same answer.
        if let ContentPart::ToolResult { content, .. } = &mut history[2].content[0] {
            *content = "[masked]".into();
        }
        history.extend([answer("done one"), user("two")]);
        let body = model.body(&remembering(&after, history.clone()));
        assert_eq!(body["diagnostics"]["previous_message_id"], "msg_1");
        // Another Tier 0 is another conversation, so it finds no id.
        let mut other = remembering(&after, history);
        other.messages[0] = ChatMessage::text(ChatRole::System, "You are someone else.");
        assert_eq!(
            model.body(&other)["diagnostics"]["previous_message_id"],
            Value::Null
        );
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
        // Only the cache marks of the messages differ.
        assert_eq!(unmarked(&body["messages"]), json!(wire_messages(&asked)));
        let keyed = turn_context(&asked, "claude-sonnet-5");
        assert_eq!(keyed[0]["system"], json!(system_text(&asked)));
        assert_eq!(keyed[1..], wire_messages(&asked)[..]);
    }

    /// Where a `cache_control` mark sits in a body.
    #[derive(Debug, Clone, PartialEq, Eq)]
    enum At {
        /// The system block at this index.
        System(usize),
        /// The last block of the message at this index.
        Message(usize),
        /// The top level of the body.
        Top,
    }

    fn hour() -> Value {
        json!({"type": "ephemeral", "ttl": "1h"})
    }

    fn five() -> Value {
        json!({"type": "ephemeral"})
    }

    /// Each mark of `body` in the order of the wire: the system blocks, the
    /// messages, then the top level. It checks the rules of the API on them
    /// too: at most four, each one-hour mark before each five-minute mark,
    /// none on a system message, and no top-level mark when the last block
    /// carries one.
    fn marks(body: &Value) -> Vec<(At, Value)> {
        let mut found = Vec::new();
        for tool in body["tools"].as_array().into_iter().flatten() {
            assert!(tool.get("cache_control").is_none(), "a tool is marked");
        }
        for (index, block) in body["system"].as_array().into_iter().flatten().enumerate() {
            if let Some(mark) = block.get("cache_control") {
                found.push((At::System(index), mark.clone()));
            }
        }
        let messages = sent(body);
        for (index, message) in messages.iter().enumerate() {
            assert!(message.get("cache_control").is_none());
            for (slot, block) in message["content"]
                .as_array()
                .into_iter()
                .flatten()
                .enumerate()
            {
                if let Some(mark) = block.get("cache_control") {
                    assert_ne!(message["role"], "system", "a system message is marked");
                    assert_eq!(
                        Some(slot + 1),
                        message["content"].as_array().map(Vec::len),
                        "a mark goes on the last block of a message"
                    );
                    found.push((At::Message(index), mark.clone()));
                }
            }
        }
        if let Some(mark) = body.get("cache_control") {
            let last = messages.len().checked_sub(1);
            assert!(
                !matches!(found.last(), Some((At::Message(index), _)) if Some(*index) == last),
                "the last block and the top level both carry a mark"
            );
            found.push((At::Top, mark.clone()));
        }
        assert!(found.len() <= 4, "more than four marks: {found:?}");
        if let Some(short) = found.iter().position(|(_, mark)| *mark != hour()) {
            assert!(
                found[short..].iter().all(|(_, mark)| *mark == five()),
                "an hour mark after a five-minute mark: {found:?}"
            );
        }
        found
    }

    /// Op 0 with its answer, and the opening of op 1.
    fn second_op() -> Vec<ChatMessage> {
        vec![user("zero"), answer("done zero"), user("one")]
    }

    #[test]
    fn the_first_request_of_an_op_marks_both_openings() {
        use autumn_harvest_agent::memory::SnapshotAccess;
        let snapshot = memory(SnapshotAccess::Edit, "x");
        // The wire: zero, done zero, one, the snapshot.
        let body = plain(&remembering(&snapshot, second_op()), DEFAULT_MODEL);
        let both = [
            (At::System(0), hour()),
            (At::Message(0), hour()),
            (At::Message(2), hour()),
            (At::Top, five()),
        ];
        assert_eq!(marks(&body), both);
        // The snapshot sits between the opening and the first call, so the
        // second request of the op is still a first request.
        let mut history = second_op();
        history.extend(round("toolu_1", "read_file"));
        let body = plain(&remembering(&snapshot, history), DEFAULT_MODEL);
        assert_eq!(snapshot_at(&body), Some(3));
        assert_eq!(marks(&body), both);
        // The first op has no previous opening.
        let body = plain(&remembering(&snapshot, vec![user("zero")]), DEFAULT_MODEL);
        assert_eq!(
            marks(&body),
            [
                (At::System(0), hour()),
                (At::Message(0), hour()),
                (At::Top, five())
            ]
        );
    }

    #[test]
    fn a_mid_op_request_marks_the_opening_and_the_end_of_the_previous_request() {
        use autumn_harvest_agent::memory::SnapshotAccess;
        let snapshot = memory(SnapshotAccess::Edit, "x");
        let mut history = second_op();
        history.extend(round("toolu_1", "read_file"));
        history.extend(round("toolu_2", "read_file"));
        // The wire: zero, done zero, one, the snapshot, call 1, result 1,
        // call 2, result 2. The previous request ended at result 1.
        let body = plain(&remembering(&snapshot, history.clone()), DEFAULT_MODEL);
        assert_eq!(
            marks(&body),
            [
                (At::System(0), hour()),
                (At::Message(2), hour()),
                (At::Message(5), five()),
                (At::Top, five()),
            ]
        );
        // A steer after the opening goes before the snapshot. The previous
        // request still ended at the result before the newest call.
        history.insert(3, user("a steer"));
        let body = plain(&remembering(&snapshot, history), DEFAULT_MODEL);
        assert_eq!(snapshot_at(&body), Some(4));
        assert_eq!(
            marks(&body),
            [
                (At::System(0), hour()),
                (At::Message(2), hour()),
                (At::Message(6), five()),
                (At::Top, five()),
            ]
        );
    }

    #[test]
    fn the_top_level_mark_leaves_when_the_last_block_carries_one() {
        use autumn_harvest_agent::memory::SnapshotAccess;
        let snapshot = memory(SnapshotAccess::Edit, "x");
        // Sonnet 5 keeps the snapshot in the system prompt, so the opening
        // is the last message.
        let body = plain(&remembering(&snapshot, second_op()), "claude-sonnet-5");
        let openings = [
            (At::System(0), hour()),
            (At::Message(0), hour()),
            (At::Message(2), hour()),
        ];
        assert_eq!(marks(&body), openings);
        assert!(body.get("cache_control").is_none());
        // With no snapshot the opening is last as well.
        let body = plain(&talk(1), DEFAULT_MODEL);
        assert_eq!(marks(&body), openings);
        // The same holds when every mark is five minutes.
        let body = request_body(&talk(1), DEFAULT_MODEL, CacheTtl::FiveMinutes, |_, _| None);
        assert_eq!(marks(&body).len(), 3);
        assert!(body.get("cache_control").is_none());
    }

    /// A request of one question with no tools, as the reviewer, the
    /// consolidation pass and the refine proposer ask it.
    fn one_shot() -> ChatRequest {
        ChatRequest {
            messages: vec![
                ChatMessage::text(ChatRole::System, "Review the plan."),
                user("The plan."),
            ],
            tools: Vec::new(),
            max_tokens: None,
            temperature: None,
            draw: None,
        }
    }

    #[test]
    fn a_one_shot_request_keeps_only_the_tier_0_mark() {
        use autumn_harvest_agent::memory::SnapshotAccess;
        let body = plain(&one_shot(), DEFAULT_MODEL);
        assert_eq!(marks(&body), [(At::System(0), hour())]);
        // A moved snapshot changes nothing.
        let snapshot = memory(SnapshotAccess::Edit, "x");
        let mut asked = remembering(&snapshot, vec![user("Consolidate.")]);
        asked.tools.clear();
        let body = plain(&asked, DEFAULT_MODEL);
        assert_eq!(snapshot_at(&body), Some(1));
        assert_eq!(marks(&body), [(At::System(0), hour())]);
        let body = plain(&asked, "claude-sonnet-5");
        assert_eq!(marks(&body), [(At::System(0), hour())]);
    }

    #[test]
    fn a_council_draw_keeps_the_top_level_mark_for_its_siblings() {
        let drawn = ChatRequest {
            draw: Some(autumn_harvest_agent::DrawId::new(1)),
            ..one_shot()
        };
        let body = plain(&drawn, DEFAULT_MODEL);
        assert_eq!(
            marks(&body),
            [(At::System(0), hour()), (At::Top, five())],
            "the sibling draws read the prefix within five minutes"
        );
    }

    #[test]
    fn a_five_minute_ttl_makes_every_mark_five_minutes() {
        use autumn_harvest_agent::memory::SnapshotAccess;
        let snapshot = memory(SnapshotAccess::Edit, "x");
        let first = second_op();
        let mut mid = second_op();
        mid.extend(round("toolu_1", "read_file"));
        mid.extend(round("toolu_2", "read_file"));
        for history in [first, mid] {
            let asked = remembering(&snapshot, history);
            let short = request_body(&asked, DEFAULT_MODEL, CacheTtl::FiveMinutes, |_, _| None);
            let long = plain(&asked, DEFAULT_MODEL);
            let (short, long) = (marks(&short), marks(&long));
            assert_eq!(short.len(), 4);
            assert!(short.iter().all(|(_, mark)| *mark == five()));
            let places = |found: &[(At, Value)]| -> Vec<At> {
                found.iter().map(|(at, _)| at.clone()).collect()
            };
            assert_eq!(places(&short), places(&long));
        }
    }

    /// The text that the mask puts in place of a tool result of op k once
    /// op k ended (ADR `old-tool-results-are-masked`).
    const HIDDEN: &str = "[littleguy hid this result of `read_file` from an earlier \
                          message to save room: 2 characters. Call the tool again if you need it.]";

    /// The call message that the engine keeps for a response of `calls`.
    fn kept_call(id: &str, text: &str) -> ChatMessage {
        ChatMessage {
            role: ChatRole::Assistant,
            content: vec![
                ContentPart::Text(text.into()),
                ContentPart::ToolCall {
                    id: id.into(),
                    name: "read_file".into(),
                    arguments: json!({}),
                },
            ],
        }
    }

    /// The result of the call `id`, hidden by the mask when `hidden`.
    fn kept_result(id: &str, hidden: bool) -> ChatMessage {
        ChatMessage {
            role: ChatRole::Tool,
            content: vec![ContentPart::ToolResult {
                tool_call_id: id.into(),
                content: if hidden { HIDDEN } else { "ok" }.into(),
            }],
        }
    }

    /// The tools, the system prompt and the messages through `opening` of
    /// `body`, with no mark, as the cache compares them.
    fn through(body: &Value, opening: usize) -> String {
        let prefix = json!({
            "tools": body["tools"],
            "system": body["system"],
            "messages": sent(body)[..=opening],
        });
        serde_json::to_string(&unmarked(&prefix)).unwrap()
    }

    /// THE STANDING CACHE TEST. The first request of op k+1 sends every
    /// byte of op k through its opening as op k sent it, whatever the mask,
    /// the memory and the restored notes do after it. And the opening of
    /// op k carries a mark in each request of op k and in the first of op
    /// k+1, so op k+1 reads the cache through it
    /// (ADR `the-conversation-is-cached-across-messages`).
    #[test]
    fn the_next_op_reads_the_previous_op_through_its_opening() {
        use autumn_harvest_agent::context_reset::{RESTORED_CALL_ID, SAVE_PROGRESS_TOOL};
        use autumn_harvest_agent::memory::SnapshotAccess;
        let before = memory(SnapshotAccess::Edit, "before");
        let after = memory(SnapshotAccess::Edit, "after");
        let cases = [
            (DEFAULT_MODEL, false, false),
            (DEFAULT_MODEL, true, false),
            (DEFAULT_MODEL, false, true),
            (DEFAULT_MODEL, true, true),
            ("claude-sonnet-5", false, false),
            ("claude-sonnet-5", false, true),
        ];
        for (name, edits, notes) in cases {
            let case = format!("{name}, a memory edit {edits}, restored notes {notes}");
            let model = ClaudeModel::new("sk-test").model(name);
            let thinks = |text: &str| thought(&format!("sig {text}"), text, name);
            let calls = |id: &str, text: &str| {
                let mut body = thinks(text);
                body["stop_reason"] = json!("tool_use");
                body["content"].as_array_mut().unwrap().push(json!({
                    "type": "tool_use", "id": id, "name": "read_file", "input": {}
                }));
                body
            };
            // Op k-1 called a tool and answered. The mask hides its result
            // from op k on.
            let earlier = vec![
                user("zero"),
                kept_call("toolu_0", "looking"),
                kept_result("toolu_0", true),
                answer("done zero"),
            ];
            let opening = earlier.len();
            // Op k asks three times: a first request, a second one after
            // one call and a mid-op one after two.
            let mut op_k = earlier.clone();
            op_k.push(user("one"));
            let mut bodies = Vec::new();
            for (id, text) in [("toolu_1", "reading"), ("toolu_2", "again")] {
                let asked = remembering(&before, op_k.clone());
                bodies.push(model.body(&asked));
                finish(&model, &asked, &calls(id, text));
                op_k.extend([kept_call(id, text), kept_result(id, false)]);
            }
            let asked = remembering(&before, op_k);
            bodies.push(model.body(&asked));
            finish(&model, &asked, &thinks("done one"));
            // Op k ended. The mask now hides its results too.
            let mut next = earlier;
            next.extend([
                user("one"),
                kept_call("toolu_1", "reading"),
                kept_result("toolu_1", true),
                kept_call("toolu_2", "again"),
                kept_result("toolu_2", true),
                answer("done one"),
                user("two"),
            ]);
            if notes {
                next.extend(round(RESTORED_CALL_ID, SAVE_PROGRESS_TOOL));
            }
            let now = if edits { &after } else { &before };
            let next = model.body(&remembering(now, next));
            assert!(
                marks(&next).contains(&(At::Message(opening), hour())),
                "{case}"
            );
            for (step, body) in bodies.iter().enumerate() {
                assert_eq!(sent(body)[opening]["content"][0]["text"], "one", "{case}");
                assert_eq!(
                    through(&next, opening),
                    through(body, opening),
                    "{case}, step {step}"
                );
                assert!(
                    marks(body).contains(&(At::Message(opening), hour())),
                    "{case}, step {step}"
                );
            }
            // The first requests also mark the opening of op k-1, and the
            // mid-op one marks where the second request ended.
            assert!(
                marks(&bodies[0]).contains(&(At::Message(0), hour())),
                "{case}"
            );
            let mid = marks(&bodies[2]);
            assert_eq!(
                mid.iter().filter(|(_, mark)| *mark == five()).count(),
                2,
                "{case}"
            );
        }
    }

    proptest::proptest! {
        /// On any history, with or without tools, at either lifetime and
        /// with the snapshot moved or not, the marks obey the rules of the
        /// API, and they change nothing else in the messages.
        #[test]
        fn the_marks_obey_the_rules_of_the_api_on_any_history(
            kinds in proptest::collection::vec(0_u8..4, 0..12),
            long in proptest::bool::ANY,
            tools in proptest::bool::ANY,
            moves in proptest::bool::ANY,
        ) {
            use autumn_harvest_agent::context_reset::{RESTORED_CALL_ID, SAVE_PROGRESS_TOOL};
            use autumn_harvest_agent::memory::SnapshotAccess;
            let snapshot = memory(SnapshotAccess::Edit, "x");
            let mut history = Vec::new();
            for (n, kind) in kinds.iter().enumerate() {
                match kind {
                    0 => history.push(user(&format!("ask {n}"))),
                    1 => history.push(answer(&format!("answer {n}"))),
                    2 => history.extend(round(&format!("toolu_{n}"), "read_file")),
                    _ => history.extend(round(RESTORED_CALL_ID, SAVE_PROGRESS_TOOL)),
                }
            }
            let mut asked = remembering(&snapshot, history);
            if !tools {
                asked.tools.clear();
            }
            let ttl = if long { CacheTtl::OneHour } else { CacheTtl::FiveMinutes };
            let model = if moves { DEFAULT_MODEL } else { "claude-sonnet-5" };
            let body = request_body(&asked, model, ttl, |_, _| None);
            let found = marks(&body);
            proptest::prop_assert_eq!(&found[0], &(At::System(0), ttl.mark()));
            if !crate::prefix::extendable(&asked) {
                proptest::prop_assert_eq!(found.len(), 1);
            }
            if !long {
                proptest::prop_assert!(found.iter().all(|(_, mark)| *mark == five()));
            }
            let keyed = turn_context(&asked, model);
            proptest::prop_assert_eq!(unmarked(&json!(sent(&body))), json!(keyed[1..]));
        }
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
            let mut messages = sent(&unmarked(&body));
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
                        turns.memory.forget(key);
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
