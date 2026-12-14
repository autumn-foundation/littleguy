//! A note of a failed call is a dated note (ADR `a-failed-call-is-a-dated-note`).
//!
//! An agent writes down what failed: "`open_pr` returns 403", "`run_code` is
//! refused on a tick". Later the owner, zerg or a new build fixes it. The
//! note stays, and the agent trusts it over the tool. It never calls the
//! tool again, so it never learns that the fix landed. A coding agent did
//! this on 2026-12-13: zerg fixed its draft PRs, and it still asked the
//! owner to open each one.
//!
//! A fix outside the agent changes nothing that the agent sees. Its build,
//! its config and its tools can all stay the same. So no mark on the note
//! can tell when the note goes stale. The rule goes to the model instead:
//! a model wrapper adds one system message after the leading system
//! messages of each request. It says
//! that such a note records one past attempt, and that the agent calls
//! the tool once before it relies on the note.
//!
//! The text never changes, so a provider cache keeps it in the prefix.

use std::sync::Arc;

use autumn_harvest_agent::{
    AgentError, AgentModel, BoxFuture, ChatMessage, ChatRequest, ChatResponse, ChatRole, TokenUsage,
};

/// The rule. It names no tool, so a build without a feature still reads
/// true.
pub const RULE: &str = "The harness adds this rule. \
Your notes and memory say what was true when you wrote them. \
A note that a tool failed, was refused or was missing records one past attempt. \
The owner, the fleet or a new build may have fixed the cause since. \
When a task needs that tool, call it once before you rely on the note. \
Then update the note with the date and the result. \
Do not ask the owner to do something by hand only because an old note says that the tool fails.";

/// `model` with the rule after the system prompt of each request.
#[must_use]
pub fn wrap(model: Arc<dyn AgentModel>) -> Arc<dyn AgentModel> {
    Arc::new(WithRule {
        inner: model,
        message: ChatMessage::text(ChatRole::System, RULE),
    })
}

/// A model that adds the rule to each request.
#[derive(Debug)]
struct WithRule {
    /// The model that answers.
    inner: Arc<dyn AgentModel>,
    /// The rule message.
    message: ChatMessage,
}

impl WithRule {
    /// `request` with the rule after its leading system messages.
    ///
    /// The first message stays the system prompt or the pass prompt. Code
    /// that reads the first message to tell a pass from a turn still works.
    fn with_rule(&self, request: &ChatRequest) -> ChatRequest {
        let mut request = request.clone();
        let at = request
            .messages
            .iter()
            .take_while(|message| message.role == ChatRole::System)
            .count();
        request.messages.insert(at, self.message.clone());
        request
    }
}

impl AgentModel for WithRule {
    fn chat<'a>(
        &'a self,
        request: &'a ChatRequest,
    ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        Box::pin(async move { self.inner.chat(&self.with_rule(request)).await })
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
            self.inner
                .chat_stream(&self.with_rule(request), on_delta)
                .await
        })
    }
}

#[cfg(test)]
mod tests;
