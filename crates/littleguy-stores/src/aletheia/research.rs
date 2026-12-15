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
//! The key of each item is its tool call id and a digest of what it holds.
//! So the daemon can hand the whole transcript over after each op: an item
//! that the store holds already writes nothing. A provider can use a call
//! id again (issue #149). Then the digest gives the new item a different
//! key. The
//! store finds the held keys from the fields of each node, so a node that
//! an older build kept is still held. A page or a finding is outside text,
//! so each recall hit of one is untrusted, as each `recall` hit is.

use std::collections::{BTreeMap, BTreeSet};

use autumn_harvest_agent::AgentError;
use autumn_harvest_agent::memory::MemoryScope;
use autumn_plugin_aletheiadb::NodeView;
use serde_json::Value;

use super::edges::link;
use super::graph::{
    CONTRADICTS, EMBEDDING, FINDING, FROM, PAGE, find_all, join, patch, props, text, vector,
};
use super::mirror::EMBED_CHARS;
use super::{AletheiaStores, agent, now_ms};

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
        /// The verbatim quote of the answer, from its `> ` lines (ADR
        /// `a-finding-quotes-its-source`).
        quote: Option<String>,
        /// The digest of the sweep call that gave the finding. It tells
        /// two sweeps with one call id apart (issue #149).
        sweep: String,
    },
}

/// A finding that the support pass has not graded yet (ADR
/// `a-finding-quotes-its-source`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unchecked {
    /// The node id.
    pub id: u64,
    /// The id of the sweep call.
    pub call: String,
    /// The digest of the sweep call. It is empty for a finding that an
    /// older build kept.
    pub sweep: String,
    /// The label of the item.
    pub label: String,
    /// The instruction of the call.
    pub instruction: String,
    /// The answer of the item, quote lines included.
    pub answer: String,
    /// The quote, when the answer had one.
    pub quote: Option<String>,
    /// The kept window of the page that the finding read, through its
    /// `FROM` edge.
    pub page: Option<String>,
}

/// The grade that the support pass gives a finding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grade {
    /// `full`, `partial`, `none`, `contradicted` or `unchecked`.
    pub support: String,
    /// What the quote leaves out, for `partial`.
    pub missing: Option<String>,
    /// A better quote from the kept page, which replaces the old one.
    pub quote: Option<String>,
}

/// The key of an item of the call `call` in `scope`. A digest of `fields`
/// keeps two items of one call id apart.
fn key(scope: &str, call: &str, fields: &[&str]) -> String {
    let digest = format!("{:016x}", littleguy_core::fnv::fnv1a_fields(fields));
    join(&[scope, call, &digest])
}

/// The key of the research node `node` with the label `label` in
/// `scope`, from its fields.
fn node_key(node: &NodeView, label: &str, scope: &str) -> String {
    let field = |name: &str| text(node, name).unwrap_or_default();
    let call = field("call");
    if label == PAGE {
        key(scope, &call, &[&field("name"), &field("text")])
    } else {
        let fields = [
            field("name"),
            field("source"),
            field("instruction"),
            field("text"),
        ];
        key(scope, &call, &fields.each_ref().map(String::as_str))
    }
}

impl Learned {
    /// The label of its node.
    const fn label(&self) -> &'static str {
        match self {
            Self::Page { .. } => PAGE,
            Self::Finding { .. } => FINDING,
        }
    }

    /// Its key in `scope`: the call id and a digest of what its node
    /// holds.
    fn key(&self, scope: &str) -> String {
        match self {
            Self::Page { call, url, text } => {
                let start: String = text.chars().take(EMBED_CHARS).collect();
                key(scope, call, &[url, &start])
            }
            Self::Finding {
                call,
                label,
                source,
                instruction,
                answer,
                ..
            } => key(scope, call, &[label, source, instruction, answer]),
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
                quote,
                sweep,
            } => {
                more.extend([
                    ("call", Value::from(call.clone())),
                    ("sweep", Value::from(sweep.clone())),
                    ("name", Value::from(label.clone())),
                    ("source", Value::from(source.clone())),
                    ("instruction", Value::from(instruction.clone())),
                    ("text", Value::from(answer.clone())),
                ]);
                if let Some(quote) = quote {
                    more.push(("quote", Value::from(quote.clone())));
                }
            }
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
                            keys.insert(node_key(&node, label, &scope));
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
                                link(tx, id, *page, FROM)?;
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

    /// The URL of the page that the newest finding `label` of the call
    /// `call` read, when the store linked one.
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
        let scope = scope.as_str().to_owned();
        let (call, label) = (call.to_owned(), label.to_owned());
        self.db
            .read(move |tx| {
                let finding = find_all(tx, FINDING, "scope", &scope)?
                    .into_iter()
                    .filter(|node| {
                        text(node, "call").as_deref() == Some(call.as_str())
                            && text(node, "name").as_deref() == Some(label.as_str())
                    })
                    .max_by_key(|node| node.id);
                let Some(finding) = finding else {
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

    /// The current findings of `scope` that the support pass has not
    /// graded, oldest first, each with the kept page it read.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot read.
    pub async fn unchecked_findings(
        &self,
        scope: &MemoryScope,
    ) -> Result<Vec<Unchecked>, AgentError> {
        let scope = scope.as_str().to_owned();
        self.db
            .read(move |tx| {
                let mut out = Vec::new();
                for node in find_all(tx, FINDING, "scope", &scope)? {
                    let ended = node
                        .properties
                        .get("ended_ms")
                        .is_some_and(|v| !v.is_null());
                    if ended || text(&node, "support").is_some() {
                        continue;
                    }
                    let page = match tx.outgoing(node.id, Some(FROM))?.first() {
                        Some(edge) => text(&tx.get_node(edge.target)?, "text"),
                        None => None,
                    };
                    out.push(Unchecked {
                        id: node.id,
                        call: text(&node, "call").unwrap_or_default(),
                        sweep: text(&node, "sweep").unwrap_or_default(),
                        label: text(&node, "name").unwrap_or_default(),
                        instruction: text(&node, "instruction").unwrap_or_default(),
                        answer: text(&node, "text").unwrap_or_default(),
                        quote: text(&node, "quote"),
                        page,
                    });
                }
                out.sort_by_key(|item| item.id);
                Ok(out)
            })
            .await
            .map_err(|e| agent(&e))
    }

    /// Writes `grade` on the finding `id`. A new quote replaces the old
    /// one.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot write.
    pub async fn grade_finding(&self, id: u64, grade: Grade) -> Result<(), AgentError> {
        let _writer = self.writer.lock().await;
        self.db
            .write(move |tx| {
                let mut more = vec![
                    ("support", Value::from(grade.support)),
                    ("missing", grade.missing.map_or(Value::Null, Value::from)),
                ];
                if let Some(quote) = grade.quote {
                    more.push(("quote", Value::from(quote)));
                }
                tx.update_node(id, &patch(more))?;
                Ok(())
            })
            .await
            .map_err(|e| agent(&e))
    }

    /// Links the findings `a` and `b` with a `CONTRADICTS` edge and marks
    /// both `disputed`. It picks no winner.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot write.
    pub async fn mark_contradiction(&self, a: u64, b: u64) -> Result<(), AgentError> {
        let _writer = self.writer.lock().await;
        self.db
            .write(move |tx| {
                link(tx, a, b, CONTRADICTS)?;
                for id in [a, b] {
                    tx.update_node(id, &patch(vec![("disputed", Value::Bool(true))]))?;
                }
                Ok(())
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
            quote: littleguy_core::quote::split(answer).quote,
            sweep: format!("{call}-sweep"),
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

    /// ADR `a-finding-quotes-its-source`: a new finding waits for its
    /// grade with its quote and page, a grade takes it off the list, and
    /// recall shows the quote and the grade.
    #[tokio::test]
    async fn a_finding_keeps_its_quote_and_takes_its_grade() {
        let stores = AletheiaStores::open_in_memory(Arc::new(HashingEmbedder::default()), 0)
            .await
            .unwrap();
        let items = vec![
            page(
                "c1",
                "https://tides.example/cove",
                "High tide at the cove is at noon. It floods on spring tides.",
            ),
            finding(
                "c2",
                "cove",
                "https://tides.example/cove",
                "The cove floods at noon.\n> High tide at the cove is at noon.",
            ),
        ];
        stores.keep_research(&scope(), items).await.unwrap();
        let waiting = stores.unchecked_findings(&scope()).await.unwrap();
        assert_eq!(waiting.len(), 1);
        let item = &waiting[0];
        assert_eq!(item.label, "cove");
        assert_eq!(
            item.quote.as_deref(),
            Some("High tide at the cove is at noon.")
        );
        assert!(item.page.as_deref().unwrap().contains("spring tides"));
        stores
            .grade_finding(
                item.id,
                Grade {
                    support: String::from("full"),
                    missing: None,
                    quote: Some(String::from(
                        "High tide at the cove is at noon. It floods on spring tides.",
                    )),
                },
            )
            .await
            .unwrap();
        assert_eq!(stores.unchecked_findings(&scope()).await.unwrap(), []);
        let hits = stores
            .recall(&recall("cove floods noon", vec![RecallKind::Finding]))
            .await
            .unwrap();
        let grounding = hits[0].grounding.clone().unwrap();
        assert_eq!(grounding.support.as_deref(), Some("full"));
        assert!(
            grounding.quote.unwrap().contains("spring tides"),
            "the new quote"
        );
        assert!(!grounding.disputed);
    }

    /// Two findings that contradict get one edge and are both disputed.
    #[tokio::test]
    async fn a_contradiction_marks_both_findings() {
        let stores = AletheiaStores::open_in_memory(Arc::new(HashingEmbedder::default()), 0)
            .await
            .unwrap();
        let items = vec![
            finding("c1", "cove", "a", "Noon.\n> High tide is at noon."),
            finding("c1", "bay", "b", "Two.\n> High tide is at two."),
        ];
        stores.keep_research(&scope(), items).await.unwrap();
        let waiting = stores.unchecked_findings(&scope()).await.unwrap();
        stores
            .mark_contradiction(waiting[0].id, waiting[1].id)
            .await
            .unwrap();
        let hits = stores
            .recall(&recall("high tide", vec![RecallKind::Finding]))
            .await
            .unwrap();
        assert_eq!(hits.len(), 2);
        assert!(
            hits.iter()
                .all(|hit| hit.grounding.as_ref().unwrap().disputed)
        );
        let edges = stores
            .db
            .read(move |tx| tx.outgoing(waiting[0].id, Some(CONTRADICTS)))
            .await
            .unwrap();
        assert_eq!(edges.len(), 1);
    }

    /// Issue #149: a provider can use a call id again in a later op. The
    /// new research is kept, and the old research stays.
    #[tokio::test]
    async fn a_call_id_used_again_in_a_later_op_keeps_the_new_research() {
        let stores = AletheiaStores::open_in_memory(Arc::new(HashingEmbedder::default()), 0)
            .await
            .unwrap();
        let first = vec![
            finding("call_0", "a", "tide tables at the cove", "Noon."),
            page("call_1", "https://tides.example/cove", "High tide at noon."),
        ];
        let second = vec![
            finding("call_0", "a", "dentist Silva on Rua Augusta", "Tuesday."),
            page("call_1", "https://dentist.example/", "Open on Tuesday."),
        ];
        assert_eq!(stores.keep_research(&scope(), first).await.unwrap(), 2);
        assert_eq!(
            stores
                .keep_research(&scope(), second.clone())
                .await
                .unwrap(),
            2
        );
        assert_eq!(stores.keep_research(&scope(), second).await.unwrap(), 0);
        let findings = stores
            .recall(&recall("tuesday noon", vec![RecallKind::Finding]))
            .await
            .unwrap();
        let mut answers: Vec<&str> = findings.iter().map(|hit| hit.text.as_str()).collect();
        answers.sort_unstable();
        assert_eq!(answers, ["Noon.", "Tuesday."]);
        let pages = stores
            .recall(&recall("tuesday noon", vec![RecallKind::Page]))
            .await
            .unwrap();
        assert_eq!(pages.len(), 2);
    }

    /// A check of the upgrade, not of the fix: a node that an older build
    /// kept under the key of the call id and the label stays held. So an
    /// upgrade does not keep the research of the window a second time.
    #[tokio::test]
    async fn a_node_with_the_old_key_is_still_held() {
        let stores = AletheiaStores::open_in_memory(Arc::new(HashingEmbedder::default()), 0)
            .await
            .unwrap();
        let items = vec![
            finding("c1", "cove", "https://tides.example/cove", "Noon."),
            page("c2", "https://tides.example/cove", "High tide at noon."),
        ];
        assert_eq!(
            stores.keep_research(&scope(), items.clone()).await.unwrap(),
            2
        );
        let scope_text = scope().as_str().to_owned();
        stores
            .db
            .write(move |tx| {
                for node in find_all(tx, FINDING, "scope", &scope_text)? {
                    let old = join(&[&scope_text, "c1", "cove"]);
                    tx.update_node(node.id, &patch(vec![("key", Value::from(old))]))?;
                }
                for node in find_all(tx, PAGE, "scope", &scope_text)? {
                    let old = join(&[&scope_text, "c2"]);
                    tx.update_node(node.id, &patch(vec![("key", Value::from(old))]))?;
                }
                Ok(())
            })
            .await
            .unwrap();
        assert_eq!(stores.keep_research(&scope(), items).await.unwrap(), 0);
    }

    /// Each field of an item changes its key. A field that holds the
    /// separator of the key never makes two items share one.
    #[test]
    fn each_field_changes_the_key() {
        let base = finding("c1", "a", "s", "x");
        let key = base.key("scope");
        for other in [
            finding("c2", "a", "s", "x"),
            finding("c1", "b", "s", "x"),
            finding("c1", "a", "t", "x"),
            finding("c1", "a", "s", "y"),
            page("c1", "a", "x"),
        ] {
            assert_ne!(other.key("scope"), key, "{other:?}");
        }
        assert_eq!(finding("c1", "a", "s", "x").key("scope"), key);
        let joined = join(&["a", "b"]);
        assert_ne!(
            finding("c1", &joined, "s", "x").key("scope"),
            finding("c1", "a", &join(&["b", "s"]), "x").key("scope"),
        );
        assert_ne!(
            finding("c1", "ab", "", "x").key("scope"),
            finding("c1", "a", "b", "x").key("scope"),
        );
    }

    /// Two findings of one call id and label: the source page is the page
    /// of the newest one.
    #[tokio::test]
    async fn the_source_page_is_the_page_of_the_newest_finding() {
        let stores = AletheiaStores::open_in_memory(Arc::new(HashingEmbedder::default()), 0)
            .await
            .unwrap();
        for (url, answer) in [
            ("https://tides.example/", "Noon."),
            ("https://dentist.example/", "Tuesday."),
        ] {
            stores
                .keep_research(
                    &scope(),
                    vec![page("p", url, answer), finding("call_0", "a", url, answer)],
                )
                .await
                .unwrap();
        }
        assert_eq!(
            stores
                .finding_source_page(&scope(), "call_0", "a")
                .await
                .unwrap()
                .as_deref(),
            Some("https://dentist.example/")
        );
    }
}
