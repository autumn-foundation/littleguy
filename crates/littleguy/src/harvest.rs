//! The research that an op leaves in the transcript (ADR 0050, option C).
//!
//! `sweep` runs in the engine, and `web_fetch` returns its window to one
//! op. Neither keeps what it read. So after each op the daemon reads the
//! transcript: each answered row of a `sweep` call and the first window of
//! each `web_fetch` call. The key of each item holds its tool call id and a
//! digest of its content ([`AletheiaStores::keep_research`]). So when the
//! daemon gives the window again, the store writes nothing.
//!
//! A provider can use one call id again (issue #149). So each call gets the
//! result that follows it, not the last result of its id.
//!
//! A sweep result has one paragraph for each answered item, and each one
//! starts with `<label>: `. An answer can hold a blank line. So a paragraph
//! that starts with no known label joins the answer before it. Only the
//! rows that the sweep accepted are kept.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use autumn_harvest_agent::memory::MemoryScope;
use autumn_harvest_agent::{ChatMessage, ChatRole, ContentPart, SWEEP_TOOL, SweepToolResult};
use littleguy_stores::aletheia::{AletheiaStores, Learned};
use serde_json::Value;

/// The name of the tool whose first window becomes a page.
pub const FETCH_TOOL: &str = "web_fetch";

/// The scope of the kept research of `owner`.
#[must_use]
pub fn research_scope(owner: &str) -> MemoryScope {
    MemoryScope::new(format!(
        "{}:research",
        crate::recall::scope_of(owner).as_str()
    ))
}

/// Each finding and page in `transcript`, in call order.
#[must_use]
pub fn learned(transcript: &[ChatMessage]) -> Vec<Learned> {
    let mut found = Vec::new();
    for (id, name, arguments, result) in answered(transcript) {
        let Ok(result) = serde_json::from_str::<Value>(result) else {
            continue;
        };
        match name {
            FETCH_TOOL => found.extend(page(id, arguments, &result)),
            SWEEP_TOOL => found.extend(findings(id, arguments, result)),
            _ => {}
        }
    }
    found
}

/// One tool call of the assistant: its id, its name and its arguments.
type Call<'a> = (&'a str, &'a str, &'a Value);

/// Each answered tool call of the assistant in `transcript`, in call
/// order, with its result.
///
/// A provider can use one call id again (issue #149). So a result answers
/// the oldest open call of its id in the round before it. The engine
/// answers the calls of a round in call order, before the next round
/// starts. So each call gets its own result. A new assistant message
/// starts a round and closes each call of the round before it. A result
/// with no open call answers nothing.
fn answered(transcript: &[ChatMessage]) -> Vec<(&str, &str, &Value, &str)> {
    let mut open: HashMap<&str, VecDeque<usize>> = HashMap::new();
    let mut calls: Vec<(Call<'_>, Option<&str>)> = Vec::new();
    for message in transcript {
        if message.role == ChatRole::Assistant {
            open.clear();
        }
        for part in &message.content {
            match part {
                ContentPart::ToolCall {
                    id,
                    name,
                    arguments,
                } if message.role == ChatRole::Assistant => {
                    open.entry(id).or_default().push_back(calls.len());
                    calls.push(((id, name, arguments), None));
                }
                ContentPart::ToolResult {
                    tool_call_id,
                    content,
                } => {
                    let call = open
                        .get_mut(tool_call_id.as_str())
                        .and_then(VecDeque::pop_front);
                    if let Some((_, result)) = call.and_then(|at| calls.get_mut(at)) {
                        *result = Some(content);
                    }
                }
                _ => {}
            }
        }
    }
    calls
        .into_iter()
        .filter_map(|((id, name, arguments), result)| Some((id, name, arguments, result?)))
        .collect()
}

/// The page of a `web_fetch` call, when it read the first window.
fn page(call: &str, arguments: &Value, result: &Value) -> Option<Learned> {
    let first = arguments["offset"]
        .as_u64()
        .is_none_or(|offset| offset == 0);
    let text = result["text"]
        .as_str()
        .filter(|text| !text.trim().is_empty())?;
    let url = result["url"]
        .as_str()
        .or_else(|| arguments["url"].as_str())?;
    first.then(|| Learned::Page {
        call: call.to_owned(),
        url: url.to_owned(),
        text: text.to_owned(),
    })
}

/// The answered rows of a `sweep` call.
fn findings(call: &str, arguments: &Value, result: Value) -> Vec<Learned> {
    let Ok(result) = serde_json::from_value::<SweepToolResult>(result) else {
        return Vec::new();
    };
    let instruction = arguments["instruction"].as_str().unwrap_or_default();
    let sources: HashMap<&str, &str> = arguments["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| Some((item["label"].as_str()?, item["source"].as_str()?)))
        .collect();
    let labels: Vec<&str> = result.items.iter().map(|row| row.label.as_str()).collect();
    let ok: Vec<&str> = result
        .items
        .iter()
        .filter(|row| row.ok)
        .map(|row| row.label.as_str())
        .collect();
    answers(&result.text, &labels)
        .into_iter()
        .filter(|(label, _)| ok.contains(label))
        .map(|(label, answer)| Learned::Finding {
            call: call.to_owned(),
            label: label.to_owned(),
            source: sources.get(label).copied().unwrap_or_default().to_owned(),
            instruction: instruction.to_owned(),
            quote: littleguy_core::quote::split(&answer).quote,
            answer,
            sweep: result.text.clone(),
        })
        .collect()
}

/// The answer of each label in `text`, in order. A row that the sweep
/// refused can still hold an answer, so each label starts one, and the
/// caller keeps the accepted rows.
fn answers<'a>(text: &str, labels: &[&'a str]) -> Vec<(&'a str, String)> {
    let mut found: Vec<(&'a str, String)> = Vec::new();
    for paragraph in text.split("\n\n") {
        let start = labels.iter().find_map(|label| {
            paragraph
                .strip_prefix(*label)
                .and_then(|rest| rest.strip_prefix(": "))
                .map(|rest| (*label, rest))
        });
        match (start, found.last_mut()) {
            (Some((label, rest)), _) => found.push((label, rest.to_owned())),
            (None, Some((_, answer))) => {
                answer.push_str("\n\n");
                answer.push_str(paragraph);
            }
            (None, None) => {}
        }
    }
    found
}

/// Keeps the research of `transcript` in `stores`, in the background. A
/// failure only logs: the next op hands the window over again. With
/// `judge`, the support pass then grades each new finding (ADR
/// `a-finding-quotes-its-source`), in the same task, so it reads what the
/// keep wrote.
pub fn keep(
    stores: &Arc<AletheiaStores>,
    owner: &str,
    transcript: &[ChatMessage],
    judge: Option<Arc<dyn autumn_harvest_agent::AgentModel>>,
) {
    let found = learned(transcript);
    if found.is_empty() {
        return;
    }
    let stores = Arc::clone(stores);
    let scope = research_scope(owner);
    crate::sprite_task::spawn(async move {
        match stores.keep_research(&scope, found).await {
            Ok(0) => {}
            Ok(count) => tracing::debug!(count, "kept research from the transcript"),
            Err(error) => {
                tracing::warn!(%error, "the research waits for the next op");
                return;
            }
        }
        #[cfg(feature = "research")]
        if let Some(judge) = judge {
            crate::support::pass(&stores, &scope, judge.as_ref()).await;
        }
        #[cfg(not(feature = "research"))]
        drop(judge);
    });
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn call(id: &str, name: &str, arguments: Value) -> ChatMessage {
        ChatMessage {
            role: ChatRole::Assistant,
            content: vec![ContentPart::ToolCall {
                id: id.to_owned(),
                name: name.to_owned(),
                arguments,
            }],
        }
    }

    fn result(id: &str, content: &Value) -> ChatMessage {
        ChatMessage {
            role: ChatRole::Tool,
            content: vec![ContentPart::ToolResult {
                tool_call_id: id.to_owned(),
                content: content.to_string(),
            }],
        }
    }

    fn sweep_result(text: &str, rows: &[(&str, bool)]) -> Value {
        json!({
            "text": text,
            "items": rows.iter().map(|(label, ok)| json!({
                "label": label,
                "ok": ok,
                "status": if *ok { "completed" } else { "failed" },
                "tokens": 10,
            })).collect::<Vec<_>>(),
            "stopped": "completed",
            "spent": {
                "ceiling": 100,
                "input_tokens": 5,
                "output_tokens": 5,
                "total_tokens": 10,
                "cost_usd_micros": 0,
            },
        })
    }

    #[test]
    fn a_sweep_gives_one_finding_per_answered_row() {
        const TEXT: &str = "cove: Noon.\n\nIt floods on spring tides.\n\nbay: Two in the afternoon.\n\npier: A guess.";
        let transcript = vec![
            call(
                "s1",
                "sweep",
                json!({
                    "instruction": "When is high tide?",
                    "items": [
                        {"label": "cove", "source": "https://tides.example/cove"},
                        {"label": "bay", "source": "https://tides.example/bay"},
                        {"label": "pier", "source": "https://tides.example/pier"},
                    ],
                }),
            ),
            result(
                "s1",
                &sweep_result(TEXT, &[("cove", true), ("bay", true), ("pier", false)]),
            ),
        ];
        let found = learned(&transcript);
        assert_eq!(
            found,
            vec![
                Learned::Finding {
                    call: "s1".into(),
                    label: "cove".into(),
                    source: "https://tides.example/cove".into(),
                    instruction: "When is high tide?".into(),
                    answer: "Noon.\n\nIt floods on spring tides.".into(),
                    quote: None,
                    sweep: TEXT.into(),
                },
                Learned::Finding {
                    call: "s1".into(),
                    label: "bay".into(),
                    source: "https://tides.example/bay".into(),
                    instruction: "When is high tide?".into(),
                    answer: "Two in the afternoon.".into(),
                    quote: None,
                    sweep: TEXT.into(),
                },
            ]
        );
    }

    /// ADR `a-finding-quotes-its-source`: a row with `> ` lines keeps its
    /// quote apart.
    #[test]
    fn a_finding_keeps_the_quote_of_its_row() {
        let transcript = vec![
            call(
                "s1",
                SWEEP_TOOL,
                json!({
                    "instruction": "When is high tide?",
                    "items": [{"label": "cove", "source": "https://tides.example/cove"}]
                }),
            ),
            result(
                "s1",
                &sweep_result(
                    "cove: Noon.\n> High tide at the cove is at noon.",
                    &[("cove", true)],
                ),
            ),
        ];
        let found = learned(&transcript);
        let [Learned::Finding { quote, answer, .. }] = found.as_slice() else {
            panic!("one finding: {found:?}");
        };
        assert_eq!(quote.as_deref(), Some("High tide at the cove is at noon."));
        assert!(answer.starts_with("Noon."));
    }

    #[test]
    fn only_the_first_window_of_a_fetch_is_a_page() {
        let transcript = vec![
            call("f1", "web_fetch", json!({"url": "http://a.example"})),
            result(
                "f1",
                &json!({"url": "https://a.example/", "offset": 0, "text": "Tides."}),
            ),
            call(
                "f2",
                "web_fetch",
                json!({"url": "https://a.example/", "offset": 6}),
            ),
            result(
                "f2",
                &json!({"url": "https://a.example/", "offset": 6, "text": "More."}),
            ),
            call("f3", "read_note", json!({"name": "x"})),
            result("f3", &json!({"note": "x", "text": "y"})),
        ];
        assert_eq!(
            learned(&transcript),
            vec![Learned::Page {
                call: "f1".into(),
                url: "https://a.example/".into(),
                text: "Tides.".into(),
            }]
        );
    }

    #[test]
    fn a_call_with_no_result_or_a_bad_result_gives_nothing() {
        let transcript = vec![
            call("f1", "web_fetch", json!({"url": "https://a.example"})),
            call("s1", "sweep", json!({"instruction": "x", "items": []})),
            result("s1", &json!("not a sweep result")),
        ];
        assert_eq!(learned(&transcript), Vec::new());
    }

    /// A sweep call over one item, with the result that answers it.
    fn one_sweep(id: &str, label: &str, source: &str, answer: &str) -> [ChatMessage; 2] {
        [
            call(
                id,
                SWEEP_TOOL,
                json!({
                    "instruction": format!("What about {label}?"),
                    "items": [{"label": label, "source": source}],
                }),
            ),
            result(
                id,
                &sweep_result(&format!("{label}: {answer}"), &[(label, true)]),
            ),
        ]
    }

    // Issue #149: a provider can use a call id again in a later round. Each
    // call gets the result that follows it, not the last result of its id.
    #[test]
    fn a_reused_call_id_in_a_later_round_keeps_both_sweeps() {
        let transcript: Vec<ChatMessage> = one_sweep("call_0", "tide", "the cove", "Noon.")
            .into_iter()
            .chain(one_sweep("call_0", "dentist", "Rua Augusta", "Silva."))
            .collect();
        let found = learned(&transcript);
        let rows: Vec<(&str, &str, &str)> = found
            .iter()
            .map(|item| match item {
                Learned::Finding {
                    label,
                    source,
                    answer,
                    ..
                } => (label.as_str(), source.as_str(), answer.as_str()),
                Learned::Page { .. } => panic!("no page: {found:?}"),
            })
            .collect();
        assert_eq!(
            rows,
            [
                ("tide", "the cove", "Noon."),
                ("dentist", "Rua Augusta", "Silva."),
            ]
        );
    }

    // Two calls of one round can share an id. The engine answers them in
    // call order, so each result answers the oldest open call of its id.
    #[test]
    fn two_calls_of_one_round_with_one_id_keep_their_own_results() {
        let [first_call, first_result] = one_sweep("call_0", "a", "one", "First.");
        let [second_call, second_result] = one_sweep("call_0", "b", "two", "Second.");
        let mut round = first_call;
        round.content.extend(second_call.content);
        let mut results = first_result;
        results.content.extend(second_result.content);
        let found = learned(&[round, results]);
        let labels: Vec<&str> = found
            .iter()
            .filter_map(|item| match item {
                Learned::Finding { label, .. } => Some(label.as_str()),
                Learned::Page { .. } => None,
            })
            .collect();
        assert_eq!(labels, ["a", "b"]);
    }

    // The engine answers each round before the next one. So a call that got
    // no result stays without one, and a later call with its id gets its
    // own result.
    #[test]
    fn a_call_with_no_result_takes_no_later_result() {
        let [lost, _] = one_sweep("call_0", "tide", "the cove", "Noon.");
        let later = one_sweep("call_0", "dentist", "Rua Augusta", "Silva.");
        let transcript: Vec<ChatMessage> = std::iter::once(lost).chain(later).collect();
        let found = learned(&transcript);
        let [Learned::Finding { label, source, .. }] = found.as_slice() else {
            panic!("one finding: {found:?}");
        };
        assert_eq!(
            (label.as_str(), source.as_str()),
            ("dentist", "Rua Augusta")
        );
    }

    // Issue #149: two fetches with one call id give two pages.
    #[test]
    fn a_reused_call_id_keeps_both_pages() {
        let fetch = |url: &str, text: &str| {
            [
                call("call_0", FETCH_TOOL, json!({"url": url})),
                result("call_0", &json!({"url": url, "offset": 0, "text": text})),
            ]
        };
        let transcript: Vec<ChatMessage> = fetch("https://a.example/", "Tides.")
            .into_iter()
            .chain(fetch("https://b.example/", "Teeth."))
            .collect();
        let urls: Vec<String> = learned(&transcript)
            .into_iter()
            .filter_map(|item| match item {
                Learned::Page { url, text, .. } => Some(format!("{url} {text}")),
                Learned::Finding { .. } => None,
            })
            .collect();
        assert_eq!(
            urls,
            ["https://a.example/ Tides.", "https://b.example/ Teeth."]
        );
    }

    // A result with no open call before it answers nothing.
    #[test]
    fn a_result_before_its_call_answers_nothing() {
        let [call, result] = one_sweep("call_0", "a", "one", "First.");
        assert_eq!(learned(&[result, call]), Vec::new());
    }

    proptest::proptest! {
        /// In each round the assistant calls tools with ids from a small
        /// pool, and the results follow in call order. Each call gets its
        /// own result, so each sweep keeps its own row.
        #[test]
        fn each_call_keeps_its_own_result(
            rounds in proptest::collection::vec(
                proptest::collection::vec(0_u8..3, 1..4),
                1..6,
            ),
        ) {
            let mut transcript = Vec::new();
            let mut expected = Vec::new();
            for round in &rounds {
                let mut calls = Vec::new();
                let mut results = Vec::new();
                for id in round {
                    let label = format!("row{}", expected.len());
                    let [call, result] =
                        one_sweep(&format!("call_{id}"), &label, "src", &label);
                    calls.extend(call.content);
                    results.extend(result.content);
                    expected.push(label);
                }
                transcript.push(ChatMessage { role: ChatRole::Assistant, content: calls });
                transcript.push(ChatMessage { role: ChatRole::Tool, content: results });
            }
            let answers: Vec<String> = learned(&transcript)
                .into_iter()
                .filter_map(|item| match item {
                    Learned::Finding { label, answer, .. } if label == answer => Some(label),
                    _ => None,
                })
                .collect();
            proptest::prop_assert_eq!(answers, expected);
        }
    }

    #[test]
    fn the_scope_sits_beside_the_memory() {
        assert_eq!(
            research_scope("mark").as_str(),
            "agent:assistant/mark:research"
        );
    }
}
