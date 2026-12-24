//! The request that a daemon sends passes the prompt linter (ADR
//! `lg-lint`).
//!
//! The linter reads files on its own. Only a real request shows a bug of
//! the assembly: a part that changes before a part that does not, tools in
//! another order, or a tool whose schema is looser than its text.

use autumn_harvest_agent::{
    AgentError, BoxFuture, ChatRequest, ChatResponse, ChatRole, ContentPart, StopReason, TokenUsage,
};
use littleguy_lint::{Diagnostic, Kind, PromptBundle, Role, Segment, Severity, Stability, Trust};

use super::*;

/// A model that keeps each request.
#[derive(Debug, Default)]
struct Keeper {
    requests: std::sync::Mutex<Vec<ChatRequest>>,
}

impl AgentModel for Keeper {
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
}

fn segment(origin: &str, role: Role, stability: Stability, text: &str) -> Segment {
    Segment {
        origin: origin.to_owned(),
        role,
        stability,
        trust: Trust::Owner,
        kind: Kind::Other,
        text: text.to_owned(),
    }
}

/// `request` as the linter reads it. The memory snapshot is the only part
/// of the system prompt that may change between two messages.
fn bundle(request: &ChatRequest) -> PromptBundle {
    let mut system = Vec::new();
    let mut turns = Vec::new();
    for message in &request.messages {
        for part in &message.content {
            let (role, text) = match (message.role, part) {
                (ChatRole::System, ContentPart::Text(text)) => {
                    system.push(text.as_str());
                    continue;
                }
                (ChatRole::Assistant, ContentPart::Text(text)) => (Role::Assistant, text),
                (_, ContentPart::Text(text)) => (Role::User, text),
                (_, ContentPart::ToolResult { content, .. }) => (Role::Tool, content),
                (_, ContentPart::ToolCall { .. }) => continue,
            };
            let origin = format!("turn {}", turns.len());
            turns.push(segment(&origin, role, Stability::Turn, text));
        }
    }
    let system = system.join("\n\n");
    let (frozen, snapshot) = littleguy_models::prefix::split_snapshot(&system);
    let mut segments = vec![
        segment("tier 0", Role::System, Stability::Static, frozen),
        segment("memory", Role::System, Stability::Volatile, snapshot),
    ];
    segments.append(&mut turns);
    let tools = serde_json::to_string(&request.tools).unwrap();
    PromptBundle {
        segments,
        skills: Vec::new(),
        tools: serde_json::from_str(&tools).unwrap(),
    }
}

/// The bundles of two messages to a daemon on `lg.toml.example`, with every
/// tool in the request and none behind the catalog.
async fn two_requests() -> (PromptBundle, PromptBundle) {
    let dir = tempfile::tempdir().unwrap();
    let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../lg.toml.example");
    let mut config = Config::load(&example).unwrap();
    config.tools.catalog = Some(false);
    let model = Arc::new(Keeper::default());
    let mut daemon = Daemon::open(
        &dir.path().join("lg.db"),
        &config,
        Arc::clone(&model) as Arc<dyn AgentModel>,
        UID,
        false,
    )
    .unwrap();
    daemon.handle_request(UID, request("m1", "hello")).await;
    let first = bundle(model.requests.lock().unwrap().last().unwrap());
    daemon
        .handle_request(UID, request("m2", "hello again"))
        .await;
    let second = bundle(model.requests.lock().unwrap().last().unwrap());
    (first, second)
}

fn errors(found: Vec<Diagnostic>) -> Vec<String> {
    found
        .into_iter()
        .filter(|finding| finding.severity == Severity::Error)
        .map(|finding| finding.to_string())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_request_of_a_daemon_passes_the_prompt_linter() {
    let (first, second) = Box::pin(two_requests()).await;
    assert!(!second.tools.is_empty() && second.segments.len() > first.segments.len());
    let found = errors(littleguy_lint::lint(&second));
    assert!(found.is_empty(), "{}", found.join("\n"));
    let found = errors(littleguy_lint::compare(&first, &second));
    assert!(found.is_empty(), "{}", found.join("\n"));
}

/// The default system prompt is the charter of each agent with no own one.
#[test]
fn the_house_prompt_passes_the_prompt_linter() {
    let house = littleguy_core::config::DEFAULT_SYSTEM;
    assert_eq!(littleguy_lint::lint_text(Kind::Charter, "house", house), []);
}
