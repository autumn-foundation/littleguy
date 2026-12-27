//! The memory tool keeps the text that the model means (issue #241, ADR
//! `the-memory-tool-keeps-what-the-model-means`).
//!
//! [`Tidy`] wraps the memory store of the harness, outside every other
//! wrapper. An owner keep does not go through it. Before an edit goes in,
//! it:
//!
//! - removes a list marker from a new entry, so `- x` does not show as
//!   `- - x`;
//! - finds the entry that `old` means when the engine cannot. The engine
//!   trims `old`, and so removes a trailing space that makes `old` unique.
//!   A model also copies the shown line `- x` into `old`;
//! - undoes the escape of a text that the model copied from the prompt. The
//!   prompt shows `<id>` as `&lt;id&gt;`, and no entry holds that text.
//!
//! The kernels are `littleguy_core::list_marker` and
//! `littleguy_core::shown_text`. The wrapper sends each edit
//! key with no change. Thus a retried call is one edit.

use std::collections::BTreeSet;
use std::sync::Arc;

use autumn_harvest_agent::memory::{
    EditKey, MemoryBlock, MemoryOp, MemoryScope, MemoryStore, MemoryUndo, MemoryUndone, Tracked,
};
use autumn_harvest_agent::{AgentError, BoxFuture};
use littleguy_core::list_marker::{entry_text, find_unique};
use littleguy_core::shown_text;

use crate::edit_route::Route;

/// A memory store that tidies each edit before the store below applies it.
#[derive(Debug)]
pub struct Tidy {
    inner: Arc<dyn MemoryStore>,
}

/// `store` with each edit tidied.
#[must_use]
pub fn wrap(store: Arc<dyn MemoryStore>) -> Arc<dyn MemoryStore> {
    Arc::new(Tidy { inner: store })
}

impl Tidy {
    /// The edit that the store below applies.
    async fn tidy(&self, scope: &MemoryScope, op: MemoryOp) -> Result<MemoryOp, AgentError> {
        Ok(match op {
            MemoryOp::Add { block, text } => MemoryOp::Add {
                text: entry_text(&text).to_owned(),
                block,
            },
            MemoryOp::Replace { block, old, text } => {
                let (old, text) = self.resolve(scope, &block, old, text).await?;
                MemoryOp::Replace {
                    old,
                    text: entry_text(&text).to_owned(),
                    block,
                }
            }
            MemoryOp::Remove { block, old } => MemoryOp::Remove {
                old: self.resolve(scope, &block, old, String::new()).await?.0,
                block,
            },
        })
    }

    /// `old` as the full text of the entry of `block` that it means, and
    /// `text` with no escape from the prompt. Both stay as they are when no
    /// single entry fits, so the model reads the error of the engine.
    async fn resolve(
        &self,
        scope: &MemoryScope,
        block: &str,
        old: String,
        text: String,
    ) -> Result<(String, String), AgentError> {
        let blocks = self.inner.load(scope).await?;
        let Some(held) = blocks.iter().find(|held| held.label == block) else {
            return Ok((old, text));
        };
        let Some(found) = shown_text::find(&held.entries, &old) else {
            return Ok((old, text));
        };
        let text = shown_text::new_text(found, &text).into_owned();
        let old = if find_unique(&held.entries, &old).is_some() {
            old
        } else {
            found.entry.to_owned()
        };
        Ok((old, text))
    }

    async fn apply_tidy(
        &self,
        scope: &MemoryScope,
        op: MemoryOp,
        key: &EditKey,
        labels: &BTreeSet<String>,
        route: Route,
    ) -> Result<Tracked, AgentError> {
        let op = self.tidy(scope, op).await?;
        route
            .send(self.inner.as_ref(), scope, op, key, labels)
            .await
    }
}

impl MemoryStore for Tidy {
    fn load<'a>(
        &'a self,
        scope: &'a MemoryScope,
    ) -> BoxFuture<'a, Result<Vec<MemoryBlock>, AgentError>> {
        self.inner.load(scope)
    }

    fn apply<'a>(
        &'a self,
        scope: &'a MemoryScope,
        op: MemoryOp,
        key: &'a EditKey,
    ) -> BoxFuture<'a, Result<MemoryBlock, AgentError>> {
        Box::pin(async move {
            self.apply_tidy(scope, op, key, &BTreeSet::new(), Route::Plain)
                .await
                .map(|tracked| tracked.block)
        })
    }

    fn apply_labelled<'a>(
        &'a self,
        scope: &'a MemoryScope,
        op: MemoryOp,
        key: &'a EditKey,
        labels: &'a BTreeSet<String>,
    ) -> BoxFuture<'a, Result<MemoryBlock, AgentError>> {
        Box::pin(async move {
            self.apply_tidy(scope, op, key, labels, Route::Plain)
                .await
                .map(|tracked| tracked.block)
        })
    }

    fn compensates(&self) -> bool {
        self.inner.compensates()
    }

    fn apply_tracked<'a>(
        &'a self,
        scope: &'a MemoryScope,
        op: MemoryOp,
        key: &'a EditKey,
        labels: &'a BTreeSet<String>,
    ) -> BoxFuture<'a, Result<Tracked, AgentError>> {
        Box::pin(self.apply_tidy(scope, op, key, labels, Route::Tracked))
    }

    fn undo_edit<'a>(
        &'a self,
        scope: &'a MemoryScope,
        undo: &'a MemoryUndo,
        writer: &'a EditKey,
        key: &'a EditKey,
    ) -> BoxFuture<'a, Result<MemoryUndone, AgentError>> {
        self.inner.undo_edit(scope, undo, writer, key)
    }

    fn clear<'a>(&'a self, scope: &'a MemoryScope) -> BoxFuture<'a, Result<(), AgentError>> {
        self.inner.clear(scope)
    }

    fn ensure_block<'a>(
        &'a self,
        scope: &'a MemoryScope,
        block: MemoryBlock,
    ) -> BoxFuture<'a, Result<(), AgentError>> {
        self.inner.ensure_block(scope, block)
    }
}

#[cfg(test)]
mod tests {
    use autumn_harvest_agent::{ErrorKind, InMemoryMemoryStore};

    use super::*;

    fn scope() -> MemoryScope {
        MemoryScope::new("agent:assistant/mark")
    }

    fn add(text: &str) -> MemoryOp {
        MemoryOp::Add {
            block: "memory".into(),
            text: text.into(),
        }
    }

    fn replace(old: &str, text: &str) -> MemoryOp {
        MemoryOp::Replace {
            block: "memory".into(),
            old: old.into(),
            text: text.into(),
        }
    }

    fn remove(old: &str) -> MemoryOp {
        MemoryOp::Remove {
            block: "memory".into(),
            old: old.into(),
        }
    }

    async fn entries(store: &dyn MemoryStore) -> Vec<String> {
        store
            .load(&scope())
            .await
            .unwrap()
            .into_iter()
            .find(|block| block.label == "memory")
            .map(|block| block.entries)
            .unwrap_or_default()
    }

    /// The tidy store over a store that holds `held`.
    async fn store(held: &[&str]) -> Arc<dyn MemoryStore> {
        let inner = Arc::new(InMemoryMemoryStore::new());
        for (n, text) in held.iter().enumerate() {
            inner
                .apply(&scope(), add(text), &EditKey::new(format!("h{n}")))
                .await
                .unwrap();
        }
        wrap(inner)
    }

    #[tokio::test]
    async fn a_list_item_keeps_no_dash() {
        let store = store(&[]).await;
        store
            .apply(&scope(), add("- prefers tea"), &EditKey::new("a"))
            .await
            .unwrap();
        store
            .apply(&scope(), add("• likes rain"), &EditKey::new("b"))
            .await
            .unwrap();
        // The same item again is the same entry.
        store
            .apply(&scope(), add("prefers tea"), &EditKey::new("c"))
            .await
            .unwrap();
        assert_eq!(entries(store.as_ref()).await, ["prefers tea", "likes rain"]);
        store
            .apply(
                &scope(),
                replace("likes rain", "- likes snow"),
                &EditKey::new("d"),
            )
            .await
            .unwrap();
        assert_eq!(entries(store.as_ref()).await, ["prefers tea", "likes snow"]);
    }

    #[tokio::test]
    async fn a_dash_that_is_text_stays() {
        let store = store(&[]).await;
        store
            .apply(&scope(), add("-5 °C outside"), &EditKey::new("a"))
            .await
            .unwrap();
        assert_eq!(entries(store.as_ref()).await, ["-5 °C outside"]);
    }

    #[tokio::test]
    async fn a_trailing_space_picks_the_entry() {
        // Issue #241: `fact 1` is in all three entries, `fact 1 ` in one.
        let store = store(&["fact 10 b", "fact 1 a", "fact 11 c"]).await;
        store
            .apply(&scope(), replace("fact 1 ", "fact 1 z"), &EditKey::new("r"))
            .await
            .unwrap();
        assert_eq!(
            entries(store.as_ref()).await,
            ["fact 10 b", "fact 1 z", "fact 11 c"]
        );
        store
            .apply(&scope(), remove("fact 1 "), &EditKey::new("x"))
            .await
            .unwrap();
        assert_eq!(entries(store.as_ref()).await, ["fact 10 b", "fact 11 c"]);
    }

    #[tokio::test]
    async fn the_shown_line_finds_its_entry() {
        let store = store(&["prefers tea", "likes rain"]).await;
        store
            .apply(&scope(), remove("- prefers tea"), &EditKey::new("x"))
            .await
            .unwrap();
        assert_eq!(entries(store.as_ref()).await, ["likes rain"]);
    }

    #[tokio::test]
    async fn an_escaped_copy_edits_its_entry() {
        let store = store(&["run <id> of \"reader\"", "R&D\nplans", "a < b"]).await;
        store
            .apply(
                &scope(),
                replace("run &lt;id&gt;", "run &lt;id&gt; of &quot;writer&quot;"),
                &EditKey::new("r"),
            )
            .await
            .unwrap();
        store
            .apply(&scope(), remove("R&amp;D plans"), &EditKey::new("x"))
            .await
            .unwrap();
        // `old` has no entity, but the new text is a copy of the prompt.
        store
            .apply(&scope(), replace("a <", "a &lt; c"), &EditKey::new("z"))
            .await
            .unwrap();
        assert_eq!(
            entries(store.as_ref()).await,
            ["run <id> of \"writer\"", "a < c"]
        );
    }

    #[tokio::test]
    async fn an_old_text_with_no_unique_entry_keeps_the_engine_error() {
        let store = store(&["fact 1 a", "fact 10 b"]).await;
        let error = store
            .apply(&scope(), remove("fact "), &EditKey::new("x"))
            .await
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Refused);
        assert!(error.to_string().contains("give more text"), "{error}");
        assert_eq!(entries(store.as_ref()).await, ["fact 1 a", "fact 10 b"]);
    }

    #[tokio::test]
    async fn a_retried_call_is_one_edit() {
        let store = store(&["fact 1 a", "fact 10 b", "fact 1x"]).await;
        let key = EditKey::new("x");
        let first = store
            .apply(&scope(), remove("fact 1 "), &key)
            .await
            .unwrap();
        // `fact 1 ` names no entry now, so a new key gets the engine error.
        // The same key gets the first result, and nothing changes.
        let again = store
            .apply(&scope(), remove("fact 1 "), &key)
            .await
            .unwrap();
        assert_eq!(first, again);
        assert_eq!(entries(store.as_ref()).await, ["fact 10 b", "fact 1x"]);
        assert!(
            store
                .apply(&scope(), remove("fact 1 "), &EditKey::new("y"))
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn an_edit_keeps_the_flow_labels_of_its_run() {
        let store = store(&[]).await;
        let labels = BTreeSet::from([String::from("outside")]);
        let block = store
            .apply_labelled(
                &scope(),
                add("- from a web page"),
                &EditKey::new("a"),
                &labels,
            )
            .await
            .unwrap();
        assert_eq!(block.entries, ["from a web page"]);
        assert_eq!(block.labels.get("from a web page"), Some(&labels));
    }

    #[tokio::test]
    async fn an_unknown_block_keeps_the_engine_error() {
        let store = store(&["prefers tea"]).await;
        let op = MemoryOp::Remove {
            block: "nope".into(),
            old: "- prefers tea".into(),
        };
        assert!(store.apply(&scope(), op, &EditKey::new("x")).await.is_err());
        assert_eq!(entries(store.as_ref()).await, ["prefers tea"]);
    }
}
