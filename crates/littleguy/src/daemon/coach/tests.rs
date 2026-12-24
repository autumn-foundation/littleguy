use std::path::Path;
use std::sync::{Arc, Mutex};

use autumn_harvest_agent::{
    AgentError, AgentModel, BoxFuture, ChatRequest, ChatResponse, ContentPart, StopReason,
    TokenUsage,
};
use littleguy_core::{Config, OwnerName, RefineConfig};

use super::*;
use crate::daemon::Daemon;

const UID: u32 = 1000;

const TEXT: &str = "Watch Rust news and tell me about anything interesting.";

/// A model that gives each reply once, and keeps what it was asked.
#[derive(Debug, Default)]
struct Script {
    replies: Mutex<Vec<&'static str>>,
    asked: Mutex<Vec<String>>,
}

impl AgentModel for Script {
    fn chat<'a>(
        &'a self,
        request: &'a ChatRequest,
    ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        self.asked.lock().unwrap().push(format!("{request:?}"));
        let reply = self.replies.lock().unwrap().remove(0);
        Box::pin(async move {
            Ok(ChatResponse {
                content: vec![ContentPart::Text(reply.to_owned())],
                stop_reason: StopReason::EndTurn,
                usage: TokenUsage::new(1, 1),
            })
        })
    }
}

fn open(dir: &Path, refine: bool, replies: &[&'static str]) -> (Daemon, Arc<Script>) {
    let mut config = Config::for_owner(OwnerName::new("mark").unwrap());
    config.refine = refine.then(RefineConfig::default);
    let model = Arc::new(Script {
        replies: Mutex::new(replies.to_vec()),
        asked: Mutex::default(),
    });
    let daemon = Daemon::open(
        &dir.join("lg.db"),
        &config,
        Arc::clone(&model) as Arc<dyn AgentModel>,
        UID,
        false,
    )
    .unwrap();
    (daemon, model)
}

fn quote_request(text: &str) -> Request {
    let item = |id: &str, ask: &str| CoachItem {
        id: id.to_owned(),
        ask: ask.to_owned(),
    };
    Request::CoachQuotes {
        text: text.to_owned(),
        items: vec![
            item("purpose", "What is this agent for?"),
            item("sources", "Which sources should it trust?"),
        ],
    }
}

fn tidy_request(answer: &str) -> Request {
    Request::CoachTidy {
        text: TEXT.to_owned(),
        ask: String::from("What is worth telling you?"),
        answer: answer.to_owned(),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn only_a_quote_that_the_text_holds_comes_back() {
    let dir = tempfile::tempdir().unwrap();
    let reply = r#"{"purpose": "Watch Rust news", "sources": "the official Rust blog"}"#;
    let (mut daemon, model) = open(dir.path(), true, &[reply]);
    assert_eq!(
        daemon.handle_request(UID, quote_request(TEXT)).await,
        Response::CoachQuotes {
            quotes: vec![CoachQuote {
                id: String::from("purpose"),
                quote: String::from("Watch Rust news"),
            }],
        }
    );
    assert!(model.asked.lock().unwrap()[0].contains("Which sources should it trust?"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_blank_text_costs_no_model_call() {
    let dir = tempfile::tempdir().unwrap();
    let (mut daemon, model) = open(dir.path(), true, &[]);
    assert_eq!(
        daemon.handle_request(UID, quote_request(" ")).await,
        Response::CoachQuotes { quotes: Vec::new() }
    );
    assert_eq!(model.asked.lock().unwrap().len(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_edit_gets_one_more_try_with_its_reason() {
    let dir = tempfile::tempdir().unwrap();
    let long = r#"{"replace": "anything interesting", "with": "5 releases"}"#;
    let good = r#"{"replace": "anything interesting", "with": "new releases"}"#;
    let (mut daemon, model) = open(dir.path(), true, &[long, good]);
    let Response::CoachTidy { edit, why } = daemon
        .handle_request(UID, tidy_request("new releases"))
        .await
    else {
        panic!("expected an edit");
    };
    assert_eq!(edit.unwrap().with, "new releases");
    assert_eq!(why, None);
    assert!(model.asked.lock().unwrap()[1].contains("the edit brings"));
}

#[tokio::test(flavor = "multi_thread")]
async fn two_refused_edits_give_the_reason_and_no_edit() {
    let dir = tempfile::tempdir().unwrap();
    let (mut daemon, _) = open(dir.path(), true, &["no", "no"]);
    assert_eq!(
        daemon
            .handle_request(UID, tidy_request("new releases"))
            .await,
        Response::CoachTidy {
            edit: None,
            why: Some(String::from("the reply holds no edit")),
        }
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_coach_is_off_without_refine_and_refuses_what_is_too_long() {
    let dir = tempfile::tempdir().unwrap();
    let (mut daemon, _) = open(dir.path(), false, &[]);
    let off = daemon.handle_request(UID, quote_request(TEXT)).await;
    assert!(matches!(off, Response::Off { message } if message.contains("[refine]")));

    let dir = tempfile::tempdir().unwrap();
    let (mut daemon, model) = open(dir.path(), true, &[]);
    let long = "x".repeat(MAX_TEXT_BYTES + 1);
    for (case, request) in [
        ("a long text", quote_request(&long)),
        (
            "a long answer",
            tidy_request(&"x".repeat(MAX_ANSWER_CHARS + 1)),
        ),
        ("a blank answer", tidy_request(" ")),
    ] {
        let refused = daemon.handle_request(UID, request).await;
        assert!(matches!(refused, Response::Error { .. }), "{case}");
    }
    let refused = daemon.handle_request(UID + 1, quote_request(TEXT)).await;
    assert!(matches!(refused, Response::Error { message } if message.contains("only the owner")));
    assert_eq!(model.asked.lock().unwrap().len(), 0);
}
