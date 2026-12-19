//! A tick shows the tools of a chat (ADR `a-tick-shows-the-chat-tools`).
//!
//! The engine gives a chat its memory tool at `tools[0]`. A tick with no
//! `[compaction]` may not write memory, so the engine gives it no memory
//! tool. The tools are the head of each request, and a provider cache
//! matches a request from its first byte. So the tools of a tick differ
//! from the tools of a chat at byte 0, and the two share no cache.
//!
//! This wrapper puts the definition of the engine memory tool first in a
//! request with tools, a memory snapshot and no memory tool. The tools of a tick then match
//! the tools of a chat byte for byte. The tool does not run in the tick:
//! the engine knows no memory tool in a run with no memory scope, so the
//! call fails and writes nothing. The read-only rule of a tick refuses an
//! unknown tool too.
//!
//! A run with no memory scope, such as a research source run, has no
//! memory snapshot. It does not share a prompt with a chat, so it gains
//! nothing from the tool and keeps its own tools.

use std::sync::Arc;

use autumn_harvest_agent::memory::{MEMORY_TOOL, MemoryTool};
use autumn_harvest_agent::{
    AgentError, AgentModel, BoxFuture, ChatRequest, ChatResponse, ChatRole, ContentPart,
    TokenUsage, ToolDefinition,
};
use littleguy_models::prefix::split_snapshot;

/// `model` with the memory tool in each request that has tools.
#[must_use]
pub fn wrap(model: Arc<dyn AgentModel>) -> Arc<dyn AgentModel> {
    Arc::new(SameTools {
        inner: model,
        memory: MemoryTool::definition(),
    })
}

/// A model that shows the tools of a chat in every request with tools.
#[derive(Debug)]
struct SameTools {
    /// The model that answers.
    inner: Arc<dyn AgentModel>,
    /// The definition of the engine memory tool.
    memory: ToolDefinition,
}

impl SameTools {
    /// `request` with the memory tool first, or `None` when it has no
    /// tools, no memory snapshot or the memory tool already. `None` sends
    /// the request as it is, with no copy.
    fn shown(&self, request: &ChatRequest) -> Option<ChatRequest> {
        // A pass with no tools, such as a consolidation, keeps its own
        // prefix: it shares no cache with a chat anyway.
        if request.tools.is_empty()
            || request.tools.iter().any(|tool| tool.name == MEMORY_TOOL)
            || !remembers(request)
        {
            return None;
        }
        let mut shown = request.clone();
        shown.tools.insert(0, self.memory.clone());
        Some(shown)
    }
}

/// Whether the system text of `request` holds a memory snapshot. Only a
/// run with a memory scope gets one, and only such a run shares a prompt
/// with a chat.
fn remembers(request: &ChatRequest) -> bool {
    request
        .messages
        .iter()
        .filter(|message| message.role == ChatRole::System)
        .flat_map(|message| &message.content)
        .any(|part| match part {
            ContentPart::Text(text) => !split_snapshot(text).1.is_empty(),
            _ => false,
        })
}

// Clone class `model-wrapper-forwards`: this impl passes `model_id`,
// `cost_usd_micros` and `chat_stream` on to the inner model, as each
// wrapper of the daemon stack does. The engine gives each a default, so a
// left-out one still compiles. The test `daemon::tests::stack` fails when
// a wrapper of the stack drops one.
impl AgentModel for SameTools {
    fn chat<'a>(
        &'a self,
        request: &'a ChatRequest,
    ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        Box::pin(async move {
            match self.shown(request) {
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
            match self.shown(request) {
                Some(request) => self.inner.chat_stream(&request, on_delta).await,
                None => self.inner.chat_stream(request, on_delta).await,
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use autumn_harvest_agent::memory::{InMemoryMemoryStore, MemoryScope};
    use autumn_harvest_agent::{ChatMessage, StopReason, Tool};
    use littleguy_models::prefix::MEMORY_HEAD;

    use super::*;

    /// A model that keeps each request that it gets.
    #[derive(Debug, Default)]
    struct Seen {
        requests: Mutex<Vec<ChatRequest>>,
    }

    impl AgentModel for Seen {
        fn chat<'a>(
            &'a self,
            request: &'a ChatRequest,
        ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
            self.requests.lock().unwrap().push(request.clone());
            Box::pin(async {
                Ok(ChatResponse {
                    content: vec![ContentPart::Text(String::from("ok"))],
                    stop_reason: StopReason::EndTurn,
                    usage: TokenUsage::new(1, 1),
                })
            })
        }

        fn model_id(&self) -> Option<&str> {
            Some("seen")
        }
    }

    fn tool(name: &str) -> ToolDefinition {
        ToolDefinition {
            name: name.to_owned(),
            description: format!("The tool {name}."),
            input_schema: serde_json::json!({"type": "object"}),
        }
    }

    fn request(tools: Vec<ToolDefinition>) -> ChatRequest {
        ChatRequest {
            messages: vec![
                ChatMessage::text(
                    ChatRole::System,
                    format!("You are littleguy.\n\n{MEMORY_HEAD} in a block."),
                ),
                ChatMessage::text(ChatRole::User, "check in"),
            ],
            tools,
            max_tokens: Some(64),
            temperature: None,
            draw: None,
        }
    }

    /// The definition that a chat sends: the memory tool of the engine,
    /// bound to a store, as the harness builds it.
    fn chat_memory() -> ToolDefinition {
        let store = Arc::new(InMemoryMemoryStore::new());
        MemoryTool::new(store, MemoryScope::agent()).definition()
    }

    fn same() -> SameTools {
        SameTools {
            inner: Arc::new(Seen::default()),
            memory: MemoryTool::definition(),
        }
    }

    #[test]
    fn a_tick_gets_the_memory_tool_of_a_chat_first() {
        let tick = request(vec![tool("read_file"), tool("plan")]);
        let shown = same().shown(&tick).expect("the tick gets the tool");
        assert_eq!(shown.tools.len(), 3);
        assert_eq!(shown.tools[0], chat_memory());
        assert_eq!(
            serde_json::to_string(&shown.tools[0]).unwrap(),
            serde_json::to_string(&chat_memory()).unwrap(),
            "the bytes match the chat"
        );
        assert_eq!(shown.tools[1..], tick.tools[..]);
        assert_eq!(shown.messages, tick.messages);
    }

    #[test]
    fn a_chat_goes_as_it_is() {
        let chat = request(vec![chat_memory(), tool("read_file")]);
        assert!(same().shown(&chat).is_none());
        // A memory tool anywhere counts.
        let late = request(vec![tool("read_file"), chat_memory()]);
        assert!(same().shown(&late).is_none());
    }

    #[test]
    fn a_run_with_no_memory_snapshot_goes_as_it_is() {
        // A research source run has no memory scope, so no snapshot.
        let mut source = request(vec![tool("web_fetch")]);
        source.messages[0] = ChatMessage::text(ChatRole::System, "You read one source.");
        assert!(same().shown(&source).is_none());
    }

    #[test]
    fn a_request_with_no_tools_goes_as_it_is() {
        assert!(same().shown(&request(Vec::new())).is_none());
    }

    #[tokio::test]
    async fn the_wrapper_sends_the_shown_request_and_keeps_the_model() {
        let seen = Arc::new(Seen::default());
        let model = wrap(Arc::clone(&seen) as Arc<dyn AgentModel>);
        assert_eq!(model.model_id(), Some("seen"));
        model.chat(&request(vec![tool("plan")])).await.unwrap();
        model
            .chat_stream(&request(Vec::new()), &|_| {})
            .await
            .unwrap();
        let requests = seen.requests.lock().unwrap().clone();
        assert_eq!(requests[0].tools[0].name, MEMORY_TOOL);
        assert!(requests[1].tools.is_empty(), "a pass got a tool");
    }
}
