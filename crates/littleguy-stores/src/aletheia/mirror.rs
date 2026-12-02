//! The mirror of the notes of `memory.db` (ADR 0050).
//!
//! SQLite stays the record of each note. The mirror keeps one `Note` node
//! per version, with an embedding, so `recall` and `connect` find a note by
//! its meaning. A changed note gets a new node. The old node gets
//! `ended_ms` and loses its `live` key, as a replaced fact does. So the
//! mirror keeps the history that `write_note` overwrites.
//!
//! The note tools write SQLite first, then the mirror. A crash between the
//! two writes leaves the mirror behind. [`AletheiaStores::reconcile_notes`]
//! runs at each start and brings it level with SQLite.

use std::collections::BTreeMap;

use autumn_harvest_agent::AgentError;
use autumn_harvest_agent::memory::MemoryScope;
use autumn_plugin_aletheiadb::NodeView;
use serde_json::Value;

use super::graph::{EMBEDDING, NOTE, find_all, find_one, join, patch, props, text, vector};
use super::{AletheiaStores, agent, now_ms};

/// The most characters of a note that its embedding reads. Embedding
/// endpoints refuse a long input, and the start of a note says what it is
/// about. The node keeps the whole text.
pub const EMBED_CHARS: usize = 8_000;

/// The text that the embedding of the note `name` reads.
#[must_use]
pub fn embed_input(name: &str, text: &str) -> String {
    let mut input = format!("{name}\n");
    input.extend(text.chars().take(EMBED_CHARS));
    input
}

/// One change to the mirror: the note `name` now holds `text`, or `None`
/// when it is gone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteChange {
    /// The name of the note.
    pub name: String,
    /// The text of the note, or `None` when the note is gone.
    pub text: Option<String>,
}

/// The `live` key of the note `name` in `scope`.
fn live(scope: &str, name: &str) -> String {
    join(&[scope, name])
}

impl AletheiaStores {
    /// Writes `changes` to the mirror of `scope`. A change to the text that
    /// the mirror already holds writes nothing. Returns how many changes
    /// wrote a version.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot write. A failed embedding
    /// leaves the node without one, and the index pass embeds it later.
    pub async fn put_notes(
        &self,
        scope: &MemoryScope,
        changes: Vec<NoteChange>,
    ) -> Result<usize, AgentError> {
        let inputs: Vec<String> = changes
            .iter()
            .filter_map(|change| {
                change
                    .text
                    .as_deref()
                    .map(|text| embed_input(&change.name, text))
            })
            .collect();
        let mut vectors = self.embed_quietly(&inputs).await.into_iter();
        let planned: Vec<(NoteChange, Option<Vec<f32>>)> = changes
            .into_iter()
            .map(|change| {
                let embedding = if change.text.is_some() {
                    vectors.next().flatten()
                } else {
                    None
                };
                (change, embedding)
            })
            .collect();
        let scope = scope.as_str().to_owned();
        let _writer = self.writer.lock().await;
        self.db
            .write(move |tx| {
                let at = now_ms();
                let mut wrote = 0;
                for (change, embedding) in &planned {
                    let key = live(&scope, &change.name);
                    let old = find_one(tx, NOTE, "live", &key)?;
                    if old.as_ref().and_then(|node| text(node, "text")) == change.text {
                        continue;
                    }
                    if let Some(old) = &old {
                        tx.update_node(
                            old.id,
                            &patch(vec![("live", Value::Null), ("ended_ms", Value::from(at))]),
                        )?;
                    }
                    if let Some(body) = &change.text {
                        let mut more = vec![
                            ("name", Value::from(change.name.clone())),
                            ("text", Value::from(body.clone())),
                            ("live", Value::from(key)),
                            ("added_ms", Value::from(at)),
                            ("ended_ms", Value::Null),
                            (
                                "replaces",
                                old.as_ref().map_or(Value::Null, |o| o.id.into()),
                            ),
                        ];
                        if let Some(v) = embedding {
                            more.push((EMBEDDING, vector(v)));
                        }
                        tx.create_node(NOTE, &props(NOTE, &scope, more))?;
                    }
                    wrote += 1;
                }
                Ok(wrote)
            })
            .await
            .map_err(|e| agent(&e))
    }

    /// The current notes of the mirror of `scope`, by name.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot read.
    pub async fn mirrored_notes(
        &self,
        scope: &MemoryScope,
    ) -> Result<BTreeMap<String, String>, AgentError> {
        let scope = scope.as_str().to_owned();
        self.db
            .read(move |tx| {
                Ok(find_all(tx, NOTE, "scope", &scope)?
                    .iter()
                    .filter(|node| is_live(node))
                    .filter_map(|node| Some((text(node, "name")?, text(node, "text")?)))
                    .collect())
            })
            .await
            .map_err(|e| agent(&e))
    }

    /// Brings the mirror of `scope` level with `record`, the notes of
    /// `memory.db` by name. Returns how many changes it wrote.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot read or write.
    pub async fn reconcile_notes(
        &self,
        scope: &MemoryScope,
        record: &BTreeMap<String, String>,
    ) -> Result<usize, AgentError> {
        let mirrored = self.mirrored_notes(scope).await?;
        let changes = plan(record, &mirrored);
        if changes.is_empty() {
            return Ok(0);
        }
        self.put_notes(scope, changes).await
    }
}

/// Whether `node` is the current version of its note.
fn is_live(node: &NodeView) -> bool {
    node.properties.get("live").is_some_and(Value::is_string)
}

/// The changes that make `mirrored` equal `record`: each note that is new
/// or changed, then each note that is gone.
#[must_use]
pub fn plan(
    record: &BTreeMap<String, String>,
    mirrored: &BTreeMap<String, String>,
) -> Vec<NoteChange> {
    let changed = record
        .iter()
        .filter(|(name, text)| mirrored.get(*name) != Some(*text))
        .map(|(name, text)| NoteChange {
            name: name.clone(),
            text: Some(text.clone()),
        });
    let gone = mirrored
        .keys()
        .filter(|name| !record.contains_key(*name))
        .map(|name| NoteChange {
            name: name.clone(),
            text: None,
        });
    changed.chain(gone).collect()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use littleguy_core::embed::HashingEmbedder;
    use proptest::prelude::*;

    use super::super::{Recall, RecallKind};
    use super::*;

    fn scope() -> MemoryScope {
        MemoryScope::new("agent:assistant/mark:notes")
    }

    fn put(name: &str, text: Option<&str>) -> NoteChange {
        NoteChange {
            name: name.to_owned(),
            text: text.map(str::to_owned),
        }
    }

    async fn stores() -> AletheiaStores {
        AletheiaStores::open_in_memory(Arc::new(HashingEmbedder::default()), 0)
            .await
            .unwrap()
    }

    fn recall(query: &str, as_of_ms: Option<i64>) -> Recall {
        Recall {
            facts: MemoryScope::new("agent:assistant/mark"),
            episodes: MemoryScope::new("agent:assistant/mark:episodes"),
            notes: scope(),
            query: query.to_owned(),
            limit: 5,
            kinds: vec![RecallKind::Note],
            as_of_ms,
        }
    }

    #[tokio::test]
    async fn a_note_is_found_by_meaning_with_its_name() {
        let stores = stores().await;
        let wrote = stores
            .put_notes(
                &scope(),
                vec![put(
                    "ui-punchlist",
                    Some("Tabs need counts. The chat box jumps."),
                )],
            )
            .await
            .unwrap();
        assert_eq!(wrote, 1);
        let hits = stores
            .recall(&recall("chat box jumps", None))
            .await
            .unwrap();
        assert_eq!(hits[0].kind, RecallKind::Note);
        assert_eq!(hits[0].name.as_deref(), Some("ui-punchlist"));
        assert!(hits[0].current);
    }

    #[tokio::test]
    async fn a_rewrite_keeps_the_old_text_for_as_of() {
        let stores = stores().await;
        stores
            .put_notes(&scope(), vec![put("dentist", Some("Dr Silva on Fridays"))])
            .await
            .unwrap();
        let between = now_ms();
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        stores
            .put_notes(&scope(), vec![put("dentist", Some("Dr Costa on Mondays"))])
            .await
            .unwrap();
        let now = stores.recall(&recall("dentist Silva", None)).await.unwrap();
        assert!(now.iter().all(|hit| hit.text != "Dr Silva on Fridays"));
        let then = stores
            .recall(&recall("dentist Silva", Some(between)))
            .await
            .unwrap();
        assert_eq!(then[0].text, "Dr Silva on Fridays");
        assert!(!then[0].current);
    }

    #[tokio::test]
    async fn the_same_text_writes_nothing_and_a_delete_ends_the_note() {
        let stores = stores().await;
        stores
            .put_notes(&scope(), vec![put("a", Some("one"))])
            .await
            .unwrap();
        let again = stores
            .put_notes(&scope(), vec![put("a", Some("one"))])
            .await
            .unwrap();
        assert_eq!(again, 0);
        stores
            .put_notes(&scope(), vec![put("a", None)])
            .await
            .unwrap();
        assert_eq!(stores.mirrored_notes(&scope()).await.unwrap().len(), 0);
        let hits = stores.recall(&recall("one", None)).await.unwrap();
        assert_eq!(hits.len(), 0);
    }

    #[tokio::test]
    async fn reconcile_brings_the_mirror_level_with_the_record() {
        let stores = stores().await;
        stores
            .put_notes(
                &scope(),
                vec![put("stale", Some("old")), put("kept", Some("same"))],
            )
            .await
            .unwrap();
        let record: BTreeMap<String, String> = [
            ("kept".to_owned(), "same".to_owned()),
            ("new".to_owned(), "fresh".to_owned()),
        ]
        .into();
        let wrote = stores.reconcile_notes(&scope(), &record).await.unwrap();
        assert_eq!(wrote, 2);
        assert_eq!(stores.mirrored_notes(&scope()).await.unwrap(), record);
        assert_eq!(stores.reconcile_notes(&scope(), &record).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn a_long_note_shows_its_start_and_embeds_a_bounded_input() {
        let stores = stores().await;
        let long = "tea ".repeat(5_000);
        stores
            .put_notes(&scope(), vec![put("long", Some(&long))])
            .await
            .unwrap();
        let hits = stores.recall(&recall("tea", None)).await.unwrap();
        assert!(hits[0].text.ends_with('…'));
        assert_eq!(
            hits[0].text.chars().count(),
            super::super::recall::NOTE_EXCERPT + 1
        );
        assert_eq!(
            embed_input("long", &long).chars().count(),
            "long\n".len() + EMBED_CHARS
        );
        assert_eq!(stores.mirrored_notes(&scope()).await.unwrap()["long"], long);
    }

    fn notes() -> impl Strategy<Value = BTreeMap<String, String>> {
        prop::collection::btree_map("[a-d]", "[xyz]{0,3}", 0..4)
    }

    proptest! {
        #[test]
        fn a_plan_makes_the_mirror_equal_the_record(record in notes(), mirrored in notes()) {
            let mut after = mirrored.clone();
            for change in plan(&record, &mirrored) {
                match change.text {
                    Some(text) => after.insert(change.name, text),
                    None => after.remove(&change.name),
                };
            }
            prop_assert_eq!(&after, &record);
            prop_assert_eq!(plan(&record, &record).len(), 0);
        }
    }
}
