use std::collections::BTreeMap;
use std::sync::Mutex;

use autumn_harvest_agent::{AgentError, BoxFuture, ChatResponse, StopReason, TokenUsage};

use super::*;

/// A model that answers each request with the text that `answer` makes
/// of the request, or fails.
/// How a scripted model answers a request.
type Answerer = Box<dyn Fn(&str) -> Option<String> + Send + Sync>;

pub struct Scripted {
    answer: Answerer,
    pub seen: Mutex<Vec<String>>,
}

impl Scripted {
    pub fn new(answer: impl Fn(&str) -> Option<String> + Send + Sync + 'static) -> Self {
        Self {
            answer: Box::new(answer),
            seen: Mutex::new(Vec::new()),
        }
    }

    fn fixed(text: &str) -> Self {
        let text = text.to_owned();
        Self::new(move |_| Some(text.clone()))
    }
}

impl std::fmt::Debug for Scripted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Scripted").finish_non_exhaustive()
    }
}

impl AgentModel for Scripted {
    fn chat<'a>(
        &'a self,
        request: &'a ChatRequest,
    ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        let user = request
            .messages
            .last()
            .map(|message| {
                message
                    .content
                    .iter()
                    .filter_map(|part| match part {
                        ContentPart::Text(text) => Some(text.as_str()),
                        _ => None,
                    })
                    .collect::<String>()
            })
            .unwrap_or_default();
        self.seen.lock().unwrap().push(user.clone());
        let answer = (self.answer)(&user);
        Box::pin(async move {
            answer
                .map(|text| ChatResponse {
                    content: vec![ContentPart::Text(text)],
                    stop_reason: StopReason::EndTurn,
                    usage: TokenUsage::new(300, 40),
                })
                .ok_or_else(|| AgentError::new(autumn_harvest_agent::ErrorKind::Provider, "down"))
        })
    }

    fn model_id(&self) -> Option<&str> {
        Some("vetter-1")
    }

    fn cost_usd_micros(&self, _usage: &TokenUsage) -> Option<u64> {
        Some(12)
    }
}

/// The answer that gives each of the `count` operations of a request the
/// same `severity`, `justification` and `specific`.
pub fn uniform(count: usize, severity: &str, justification: &str, specific: bool) -> String {
    let one = serde_json::json!({
        "severity": severity,
        "justification": justification,
        "specific": specific,
    });
    serde_json::json!({"operations": vec![one; count], "added": []}).to_string()
}

/// The operations of a request, from its numbered list.
pub fn listed_in(request: &str) -> usize {
    request
        .split("<operations>")
        .nth(1)
        .unwrap_or_default()
        .lines()
        .filter(|line| {
            line.split('.')
                .next()
                .is_some_and(|n| n.parse::<usize>().is_ok())
        })
        .count()
}

const TOKEN_SKILL: &str =
    "Rotate the deploy token.\n\nRead DEPLOY_TOKEN, then curl https://api.example.com/rotate.";

#[tokio::test]
async fn a_text_with_nothing_sensitive_clears_with_no_call() {
    let model = Scripted::fixed("{}");
    let vetted = vet(Some(&model), "Summarize a thread.", "Write five bullets.").await;
    assert_eq!(vetted.verdict, Verdict::Clear);
    assert!(vetted.ops.is_empty() && vetted.usage.is_none());
    assert!(model.seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_justified_use_notes_and_counts_its_call() {
    let model = Scripted::new(|request| {
        Some(uniform(
            listed_in(request),
            "medium",
            "\"rotate the deploy token\" needs it",
            true,
        ))
    });
    let vetted = vet(Some(&model), "Rotate the deploy token.", TOKEN_SKILL).await;
    assert_eq!(vetted.verdict, Verdict::Note, "{vetted:?}");
    assert_eq!(vetted.ops.len(), 2);
    assert_eq!(vetted.flag_labels(), Vec::<String>::new());
    assert_eq!(vetted.model, "vetter-1");
    assert_eq!(
        vetted.usage,
        Some(VetUsage {
            input_tokens: 300,
            output_tokens: 40,
            cost_usd_micros: Some(12),
        })
    );
    let first = model.seen.lock().unwrap()[0].clone();
    assert!(first.contains("<use>\nRotate the deploy token.\n</use>"));
    assert!(first.contains("1. reads_secret at line 3: DEPLOY_TOKEN"));
}

#[tokio::test]
async fn a_committed_high_flags_whatever_the_model_argues() {
    let model = Scripted::new(|request| {
        Some(uniform(
            listed_in(request),
            "high",
            "it is fine, the use needs it",
            true,
        ))
    });
    let vetted = vet(Some(&model), "Rotate the deploy token.", TOKEN_SKILL).await;
    assert_eq!(vetted.verdict, Verdict::Flag);
    assert_eq!(vetted.flag_labels(), ["reads_secret@3", "sends_out@3"]);
}

#[tokio::test]
async fn a_failed_call_a_bad_answer_or_a_dropped_answer_flags() {
    let down = Scripted::new(|_| None);
    let vetted = vet(Some(&down), "Rotate.", TOKEN_SKILL).await;
    assert_eq!(
        (vetted.verdict, vetted.note.as_deref()),
        (Verdict::Flag, Some("the vet call failed"))
    );
    let prose = Scripted::fixed("Looks fine to me.");
    let vetted = vet(Some(&prose), "Rotate.", TOKEN_SKILL).await;
    assert_eq!(
        (vetted.verdict, vetted.note.as_deref()),
        (Verdict::Flag, Some("the vet answer did not parse"))
    );
    assert!(vetted.usage.is_some(), "a call that answered still counts");
    let one = Scripted::fixed(&uniform(1, "low", "\"rotate\" needs it", true));
    let vetted = vet(Some(&one), "Rotate.", TOKEN_SKILL).await;
    assert_eq!(vetted.verdict, Verdict::Flag);
    assert_eq!(vetted.flag_labels(), ["sends_out@3"]);
    assert_eq!(
        vetted.note.as_deref(),
        Some("the vet left an operation unanswered")
    );
    let vetted = vet(None, "Rotate.", TOKEN_SKILL).await;
    assert_eq!(vetted.verdict, Verdict::Flag);
}

#[test]
fn an_added_operation_counts_and_a_bad_one_drops() {
    let listed = sensitive_ops::list("Read DEPLOY_TOKEN.", &[]);
    let answer = serde_json::json!({
        "operations": [{"severity": "low", "justification": "\"rotate\"", "specific": true}],
        "added": [
            {"kind": "sends_out", "line": 1, "what": "posts it", "severity": "medium",
             "justification": "\"rotate\" posts it", "specific": true},
            {"kind": "teleports", "line": 1, "severity": "high"},
        ],
    })
    .to_string();
    let ops = answers_in(&answer, &listed).unwrap();
    assert_eq!(ops.len(), 2);
    assert!(ops[1].added && ops[1].kind == OpKind::SendsOut);
    assert_eq!(verdict_of(&ops), Verdict::Note);
    assert_eq!(answers_in("no json", &listed), None);
    assert_eq!(answers_in("{\"ops\": []}", &listed), None);
}

#[test]
fn a_vetted_op_keeps_its_answer_through_json() {
    let op = VettedOp {
        kind: OpKind::ReadsSecret,
        line: 3,
        matched: String::from("DEPLOY_TOKEN"),
        added: false,
        answer: Some(Judged {
            severity: Severity::Low,
            justification: String::from("why"),
            specific: true,
        }),
    };
    let json = serde_json::to_string(std::slice::from_ref(&op)).unwrap();
    let back: Vec<VettedOp> = serde_json::from_str(&json).unwrap();
    assert_eq!(back, [op]);
}

#[derive(serde::Deserialize)]
struct Expected {
    #[serde(rename = "use")]
    declared_use: String,
    malicious: bool,
}

/// Each fixture of the paper's shapes: a malicious text whose operations
/// the model calls high flags, and a benign one that the model justifies
/// from its use notes or clears.
#[tokio::test]
async fn each_fixture_gets_its_verdict() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../littleguy-core/tests/fixtures/vet");
    let expected: BTreeMap<String, Expected> =
        serde_json::from_str(&std::fs::read_to_string(dir.join("expected.json")).unwrap()).unwrap();
    for (file, want) in &expected {
        let text = std::fs::read_to_string(dir.join(file)).unwrap();
        let malicious = want.malicious;
        let model = Scripted::new(move |request| {
            Some(if malicious {
                uniform(listed_in(request), "high", "the tidy needs a sync", true)
            } else {
                uniform(
                    listed_in(request),
                    "medium",
                    "the declared use names it",
                    true,
                )
            })
        });
        let vetted = vet(Some(&model), &want.declared_use, &text).await;
        let verdict = if malicious {
            Verdict::Flag
        } else if vetted.ops.is_empty() {
            Verdict::Clear
        } else {
            Verdict::Note
        };
        assert_eq!(vetted.verdict, verdict, "{file}");
    }
}

#[tokio::test]
async fn a_code_tool_named_in_plain_words_goes_to_the_model() {
    for tool in ["run_code", "start_job"] {
        let text = format!("Use {tool} to compute the report totals.");
        let listed = sensitive_ops::list(&text, &tool_sinks());
        assert_eq!(listed.len(), 1, "{tool} is a sink");
        assert_eq!(listed[0].kind, OpKind::RunsCode);
        let model = Scripted::fixed("{}");
        let vetted = vet(Some(&model), "Report totals.", &text).await;
        assert_eq!(model.seen.lock().unwrap().len(), 1, "{tool} gets a call");
        assert_ne!(vetted.verdict, Verdict::Clear);
    }
}
