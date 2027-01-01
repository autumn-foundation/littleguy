//! The mirror of the notes, ideas and goals of `memory.db` (ADR 0050).
//!
//! SQLite stays the record of each note, idea and goal. The mirror keeps
//! one node per version, with an embedding, so `recall` and `connect` find
//! it by its meaning. A [`Mirrored`] kind names the label of the nodes. A
//! changed note gets a new node with a `REPLACES` edge to the old node. The
//! old node gets `ended_ms` and loses its `live` key, as a replaced fact
//! does. So the mirror keeps the history that the `note` tool overwrites.
//!
//! The note tools write SQLite first, then the mirror. A crash between the
//! two writes leaves the mirror behind. [`AletheiaStores::reconcile_notes`]
//! runs at each start and brings it level with SQLite.
//!
//! The mirror also holds each catalog tool, by its name and its
//! description. The config is the record of a tool. Each load of the
//! config brings the mirror level with [`AletheiaStores::reconcile_docs`],
//! and
//! [`AletheiaStores::closest_docs`] finds a tool or a skill by its meaning
//! for a discover call (ADR `catalogs-search-by-meaning`).

use std::collections::BTreeMap;

use autumn_harvest_agent::AgentError;
use autumn_harvest_agent::memory::MemoryScope;
use autumn_plugin_aletheiadb::NodeView;
use serde_json::Value;

use super::edges::link;
use super::graph::{
    EMBEDDING, GOAL, IDEA, NOTE, SCRIPT, SKILL, TOOL, find_one, join, patch, props, text, vector,
};
use super::health::Search;
use super::recall::MAX_SEARCH;
use super::{AletheiaStores, REPLACES, agent, now_ms};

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

/// What a mirror holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mirrored {
    /// A note, named by its name.
    Note,
    /// An open idea, named by its number.
    Idea,
    /// A proposed or active goal, named by its number.
    Goal,
    /// An accepted skill, named by its name.
    Skill,
    /// An accepted script, named by its name. Its text holds no code.
    Script,
    /// A catalog tool, named by its name. Its text is its description.
    Tool,
}

impl Mirrored {
    /// The node label of the kind.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Note => NOTE,
            Self::Idea => IDEA,
            Self::Goal => GOAL,
            Self::Skill => SKILL,
            Self::Script => SCRIPT,
            Self::Tool => TOOL,
        }
    }

    /// The text that the embedding of `name` and `text` reads. The text of
    /// an idea or a goal starts with its title, and its name is a number.
    /// The text of a script starts with its name. A tool reads its name,
    /// because a description often leaves the name out.
    #[must_use]
    pub fn embed_input(self, name: &str, text: &str) -> String {
        match self {
            Self::Note | Self::Skill | Self::Tool => embed_input(name, text),
            Self::Idea | Self::Goal | Self::Script => text.chars().take(EMBED_CHARS).collect(),
        }
    }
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

impl Mirrored {
    #[cfg(any(test, feature = "plans", feature = "scripts", feature = "skills"))]
    pub(crate) fn enqueue(
        self,
        tx: &rusqlite::Transaction<'_>,
        scope: &str,
        name: &str,
        text: Option<&str>,
        at: i64,
    ) -> rusqlite::Result<()> {
        tx.execute(
            "INSERT INTO mirror_changes (kind, name, text, at_ms, scope) VALUES (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![self.label(), name, text, at, scope],
        )?;
        Ok(())
    }
}

impl crate::SqliteStores {
    /// Switch capture for all handles sharing this record on config reload.
    pub fn set_mirror_scopes(&self, scopes: Option<(MemoryScope, MemoryScope)>) {
        *self
            .mirror_scopes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            scopes.map(|(plans, skills)| (plans.as_str().to_owned(), skills.as_str().to_owned()));
    }

    #[cfg(any(feature = "plans", feature = "scripts", feature = "skills"))]
    pub(crate) fn capture_scope(&self, kind: Mirrored) -> Option<String> {
        self.mirror_scopes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .and_then(|(plans, skills)| match kind {
                Mirrored::Idea | Mirrored::Goal => Some(plans.clone()),
                Mirrored::Skill | Mirrored::Script => Some(skills.clone()),
                _ => None,
            })
    }

    /// Record changes in the visible skills, including newly exposed files.
    ///
    /// # Errors
    /// Returns an error when SQLite cannot save the changes.
    #[cfg(feature = "skills")]
    pub fn record_skill_changes(
        &self,
        before: &BTreeMap<String, String>,
        after: &BTreeMap<String, String>,
    ) -> Result<(), AgentError> {
        let Some(scope) = self.capture_scope(Mirrored::Skill) else {
            return Ok(());
        };
        let at = now_ms();
        let changes = plan(after, before);
        self.write(|tx| {
            for change in &changes {
                Mirrored::Skill.enqueue(tx, &scope, &change.name, change.text.as_deref(), at)?;
            }
            Ok(())
        })
    }

    fn latest_change(&self, kind: Mirrored, scope: &MemoryScope) -> Result<i64, AgentError> {
        self.read(|conn| {
            Ok(conn.query_row(
                "SELECT coalesce(max(id), 0) FROM mirror_changes WHERE kind = ?1 AND scope = ?2",
                [kind.label(), scope.as_str()],
                |row| row.get(0),
            )?)
        })
    }

    fn pending_changes(
        &self,
        kind: Mirrored,
        scope: &MemoryScope,
        through: i64,
    ) -> Result<Vec<(i64, NoteChange, i64)>, AgentError> {
        self.read(|conn| {
            let mut stmt = conn.prepare("SELECT id, name, text, at_ms FROM mirror_changes WHERE kind = ?1 AND scope = ?2 AND id <= ?3 ORDER BY id LIMIT 32")?;
            let rows = stmt.query_map(rusqlite::params![kind.label(), scope.as_str(), through], |row| Ok((row.get(0)?, NoteChange {name: row.get(1)?, text: row.get(2)?}, row.get(3)?)))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }
}

impl AletheiaStores {
    /// Replays committed versions before repairing drift from the current
    /// record. Serialize the whole refresh, not just each graph write: two
    /// readers must not replay an old change after its replacement.
    ///
    /// # Errors
    /// Returns an error if either store fails. A retry of the last write
    /// is harmless: the live text already matches, even for a retirement.
    pub async fn refresh_docs(
        &self,
        record: &crate::SqliteStores,
        kind: Mirrored,
        scope: &MemoryScope,
        current: impl Fn() -> Result<BTreeMap<String, String>, AgentError>,
    ) -> Result<usize, AgentError> {
        let _turn = self.refresh.lock().await;
        let mut wrote = 0;
        // Bound replay before awaiting any embeddings. If a writer raced
        // the read, replay its dated change but defer drift repair: the
        // snapshot could otherwise undo it or give it the refresh date.
        let before = record.latest_change(kind, scope)?;
        let observed = now_ms();
        let docs = current()?;
        let through = record.latest_change(kind, scope)?;
        loop {
            let batch = record.pending_changes(kind, scope, through)?;
            if batch.is_empty() {
                break;
            }
            // Embed together, but acknowledge each graph write individually:
            // retrying a whole batch could replay a superseded version.
            let inputs: Vec<_> = batch
                .iter()
                .filter_map(|(_, change, _)| {
                    change
                        .text
                        .as_deref()
                        .map(|text| kind.embed_input(&change.name, text))
                })
                .collect();
            let mut vectors = self.embed_quietly(&inputs).await.into_iter();
            for (id, change, at) in batch {
                let vector = change.text.as_ref().and_then(|_| vectors.next().flatten());
                wrote += self
                    .apply_versions(kind, scope, vec![(change, vector)], Some(at))
                    .await?;
                record.write(|tx| {
                    tx.execute("DELETE FROM mirror_changes WHERE id = ?1", [id])?;
                    Ok(())
                })?;
            }
        }
        if before == through {
            let changes = plan(&docs, &self.mirrored_docs(kind, scope).await?);
            if !changes.is_empty() {
                wrote += self.put_at(kind, scope, changes, Some(observed)).await?;
            }
        }
        Ok(wrote)
    }

    /// Writes `changes` to the mirror of `scope`. A change to the text that
    /// the mirror already holds writes nothing. Returns how many changes
    /// wrote a version.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot write. A failed embedding
    /// leaves the node without one, and the background fill embeds it later.
    pub async fn put_notes(
        &self,
        scope: &MemoryScope,
        changes: Vec<NoteChange>,
    ) -> Result<usize, AgentError> {
        self.put_docs(Mirrored::Note, scope, changes).await
    }

    /// Writes `changes` of `kind` to the mirror of `scope`, as
    /// [`Self::put_notes`] does for notes.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot write.
    pub async fn put_docs(
        &self,
        kind: Mirrored,
        scope: &MemoryScope,
        changes: Vec<NoteChange>,
    ) -> Result<usize, AgentError> {
        self.put_at(kind, scope, changes, None).await
    }

    async fn put_at(
        &self,
        kind: Mirrored,
        scope: &MemoryScope,
        changes: Vec<NoteChange>,
        at_ms: Option<i64>,
    ) -> Result<usize, AgentError> {
        let inputs: Vec<String> = changes
            .iter()
            .filter_map(|change| {
                change
                    .text
                    .as_deref()
                    .map(|text| kind.embed_input(&change.name, text))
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
        self.apply_versions(kind, scope, planned, at_ms).await
    }

    async fn apply_versions(
        &self,
        kind: Mirrored,
        scope: &MemoryScope,
        planned: Vec<(NoteChange, Option<Vec<f32>>)>,
        at_ms: Option<i64>,
    ) -> Result<usize, AgentError> {
        let label = kind.label();
        let scope = scope.as_str().to_owned();
        let _writer = self.writer.lock().await;
        self.db
            .write(move |tx| {
                let at = at_ms.unwrap_or_else(now_ms);
                let mut wrote = 0;
                for (change, embedding) in &planned {
                    let key = live(&scope, &change.name);
                    let old = find_one(tx, label, "live", &key)?;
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
                        let new = tx.create_node(label, &props(label, &scope, more))?;
                        if let Some(old) = &old {
                            link(tx, new, old.id, REPLACES)?;
                        }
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
        self.mirrored_docs(Mirrored::Note, scope).await
    }

    /// The current nodes of `kind` in the mirror of `scope`, by name.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot read.
    pub async fn mirrored_docs(
        &self,
        kind: Mirrored,
        scope: &MemoryScope,
    ) -> Result<BTreeMap<String, String>, AgentError> {
        let nodes = self
            .db
            .find_plain(kind.label(), "scope", scope.as_str())
            .await
            .map_err(|e| agent(&e))?;
        Ok(nodes
            .iter()
            .filter(|node| is_live(node))
            .filter_map(|node| Some((text(node, "name")?, text(node, "text")?)))
            .collect())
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
        self.reconcile_docs(Mirrored::Note, scope, record).await
    }

    /// Brings the nodes of `kind` in the mirror of `scope` level with
    /// `record`. Returns how many changes it wrote.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot read or write.
    pub async fn reconcile_docs(
        &self,
        kind: Mirrored,
        scope: &MemoryScope,
        record: &BTreeMap<String, String>,
    ) -> Result<usize, AgentError> {
        let mirrored = self.mirrored_docs(kind, scope).await?;
        let changes = plan(record, &mirrored);
        if changes.is_empty() {
            return Ok(0);
        }
        self.put_docs(kind, scope, changes).await
    }

    /// The names of the current nodes of `kind` in `scope` closest to
    /// `query`, best first, at most `limit`. A node with no vector yet, or
    /// with a score of zero or less, is left out.
    ///
    /// # Errors
    ///
    /// Returns an error when the embedder fails or the store cannot read.
    pub async fn closest_docs(
        &self,
        kind: Mirrored,
        scope: &MemoryScope,
        query: &str,
        limit: usize,
    ) -> Result<Vec<String>, AgentError> {
        let query = query.trim();
        if query.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }
        let Some(embedding) = self
            .embedder
            .embed(&[query.to_owned()])
            .await?
            .into_iter()
            .next()
        else {
            return Err(AgentError::new(
                autumn_harvest_agent::ErrorKind::Unavailable,
                "the embedder answered no vector",
            ));
        };
        // Other scopes and old versions share the label, so ask for more.
        let mut want = limit * 4 + 16;
        loop {
            let search = Search {
                embedding: embedding.clone(),
                k: want,
                label: Some(kind.label()),
                as_of: None,
            };
            let hits = self
                .db
                .semantic_search(search)
                .await
                .map_err(|e| agent(&e))?;
            // The index gives the closest first. A score of zero or less
            // shares no meaning, so it ends the search.
            let exhausted = hits.len() < want || hits.iter().any(|hit| hit.score <= 0.0);
            let mut names: Vec<String> = Vec::new();
            for hit in hits.iter().take_while(|hit| hit.score > 0.0) {
                let node = &hit.node;
                if text(node, "scope").as_deref() != Some(scope.as_str()) || !is_live(node) {
                    continue;
                }
                if let Some(name) = text(node, "name")
                    && !names.contains(&name)
                {
                    names.push(name);
                }
            }
            if names.len() >= limit || exhausted || want >= MAX_SEARCH {
                names.truncate(limit);
                return Ok(names);
            }
            want = (want * 2).min(MAX_SEARCH);
        }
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

    use super::super::{Recall, RecallKind, Window};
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
            plans: MemoryScope::new("agent:assistant/mark:plans"),
            skills: MemoryScope::new("agent:assistant/mark:skills"),
            research: MemoryScope::new("agent:assistant/mark:research"),
            query: query.to_owned(),
            limit: 5,
            kinds: vec![RecallKind::Note],
            window: Window::of(as_of_ms),
            expand: true,
        }
    }

    #[test]
    fn replay_batches_stop_at_the_snapshot_and_keep_other_scopes_pending() {
        let record = crate::SqliteStores::open_in_memory().unwrap();
        let kind = Mirrored::Note;
        let other = MemoryScope::new("other:notes");
        let enqueue = |owner: &MemoryScope, at| {
            record
                .write(|tx| {
                    kind.enqueue(tx, owner.as_str(), "pier", Some("walrus"), at)?;
                    Ok(())
                })
                .unwrap();
        };
        enqueue(&other, 1);
        enqueue(&scope(), 2);
        let through = record.latest_change(kind, &scope()).unwrap();
        enqueue(&scope(), 3);
        let batch = |owner: &MemoryScope, bound| {
            record
                .pending_changes(kind, owner, bound)
                .unwrap()
                .into_iter()
                .map(|(_, _, at)| at)
                .collect::<Vec<_>>()
        };
        assert_eq!(batch(&scope(), through), [2]);
        assert_eq!(batch(&scope(), i64::MAX), [2, 3]);
        assert_eq!(batch(&other, i64::MAX), [1]);
    }

    #[tokio::test]
    async fn replay_respects_a_write_during_the_read_and_a_late_end() {
        let stores = AletheiaStores::open_in_memory(Arc::new(HashingEmbedder::default()), 16)
            .await
            .unwrap();
        let record = crate::SqliteStores::open_in_memory().unwrap();
        let kind = Mirrored::Note;
        stores
            .refresh_docs(&record, kind, &scope(), || {
                record.write(|tx| {
                    Ok(kind.enqueue(tx, scope().as_str(), "pier", Some("walrus"), 5)?)
                })?;
                Ok(BTreeMap::new())
            })
            .await
            .unwrap();
        assert_eq!(
            stores.recall(&recall("walrus", Some(5))).await.unwrap()[0].at_ms,
            5
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        assert_eq!(
            stores.mirrored_notes(&scope()).await.unwrap()["pier"],
            "walrus"
        );
        let end = now_ms();
        record
            .write(|tx| Ok(kind.enqueue(tx, scope().as_str(), "pier", None, end)?))
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        stores
            .refresh_docs(&record, kind, &scope(), || Ok(BTreeMap::new()))
            .await
            .unwrap();
        assert_eq!(
            stores
                .recall(&recall("walrus", Some(end + 1)))
                .await
                .unwrap()
                .len(),
            0
        );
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
        let old = now
            .iter()
            .find(|hit| hit.text == "Dr Silva on Fridays")
            .expect("a search with no time finds the old text");
        assert!(!old.current);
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
        assert_eq!(hits.len(), 1, "a search with no time finds it");
        assert!(!hits[0].current, "the delete ended it");
    }

    #[tokio::test]
    async fn many_versions_of_a_note_leave_room_for_other_notes() {
        let stores = stores().await;
        for n in 0..12 {
            let text = format!("green tea, cup {n}");
            stores
                .put_notes(&scope(), vec![put("tea", Some(&text))])
                .await
                .unwrap();
        }
        stores
            .put_notes(
                &scope(),
                vec![
                    put("shop", Some("tea at the shop")),
                    put("four", Some("tea at four")),
                ],
            )
            .await
            .unwrap();
        let hits = stores.recall(&recall("green tea", None)).await.unwrap();
        let mut names: Vec<&str> = hits.iter().filter_map(|hit| hit.name.as_deref()).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names, vec!["four", "shop", "tea"], "{hits:?}");
        let tea = hits.iter().filter(|hit| hit.name.as_deref() == Some("tea"));
        assert!(tea.count() <= 2, "the closest and the current version only");
    }

    #[tokio::test]
    async fn a_search_shows_the_closest_and_the_current_version_of_a_note() {
        let stores = stores().await;
        for text in [
            "Dr Silva on Fridays",
            "Dr Silva on Mondays",
            "Dr Costa on Mondays",
        ] {
            stores
                .put_notes(&scope(), vec![put("dentist", Some(text))])
                .await
                .unwrap();
        }
        let old = stores
            .recall(&recall("dentist Silva Fridays", None))
            .await
            .unwrap();
        let texts: Vec<(&str, bool)> = old
            .iter()
            .map(|hit| (hit.text.as_str(), hit.current))
            .collect();
        assert_eq!(
            texts,
            vec![
                ("Dr Silva on Fridays", false),
                ("Dr Costa on Mondays", true)
            ],
            "the closest version, then the current one; not the version between"
        );
        let new = stores
            .recall(&recall("dentist Costa Mondays", None))
            .await
            .unwrap();
        assert_eq!(new.len(), 1, "{new:?}");
        assert_eq!(new[0].text, "Dr Costa on Mondays");
        assert!(new[0].current);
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

    #[tokio::test]
    async fn ideas_and_goals_keep_apart_from_notes_and_each_other() {
        let stores = stores().await;
        let plans = MemoryScope::new("agent:assistant/mark:plans");
        let idea: BTreeMap<String, String> =
            [("3".to_owned(), "Learn the tide tables".to_owned())].into();
        let goal: BTreeMap<String, String> =
            [("3".to_owned(), "Swim at high tide".to_owned())].into();
        assert_eq!(
            stores
                .reconcile_docs(Mirrored::Idea, &plans, &idea)
                .await
                .unwrap(),
            1
        );
        assert_eq!(
            stores
                .reconcile_docs(Mirrored::Goal, &plans, &goal)
                .await
                .unwrap(),
            1
        );
        assert_eq!(
            stores.mirrored_docs(Mirrored::Idea, &plans).await.unwrap(),
            idea
        );
        assert_eq!(
            stores.mirrored_docs(Mirrored::Goal, &plans).await.unwrap(),
            goal
        );
        assert_eq!(stores.mirrored_notes(&plans).await.unwrap().len(), 0);
        assert_eq!(
            Mirrored::Idea.embed_input("3", "Learn the tide tables"),
            "Learn the tide tables"
        );
        assert_eq!(
            Mirrored::Skill.embed_input("deploy", "Ship the site."),
            "deploy\nShip the site."
        );
    }

    fn tools_scope() -> MemoryScope {
        MemoryScope::new("agent:assistant/mark:tools")
    }

    fn record(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(name, text)| ((*name).to_owned(), (*text).to_owned()))
            .collect()
    }

    #[tokio::test]
    async fn a_tool_is_found_by_its_meaning_in_its_own_scope() {
        let stores = stores().await;
        let tools = record(&[
            ("gmail_send", "Send an email message to a person."),
            ("calendar_list", "List the events of a calendar day."),
        ]);
        stores
            .reconcile_docs(Mirrored::Tool, &tools_scope(), &tools)
            .await
            .unwrap();
        // A skill and a tool of another scope with the same words stay out.
        stores
            .reconcile_docs(
                Mirrored::Skill,
                &tools_scope(),
                &record(&[("mailer", "Send an email message.")]),
            )
            .await
            .unwrap();
        stores
            .reconcile_docs(
                Mirrored::Tool,
                &MemoryScope::new("agent:other:tools"),
                &record(&[("other_send", "Send an email message.")]),
            )
            .await
            .unwrap();
        let found = stores
            .closest_docs(Mirrored::Tool, &tools_scope(), "email person", 5)
            .await
            .unwrap();
        assert_eq!(found, vec!["gmail_send"]);
        let both = stores
            .closest_docs(Mirrored::Tool, &tools_scope(), "send events", 5)
            .await
            .unwrap();
        assert_eq!(both.len(), 2, "{both:?}");
        let one = stores
            .closest_docs(Mirrored::Tool, &tools_scope(), "send events", 1)
            .await
            .unwrap();
        assert_eq!(one.len(), 1);
    }

    #[tokio::test]
    async fn a_gone_or_changed_tool_shows_only_its_current_version() {
        let stores = stores().await;
        stores
            .reconcile_docs(
                Mirrored::Tool,
                &tools_scope(),
                &record(&[("fetch", "Read a web page."), ("gone", "Read a web feed.")]),
            )
            .await
            .unwrap();
        stores
            .reconcile_docs(
                Mirrored::Tool,
                &tools_scope(),
                &record(&[("fetch", "Read a web page or a web feed.")]),
            )
            .await
            .unwrap();
        let found = stores
            .closest_docs(Mirrored::Tool, &tools_scope(), "web feed", 5)
            .await
            .unwrap();
        assert_eq!(found, vec!["fetch"], "one name, once, and no ended tool");
    }

    #[tokio::test]
    async fn an_empty_query_or_limit_finds_nothing_and_calls_no_embedder() {
        let stores = stores().await;
        for (query, limit) in [("  ", 5), ("web", 0)] {
            let found = stores
                .closest_docs(Mirrored::Tool, &tools_scope(), query, limit)
                .await
                .unwrap();
            assert_eq!(found, Vec::<String>::new());
        }
    }

    #[test]
    fn a_tool_embeds_its_name_with_its_description() {
        assert_eq!(Mirrored::Tool.label(), TOOL);
        assert_eq!(
            Mirrored::Tool.embed_input("now", "The current time."),
            "now\nThe current time."
        );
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
