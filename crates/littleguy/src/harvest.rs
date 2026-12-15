//! The research that an op leaves in the transcript (ADR 0050, option C).
//!
//! `sweep` runs in the engine, and `web_fetch` returns its window to one
//! op. Neither keeps what it read. So after each op the daemon reads the
//! transcript: each answered row of a `sweep` call and the first window of
//! each `web_fetch` call. [`AletheiaStores::keep_research`] keys each one by
//! its tool call id and a digest of what it holds, so handing the whole
//! window over again writes nothing.
//!
//! A provider can use a call id again (issue #149). So a result does not
//! find its call by id across the transcript. The kernel
//! [`littleguy_core::call_answer`] pairs each result with a call of the
//! last assistant message before it.
//!
//! A sweep result has one paragraph for each answered item, and each one
//! starts with `<label>: `. An answer can hold a blank line. So a paragraph
//! that starts with no known label joins the answer before it. Only the
//! rows that the sweep accepted are kept.

use std::collections::HashMap;
use std::sync::Arc;

use autumn_harvest_agent::memory::MemoryScope;
use autumn_harvest_agent::{ChatMessage, ChatRole, ContentPart, SWEEP_TOOL, SweepToolResult};
use littleguy_core::call_answer;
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
    for (calls, results) in rounds(transcript) {
        for (id, name, arguments, text) in answered_calls(&calls, &results) {
            let Ok(result) = serde_json::from_str::<Value>(text) else {
                continue;
            };
            match name {
                FETCH_TOOL => found.extend(page(id, arguments, &result)),
                SWEEP_TOOL => {
                    let sweep = sweep_digest(id, arguments, text);
                    found.extend(findings(id, &sweep, arguments, result));
                }
                _ => {}
            }
        }
    }
    found
}

/// One tool call: its id, its name and its arguments.
type Call<'a> = (&'a str, &'a str, &'a Value);

/// One tool result: the id of its call and its text.
type Answer<'a> = (&'a str, &'a str);

/// The calls of each assistant message, with the results that follow it
/// before the next assistant message.
fn rounds(transcript: &[ChatMessage]) -> Vec<(Vec<Call<'_>>, Vec<Answer<'_>>)> {
    let mut rounds: Vec<(Vec<Call<'_>>, Vec<Answer<'_>>)> = Vec::new();
    for message in transcript {
        if message.role == ChatRole::Assistant {
            let calls = message
                .content
                .iter()
                .filter_map(|part| match part {
                    ContentPart::ToolCall {
                        id,
                        name,
                        arguments,
                    } => Some((id.as_str(), name.as_str(), arguments)),
                    _ => None,
                })
                .collect();
            rounds.push((calls, Vec::new()));
        } else if let Some((_, results)) = rounds.last_mut() {
            results.extend(message.content.iter().filter_map(|part| match part {
                ContentPart::ToolResult {
                    tool_call_id,
                    content,
                } => Some((tool_call_id.as_str(), content.as_str())),
                _ => None,
            }));
        }
    }
    rounds
}

/// Each call of one round that has a result, with that result, in call
/// order.
fn answered_calls<'a>(
    calls: &[Call<'a>],
    results: &[Answer<'a>],
) -> Vec<(&'a str, &'a str, &'a Value, &'a str)> {
    // The kernel compares numbers. Each distinct id gets one. The length
    // of a map always fits in a u64, so the fallback does not occur.
    let mut numbers: HashMap<&str, u64> = HashMap::new();
    let mut number = |id: &'a str| {
        let next = u64::try_from(numbers.len()).unwrap_or(u64::MAX);
        *numbers.entry(id).or_insert(next)
    };
    let call_ids: Vec<u64> = calls.iter().map(|(id, ..)| number(id)).collect();
    let result_ids: Vec<u64> = results.iter().map(|(id, _)| number(id)).collect();
    let mut answer: Vec<Option<&str>> = vec![None; calls.len()];
    for (at, (_, text)) in results.iter().enumerate() {
        if let Some(k) = call_answer::answered(&call_ids, &result_ids, at) {
            answer[k] = Some(text);
        }
    }
    calls
        .iter()
        .zip(answer)
        .filter_map(|(&(id, name, arguments), text)| Some((id, name, arguments, text?)))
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

/// The digest of one sweep call: its id, its arguments and its result. Two
/// sweeps with one call id get two digests (issue #149). A second read of
/// the same window gives the same digest.
fn sweep_digest(call: &str, arguments: &Value, result: &str) -> String {
    let arguments = arguments.to_string();
    format!(
        "{:016x}",
        littleguy_core::fnv::fnv1a_fields(&[call, &arguments, result])
    )
}

/// The answered rows of a `sweep` call.
fn findings(call: &str, sweep: &str, arguments: &Value, result: Value) -> Vec<Learned> {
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
            sweep: sweep.to_owned(),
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
                &sweep_result(
                    "cove: Noon.\n\nIt floods on spring tides.\n\nbay: Two in the afternoon.\n\npier: A guess.",
                    &[("cove", true), ("bay", true), ("pier", false)],
                ),
            ),
        ];
        let ContentPart::ToolCall { arguments, .. } = &transcript[0].content[0] else {
            panic!("a call");
        };
        let ContentPart::ToolResult { content, .. } = &transcript[1].content[0] else {
            panic!("a result");
        };
        let sweep = sweep_digest("s1", arguments, content);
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
                    sweep: sweep.clone(),
                },
                Learned::Finding {
                    call: "s1".into(),
                    label: "bay".into(),
                    source: "https://tides.example/bay".into(),
                    instruction: "When is high tide?".into(),
                    answer: "Two in the afternoon.".into(),
                    quote: None,
                    sweep,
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

    /// A sweep call with one row, `label`, that answers `answer`.
    fn sweep(id: &str, label: &str, answer: &str) -> [ChatMessage; 2] {
        [
            call(
                id,
                SWEEP_TOOL,
                json!({
                    "instruction": format!("Ask {label}."),
                    "items": [{"label": label, "source": format!("{label}.example")}],
                }),
            ),
            result(
                id,
                &sweep_result(&format!("{label}: {answer}"), &[(label, true)]),
            ),
        ]
    }

    /// The label, the instruction and the answer of each finding.
    fn rows(found: &[Learned]) -> Vec<(String, String, String)> {
        found
            .iter()
            .filter_map(|item| match item {
                Learned::Finding {
                    label,
                    instruction,
                    answer,
                    ..
                } => Some((label.clone(), instruction.clone(), answer.clone())),
                Learned::Page { .. } => None,
            })
            .collect()
    }

    fn row(label: &str, answer: &str) -> (String, String, String) {
        (label.into(), format!("Ask {label}."), answer.into())
    }

    /// Issue #149: a provider can use a call id again in a later round.
    /// Each sweep keeps its own result.
    #[test]
    fn a_call_id_used_again_in_a_later_round_keeps_both_sweeps() {
        let transcript: Vec<ChatMessage> = [
            sweep("call_0", "tide", "Noon."),
            sweep("call_0", "dentist", "Tuesday."),
        ]
        .concat();
        assert_eq!(
            rows(&learned(&transcript)),
            [row("tide", "Noon."), row("dentist", "Tuesday.")]
        );
    }

    /// Two sweeps under one call id get two sweep digests, and a second
    /// read of the window gives the same digests.
    #[test]
    fn each_sweep_has_its_own_digest() {
        let transcript: Vec<ChatMessage> = [
            sweep("call_0", "tide", "Noon."),
            sweep("call_0", "dentist", "Tuesday."),
        ]
        .concat();
        let digests = |found: Vec<Learned>| -> Vec<String> {
            found
                .into_iter()
                .filter_map(|item| match item {
                    Learned::Finding { sweep, .. } => Some(sweep),
                    Learned::Page { .. } => None,
                })
                .collect()
        };
        let first = digests(learned(&transcript));
        assert_eq!(first.len(), 2);
        assert_ne!(first[0], first[1]);
        assert_eq!(digests(learned(&transcript)), first);
    }

    /// A call with no result does not take the result of a later call
    /// with the same id.
    #[test]
    fn a_call_with_no_result_does_not_take_a_later_result() {
        let [first, _] = sweep("call_0", "tide", "Noon.");
        let mut transcript = vec![first];
        transcript.extend(sweep("call_0", "dentist", "Tuesday."));
        assert_eq!(rows(&learned(&transcript)), [row("dentist", "Tuesday.")]);
    }

    /// A page and a sweep that share a call id each keep their own result.
    #[test]
    fn a_page_and_a_sweep_under_one_call_id_keep_their_own_results() {
        let mut transcript = vec![
            call("call_0", FETCH_TOOL, json!({"url": "https://a.example/"})),
            result(
                "call_0",
                &json!({"url": "https://a.example/", "offset": 0, "text": "Tides."}),
            ),
        ];
        transcript.extend(sweep("call_0", "tide", "Noon."));
        transcript.push(call(
            "call_0",
            FETCH_TOOL,
            json!({"url": "https://b.example/"}),
        ));
        transcript.push(result(
            "call_0",
            &json!({"url": "https://b.example/", "offset": 0, "text": "Dentist."}),
        ));
        let found = learned(&transcript);
        let pages: Vec<(&str, &str)> = found
            .iter()
            .filter_map(|item| match item {
                Learned::Page { url, text, .. } => Some((url.as_str(), text.as_str())),
                Learned::Finding { .. } => None,
            })
            .collect();
        assert_eq!(
            pages,
            [
                ("https://a.example/", "Tides."),
                ("https://b.example/", "Dentist.")
            ]
        );
        assert_eq!(rows(&found), [row("tide", "Noon.")]);
    }

    /// Two calls with one id in one round take the results in order.
    #[test]
    fn two_calls_with_one_id_in_one_round_take_the_results_in_order() {
        let [tide_call, tide_result] = sweep("call_0", "tide", "Noon.");
        let [dentist_call, dentist_result] = sweep("call_0", "dentist", "Tuesday.");
        let transcript = vec![
            ChatMessage {
                role: ChatRole::Assistant,
                content: [tide_call.content, dentist_call.content].concat(),
            },
            ChatMessage {
                role: ChatRole::Tool,
                content: [tide_result.content, dentist_result.content].concat(),
            },
        ];
        assert_eq!(
            rows(&learned(&transcript)),
            [row("tide", "Noon."), row("dentist", "Tuesday.")]
        );
    }

    /// Issue #149 from end to end: the window of each op goes to the
    /// store, and no sweep is lost when a provider uses `call_0` again.
    #[tokio::test]
    async fn a_reused_call_id_loses_no_finding_in_the_store() {
        let stores = AletheiaStores::open_in_memory(
            Arc::new(littleguy_core::embed::HashingEmbedder::default()),
            0,
        )
        .await
        .unwrap();
        let scope = research_scope("mark");
        let mut window = sweep("call_0", "a", "Noon.").to_vec();
        let keep = async |window: &[ChatMessage]| {
            stores.keep_research(&scope, learned(window)).await.unwrap()
        };
        assert_eq!(keep(&window).await, 1);
        window.extend(sweep("call_0", "a", "Tuesday."));
        assert_eq!(keep(&window).await, 1, "the second op keeps its sweep");
        window.extend(sweep("call_0", "b", "Friday."));
        window.extend(sweep("call_0", "c", "Monday."));
        assert_eq!(keep(&window).await, 2, "two rounds of one op");
        assert_eq!(keep(&window).await, 0, "a second read writes nothing");
        let mut answers: Vec<String> = stores
            .unchecked_findings(&scope)
            .await
            .unwrap()
            .into_iter()
            .map(|finding| finding.answer)
            .collect();
        answers.sort_unstable();
        assert_eq!(answers, ["Friday.", "Monday.", "Noon.", "Tuesday."]);
    }

    proptest::proptest! {
        /// Each sweep keeps its own result, in call order, whatever ids
        /// the provider gives.
        #[test]
        fn each_sweep_keeps_its_own_result(
            rounds in proptest::collection::vec(proptest::collection::vec(0_u8..3, 1..4), 0..6)
        ) {
            let mut transcript = Vec::new();
            let mut want = Vec::new();
            for ids in &rounds {
                let mut calls = Vec::new();
                let mut results = Vec::new();
                for id in ids {
                    let n = want.len();
                    let label = format!("row{n}");
                    let answer = format!("answer {n}.");
                    let [call, result] = sweep(&format!("call_{id}"), &label, &answer);
                    calls.extend(call.content);
                    results.extend(result.content);
                    want.push(row(&label, &answer));
                }
                transcript.push(ChatMessage { role: ChatRole::Assistant, content: calls });
                transcript.push(ChatMessage { role: ChatRole::Tool, content: results });
            }
            proptest::prop_assert_eq!(rows(&learned(&transcript)), want);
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
