//! The model stack keeps what the provider says of itself.
//!
//! Clone class `model-wrapper-forwards` (`cargo xtask clones`): each model
//! wrapper writes out `model_id`, `cost_usd_micros` and `chat_stream` to
//! reach its inner model. The engine gives each of the three a default, so a
//! wrapper that leaves one out still compiles. It then drops the model id,
//! the price of each call or the stream, and says nothing. This test builds
//! the stack that the daemon builds, with each wrapper on, and fails when
//! one copy stops passing the three on.

use std::sync::Mutex;

use autumn_harvest_agent::{
    AgentError, BoxFuture, ChatRequest, ChatResponse, ContentPart, StopReason,
};
use autumn_harvest_agent::{ChatMessage, ChatRole, TokenUsage};

use super::*;

/// A provider with an id, a price and a stream of its own.
#[derive(Debug)]
struct Provider;

impl AgentModel for Provider {
    fn chat<'a>(
        &'a self,
        _request: &'a ChatRequest,
    ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        Box::pin(async {
            Ok(ChatResponse {
                content: vec![ContentPart::Text(String::from("whole"))],
                stop_reason: StopReason::EndTurn,
                usage: TokenUsage::new(3, 1),
            })
        })
    }

    fn model_id(&self) -> Option<&str> {
        Some("provider-1")
    }

    fn cost_usd_micros(&self, usage: &TokenUsage) -> Option<u64> {
        Some(u64::from(usage.input_tokens) * 7 + u64::from(usage.output_tokens))
    }

    fn chat_stream<'a>(
        &'a self,
        request: &'a ChatRequest,
        on_delta: &'a (dyn Fn(&str) + Send + Sync),
    ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        on_delta("piece");
        self.chat(request)
    }
}

/// The name of each wrapper that this build puts in the stack, as its
/// `Debug` shows it. The stack below turns each of them on.
fn wrappers() -> Vec<&'static str> {
    [
        ("TickHints", true),
        ("SameTools", true),
        ("WithProfile", true),
        ("Planned", cfg!(feature = "op-plan")),
        ("Shown", cfg!(feature = "house-rules")),
        ("WithRule", cfg!(feature = "stale-notes")),
        ("Lens", cfg!(feature = "catalog")),
        ("Dropping", cfg!(feature = "skills")),
        ("Steady", cfg!(feature = "steady-window")),
        ("Capped", true),
        ("Masked", cfg!(feature = "masking")),
        ("Recapped", cfg!(feature = "compaction")),
        ("SkillLens", cfg!(feature = "skill-catalog")),
        ("Warm", cfg!(feature = "research")),
    ]
    .into_iter()
    .filter_map(|(name, on)| on.then_some(name))
    .collect()
}

#[tokio::test]
async fn every_wrapper_of_the_stack_keeps_the_id_the_price_and_the_stream() {
    let config = Config::parse(
        "owner = \"mark\"\n[user]\nabout = \"I keep bees.\"\n[research]\nconcurrency = 2",
    )
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let tools = crate::tools::Tools::new(&config.tools, &dir.path().join("lg.db"), None, None);
    #[cfg(feature = "house-rules")]
    let tools = tools.with_house_rules(Arc::new(crate::projects::house_rules::HouseRules::new(
        Arc::default(),
    )));
    let provider: Arc<dyn AgentModel> = Arc::new(Provider);
    let model = stacked(
        warmed(&provider, &config),
        true,
        &config,
        &tools,
        None,
        4096,
    );

    // Each wrapper is in the stack, so each copy is under test.
    let shape = format!("{model:?}");
    for name in wrappers() {
        assert!(
            shape.contains(&format!("{name} {{")),
            "{name} is off: {shape}"
        );
    }

    assert_eq!(model.model_id(), Some("provider-1"));
    assert_eq!(model.cost_usd_micros(&TokenUsage::new(3, 1)), Some(22));
    let pieces = Mutex::new(Vec::new());
    let request = ChatRequest {
        messages: vec![ChatMessage::text(ChatRole::User, "hi")],
        tools: Vec::new(),
        max_tokens: None,
        temperature: None,
        draw: None,
    };
    let answer = model
        .chat_stream(&request, &|delta| {
            pieces.lock().unwrap().push(delta.to_owned());
        })
        .await
        .unwrap();
    assert_eq!(answer.content, [ContentPart::Text(String::from("whole"))]);
    assert_eq!(*pieces.lock().unwrap(), ["piece"]);
}
