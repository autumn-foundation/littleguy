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

const ASK_REPEATS: &str = "messages that its";

/// Sends `text` with the message id `id`, and expects the reply "ok".
async fn say(daemon: &mut Daemon, id: &str, text: &str) {
    let chat = Request::Chat {
        message_id: id.to_owned(),
        text: text.to_owned(),
    };
    let answer = daemon.handle_request(UID, chat).await;
    assert!(
        matches!(answer, Response::Reply { .. }),
        "{id} got no reply"
    );
}

fn repeats_request() -> Request {
    Request::CoachRepeats {
        text: TEXT.to_owned(),
        aside: Vec::new(),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_correction_given_three_times_comes_back_with_its_quotes() {
    let dir = tempfile::tempdir().unwrap();
    // The history shows only the `cli-` turns. Both kinds are the owner's.
    // The frame of the colleague keeps its message out, so the ids are 1
    // to 4.
    let reply = r#"{"repeats": [{"line": "Keep an answer to five lines.", "messages": [
        {"id": 1, "quote": "keep it to five lines"},
        {"id": 3, "quote": "keep it to five lines"},
        {"id": 4, "quote": "Too long"}]}]}"#;
    let (mut daemon, model) = open(dir.path(), true, &["ok", "ok", "ok", "ok", "ok", reply]);
    say(&mut daemon, "zerg-1", "too long, keep it to five lines").await;
    say(&mut daemon, "cli-2", "what is new?").await;
    let colleague = Request::ChatFrom {
        message_id: String::from("zerg-3"),
        from: String::from("agent:mark.boss"),
        text: String::from("keep it to nine lines"),
    };
    daemon.handle_request(UID, colleague).await;
    say(&mut daemon, "zerg-4", "again, keep it to five lines").await;
    say(&mut daemon, "zerg-5", "Too long").await;

    let answer = daemon.handle_request(UID, repeats_request()).await;
    let Response::CoachRepeats { read, repeats } = answer else {
        panic!("expected the repeats");
    };
    assert_eq!(read, 4);
    assert_eq!(repeats.len(), 1);
    assert_eq!(repeats[0].line, "Keep an answer to five lines.");
    let quotes: Vec<&str> = repeats[0]
        .said
        .iter()
        .map(|said| said.quote.as_str())
        .collect();
    assert_eq!(
        quotes,
        ["Too long", "keep it to five lines", "keep it to five lines"]
    );
    let asked = model.asked.lock().unwrap().last().unwrap().clone();
    assert!(asked.contains(ASK_REPEATS) && asked.contains("Watch Rust news"));
    assert!(
        !asked.contains("nine lines"),
        "a colleague is not the owner"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn two_messages_cost_no_model_call_for_repeats() {
    let dir = tempfile::tempdir().unwrap();
    let (mut daemon, model) = open(dir.path(), true, &["ok", "ok"]);
    say(&mut daemon, "zerg-1", "too long").await;
    say(&mut daemon, "zerg-2", "too long").await;
    assert_eq!(
        daemon.handle_request(UID, repeats_request()).await,
        Response::CoachRepeats {
            read: 2,
            repeats: Vec::new()
        }
    );
    assert_eq!(model.asked.lock().unwrap().len(), 2);
}
