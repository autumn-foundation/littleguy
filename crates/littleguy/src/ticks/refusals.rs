//! The engine checks read-only runs before it asks `TickRuns`. Keep that
//! check and its transcript. Give the model the same workspace refusal as
//! `TickRuns` on the next call, before the catalog hides the tool names.

use std::collections::BTreeSet;
use std::sync::Arc;

use autumn_harvest_agent::{
    AgentError, AgentModel, BoxFuture, ChatRequest, ChatResponse, ChatRole, ContentPart,
    TokenUsage, Tool,
};
use littleguy_core::permissions::{Capability, Why, classify, refusal};

/// The denial from `ToolRules::read_only` in autumn-harvest-agent 0.12.
const READ_ONLY: &str = r#"{"error":"denied by policy: this run may only read data"}"#;

/// The model of a daemon whose ticks run read-only in the engine.
pub fn wrap(inner: Arc<dyn AgentModel>, tools: &[Arc<dyn Tool>]) -> Arc<dyn AgentModel> {
    let writes = tools
        .iter()
        .filter(|tool| {
            classify(tool.name(), tool.effect(), tool.uses_workspace()) == Capability::Workspace
        })
        .map(|tool| tool.name().to_owned())
        .collect();
    Arc::new(TickHints { inner, writes })
}

#[derive(Debug)]
struct TickHints {
    inner: Arc<dyn AgentModel>,
    writes: BTreeSet<String>,
}

impl TickHints {
    /// Copy only on a match. A call id can recur, so each result takes
    /// the newest call of its id in this tick.
    fn shown(writes: &BTreeSet<String>, request: &ChatRequest) -> Option<ChatRequest> {
        let messages = &request.messages;
        let start = messages.iter().rposition(crate::engine_note::opens_turn)?;
        if !matches!(messages[start].content.first(), Some(ContentPart::Text(text)) if crate::wake::is_tick(text))
        {
            return None;
        }
        let mut pending = BTreeSet::new();
        let mut shown = None;
        for (i, message) in messages.iter().enumerate().skip(start + 1) {
            for (j, part) in message.content.iter().enumerate() {
                match part {
                    ContentPart::ToolCall { id, name, .. }
                        if message.role == ChatRole::Assistant =>
                    {
                        if writes.contains(name) {
                            pending.insert(id);
                        } else {
                            pending.remove(id);
                        }
                    }
                    ContentPart::ToolResult {
                        tool_call_id,
                        content,
                    } if message.role == ChatRole::Tool
                        && pending.remove(tool_call_id)
                        && content == READ_ONLY =>
                    {
                        let reason = refusal(Why::WorkspaceOff);
                        let copy = shown.get_or_insert_with(|| request.clone());
                        copy.messages[i].content[j] = ContentPart::ToolResult {
                            tool_call_id: tool_call_id.clone(),
                            content:
                                serde_json::json!({"error": format!("denied by policy: {reason}")})
                                    .to_string(),
                        };
                    }
                    _ => {}
                }
            }
        }
        shown
    }
}

// Clone class `model-wrapper-forwards`: this impl passes `model_id`,
// `cost_usd_micros` and `chat_stream` on to the inner model, as each
// wrapper of the daemon stack does. The engine gives each a default, so a
// left-out one still compiles. The test `daemon::tests::stack` fails when
// a wrapper of the stack drops one.
impl AgentModel for TickHints {
    fn chat<'a>(
        &'a self,
        request: &'a ChatRequest,
    ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        Box::pin(async move {
            match Self::shown(&self.writes, request) {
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
            match Self::shown(&self.writes, request) {
                Some(request) => self.inner.chat_stream(&request, on_delta).await,
                None => self.inner.chat_stream(request, on_delta).await,
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use autumn_harvest_agent::ChatMessage;

    #[test]
    fn only_the_current_tick_and_latest_call_of_an_id_get_the_hint() {
        let writes = BTreeSet::from([String::from("write_file")]);
        let tick = ChatMessage::text(ChatRole::User, crate::wake::HEARTBEAT_MARK);
        let call = |name: &str| ChatMessage {
            role: ChatRole::Assistant,
            content: vec![ContentPart::ToolCall {
                id: String::from("same"),
                name: name.to_owned(),
                arguments: serde_json::json!({}),
            }],
        };
        let result = |text: &str| ChatMessage {
            role: ChatRole::Tool,
            content: vec![ContentPart::ToolResult {
                tool_call_id: String::from("same"),
                content: text.to_owned(),
            }],
        };
        let denied = result(READ_ONLY);
        let mut request = ChatRequest {
            messages: vec![
                tick.clone(),
                call("write_file"),
                denied.clone(),
                ChatMessage::text(ChatRole::User, "hello"),
            ],
            tools: Vec::new(),
            max_tokens: None,
            temperature: None,
            draw: None,
        };
        assert!(TickHints::shown(&writes, &request).is_none());
        request
            .messages
            .extend([tick, call("write_file"), call("send"), denied.clone()]);
        assert!(TickHints::shown(&writes, &request).is_none());
        request
            .messages
            .extend([call("write_file"), result("saved")]);
        assert!(TickHints::shown(&writes, &request).is_none());
        request.messages.extend([call("write_file"), denied]);
        let shown = TickHints::shown(&writes, &request).unwrap();
        assert_eq!(shown.messages[..11], request.messages[..11]);
        assert_ne!(shown.messages[11], request.messages[11]);
    }
}
