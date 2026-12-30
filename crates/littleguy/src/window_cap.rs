//! A smaller `window` binds the next model call (ADR
//! `a-smaller-window-binds-the-next-call`).
//!
//! The engine trims the conversation only at the end of an op that it
//! keeps, with the window that the op read. So after a reload shrinks the
//! window, the next request still holds the old one. When the provider
//! refuses that request, the engine keeps nothing and trims nothing. The
//! conversation then stays too long at each message.
//!
//! littleguy cannot change the trim of the engine. So this wrapper cuts the
//! history of each request to the window. It uses the rule of the engine:
//! the cut lands on a user message, and the last exchange stays whole. A
//! history that the engine trimmed with the same window passes unchanged.

use std::collections::HashSet;
use std::sync::Arc;

use autumn_harvest_agent::answer_check::RETRY_NOTE;
use autumn_harvest_agent::{
    AgentError, AgentModel, BoxFuture, ChatMessage, ChatRequest, ChatResponse, ChatRole,
    ContentPart, TokenUsage,
};
use littleguy_core::window_start::first_kept;

/// Whether `message` is the note of the engine after a rejected answer.
fn is_retry(message: &ChatMessage) -> bool {
    message.role == ChatRole::User
        && matches!(
            message.content.first(),
            Some(ContentPart::Text(text)) if text.starts_with(RETRY_NOTE)
        )
}

/// The end of the history: the index after the answer that ended the last
/// finished op, or 0 when no op ended. The current op starts there (ADR
/// `old-tool-results-are-masked`).
///
/// An op ends with an answer that calls no tool. An answer that the answer
/// check rejected ends no op. The engine asks again in the same op, so the
/// history ends before that op.
///
/// Each wrapper of the model stack reads the start of the op here. The
/// Claude adapter keeps its own copy over the wire messages,
/// `littleguy_models::claude::opening`. The test `window_cap::readers`
/// fails when the two drift.
#[must_use]
pub fn history_end(messages: &[ChatMessage]) -> usize {
    messages
        .iter()
        .enumerate()
        .rposition(|(at, message)| {
            message.role == ChatRole::Assistant
                && !message
                    .content
                    .iter()
                    .any(|part| matches!(part, ContentPart::ToolCall { .. }))
                && !messages.get(at + 1).is_some_and(is_retry)
        })
        .map_or(0, |at| at + 1)
}

/// The index of each message of `messages` where a window may start: a user
/// message of text alone that is no note of a rejected answer. No call may
/// wait for its result there, so no result loses its call.
pub fn places(messages: &[ChatMessage]) -> Vec<usize> {
    let mut open: HashSet<&str> = HashSet::new();
    let mut found = Vec::new();
    for (at, message) in messages.iter().enumerate() {
        for part in &message.content {
            match part {
                ContentPart::ToolCall { id, .. } => {
                    open.insert(id.as_str());
                }
                ContentPart::ToolResult { tool_call_id, .. } => {
                    open.remove(tool_call_id.as_str());
                }
                ContentPart::Text(_) => {}
            }
        }
        let text = message
            .content
            .iter()
            .all(|part| matches!(part, ContentPart::Text(_)));
        let asks = message.role == ChatRole::User && !is_retry(message);
        if asks && open.is_empty() && !message.content.is_empty() && text {
            found.push(at);
        }
    }
    found
}

/// `messages` cut at `at`: each system message before it, in order, then
/// each message from `at` on.
pub fn cut(messages: &[ChatMessage], at: usize) -> Vec<ChatMessage> {
    messages[..at]
        .iter()
        .filter(|message| message.role == ChatRole::System)
        .chain(&messages[at..])
        .cloned()
        .collect()
}

/// The index where `messages` start under `window`, or `None` when the
/// history fits it or has no place to cut.
fn start(messages: &[ChatMessage], window: usize) -> Option<usize> {
    let history = &messages[..history_end(messages)];
    // The engine counts no system message, so the kernel gets the messages
    // without them.
    let talk: Vec<usize> = (0..history.len())
        .filter(|at| history[*at].role != ChatRole::System)
        .collect();
    if talk.len() <= window {
        return None;
    }
    let starts: Vec<usize> = places(history)
        .into_iter()
        .filter_map(|at| talk.binary_search(&at).ok())
        .collect();
    match first_kept(&starts, talk.len(), window) {
        0 => None,
        kept => talk.get(kept).copied(),
    }
}

/// `model` with the history of each request cut to `window` messages.
#[must_use]
pub fn wrap(model: Arc<dyn AgentModel>, window: u32) -> Arc<dyn AgentModel> {
    Arc::new(Capped {
        inner: model,
        window: usize::try_from(window).unwrap_or(usize::MAX),
    })
}

/// A model that never reads more history than the window.
#[derive(Debug)]
struct Capped {
    /// The model that answers.
    inner: Arc<dyn AgentModel>,
    /// The most messages of history in one request.
    window: usize,
}

impl Capped {
    /// `request` with its history cut, or `None` when it fits.
    fn capped(&self, request: &ChatRequest) -> Option<ChatRequest> {
        let at = start(&request.messages, self.window)?;
        let messages = cut(&request.messages, at);
        Some(crate::request_parts::with_messages(request, messages))
    }
}

// Clone class `model-wrapper-forwards`: this impl passes `model_id`,
// `cost_usd_micros` and `chat_stream` on to the inner model, as each
// wrapper of the daemon stack does. The engine gives each a default, so a
// left-out one still compiles. The test `daemon::tests::stack` fails when
// a wrapper of the stack drops one.
impl AgentModel for Capped {
    fn chat<'a>(
        &'a self,
        request: &'a ChatRequest,
    ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        Box::pin(async move {
            match self.capped(request) {
                Some(request) => self.inner.chat(&request).await,
                None => self.inner.chat(request).await,
            }
        })
    }

    fn model_id(&self) -> Option<&str> {
        self.inner.model_id()
    }

    fn cost_usd_micros(&self, usage: &TokenUsage) -> Option<u64> {
        self.inner.cost_usd_micros(usage)
    }

    fn chat_stream<'a>(
        &'a self,
        request: &'a ChatRequest,
        on_delta: &'a (dyn Fn(&str) + Send + Sync),
    ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        Box::pin(async move {
            match self.capped(request) {
                Some(request) => self.inner.chat_stream(&request, on_delta).await,
                None => self.inner.chat_stream(request, on_delta).await,
            }
        })
    }
}

#[cfg(test)]
mod tests;

#[cfg(all(
    test,
    feature = "claude",
    feature = "compaction",
    feature = "masking",
    feature = "op-plan",
    feature = "skills"
))]
mod readers;
