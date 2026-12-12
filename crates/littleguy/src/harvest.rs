//! The research that an op leaves in the transcript (ADR 0050, option C).
//!
//! `sweep` runs in the engine, and `web_fetch` returns its window to one
//! op. Neither keeps what it read. So after each op the daemon reads the
//! transcript: each answered row of a `sweep` call and the first window of
//! each `web_fetch` call. [`AletheiaStores::keep_research`] keys each one by
//! its tool call id, so handing the whole window over again writes nothing.
//!
//! A sweep result has one paragraph for each answered item, and each one
//! starts with `<label>: `. An answer can hold a blank line. So a paragraph
//! that starts with no known label joins the answer before it. Only the
//! rows that the sweep accepted are kept.

use std::collections::HashMap;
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
    let results: HashMap<&str, &str> = transcript
        .iter()
        .flat_map(|message| &message.content)
        .filter_map(|part| match part {
            ContentPart::ToolResult {
                tool_call_id,
                content,
            } => Some((tool_call_id.as_str(), content.as_str())),
            _ => None,
        })
        .collect();
    let mut found = Vec::new();
    for message in transcript
        .iter()
        .filter(|message| message.role == ChatRole::Assistant)
    {
        for part in &message.content {
            let ContentPart::ToolCall {
                id,
                name,
                arguments,
            } = part
            else {
                continue;
            };
            let Some(result) = results
                .get(id.as_str())
                .and_then(|text| serde_json::from_str::<Value>(text).ok())
            else {
                continue;
            };
            match name.as_str() {
                FETCH_TOOL => found.extend(page(id, arguments, &result)),
                SWEEP_TOOL => found.extend(findings(id, arguments, result)),
                _ => {}
            }
        }
    }
    found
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
                },
                Learned::Finding {
                    call: "s1".into(),
                    label: "bay".into(),
                    source: "https://tides.example/bay".into(),
                    instruction: "When is high tide?".into(),
                    answer: "Two in the afternoon.".into(),
                    quote: None,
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

    #[test]
    fn the_scope_sits_beside_the_memory() {
        assert_eq!(
            research_scope("mark").as_str(),
            "agent:assistant/mark:research"
        );
    }
}
