use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use autumn_harvest_agent::model::BoxFuture;
use autumn_harvest_agent::{AgentError, ChatResponse, ErrorKind, StopReason, TokenUsage};
use littleguy_core::embed::HashingEmbedder;
use littleguy_stores::aletheia::{Learned, Recall, RecallKind, Window};

use super::*;

/// A judge that answers each request from a queue, or fails when the
/// queue is empty, and records each request.
#[derive(Debug, Default)]
struct Judge {
    answers: Mutex<VecDeque<String>>,
    seen: Mutex<Vec<String>>,
}

impl Judge {
    fn new(answers: &[&str]) -> Self {
        Self {
            answers: Mutex::new(answers.iter().map(|text| (*text).to_owned()).collect()),
            seen: Mutex::default(),
        }
    }

    fn calls(&self) -> usize {
        self.seen.lock().unwrap().len()
    }
}

impl AgentModel for Judge {
    fn chat<'a>(
        &'a self,
        request: &'a ChatRequest,
    ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        Box::pin(async move {
            let user = request
                .messages
                .iter()
                .flat_map(|message| &message.content)
                .filter_map(|part| match part {
                    ContentPart::Text(text) => Some(text.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n");
            self.seen.lock().unwrap().push(user);
            let Some(answer) = self.answers.lock().unwrap().pop_front() else {
                return Err(AgentError::new(ErrorKind::Transport, "down"));
            };
            Ok(ChatResponse {
                content: vec![ContentPart::Text(answer)],
                stop_reason: StopReason::EndTurn,
                usage: TokenUsage::new(1, 1),
            })
        })
    }

    fn model_id(&self) -> Option<&str> {
        Some("judge")
    }
}

fn item(answer: &str, page: Option<&str>) -> Unchecked {
    Unchecked {
        id: 1,
        call: String::from("c1"),
        label: String::from("cove"),
        instruction: String::from("When is high tide?"),
        answer: answer.to_owned(),
        quote: quote::split(answer).quote,
        page: page.map(str::to_owned),
        sweep: String::from("w1"),
    }
}

const PAGE: &str = "High tide at the cove is at noon. On spring tides the cove floods at noon.";

#[test]
fn a_verdict_parses_only_with_a_known_grade() {
    assert_eq!(
        verdict_in("```json\n{\"support\": \"Partial\", \"missing\": \"the floods\"}\n```"),
        Some(Verdict {
            support: String::from("partial"),
            missing: Some(String::from("the floods")),
            better_quote: None,
        })
    );
    assert_eq!(
        verdict_in("{\"support\": \"full\", \"missing\": \"x\"}")
            .unwrap()
            .missing,
        None,
        "only a partial grade keeps what is missing"
    );
    assert_eq!(verdict_in("{\"support\": \"maybe\"}"), None);
    assert_eq!(verdict_in("no json"), None);
}

#[test]
fn pairs_keep_only_known_distinct_labels() {
    let labels = ["cove", "bay", "pier"];
    assert_eq!(
        pairs_in(
            "{\"pairs\": [[\"cove\", \"bay\"], [\"bay\", \"cove\"], [\"cove\", \"cove\"], [\"cove\", \"moon\"]]}",
            &labels
        ),
        vec![(String::from("bay"), String::from("cove"))]
    );
    let none: Vec<(String, String)> = Vec::new();
    assert_eq!(pairs_in("{\"pairs\": []}", &labels), none);
    assert_eq!(pairs_in("nothing", &labels), none);
}

#[test]
fn the_requests_hold_the_outside_text_inside_tags() {
    let request = support_request("It floods.", "the cove floods", Some(PAGE));
    assert!(request.contains("<claim>\nIt floods.\n</claim>"));
    assert!(request.contains("<quote>\nthe cove floods\n</quote>"));
    assert!(request.contains("<page>\nHigh tide"));
    assert!(!support_request("c", "q", None).contains("<page>"));
    let first = item("Noon.\n> High tide at the cove is at noon.", None);
    let second = Unchecked {
        label: String::from("bay"),
        ..first.clone()
    };
    let request = conflict_request("When is high tide?", &[&first, &second]);
    assert!(request.contains("<answer label=\"cove\">\nNoon.\n</answer>"));
    assert!(!request.contains("> High tide"), "the claim only");
}

#[tokio::test]
async fn a_finding_with_no_quote_is_unchecked_with_no_call() {
    let judge = Judge::new(&[]);
    let grade = grade(&judge, &item("Not in the source.", Some(PAGE))).await;
    assert_eq!(grade.support, UNCHECKED);
    assert_eq!(judge.calls(), 0);
}

#[tokio::test]
async fn a_failed_judge_leaves_the_finding_unchecked() {
    let judge = Judge::new(&[]);
    let first = grade(
        &judge,
        &item("Noon.\n> High tide at the cove is at noon.", None),
    )
    .await;
    assert_eq!(first.support, UNCHECKED);
    let judge = Judge::new(&["I think it is fine"]);
    let second = grade(
        &judge,
        &item("Noon.\n> High tide at the cove is at noon.", None),
    )
    .await;
    assert_eq!(second.support, UNCHECKED, "an answer that does not parse");
}

#[tokio::test]
async fn a_full_grade_takes_one_call() {
    let judge = Judge::new(&["{\"support\": \"full\"}"]);
    let grade = grade(
        &judge,
        &item("Noon.\n> High tide at the cove is at noon.", Some(PAGE)),
    )
    .await;
    assert_eq!(grade.support, "full");
    assert_eq!(grade.quote, None);
    assert_eq!(judge.calls(), 1);
}

/// The second look: a better quote from the page that the judge grades
/// full replaces the old one.
#[tokio::test]
async fn a_partial_finding_takes_a_better_quote_from_its_page() {
    let judge = Judge::new(&[
        "{\"support\": \"partial\", \"missing\": \"the floods\", \"better_quote\": \"On spring tides the cove floods at noon.\"}",
        "{\"support\": \"full\"}",
    ]);
    let found = item(
        "The cove floods at noon on spring tides.\n> High tide at the cove is at noon.",
        Some(PAGE),
    );
    let grade = grade(&judge, &found).await;
    assert_eq!(grade.support, "full");
    assert_eq!(
        grade.quote.as_deref(),
        Some("On spring tides the cove floods at noon.")
    );
    assert_eq!(judge.calls(), 2);
}

/// A better quote that the page does not hold never replaces the old one,
/// and costs no second call.
#[tokio::test]
async fn a_better_quote_that_is_not_in_the_page_is_dropped() {
    let judge = Judge::new(&[
        "{\"support\": \"partial\", \"missing\": \"the floods\", \"better_quote\": \"The cove always floods at noon.\"}",
    ]);
    let found = item(
        "The cove floods at noon on spring tides.\n> High tide at the cove is at noon.",
        Some(PAGE),
    );
    let grade = grade(&judge, &found).await;
    assert_eq!(grade.support, "partial");
    assert_eq!(grade.missing.as_deref(), Some("the floods"));
    assert_eq!(grade.quote, None);
    assert_eq!(judge.calls(), 1);
}

/// A better quote that the second grade does not find full keeps the
/// first grade.
#[tokio::test]
async fn a_better_quote_must_grade_full() {
    let judge = Judge::new(&[
        "{\"support\": \"partial\", \"better_quote\": \"On spring tides the cove floods at noon.\"}",
        "{\"support\": \"partial\"}",
    ]);
    let found = item(
        "The cove floods at noon on spring tides.\n> High tide at the cove is at noon.",
        Some(PAGE),
    );
    let grade = grade(&judge, &found).await;
    assert_eq!(grade.support, "partial");
    assert_eq!(grade.quote, None);
}

fn scope() -> MemoryScope {
    MemoryScope::new("agent:assistant/mark:research")
}

fn finding(label: &str, answer: &str) -> Learned {
    Learned::Finding {
        call: String::from("s1"),
        label: label.to_owned(),
        source: format!("https://tides.example/{label}"),
        instruction: String::from("When is high tide?"),
        answer: answer.to_owned(),
        quote: quote::split(answer).quote,
        sweep: String::from("w1"),
    }
}

/// The whole pass: each finding takes a grade, the pair that the judge
/// names is marked, and a second pass calls no judge.
#[tokio::test]
async fn the_pass_grades_each_finding_and_marks_the_contradiction() {
    let stores = AletheiaStores::open_in_memory(Arc::new(HashingEmbedder::default()), 0)
        .await
        .unwrap();
    stores
        .keep_research(
            &scope(),
            vec![
                finding("cove", "Noon.\n> High tide at the cove is at noon."),
                finding("bay", "Two.\n> High tide at the bay is at two."),
                finding("pier", "Not in the source."),
            ],
        )
        .await
        .unwrap();
    let judge = Judge::new(&[
        "{\"pairs\": [[\"cove\", \"bay\"]]}",
        "{\"support\": \"full\"}",
        "{\"support\": \"none\"}",
    ]);
    pass(&stores, &scope(), &judge).await;
    assert_eq!(judge.calls(), 3, "one conflict request and two grades");
    assert_eq!(stores.unchecked_findings(&scope()).await.unwrap(), []);
    let hits = stores
        .recall(&Recall {
            facts: MemoryScope::new("agent:assistant/mark"),
            episodes: MemoryScope::new("agent:assistant/mark:episodes"),
            notes: MemoryScope::new("agent:assistant/mark:notes"),
            plans: MemoryScope::new("agent:assistant/mark:plans"),
            skills: MemoryScope::new("agent:assistant/mark:skills"),
            research: scope(),
            query: String::from("high tide"),
            limit: 5,
            kinds: vec![RecallKind::Finding],
            window: Window::Ever,
        })
        .await
        .unwrap();
    let grade_of = |label: &str| {
        hits.iter()
            .find(|hit| hit.name.as_deref() == Some(label))
            .and_then(|hit| hit.grounding.clone())
            .unwrap()
    };
    assert_eq!(grade_of("cove").support.as_deref(), Some("full"));
    assert!(grade_of("cove").disputed);
    assert_eq!(grade_of("bay").support.as_deref(), Some("none"));
    assert!(grade_of("bay").disputed);
    assert_eq!(grade_of("pier").support.as_deref(), Some(UNCHECKED));
    assert!(!grade_of("pier").disputed);
    pass(&stores, &scope(), &judge).await;
    assert_eq!(judge.calls(), 3, "a graded finding is not graded again");
}

/// A failed contradiction request leaves the findings of its call ungraded,
/// so the next pass asks again and marks the pair.
#[tokio::test]
async fn a_failed_contradiction_request_is_tried_again() {
    let stores = AletheiaStores::open_in_memory(Arc::new(HashingEmbedder::default()), 0)
        .await
        .unwrap();
    stores
        .keep_research(
            &scope(),
            vec![
                finding("cove", "Noon.\n> High tide at the cove is at noon."),
                finding("bay", "Two.\n> High tide at the bay is at two."),
            ],
        )
        .await
        .unwrap();
    let down = Judge::new(&[]);
    pass(&stores, &scope(), &down).await;
    assert_eq!(down.calls(), 1, "no grade after a failed conflict request");
    assert_eq!(stores.unchecked_findings(&scope()).await.unwrap().len(), 2);
    let judge = Judge::new(&[
        "{\"pairs\": [[\"cove\", \"bay\"]]}",
        "{\"support\": \"full\"}",
        "{\"support\": \"full\"}",
    ]);
    pass(&stores, &scope(), &judge).await;
    assert_eq!(judge.calls(), 3);
    assert_eq!(stores.unchecked_findings(&scope()).await.unwrap(), []);
}

/// Two passes at once ask the judge once per finding: the second waits
/// for the first, then finds nothing ungraded.
#[tokio::test]
async fn two_passes_at_once_ask_the_judge_once() {
    let stores = AletheiaStores::open_in_memory(Arc::new(HashingEmbedder::default()), 0)
        .await
        .unwrap();
    stores
        .keep_research(
            &scope(),
            vec![finding(
                "cove",
                "Noon.\n> High tide at the cove is at noon.",
            )],
        )
        .await
        .unwrap();
    let judge = Judge::new(&["{\"support\": \"full\"}"]);
    let scope = scope();
    tokio::join!(pass(&stores, &scope, &judge), pass(&stores, &scope, &judge));
    assert_eq!(judge.calls(), 1);
    assert_eq!(stores.unchecked_findings(&scope).await.unwrap(), []);
}

/// Issue #149: a provider can use a call id again, so findings of two
/// sweeps can wait under one call id, also with one instruction and with
/// some labels in common. Each sweep gets its own contradiction request,
/// and a pair marks the findings of its own sweep.
#[tokio::test]
async fn each_sweep_under_one_call_id_gets_its_own_request() {
    let stores = AletheiaStores::open_in_memory(Arc::new(HashingEmbedder::default()), 0)
        .await
        .unwrap();
    let of = |sweep: &str, instruction: &str, label: &str, answer: &str| Learned::Finding {
        call: String::from("s1"),
        label: label.to_owned(),
        source: format!("https://tides.example/{label}"),
        instruction: instruction.to_owned(),
        answer: answer.to_owned(),
        quote: quote::split(answer).quote,
        sweep: sweep.to_owned(),
    };
    let high = "When is high tide?";
    let low = "When is low tide?";
    stores
        .keep_research(
            &scope(),
            vec![
                of(
                    "A",
                    high,
                    "cove",
                    "A noon.\n> High tide at the cove is at noon.",
                ),
                of(
                    "A",
                    high,
                    "bay",
                    "A two.\n> High tide at the bay is at two.",
                ),
                of("B", high, "cove", "B noon.\n> The cove is high at noon."),
                of("B", high, "pier", "B noon.\n> The pier is high at noon."),
                of(
                    "C",
                    low,
                    "cove",
                    "C six.\n> Low tide at the cove is at six.",
                ),
                of("C", low, "bay", "C six.\n> Low tide at the bay is at six."),
            ],
        )
        .await
        .unwrap();
    let mut answers = vec![
        "{\"pairs\": [[\"cove\", \"bay\"]]}",
        "{\"pairs\": []}",
        "{\"pairs\": []}",
    ];
    answers.extend(["{\"support\": \"full\"}"; 6]);
    let judge = Judge::new(&answers);
    pass(&stores, &scope(), &judge).await;
    let seen = judge.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 9, "three conflict requests and six grades");
    for request in &seen[..3] {
        assert_eq!(request.matches("label=").count(), 2, "{request}");
        assert_eq!(request.matches("label=\"cove\"").count(), 1, "{request}");
    }
    assert!(seen[0].contains("A noon.") && seen[0].contains("A two."));
    assert!(seen[1].contains("label=\"pier\"") && !seen[1].contains("A "));
    assert!(seen[2].contains(low));
    let hits = stores
        .recall(&Recall {
            facts: MemoryScope::new("agent:assistant/mark"),
            episodes: MemoryScope::new("agent:assistant/mark:episodes"),
            notes: MemoryScope::new("agent:assistant/mark:notes"),
            plans: MemoryScope::new("agent:assistant/mark:plans"),
            skills: MemoryScope::new("agent:assistant/mark:skills"),
            research: scope(),
            query: String::from("tide cove bay"),
            limit: 10,
            kinds: vec![RecallKind::Finding],
            window: Window::Ever,
        })
        .await
        .unwrap();
    assert_eq!(hits.len(), 6);
    for hit in &hits {
        let disputed = hit.grounding.as_ref().unwrap().disputed;
        assert_eq!(disputed, hit.text.starts_with("A "), "{}", hit.text);
    }
}
