use std::path::PathBuf;
use std::time::Duration;

use autumn_harvest_agent::model::BoxFuture;
use autumn_harvest_agent::{AgentError, ErrorKind};
use littleguy_core::gate::{Answers, Ask, GATE_MARK};
use serde_json::json;

use super::*;

fn config(backend: GateBackend) -> GateConfig {
    GateConfig {
        backend,
        kinds: vec![Kind::Skill, Kind::Tool],
        threshold: 500,
        max: 4,
        at_least: 0,
        timeout: Duration::from_millis(200),
    }
}

fn skill(name: &str, description: &str, category: Option<&str>) -> crate::skills::Skill {
    crate::skills::Skill {
        name: name.to_owned(),
        description: description.to_owned(),
        body: String::from("body"),
        author: None,
        category: category.map(str::to_owned),
        path: PathBuf::from("x"),
    }
}

/// A gate with fixed answers, or a failure, or a long wait.
#[derive(Debug)]
enum Fixed {
    Scores(Vec<u16>),
    Fail,
    Slow,
}

impl Gate for Fixed {
    fn name(&self) -> &'static str {
        "fixed"
    }

    fn ask<'a>(
        &'a self,
        _state: &'a str,
        _asks: &'a [Ask],
        _questions: &'a [Question],
    ) -> BoxFuture<'a, Result<Answers, AgentError>> {
        Box::pin(async move {
            match self {
                Self::Scores(scores) => Ok(Answers {
                    scores: scores.clone(),
                    model: String::from("fixed-1"),
                }),
                Self::Fail => Err(AgentError::new(ErrorKind::Transport, "down")),
                Self::Slow => {
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    Ok(Answers {
                        scores: Vec::new(),
                        model: String::new(),
                    })
                }
            }
        })
    }
}

fn pieces() -> Vec<Question> {
    let config = config(GateBackend::Words);
    questions(
        &config,
        &[
            skill("surrogate", "Build a waveform surrogate.", Some("physics")),
            skill("triage-inbox", "Sort the inbox.", None),
        ],
        &[(String::from("gmail"), String::from("Read mail."))],
    )
}

#[test]
fn the_questions_follow_the_kinds_of_the_config() {
    let all = pieces();
    assert_eq!(all.len(), 3);
    assert_eq!(all[0].group.as_deref(), Some("physics"));
    assert_eq!(all[2].kind, Kind::Tool);
    let mut only_skills = config(GateBackend::Words);
    only_skills.kinds = vec![Kind::Skill];
    let some = questions(
        &only_skills,
        &[skill("a", "x", None)],
        &[(String::from("t"), String::from("y"))],
    );
    assert_eq!(some.len(), 1);
}

#[test]
fn a_jev_gate_needs_its_key() {
    let jev = config(GateBackend::Jev {
        url: String::from("https://api.typesafe.ai/v1/systemone"),
        model: String::from("jev-latest"),
        key_env: String::from("TYPESAFE_API_KEY"),
    });
    assert!(build(&jev, |_| None).is_none());
    assert!(build(&jev, |_| Some(String::from(" "))).is_none());
    let gate = build(&jev, |name| {
        (name == "TYPESAFE_API_KEY").then(|| String::from("k"))
    });
    assert_eq!(
        gate.map(|gate| gate.name().to_owned()).as_deref(),
        Some("jev")
    );
    let words = build(&config(GateBackend::Words), |_| None);
    assert_eq!(
        words.map(|gate| gate.name().to_owned()).as_deref(),
        Some("words")
    );
}

#[test]
fn the_fingerprint_moves_with_the_model_the_bounds_and_the_pieces() {
    let config = config(GateBackend::Words);
    let all = pieces();
    let base = fingerprint("jev", "jev-1.14.0", &config, &all);
    assert_eq!(base, fingerprint("jev", "jev-1.14.0", &config, &all));
    assert_ne!(base, fingerprint("jev", "jev-1.15.0", &config, &all));
    let mut tighter = config.clone();
    tighter.threshold = 700;
    assert_ne!(base, fingerprint("jev", "jev-1.14.0", &tighter, &all));
    assert_ne!(base, fingerprint("jev", "jev-1.14.0", &config, &all[..2]));
    // The order of the pieces does not matter.
    let mut turned = all;
    turned.reverse();
    assert_eq!(base, fingerprint("jev", "jev-1.14.0", &config, &turned));
}

#[tokio::test]
async fn the_route_names_the_pieces_that_pass_coarse_to_fine() {
    let config = config(GateBackend::Words);
    // Asks: need skill, need tool, group physics, then the three pieces.
    let gate = Fixed::Scores(vec![900, 900, 900, 950, 100, 700]);
    let routed = route(&gate, &config, "fit the waveforms", pieces(), false).await;
    let line = routed.line.clone().unwrap();
    assert!(line.starts_with(GATE_MARK));
    assert!(line.contains("`surrogate`") && line.contains("`gmail`"));
    assert!(!line.contains("triage-inbox"));
    assert_eq!(routed.named, [0, 2]);
    assert_eq!(routed.scored[1].1, 100);
    assert!(routed.fingerprint.starts_with("fixed/fixed-1/t500/m4/a0/"));
    // A closed physics group drops the surrogate.
    let closed = Fixed::Scores(vec![900, 900, 100, 950, 100, 700]);
    let routed = route(&closed, &config, "x", pieces(), false).await;
    assert_eq!(routed.named, [2]);
}

#[tokio::test]
async fn a_failed_late_or_odd_gate_names_nothing() {
    let config = config(GateBackend::Words);
    for gate in [Fixed::Fail, Fixed::Slow, Fixed::Scores(vec![1000])] {
        let routed = route(&gate, &config, "x", pieces(), false).await;
        assert_eq!(routed, Routed::none());
    }
    let routed = route(&Fixed::Fail, &config, "x", Vec::new(), false).await;
    assert_eq!(routed.fingerprint, NO_GATE);
}

#[tokio::test]
async fn the_procedure_need_is_asked_last_and_read_alone() {
    let config = config(GateBackend::Words);
    // Asks: need skill, need tool, group physics, three pieces, procedure.
    let yes = Fixed::Scores(vec![900, 900, 900, 100, 100, 100, 800]);
    let routed = route(&yes, &config, "x", pieces(), true).await;
    assert!(routed.procedure);
    assert_eq!(routed.named, Vec::<usize>::new());
    assert!(!routed.names_a_skill());
    let no = Fixed::Scores(vec![900, 900, 900, 950, 100, 100, 200]);
    let routed = route(&no, &config, "x", pieces(), true).await;
    assert!(!routed.procedure);
    assert!(routed.names_a_skill());
    // With no piece, the procedure is still asked.
    let alone = Fixed::Scores(vec![700]);
    let routed = route(&alone, &config, "x", Vec::new(), true).await;
    assert!(routed.procedure);
    assert_eq!(routed.line, None);
    // Not asked, it is a no.
    let routed = route(&alone, &config, "x", Vec::new(), false).await;
    assert_eq!(routed, Routed::none());
}

#[tokio::test]
async fn the_words_gate_never_asks_for_a_procedure() {
    let config = config(GateBackend::Words);
    let routed = route(&gate::WordsGate, &config, "triage my inbox", pieces(), true).await;
    assert!(!routed.procedure);
    let routed = route(&gate::WordsGate, &config, "hello", Vec::new(), true).await;
    assert_eq!(routed, Routed::none());
}

#[tokio::test]
async fn the_words_gate_routes_with_no_network() {
    let config = config(GateBackend::Words);
    let routed = route(
        &gate::WordsGate,
        &config,
        "triage my inbox",
        pieces(),
        false,
    )
    .await;
    assert_eq!(routed.named, [1]);
    assert!(routed.fingerprint.starts_with("words/words/"));
}

fn call(name: &str, arguments: serde_json::Value) -> ContentPart {
    ContentPart::ToolCall {
        id: String::from("c"),
        name: name.to_owned(),
        arguments,
    }
}

#[test]
fn the_op_loads_skills_and_catalog_tools_once_each() {
    let op = vec![
        ChatMessage {
            role: ChatRole::User,
            content: vec![ContentPart::Text(String::from("hi"))],
        },
        ChatMessage {
            role: ChatRole::Assistant,
            content: vec![
                call(LOAD_SKILL, json!({"name": "surrogate"})),
                call(LOAD_SKILL, json!({"name": "surrogate"})),
                call("gmail", json!({})),
                call("read_file", json!({})),
                call(LOAD_SKILL, json!({})),
            ],
        },
    ];
    let loaded = loaded(&op, &[String::from("gmail")]);
    assert_eq!(
        loaded,
        [
            (Kind::Skill, String::from("surrogate")),
            (Kind::Tool, String::from("gmail")),
        ]
    );
}

#[test]
fn the_op_starts_at_its_message_under_the_head_lines() {
    let user = |text: &str| ChatMessage {
        role: ChatRole::User,
        content: vec![ContentPart::Text(text.to_owned())],
    };
    let answer = ChatMessage {
        role: ChatRole::Assistant,
        content: vec![ContentPart::Text(String::from("ok"))],
    };
    let transcript = vec![
        user("hi"),
        answer.clone(),
        user("[littleguy clock] Monday\n[littleguy context] Skills: `a`.\nhi"),
        answer,
    ];
    assert_eq!(op_messages(&transcript, "hi").len(), 2);
    assert_eq!(op_messages(&transcript, "other"), &[] as &[ChatMessage]);
}

#[test]
fn the_op_ends_at_the_next_user_message() {
    let user = |text: &str| ChatMessage {
        role: ChatRole::User,
        content: vec![ContentPart::Text(text.to_owned())],
    };
    let answer = ChatMessage {
        role: ChatRole::Assistant,
        content: vec![ContentPart::Text(String::from("ok"))],
    };
    // A tick that runs after the op in the same drive is not the op.
    let transcript = vec![
        user("hi"),
        answer.clone(),
        user("[littleguy tick] look around"),
        answer.clone(),
    ];
    assert_eq!(op_messages(&transcript, "hi").len(), 2);
    // The note of an undo is still the op (issue #657).
    let undone = vec![user("hi"), crate::engine_note::tests::note(), answer];
    assert_eq!(op_messages(&undone, "hi").len(), 3);
}

#[test]
fn a_tick_starts_at_its_prompt_and_ends_at_the_next_message() {
    let said = |role, text: &str| ChatMessage::text(role, text);
    let ok = said(ChatRole::Assistant, "ok");
    let transcript = vec![
        said(ChatRole::User, "[littleguy heartbeat]\nold"),
        ok.clone(),
        said(ChatRole::User, "[littleguy heartbeat]\nnew"),
        ok.clone(),
        said(ChatRole::User, "hi"),
        ok,
    ];
    assert_eq!(tick_messages(&transcript), &transcript[2..4]);
    assert_eq!(tick_messages(&transcript[4..]), &[] as &[ChatMessage]);
}

#[tokio::test]
async fn each_named_or_loaded_piece_is_one_row() {
    let config = config(GateBackend::Words);
    let gate = Fixed::Scores(vec![900, 900, 900, 950, 100, 700]);
    let routed = route(&gate, &config, "x", pieces(), false).await;
    let loaded = vec![
        (Kind::Skill, String::from("surrogate")),
        (Kind::Skill, String::from("triage-inbox")),
    ];
    let rows = loads(&routed, &loaded, 7, Some(&MessageId::new("lg-1").unwrap()));
    let view: Vec<(&str, bool, bool, Option<u16>)> = rows
        .iter()
        .map(|row| (row.name.as_str(), row.routed, row.loaded, row.p))
        .collect();
    assert_eq!(
        view,
        [
            ("surrogate", true, true, Some(950)),
            ("gmail", true, false, Some(700)),
            ("triage-inbox", false, true, Some(100)),
        ]
    );
    assert!(
        rows.iter().all(
            |row| row.at_ms == 7 && row.message.as_ref().map(MessageId::as_str) == Some("lg-1")
        )
    );
    // With no gate, a load is still a row.
    let id = MessageId::new("lg-2").unwrap();
    let none = loads(&Routed::none(), &loaded[..1], 1, Some(&id));
    assert_eq!(none.len(), 1);
    assert_eq!((none[0].fingerprint.as_str(), none[0].p), (NO_GATE, None));
}
