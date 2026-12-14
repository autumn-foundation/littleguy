//! The head of the window moves in halves (ADR
//! `the-window-moves-in-halves`).
//!
//! The engine keeps at most `window` messages of the conversation. At the
//! end of each op it drops the oldest ones, and it cuts at a user message.
//! Once the window is full, the head of the window moves at each op. The
//! provider caches a request as an exact byte prefix, so a new head misses
//! the cache for the whole conversation at each message.
//!
//! The engine cannot keep its head still, and littleguy cannot change the
//! engine. A model wrapper can only hide more messages from the front. So
//! this wrapper hides the messages before an anchor: an older user message.
//! The head stays at the anchor across ops, and the cache holds. When the
//! engine drops the anchor, the wrapper picks a new one about half a window
//! back from the end. So the head jumps once per half a window, and each
//! request sees between half the window and the whole window.
//!
//! The wrapper never cuts inside the current op, and it cuts only at a user
//! message. So no tool result loses its call. The anchor is the digest of
//! the text of its user message, per Tier 0 of the system prompt, so a
//! memory edit and the read-only head of a tick keep it, and an agent with
//! another system prompt keeps its own. The wrapper
//! changes only what the provider sees. The engine keeps its window.

use std::collections::{HashSet, VecDeque};
use std::sync::{Arc, Mutex, PoisonError};

use autumn_harvest_agent::{
    AgentError, AgentModel, BoxFuture, ChatMessage, ChatRequest, ChatResponse, ChatRole,
    ContentPart, TokenUsage,
};
use sha2::{Digest as _, Sha256};

/// The most anchors that the wrapper keeps, one per Tier 0. A few agents
/// with different system prompts can share a model.
const ANCHORS: usize = 8;

/// A SHA-256 digest.
type Digest = [u8; 32];

/// The digest of `texts`, each with its length first, so two splits of one
/// text differ.
fn digest<'a>(texts: impl IntoIterator<Item = &'a str>) -> Digest {
    let mut hash = Sha256::new();
    for text in texts {
        hash.update((text.len() as u64).to_le_bytes());
        hash.update(text.as_bytes());
    }
    hash.finalize().into()
}

/// The text parts of `message`, or `None` when it holds another part.
fn texts(message: &ChatMessage) -> Option<Vec<&str>> {
    message
        .content
        .iter()
        .map(|part| match part {
            ContentPart::Text(text) => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

/// The number of system messages at the head of `messages`.
fn leading(messages: &[ChatMessage]) -> usize {
    messages
        .iter()
        .position(|message| message.role != ChatRole::System)
        .unwrap_or(messages.len())
}

/// The key of `messages`: the digest of Tier 0 of the leading system text.
///
/// The memory snapshot comes last in the system prompt, and it changes
/// after each memory edit. So the key leaves it out, and an edit keeps the
/// anchor.
fn key(messages: &[ChatMessage]) -> Digest {
    let text = messages[..leading(messages)]
        .iter()
        .flat_map(|message| &message.content)
        .filter_map(|part| match part {
            ContentPart::Text(text) => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n\n");
    let (frozen, _) = littleguy_models::prefix::split_snapshot(&text);
    digest([frozen])
}

/// The index of the last assistant message with no tool call: the answer
/// that ended the last finished op. The current op starts after it.
fn boundary(messages: &[ChatMessage]) -> Option<usize> {
    messages.iter().rposition(|message| {
        message.role == ChatRole::Assistant
            && !message
                .content
                .iter()
                .any(|part| matches!(part, ContentPart::ToolCall { .. }))
    })
}

/// Each place where a cut may land, with the digest of its message.
///
/// A place is a user message of text alone before the last answer, so a
/// cut never lands inside the current op. No call may wait for its result
/// at a place, so no result loses its call.
fn candidates(messages: &[ChatMessage]) -> Vec<(usize, Digest)> {
    let Some(end) = boundary(messages) else {
        return Vec::new();
    };
    let mut open: HashSet<&str> = HashSet::new();
    let mut found = Vec::new();
    for (index, message) in messages[..end].iter().enumerate() {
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
        if message.role != ChatRole::User || !open.is_empty() || message.content.is_empty() {
            continue;
        }
        if let Some(texts) = texts(message) {
            found.push((index, digest(texts)));
        }
    }
    found
}

/// What the wrapper does with one request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Plan {
    /// The index of the message where the window starts, if it is cut.
    cut: Option<usize>,
    /// The new anchor to keep for the key, if it changes.
    store: Option<Digest>,
}

/// The plan for `messages`, with `stored` the anchor of their key.
///
/// The stored anchor holds while the engine keeps its message. With none
/// yet, the first place becomes the anchor and nothing is cut, so a fresh
/// start sends the whole window once. When the engine dropped the anchor,
/// the latest place that keeps at least `half` messages of history becomes
/// the anchor. With no such place, nothing changes.
fn plan(messages: &[ChatMessage], half: usize, stored: Option<Digest>) -> Plan {
    let places = candidates(messages);
    let Some(&(_, first)) = places.first() else {
        return Plan::default();
    };
    let Some(stored) = stored else {
        return Plan {
            cut: None,
            store: Some(first),
        };
    };
    // The history ends with the last answer, which the places come before.
    let end = boundary(messages).map_or(0, |end| end + 1);
    let kept = |at: usize| {
        messages[at..end]
            .iter()
            .filter(|message| message.role != ChatRole::System)
            .count()
    };
    // A text can come twice, such as a tick with no clock. The earliest
    // copy wins, so the head never jumps ahead of the anchor. A copy holds
    // only while it keeps half a window: when the engine dropped the copy
    // that the anchor was, a late copy must not shrink the window. The
    // first place is the head of the history, so it always holds.
    if let Some(&(at, _)) = places.iter().find(|(_, anchor)| *anchor == stored)
        && (at == places[0].0 || kept(at) >= half)
    {
        return Plan {
            cut: Some(at),
            store: None,
        };
    }
    // A jump picks the latest place that keeps half a window and whose text
    // no earlier place repeats. The next request then finds the anchor at
    // the same place, and the head does not move back.
    places
        .iter()
        .enumerate()
        .rev()
        .find(|&(index, &(at, anchor))| {
            kept(at) >= half
                && places[..index]
                    .iter()
                    .all(|(_, earlier)| *earlier != anchor)
        })
        .map_or_else(Plan::default, |(_, &(at, anchor))| Plan {
            cut: Some(at),
            store: Some(anchor),
        })
}

/// `messages` cut at `at`: each system message before it, in order, then
/// each message from `at` on.
fn cut(messages: &[ChatMessage], at: usize) -> Vec<ChatMessage> {
    messages[..at]
        .iter()
        .filter(|message| message.role == ChatRole::System)
        .chain(&messages[at..])
        .cloned()
        .collect()
}

/// `model` with the head of the window moving in halves of `window`. With
/// `None`, the switch is off and the model is returned as it is.
#[must_use]
pub fn wrap(model: Arc<dyn AgentModel>, window: Option<u32>) -> Arc<dyn AgentModel> {
    match window {
        None => model,
        Some(window) => Arc::new(Steady {
            inner: model,
            half: usize::try_from(window / 2).unwrap_or(usize::MAX),
            anchors: Mutex::default(),
        }),
    }
}

/// A model that keeps the head of the window still.
#[derive(Debug)]
struct Steady {
    /// The model that answers.
    inner: Arc<dyn AgentModel>,
    /// The fewest messages of history that a new anchor keeps.
    half: usize,
    /// The anchor of each key, the oldest first.
    anchors: Mutex<VecDeque<(Digest, Digest)>>,
}

impl Steady {
    /// The plan for `messages`, with the anchor of their key kept.
    fn plan(&self, messages: &[ChatMessage]) -> Plan {
        let key = key(messages);
        let mut anchors = self.anchors.lock().unwrap_or_else(PoisonError::into_inner);
        let stored = anchors
            .iter()
            .find(|(held, _)| *held == key)
            .map(|(_, anchor)| *anchor);
        let plan = plan(messages, self.half, stored);
        if let Some(anchor) = plan.store {
            anchors.retain(|(held, _)| *held != key);
            anchors.push_back((key, anchor));
            while anchors.len() > ANCHORS {
                anchors.pop_front();
            }
        }
        drop(anchors);
        plan
    }

    /// `request` with its head cut, or `None` when nothing changes.
    fn steadied(&self, request: &ChatRequest) -> Option<ChatRequest> {
        let at = self.plan(&request.messages).cut?;
        let messages = cut(&request.messages, at);
        (messages != request.messages).then(|| ChatRequest {
            messages,
            ..request.clone()
        })
    }
}

// Clone class `model-wrapper-forwards`: this impl passes `model_id`,
// `cost_usd_micros` and `chat_stream` on to the inner model, as each
// wrapper of the daemon stack does. The engine gives each a default, so a
// left-out one still compiles. The test `daemon::tests::stack` fails when
// a wrapper of the stack drops one.
impl AgentModel for Steady {
    fn chat<'a>(
        &'a self,
        request: &'a ChatRequest,
    ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        Box::pin(async move {
            match self.steadied(request) {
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
            match self.steadied(request) {
                Some(request) => self.inner.chat_stream(&request, on_delta).await,
                None => self.inner.chat_stream(request, on_delta).await,
            }
        })
    }
}

#[cfg(test)]
mod tests;
