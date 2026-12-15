//! The profile of the owner in each model call of the assistant (ADR 0066).
//!
//! The owner writes `[user] about` once, in `lg.toml` or on zerg. A model
//! wrapper puts it in a system message before every other message of a
//! request. It sits outside the engine profile for two reasons.
//!
//! - The refine loop can replace the system prompt with an overlay. The
//!   profile must not go with it, and a proposer must not copy a stale
//!   profile into a new prompt.
//! - The profile is the most stable text of a request. So it goes first,
//!   ahead of the memory snapshot that changes each op, and a provider
//!   cache keeps it in the prefix.

use std::sync::Arc;

use autumn_harvest_agent::{
    AgentError, AgentModel, BoxFuture, ChatMessage, ChatRequest, ChatResponse, ChatRole, TokenUsage,
};
use littleguy_core::UserConfig;

/// The head of the profile message. It tells the model whose words follow
/// and that its own notes live elsewhere.
const HEAD: &str = "The owner wrote this profile of themselves. \
Read it as their own words. \
It changes only when they change it. \
Keep what you learn about them in your memory, not here.";

/// The head of the instructions. It tells the model whose rules follow and
/// how they rank.
const AGENTS_HEAD: &str = "The owner wrote these standing instructions for every agent of theirs, \
as an AGENTS.md. \
Follow them in each task. \
A request of the owner in the conversation wins over them. \
They change only when the owner changes them.";

/// The system message of `user`, or `None` when it sets no text.
#[must_use]
pub fn message(user: &UserConfig) -> Option<ChatMessage> {
    let mut parts = Vec::new();
    if let Some(rules) = &user.agents_md {
        parts.push(format!(
            "{AGENTS_HEAD}\n<owner_agents_md>\n{rules}\n</owner_agents_md>"
        ));
    }
    if let Some(about) = &user.about {
        parts.push(format!(
            "{HEAD}\n<owner_profile>\n{about}\n</owner_profile>"
        ));
    }
    if parts.is_empty() {
        return None;
    }
    Some(ChatMessage::text(ChatRole::System, parts.join("\n\n")))
}

/// `model` with the texts of `user` first in each request. With no text,
/// the model is returned as it is.
#[must_use]
pub fn wrap(model: Arc<dyn AgentModel>, user: &UserConfig) -> Arc<dyn AgentModel> {
    match message(user) {
        None => model,
        Some(message) => Arc::new(WithProfile {
            inner: model,
            message,
        }),
    }
}

/// A model that sends the owner profile ahead of each request.
#[derive(Debug)]
struct WithProfile {
    /// The model that answers.
    inner: Arc<dyn AgentModel>,
    /// The profile message.
    message: ChatMessage,
}

impl WithProfile {
    /// `request` with the profile as its first message.
    fn with_profile(&self, request: &ChatRequest) -> ChatRequest {
        let mut request = request.clone();
        request.messages.insert(0, self.message.clone());
        request
    }
}

// Clone class `model-wrapper-forwards`: this impl passes `model_id`,
// `cost_usd_micros` and `chat_stream` on to the inner model, as each
// wrapper of the daemon stack does. The engine gives each a default, so a
// left-out one still compiles. The test `daemon::tests::stack` fails when
// a wrapper of the stack drops one.
impl AgentModel for WithProfile {
    fn chat<'a>(
        &'a self,
        request: &'a ChatRequest,
    ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        Box::pin(async move { self.inner.chat(&self.with_profile(request)).await })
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
                .chat_stream(&self.with_profile(request), on_delta)
                .await
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use autumn_harvest_agent::{ContentPart, StopReason};

    use super::*;

    /// A model that keeps each request it gets.
    #[derive(Debug, Default)]
    struct Seen {
        requests: Mutex<Vec<ChatRequest>>,
    }

    impl Seen {
        fn first(&self) -> ChatRequest {
            self.requests.lock().unwrap()[0].clone()
        }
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
            Some("seen-1")
        }

        fn cost_usd_micros(&self, usage: &TokenUsage) -> Option<u64> {
            Some(u64::from(usage.input_tokens) * 7)
        }
    }

    fn request() -> ChatRequest {
        ChatRequest {
            messages: vec![
                ChatMessage::text(ChatRole::System, "You are littleguy."),
                ChatMessage::text(ChatRole::User, "hi"),
            ],
            tools: Vec::new(),
            max_tokens: None,
            temperature: None,
            draw: None,
        }
    }

    fn text(message: &ChatMessage) -> String {
        message
            .content
            .iter()
            .filter_map(|part| match part {
                ContentPart::Text(text) => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }

    fn profile(about: &str) -> UserConfig {
        UserConfig {
            about: Some(about.to_owned()),
            agents_md: None,
        }
    }

    #[tokio::test]
    async fn the_profile_goes_first_and_the_request_keeps_the_rest() {
        let seen = Arc::new(Seen::default());
        let model = wrap(seen.clone(), &profile("I am Mark."));
        model.chat(&request()).await.unwrap();
        let sent = seen.first();
        assert_eq!(sent.messages.len(), 3);
        assert_eq!(sent.messages[0].role, ChatRole::System);
        let head = text(&sent.messages[0]);
        assert!(
            head.contains("<owner_profile>\nI am Mark.\n</owner_profile>"),
            "{head}"
        );
        assert_eq!(&sent.messages[1..], &request().messages[..]);
    }

    #[tokio::test]
    async fn a_stream_takes_the_profile_too() {
        let seen = Arc::new(Seen::default());
        let model = wrap(seen.clone(), &profile("I am Mark."));
        model.chat_stream(&request(), &|_| {}).await.unwrap();
        assert!(text(&seen.first().messages[0]).contains("I am Mark."));
    }

    #[tokio::test]
    async fn no_profile_leaves_the_model_as_it_is() {
        let seen = Arc::new(Seen::default());
        let model = wrap(seen.clone(), &UserConfig::default());
        model.chat(&request()).await.unwrap();
        assert_eq!(seen.first().messages, request().messages);
    }

    #[test]
    fn the_wrapper_keeps_the_id_and_the_price() {
        let model = wrap(Arc::new(Seen::default()), &profile("x"));
        assert_eq!(model.model_id(), Some("seen-1"));
        assert_eq!(model.cost_usd_micros(&TokenUsage::new(3, 1)), Some(21));
    }

    #[tokio::test]
    async fn the_same_profile_sends_the_same_bytes_each_time() {
        // A provider cache needs the same prefix in each call.
        let seen = Arc::new(Seen::default());
        let model = wrap(seen.clone(), &profile("I am Mark."));
        model.chat(&request()).await.unwrap();
        model.chat(&request()).await.unwrap();
        let requests = seen.requests.lock().unwrap();
        assert_eq!(requests[0].messages[0], requests[1].messages[0]);
    }

    #[tokio::test]
    async fn the_agents_md_goes_first_and_alone_works_too() {
        let seen = Arc::new(Seen::default());
        let both = UserConfig {
            about: Some(String::from("I am Mark.")),
            agents_md: Some(String::from("Ship tests.")),
        };
        let model = wrap(seen.clone(), &both);
        model.chat(&request()).await.unwrap();
        let head = text(&seen.first().messages[0]);
        let rules = head.find("<owner_agents_md>\nShip tests.\n</owner_agents_md>");
        let about = head.find("<owner_profile>");
        assert!(
            rules.is_some() && about.is_some() && rules < about,
            "{head}"
        );

        let seen = Arc::new(Seen::default());
        let alone = UserConfig {
            about: None,
            agents_md: Some(String::from("Ship tests.")),
        };
        wrap(seen.clone(), &alone).chat(&request()).await.unwrap();
        let sent = seen.first();
        assert_eq!(sent.messages.len(), 3);
        let head = text(&sent.messages[0]);
        assert!(
            head.contains("AGENTS.md") && !head.contains("<owner_profile>"),
            "{head}"
        );
    }
}
