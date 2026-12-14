use std::sync::Mutex;

use autumn_harvest_agent::{ContentPart, StopReason};

use littleguy_models::prefix::MEMORY_HEAD;

use super::*;

/// A model that keeps each request it gets.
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
            ChatMessage::text(ChatRole::User, "open the PR"),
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

#[tokio::test]
async fn the_rule_follows_the_system_prompt_and_the_rest_stays() {
    let seen = Arc::new(Seen::default());
    let model = wrap(seen.clone());
    model.chat(&request()).await.unwrap();
    model.chat_stream(&request(), &|_| {}).await.unwrap();
    let requests = seen.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 2);
    for sent in requests {
        assert_eq!(sent.messages.len(), 3);
        assert_eq!(text(&sent.messages[0]), "You are littleguy.");
        assert_eq!(sent.messages[1].role, ChatRole::System);
        assert_eq!(text(&sent.messages[1]), RULE);
        assert_eq!(text(&sent.messages[2]), "open the PR");
    }
    assert_eq!(model.model_id(), Some("seen-1"));
    assert_eq!(model.cost_usd_micros(&TokenUsage::new(2, 0)), Some(14));
}

#[tokio::test]
async fn a_request_with_no_system_prompt_gets_the_rule_first() {
    let seen = Arc::new(Seen::default());
    let model = wrap(seen.clone());
    let mut asked = request();
    asked.messages.remove(0);
    model.chat(&asked).await.unwrap();
    let sent = seen.requests.lock().unwrap()[0].clone();
    assert_eq!(sent.messages.len(), 2);
    assert_eq!(text(&sent.messages[0]), RULE);
    assert_eq!(text(&sent.messages[1]), "open the PR");
}

#[test]
fn the_rule_tells_the_agent_to_try_the_tool_again() {
    // The rule must name the habit that failed: trust in an old failure.
    assert!(RULE.contains("call it once before you rely on the note"));
    assert!(RULE.contains("update the note"));
    // It names no tool, so a build without a feature reads it as true.
    for tool in ["open_pr", "run_code", "start_job"] {
        assert!(!RULE.contains(tool), "{tool}");
    }
}

#[tokio::test]
async fn the_rule_goes_before_the_memory_snapshot_so_the_cache_keeps_it() {
    let seen = Arc::new(Seen::default());
    let model = wrap(seen.clone());
    let mut asked = request();
    let prompt = format!("You are littleguy.\n\n{MEMORY_HEAD}: fact one");
    asked.messages[0] = ChatMessage::text(ChatRole::System, prompt);
    model.chat(&asked).await.unwrap();
    let sent = seen.requests.lock().unwrap()[0].clone();
    assert_eq!(sent.messages.len(), 2);
    let system = text(&sent.messages[0]);
    let (frozen, snapshot) = split_snapshot(&system);
    assert_eq!(frozen, format!("You are littleguy.\n\n{RULE}"));
    assert_eq!(snapshot, format!("{MEMORY_HEAD}: fact one"));
}

#[tokio::test]
async fn a_system_message_that_is_all_snapshot_gets_the_rule_before_it() {
    let seen = Arc::new(Seen::default());
    let model = wrap(seen.clone());
    let mut asked = request();
    let snapshot = format!("{MEMORY_HEAD}: fact one");
    asked
        .messages
        .insert(1, ChatMessage::text(ChatRole::System, snapshot.clone()));
    model.chat(&asked).await.unwrap();
    let sent = seen.requests.lock().unwrap()[0].clone();
    assert_eq!(sent.messages.len(), 4);
    assert_eq!(text(&sent.messages[0]), "You are littleguy.");
    assert_eq!(text(&sent.messages[1]), RULE);
    assert_eq!(text(&sent.messages[2]), snapshot);
}
