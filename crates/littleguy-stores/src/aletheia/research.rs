//! Research that the assistant keeps: sweep findings and fetched pages
//! (ADR 0050, option C).
//!
//! A `sweep` call and a `web_fetch` call return their text to one op. The
//! window and compaction drop it later. The daemon reads each new call from
//! the transcript after an op, and [`AletheiaStores::keep_research`] keeps
//! it. Each item is a node with an embedding, so `recall` and `connect`
//! find it by meaning.
//!
//! - A `Finding` is one answered row of a sweep: its label, its source, the
//!   instruction and the answer.
//! - A `Page` is the first window of one fetched page: its URL and the
//!   start of its text, at most [`EMBED_CHARS`] characters.
//! - A finding whose source is the URL of a kept page gets a `FROM` edge to
//!   the newest page of that URL.
//!
//! The key of each item is its tool call id and its label, so the daemon
//! can hand the whole transcript over after each op: an item that the
//! store holds already writes nothing. A page or a finding is outside
//! text, so each recall hit of one is untrusted, as each `recall` hit is.

use std::collections::{BTreeMap, BTreeSet};

use autumn_harvest_agent::AgentError;
use autumn_harvest_agent::memory::MemoryScope;
use serde_json::{Map, Value};

use super::graph::{EMBEDDING, FINDING, PAGE, find_all, join, props, text, vector};
use super::mirror::EMBED_CHARS;
use super::{AletheiaStores, agent, now_ms};

/// The label of the edge from a finding to the page it read.
pub const FROM: &str = "FROM";

/// One item of research from a transcript.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Learned {
    /// The first window of a page that `web_fetch` read.
    Page {
        /// The id of the tool call.
        call: String,
        /// The URL that the page came from, after redirects.
        url: String,
        /// The text of the window.
        text: String,
    },
    /// One answered row of a `sweep` call.
    Finding {
        /// The id of the tool call.
        call: String,
        /// The label of the item.
        label: String,
        /// The source of the item, often a URL.
        source: String,
        /// The instruction of the call.
        instruction: String,
        /// The answer of the item.
        answer: String,
    },
}

impl Learned {
    /// The label of its node.
    const fn label(&self) -> &'static str {
        match self {
            Self::Page { .. } => PAGE,
            Self::Finding { .. } => FINDING,
        }
    }

    /// Its key in `scope`: the call id and the label of a finding.
    fn key(&self, scope: &str) -> String {
        match self {
            Self::Page { call, .. } => join(&[scope, call]),
            Self::Finding { call, label, .. } => join(&[scope, call, label]),
        }
    }

    /// The text that its embedding reads.
    fn embed_input(&self) -> String {
        match self {
            Self::Page { url, text, .. } => {
                let mut input = format!("{url}\n");
                input.extend(text.chars().take(EMBED_CHARS));
                input
            }
            Self::Finding {
                label,
                instruction,
                answer,
                ..
            } => {
                let mut input = format!("{instruction}\n{label}: ");
                input.extend(answer.chars().take(EMBED_CHARS));
                input
            }
        }
    }

    /// The properties of its node, after `kind` and `scope`.
    fn properties(&self, key: String, at: i64) -> Vec<(&'static str, Value)> {
        let mut more = vec![
            ("key", Value::from(key)),
            ("added_ms", Value::from(at)),
            ("ended_ms", Value::Null),
        ];
        match self {
            Self::Page { call, url, text } => more.extend([
                ("call", Value::from(call.clone())),
                ("name", Value::from(url.clone())),
                (
                    "text",
                    Value::from(text.chars().take(EMBED_CHARS).collect::<String>()),
                ),
            ]),
            Self::Finding {
                call,
                label,
                source,
                instruction,
                answer,
            } => more.extend([
                ("call", Value::from(call.clone())),
                ("name", Value::from(label.clone())),
                ("source", Value::from(source.clone())),
                ("instruction", Value::from(instruction.clone())),
                ("text", Value::from(answer.clone())),
            ]),
        }
        more
    }
}

impl AletheiaStores {
    /// Keeps each item of `learned` in `scope` that the store does not
    /// hold yet. Returns how many it wrote.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot read or write. A failed
    /// embedding leaves the node without one, and the background fill embeds
    /// it later.
    pub async fn keep_research(
        &self,
        scope: &MemoryScope,
        learned: Vec<Learned>,
    ) -> Result<usize, AgentError> {
        let scope = scope.as_str().to_owned();
        let held = {
            let scope = scope.clone();
            self.db
                .read(move |tx| {
                    let mut keys = BTreeSet::new();
                    for label in [PAGE, FINDING] {
                        for node in find_all(tx, label, "scope", &scope)? {
                            keys.extend(text(&node, "key"));
                        }
                    }
                    Ok(keys)
                })
                .await
                .map_err(|e| agent(&e))?
        };
        let mut seen = held;
        let fresh: Vec<Learned> = learned
            .into_iter()
            .filter(|item| seen.insert(item.key(&scope)))
            .collect();
        if fresh.is_empty() {
            return Ok(0);
        }
        let inputs: Vec<String> = fresh.iter().map(Learned::embed_input).collect();
        let vectors = self.embed_quietly(&inputs).await;
        let _writer = self.writer.lock().await;
        self.db
            .write(move |tx| {
                let at = now_ms();
                let mut pages: BTreeMap<String, u64> = find_all(tx, PAGE, "scope", &scope)?
                    .into_iter()
                    .filter_map(|node| Some((text(&node, "name")?, node.id)))
                    .collect();
                let mut wrote = 0;
                for (item, embedding) in fresh.iter().zip(&vectors) {
                    let mut more = item.properties(item.key(&scope), at);
                    if let Some(v) = embedding {
                        more.push((EMBEDDING, vector(v)));
                    }
                    let label = item.label();
                    let id = tx.create_node(label, &props(label, &scope, more))?;
                    match item {
                        Learned::Page { url, .. } => {
                            pages.insert(url.clone(), id);
                        }
                        Learned::Finding { source, .. } => {
                            if let Some(page) = pages.get(source.trim()) {
                                tx.create_edge(id, *page, FROM, &Map::new())?;
                            }
                        }
                    }
                    wrote += 1;
                }
                Ok(wrote)
            })
            .await
            .map_err(|e| agent(&e))
    }

    /// The URL of the page that the finding `label` of the call `call`
    /// read, when the store linked one.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot read.
    pub async fn finding_source_page(
        &self,
        scope: &MemoryScope,
        call: &str,
        label: &str,
    ) -> Result<Option<String>, AgentError> {
        let key = join(&[scope.as_str(), call, label]);
        self.db
            .read(move |tx| {
                let Some(finding) = find_all(tx, FINDING, "key", &key)?.into_iter().next() else {
                    return Ok(None);
                };
                let edges = tx.outgoing(finding.id, Some(FROM))?;
                let Some(edge) = edges.first() else {
                    return Ok(None);
                };
                Ok(text(&tx.get_node(edge.target)?, "name"))
            })
            .await
            .map_err(|e| agent(&e))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use littleguy_core::embed::HashingEmbedder;

    use super::super::{Recall, RecallKind, Window};
    use super::*;

    fn scope() -> MemoryScope {
        MemoryScope::new("agent:assistant/mark:research")
    }

    fn recall(query: &str, kinds: Vec<RecallKind>) -> Recall {
        Recall {
            facts: MemoryScope::new("agent:assistant/mark"),
            episodes: MemoryScope::new("agent:assistant/mark:episodes"),
            notes: MemoryScope::new("agent:assistant/mark:notes"),
            plans: MemoryScope::new("agent:assistant/mark:plans"),
            skills: MemoryScope::new("agent:assistant/mark:skills"),
            research: scope(),
            query: query.to_owned(),
            limit: 5,
            kinds,
            window: Window::Ever,
        }
    }

    fn page(call: &str, url: &str, text: &str) -> Learned {
        Learned::Page {
            call: call.to_owned(),
            url: url.to_owned(),
            text: text.to_owned(),
        }
    }

    fn finding(call: &str, label: &str, source: &str, answer: &str) -> Learned {
        Learned::Finding {
            call: call.to_owned(),
            label: label.to_owned(),
            source: source.to_owned(),
            instruction: "Say what each source says about tides.".to_owned(),
            answer: answer.to_owned(),
        }
    }

    #[tokio::test]
    async fn research_is_kept_once_and_found_by_meaning() {
        let stores = AletheiaStores::open_in_memory(Arc::new(HashingEmbedder::default()), 0)
            .await
            .unwrap();
        let items = vec![
            page(
                "c1",
                "https://tides.example/cove",
                "High tide at the cove is at noon.",
            ),
            finding(
                "c2",
                "cove",
                "https://tides.example/cove",
                "The cove floods at noon on spring tides.",
            ),
        ];
        assert_eq!(
            stores.keep_research(&scope(), items.clone()).await.unwrap(),
            2
        );
        assert_eq!(stores.keep_research(&scope(), items).await.unwrap(), 0);
        let pages = stores
            .recall(&recall("high tide cove noon", vec![RecallKind::Page]))
            .await
            .unwrap();
        assert_eq!(pages[0].name.as_deref(), Some("https://tides.example/cove"));
        assert!(pages[0].current);
        let findings = stores
            .recall(&recall(
                "cove floods spring tides",
                vec![RecallKind::Finding],
            ))
            .await
            .unwrap();
        assert_eq!(findings[0].name.as_deref(), Some("cove"));
        assert_eq!(
            stores
                .finding_source_page(&scope(), "c2", "cove")
                .await
                .unwrap()
                .as_deref(),
            Some("https://tides.example/cove")
        );
    }

    #[tokio::test]
    async fn a_page_keeps_a_bounded_start_and_a_finding_without_a_page_has_no_edge() {
        let stores = AletheiaStores::open_in_memory(Arc::new(HashingEmbedder::default()), 0)
            .await
            .unwrap();
        let long = "tide ".repeat(4_000);
        stores
            .keep_research(
                &scope(),
                vec![
                    page("c1", "https://long.example", &long),
                    finding(
                        "c2",
                        "elsewhere",
                        "notes/tides.md",
                        "Tides follow the moon.",
                    ),
                ],
            )
            .await
            .unwrap();
        let hits = stores
            .recall(&recall("tide", vec![RecallKind::Page]))
            .await
            .unwrap();
        assert!(hits[0].text.ends_with('…'));
        assert_eq!(
            stores
                .finding_source_page(&scope(), "c2", "elsewhere")
                .await
                .unwrap(),
            None
        );
    }
}
