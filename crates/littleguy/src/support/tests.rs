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
        sweep: String::new(),
        page: page.map(str::to_owned),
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
        Some(vec![(String::from("bay"), String::from("cove"))])
    );
    assert_eq!(
        pairs_in("{\"pairs\": []}", &labels),
        Some(Vec::new()),
        "a judge that finds no pair answers"
    );
}

/// Issue 328: an answer that does not parse is not "no pairs".
#[test]
fn a_malformed_conflict_answer_is_no_answer() {
    let labels = ["cove", "bay"];
    for answer in [
        "nothing",
        "",
        "{\"pairs\": [[\"cove\", \"bay\"]",
        "{}",
        "{\"pairs\": null}",
        "{\"pairs\": \"cove and bay\"}",
    ] {
        assert_eq!(pairs_in(answer, &labels), None, "{answer}");
    }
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
    in_sweep(label, answer, "")
}

/// A finding of the call `s1` from the sweep whose answer text is `sweep`.
fn in_sweep(label: &str, answer: &str, sweep: &str) -> Learned {
    Learned::Finding {
        call: String::from("s1"),
        label: label.to_owned(),
        source: format!("https://tides.example/{label}"),
        instruction: String::from("When is high tide?"),
        answer: answer.to_owned(),
        quote: quote::split(answer).quote,
        sweep: sweep.to_owned(),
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
            expand: true,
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

/// Issue 328: a judge that answers prose to the contradiction request leaves
/// the findings of its call ungraded, as a failed request does.
#[tokio::test]
async fn a_malformed_contradiction_answer_is_tried_again() {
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
    let full = "{\"support\": \"full\"}";
    let prose = Judge::new(&["The cove and the bay do not agree.", full, full]);
    pass(&stores, &scope(), &prose).await;
    assert_eq!(prose.calls(), 1, "no grade after a malformed answer");
    assert_eq!(stores.unchecked_findings(&scope()).await.unwrap().len(), 2);
    let judge = Judge::new(&["{\"pairs\": [[\"cove\", \"bay\"]]}", full, full]);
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

/// Issue #149: a provider can use one call id again for a new sweep. The
/// judge compares only the rows of one sweep, so two sweeps with one call
/// id and other instructions take no conflict request.
#[tokio::test]
async fn two_sweeps_with_one_call_id_are_not_compared() {
    let stores = AletheiaStores::open_in_memory(Arc::new(HashingEmbedder::default()), 0)
        .await
        .unwrap();
    let dentist = Learned::Finding {
        call: String::from("s1"),
        label: String::from("dentist"),
        source: String::from("Rua Augusta"),
        instruction: String::from("Who is the dentist?"),
        answer: String::from("Silva.\n> Dr Silva works on Rua Augusta."),
        quote: Some(String::from("Dr Silva works on Rua Augusta.")),
        sweep: String::from("dentist: Silva."),
    };
    stores
        .keep_research(
            &scope(),
            vec![
                finding("cove", "Noon.\n> High tide at the cove is at noon."),
                dentist,
            ],
        )
        .await
        .unwrap();
    let judge = Judge::new(&["{\"support\": \"full\"}", "{\"support\": \"full\"}"]);
    pass(&stores, &scope(), &judge).await;
    assert_eq!(judge.calls(), 2, "two grades and no conflict request");
    assert_eq!(stores.unchecked_findings(&scope()).await.unwrap(), []);
}

/// Two sweeps with one call id and one instruction give each label once
/// per sweep. A label that comes again starts the next sweep. So the judge
/// gets one conflict request for each sweep, and no label twice.
#[tokio::test]
async fn a_label_that_comes_again_starts_the_next_sweep() {
    let stores = AletheiaStores::open_in_memory(Arc::new(HashingEmbedder::default()), 0)
        .await
        .unwrap();
    let rows = |at: &str| {
        vec![
            finding(
                "cove",
                &format!("Noon {at}.\n> High tide at the cove is at noon."),
            ),
            finding(
                "bay",
                &format!("Two {at}.\n> High tide at the bay is at two."),
            ),
        ]
    };
    stores.keep_research(&scope(), rows("first")).await.unwrap();
    stores.keep_research(&scope(), rows("later")).await.unwrap();
    let full = "{\"support\": \"full\"}";
    let judge = Judge::new(&["{\"pairs\": []}", "{\"pairs\": []}", full, full, full, full]);
    pass(&stores, &scope(), &judge).await;
    assert_eq!(judge.calls(), 6, "two conflict requests and four grades");
    let seen = judge.seen.lock().unwrap().clone();
    assert!(
        seen[..2]
            .iter()
            .all(|request| !(request.contains("first") && request.contains("later"))),
        "each request holds one sweep: {seen:?}"
    );
    assert_eq!(stores.unchecked_findings(&scope()).await.unwrap(), []);
}

/// Codex review of #403: two sweeps with one call id and one instruction
/// can give one row the same answer. The judge reads that row with the
/// rows of each sweep, so it can compare it with the new answer.
#[tokio::test]
async fn a_row_of_two_sweeps_is_compared_in_each_sweep() {
    let stores = AletheiaStores::open_in_memory(Arc::new(HashingEmbedder::default()), 0)
        .await
        .unwrap();
    let cove = "Noon.\n> High tide at the cove is at noon.";
    let first = "cove: Noon.\n\nbay: Two.";
    let later = "cove: Noon.\n\nbay: Six.";
    for (sweep, bay) in [
        (first, "Two.\n> High tide at the bay is at two."),
        (later, "Six.\n> High tide at the bay is at six."),
    ] {
        let rows = vec![in_sweep("cove", cove, sweep), in_sweep("bay", bay, sweep)];
        stores.keep_research(&scope(), rows).await.unwrap();
    }
    let full = "{\"support\": \"full\"}";
    let none = "{\"pairs\": []}";
    let judge = Judge::new(&[none, none, full, full, full, full]);
    pass(&stores, &scope(), &judge).await;
    let seen = judge.seen.lock().unwrap().clone();
    assert!(
        seen.iter()
            .any(|request| request.contains("Noon.") && request.contains("Six.")),
        "the row of the cove meets the later bay: {seen:?}"
    );
    assert_eq!(judge.calls(), 6, "two conflict requests and four grades");
}
