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
//! The key of each item is its tool call id, its label and a digest of what
//! it keeps. So the daemon can hand the whole transcript over after each
//! op: an item that the store holds already writes nothing. A provider can
//! use one call id again (issue #149). Then the digest gives the new
//! research a different key. A page or a finding is outside text, so each
//! recall hit of one is untrusted, as each `recall` hit is.

use std::collections::{BTreeMap, BTreeSet};

use autumn_harvest_agent::AgentError;
use autumn_harvest_agent::memory::MemoryScope;
use autumn_plugin_aletheiadb::{AletheiaDbError, NodeView};
use serde_json::Value;

use super::edges::link;
use super::graph::{
    CONTRADICTS, EMBEDDING, FINDING, FROM, Fnv, PAGE, Reads, find_all, join, patch, props, text,
    vector,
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
        /// The answer text of the whole sweep. Each row of one sweep has
        /// the same text, so two sweeps with one call id stay two sweeps.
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
    /// The label of the item.
    pub label: String,
    /// The instruction of the call.
    pub instruction: String,
    /// The answer of the item, quote lines included.
    pub answer: String,
    /// The quote, when the answer had one.
    pub quote: Option<String>,
    /// The digest of the sweep of the finding. It is empty for a finding
    /// from before issue #149.
    pub sweep: String,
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

/// The key of each page and finding of `scope`. A node from before issue
/// #149 has no digest, so its old key comes from its properties.
fn held_keys(tx: &impl Reads, scope: &str) -> Result<BTreeSet<String>, AletheiaDbError> {
    let mut keys = BTreeSet::new();
    for label in [PAGE, FINDING] {
        for node in find_all(tx, label, "scope", scope)? {
            if node.properties.contains_key("digest") {
                keys.extend(text(&node, "key"));
            } else {
                keys.extend(Learned::of_node(&node).map(|item| item.old_key(scope)));
            }
        }
    }
    Ok(keys)
}

/// The digest of the answer text of a sweep, as 16 hex digits.
fn sweep_digest(sweep: &str) -> String {
    let mut hash = Fnv::new();
    hash.add(sweep);
    format!("{:016x}", hash.finish())
}

/// The start of a page text that its node keeps: at most [`EMBED_CHARS`]
/// characters.
fn kept_start(text: &str) -> String {
    text.chars().take(EMBED_CHARS).collect()
}

impl Learned {
    /// The label of its node.
    const fn label(&self) -> &'static str {
        match self {
            Self::Page { .. } => PAGE,
            Self::Finding { .. } => FINDING,
        }
    }

    /// Its key in `scope`: the call id, the label of a finding and the
    /// digest. A provider can use one call id again (issue #149). Then the
    /// digest gives the new research a different key.
    fn key(&self, scope: &str) -> String {
        self.key_with(scope, &self.digest())
    }

    /// The key that a node from before issue #149 gives this item. Its
    /// digest does not include the sweep, because that node does not keep
    /// it.
    fn old_key(&self, scope: &str) -> String {
        self.key_with(scope, &self.hash(false))
    }

    /// Its key in `scope` with `digest`.
    fn key_with(&self, scope: &str, digest: &str) -> String {
        match self {
            Self::Page { call, .. } => join(&[scope, call, digest]),
            Self::Finding { call, label, .. } => join(&[scope, call, label, digest]),
        }
    }

    /// The digest of the node kind and of what its node keeps, as 16 hex
    /// digits. The quote comes from the answer, so the digest does not
    /// include it. A page keeps only the start of its text, so the digest
    /// reads only that start.
    fn digest(&self) -> String {
        self.hash(true)
    }

    /// The digest, with the sweep of a finding when `with_sweep`.
    fn hash(&self, with_sweep: bool) -> String {
        let mut hash = Fnv::new();
        hash.add(self.label());
        match self {
            Self::Page { url, text, .. } => {
                hash.add(url);
                hash.add(&kept_start(text));
            }
            Self::Finding {
                label,
                source,
                instruction,
                answer,
                sweep,
                ..
            } => {
                for part in [label, source, instruction, answer] {
                    hash.add(part);
                }
                if with_sweep {
                    hash.add(&sweep_digest(sweep));
                }
            }
        }
        format!("{:016x}", hash.finish())
    }

    /// The item that `node` keeps, read back from its properties. A node
    /// from before issue #149 has no digest. So the store makes its key
    /// again from its properties.
    fn of_node(node: &NodeView) -> Option<Self> {
        let call = text(node, "call")?;
        let name = text(node, "name")?;
        let body = text(node, "text")?;
        match node.label.as_str() {
            PAGE => Some(Self::Page {
                call,
                url: name,
                text: body,
            }),
            FINDING => Some(Self::Finding {
                call,
                label: name,
                source: text(node, "source").unwrap_or_default(),
                instruction: text(node, "instruction").unwrap_or_default(),
                answer: body,
                quote: None,
                sweep: String::new(),
            }),
            _ => None,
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
            ("digest", Value::from(self.digest())),
            ("added_ms", Value::from(at)),
            ("ended_ms", Value::Null),
        ];
        match self {
            Self::Page { call, url, text } => more.extend([
                ("call", Value::from(call.clone())),
                ("name", Value::from(url.clone())),
                ("text", Value::from(kept_start(text))),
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
                    ("sweep", Value::from(sweep_digest(sweep))),
                    ("call", Value::from(call.clone())),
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
                .read(move |tx| held_keys(tx, &scope))
                .await
                .map_err(|e| agent(&e))?
        };
        let mut seen = held;
        let fresh: Vec<Learned> = learned
            .into_iter()
            .filter(|item| !seen.contains(&item.old_key(&scope)) && seen.insert(item.key(&scope)))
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
                // Another keep can write while this keep embeds. This keep
                // holds the writer lock now. So this look finds each item
                // that the other keep wrote.
                let held = held_keys(tx, &scope)?;
                let mut pages: BTreeMap<String, u64> = find_all(tx, PAGE, "scope", &scope)?
                    .into_iter()
                    .filter_map(|node| Some((text(&node, "name")?, node.id)))
                    .collect();
                let mut wrote = 0;
                for (item, embedding) in fresh.iter().zip(&vectors) {
                    let key = item.key(&scope);
                    if held.contains(&key) || held.contains(&item.old_key(&scope)) {
                        continue;
                    }
                    let mut more = item.properties(key, at);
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

    /// The URL of the page that `finding` read, when the store linked one.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot read.
    pub async fn finding_source_page(
        &self,
        scope: &MemoryScope,
        finding: &Learned,
    ) -> Result<Option<String>, AgentError> {
        let key = finding.key(scope.as_str());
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
                        label: text(&node, "name").unwrap_or_default(),
                        instruction: text(&node, "instruction").unwrap_or_default(),
                        answer: text(&node, "text").unwrap_or_default(),
                        quote: text(&node, "quote"),
                        sweep: text(&node, "sweep").unwrap_or_default(),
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
            expand: true,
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
            sweep: String::from("one sweep"),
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
        assert_eq!(
            stores.keep_research(&scope(), items.clone()).await.unwrap(),
            0
        );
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
                .finding_source_page(&scope(), &items[1])
                .await
                .unwrap()
                .as_deref(),
            Some("https://tides.example/cove")
        );
    }

    async fn stores() -> AletheiaStores {
        AletheiaStores::open_in_memory(Arc::new(HashingEmbedder::default()), 0)
            .await
            .unwrap()
    }

    // Issue #149: a provider can use a call id again in a later op. A
    // finding with new content is new research, so the store keeps it.
    #[tokio::test]
    async fn a_reused_call_id_keeps_a_new_finding() {
        let stores = stores().await;
        let tide = finding("call_0", "a", "the cove", "Noon.");
        let dentist = finding("call_0", "a", "Rua Augusta", "Silva.");
        let kept = stores.keep_research(&scope(), vec![tide.clone()]).await;
        assert_eq!(kept.unwrap(), 1);
        let kept = stores.keep_research(&scope(), vec![dentist.clone()]).await;
        assert_eq!(kept.unwrap(), 1, "a new finding under an old call id");
        let again = stores.keep_research(&scope(), vec![tide, dentist]).await;
        assert_eq!(again.unwrap(), 0, "a window read twice writes nothing");
    }

    // Codex review of #403: two sweeps with one call id can give one row the
    // same answer. The row belongs to each sweep, so the store keeps it for
    // each sweep, and the support pass reads it with the rows of each one.
    #[tokio::test]
    async fn one_row_of_two_sweeps_is_kept_for_each_sweep() {
        let stores = stores().await;
        let row = |text: &str| {
            let mut row = finding("call_0", "a", "the cove", "Noon.");
            if let Learned::Finding { sweep, .. } = &mut row {
                text.clone_into(sweep);
            }
            row
        };
        let scope = scope();
        let kept = stores.keep_research(&scope, vec![row("a: Noon.\n\nb: Two.")]);
        assert_eq!(kept.await.unwrap(), 1);
        let kept = stores.keep_research(&scope, vec![row("a: Noon.\n\nb: Six.")]);
        assert_eq!(kept.await.unwrap(), 1);
        let waiting = stores.unchecked_findings(&scope).await.unwrap();
        assert_ne!(waiting[0].sweep, waiting[1].sweep);
    }

    // Issue #149: this is also true for a page.
    #[tokio::test]
    async fn a_reused_call_id_keeps_a_new_page() {
        let stores = stores().await;
        let cove = page("call_0", "https://a.example", "Tides.");
        let dentist = page("call_0", "https://b.example", "Teeth.");
        assert_eq!(
            stores
                .keep_research(&scope(), vec![cove.clone()])
                .await
                .unwrap(),
            1
        );
        assert_eq!(
            stores
                .keep_research(&scope(), vec![dentist.clone()])
                .await
                .unwrap(),
            1
        );
        assert_eq!(
            stores
                .keep_research(&scope(), vec![cove, dentist])
                .await
                .unwrap(),
            0
        );
    }

    // An op and a clear right after it can keep one window at once. The
    // store writes each item once.
    #[tokio::test]
    async fn two_keeps_at_once_write_each_item_once() {
        let stores = stores().await;
        let items = vec![
            finding("call_0", "a", "the cove", "Noon."),
            page("call_1", "https://a.example", "Tides."),
        ];
        let scope = scope();
        let (one, two) = tokio::join!(
            stores.keep_research(&scope, items.clone()),
            stores.keep_research(&scope, items),
        );
        assert_eq!(one.unwrap() + two.unwrap(), 2);
    }

    /// Writes `item` as the store wrote it before issue #149: its key is
    /// the call id and the label, and it has no digest.
    async fn keep_with_the_old_key(stores: &AletheiaStores, item: &Learned) {
        let scope = scope().as_str().to_owned();
        let (old_key, label) = match item {
            Learned::Page { call, .. } => (join(&[&scope, call]), PAGE),
            Learned::Finding { call, label, .. } => (join(&[&scope, call, label]), FINDING),
        };
        let more: Vec<(&'static str, Value)> = item
            .properties(String::new(), 0)
            .into_iter()
            .filter(|(name, _)| !["digest", "sweep"].contains(name))
            .map(|(name, value)| match name {
                "key" => (name, Value::from(old_key.clone())),
                _ => (name, value),
            })
            .collect();
        stores
            .db
            .write(move |tx| tx.create_node(label, &props(label, &scope, more)))
            .await
            .unwrap();
    }

    // An item that the store kept before issue #149 stays held, so the
    // upgrade writes no copy of the research in the window. The store
    // still keeps new content under that call id.
    #[tokio::test]
    async fn research_kept_under_the_old_key_stays_held() {
        let stores = stores().await;
        let long = "tide ".repeat(4_000);
        let old = [
            finding("call_0", "a", "the cove", "Noon."),
            page("call_1", "https://a.example", &long),
        ];
        for item in &old {
            keep_with_the_old_key(&stores, item).await;
        }
        let kept = stores.keep_research(&scope(), old.to_vec()).await;
        assert_eq!(kept.unwrap(), 0);
        let new = finding("call_0", "a", "Rua Augusta", "Silva.");
        let kept = stores.keep_research(&scope(), vec![new]).await;
        assert_eq!(kept.unwrap(), 1);
    }

    proptest::proptest! {
        /// Two findings of one scope share a key only when they share the
        /// call id, the label, the source, the instruction, the answer and
        /// the sweep.
        /// A call id or a label never holds the unit separator, so the
        /// strings here do not either.
        #[test]
        fn a_finding_key_tells_research_apart(
            a in proptest::collection::vec("[a-c_:]{0,3}", 6),
            b in proptest::collection::vec("[a-c_:]{0,3}", 6),
        ) {
            let make = |p: &[String]| Learned::Finding {
                call: p[0].clone(),
                label: p[1].clone(),
                source: p[2].clone(),
                instruction: p[3].clone(),
                answer: p[4].clone(),
                quote: None,
                sweep: p[5].clone(),
            };
            let same = a == b;
            let scope = scope();
            proptest::prop_assert_eq!(
                make(&a).key(scope.as_str()) == make(&b).key(scope.as_str()),
                same
            );
        }
    }

    #[tokio::test]
    async fn a_page_keeps_a_bounded_start_and_a_finding_without_a_page_has_no_edge() {
        let stores = AletheiaStores::open_in_memory(Arc::new(HashingEmbedder::default()), 0)
            .await
            .unwrap();
        let long = "tide ".repeat(4_000);
        let elsewhere = finding(
            "c2",
            "elsewhere",
            "notes/tides.md",
            "Tides follow the moon.",
        );
        stores
            .keep_research(
                &scope(),
                vec![page("c1", "https://long.example", &long), elsewhere.clone()],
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
                .finding_source_page(&scope(), &elsewhere)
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
}
