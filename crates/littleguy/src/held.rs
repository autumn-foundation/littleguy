//! Outside text is held apart (ADR `outside-text-is-held-apart`).
//!
//! A write to the `memory` or the `user` block from a conversation that
//! read outside text does not change the block. It waits in `memory.db`
//! until the owner keeps or drops it. Three parts do that:
//!
//! - [`MarkedEpisodes`] wraps the episode store. At the end of each op it
//!   records the mark of the conversation ([`crate::guard::Untrusted`])
//!   by the id of the episode.
//! - [`PassMarks`] reads the episode ids of each consolidation pass from
//!   its request. Each episode of a pass takes the mark of the whole pass,
//!   so a fact that names fewer episodes drops no mark. A remove names no
//!   episode, so it takes the mark of the pass that listed its entry.
//! - [`Held`] wraps the memory store. It asks the kernel
//!   (`littleguy_core::held::choose`) what each write does: go in, go in
//!   with a tag, or wait for the owner.
//!
//! The engine labels stay as they are. The wrapper reads its own mark,
//! never removes a label, and the Rule of Two sees each label as before.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};

use autumn_harvest_agent::episode::{
    Appended, Cleared, Episode, EpisodeLog, EpisodeStore, PassMark,
};
use autumn_harvest_agent::memory::{
    EditKey, MemoryBlock, MemoryOp, MemoryScope, MemoryStore, MemoryUndo, MemoryUndone, Tracked,
    apply_op,
};
use autumn_harvest_agent::model::BoxFuture;
use autumn_harvest_agent::{AgentError, ChatRequest, ContentPart, ErrorKind};
use littleguy_core::OutsidePolicy;
use littleguy_core::edit_attempt::{self, Outcome};
use littleguy_core::fact_key;
use littleguy_core::held::{self, Choice, Edit};
use littleguy_core::list_marker;
use littleguy_stores::SqliteStores;
use littleguy_stores::held::{HeldEdit, HeldEntry, HeldSource, HeldState, NewHeld};

use crate::edit_route::Route;
use crate::guard::Untrusted;

/// What the `memory` tool reads when its write waits for the owner.
pub const HELD_REPLY: &str = "held for the owner, because this conversation read outside text. \
     The owner keeps or drops it. Do not write it again.";

/// The prefix of the edit keys of a consolidation pass in the engine.
const PASS_KEY: &str = "consolidate:";

/// The most episode marks that [`PassMarks`] keeps. A pass reads a few
/// episodes, so the newest few thousand are enough.
const MAX_PASS_MARKS: usize = 4_096;

/// The mark of each episode that a consolidation pass read: the mark of
/// the whole pass.
#[derive(Debug)]
pub struct PassMarks {
    by_episode: Mutex<HashMap<String, bool>>,
    /// The entries that the last pass may remove, when that pass is clean.
    ///
    /// The engine runs one pass of an agent at a time, and its request lists
    /// each entry that it can remove. So the last request before a remove is
    /// the request of its pass. An entry that is not here counts as marked.
    /// A crash between the model turn and the write loses this set, so the
    /// remove then waits for the owner.
    removable: Mutex<HashSet<String>>,
    /// The marks of the episodes, by their ids.
    record: Arc<SqliteStores>,
}

impl PassMarks {
    /// No marks yet. Each pass reads the marks of its episodes in `record`.
    #[must_use]
    pub fn new(record: Arc<SqliteStores>) -> Self {
        Self {
            by_episode: Mutex::default(),
            removable: Mutex::default(),
            record,
        }
    }

    /// Gives each episode of `episodes` the mark `marked`. A mark once set
    /// stays set.
    pub fn note(&self, episodes: &[String], marked: bool) {
        let mut map = self
            .by_episode
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if map.len() + episodes.len() > MAX_PASS_MARKS {
            map.clear();
        }
        for episode in episodes {
            let mark = map.entry(episode.clone()).or_insert(false);
            *mark = *mark || marked;
        }
        drop(map);
    }

    /// Whether a fact of the episodes `sources` comes from outside text.
    /// An episode that no pass noted counts as marked, and so does a fact
    /// that names no episode.
    #[must_use]
    pub fn marked(&self, sources: &[String]) -> bool {
        let map = self
            .by_episode
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        sources.is_empty() || sources.iter().any(|id| map.get(id) != Some(&false))
    }

    /// Records the pass that listed `entries`, with the mark `marked`. It
    /// takes the place of the pass before it.
    fn note_entries(&self, entries: Vec<String>, marked: bool) {
        let entries = if marked { Vec::new() } else { entries };
        *self
            .removable
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = entries.into_iter().collect();
    }

    /// Whether a pass remove of the entry `old` comes from outside text. The
    /// episodes in `old` are those of the pass that wrote it, so they say
    /// nothing about the pass that removes it (issue 648).
    #[must_use]
    pub fn marked_remove(&self, old: &str) -> bool {
        !self
            .removable
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(&one_line(old))
    }
}

impl crate::memory::PassNote for PassMarks {
    /// Notes the mark of the pass of `request` for its episodes and for the
    /// entries that it lists, from the marks of its episodes. A store that
    /// fails marks the pass.
    fn note(&self, request: &ChatRequest) {
        let episodes = episode_ids(request);
        let marked = self.record.any_marked(&episodes).unwrap_or_else(|error| {
            tracing::warn!(%error, "the pass counts as outside text: its marks did not read");
            true
        });
        Self::note(self, &episodes, marked);
        self.note_entries(listed_entries(request), marked);
    }
}

/// The parts that hold a write from outside text apart.
#[derive(Debug, Clone)]
pub struct Parts {
    record: Arc<SqliteStores>,
    mark: Arc<Untrusted>,
    passes: Arc<PassMarks>,
    policy: OutsidePolicy,
}

impl Parts {
    /// The parts for the stores of `record`, the mark `mark` of the
    /// conversation and the owner policy `policy`.
    #[must_use]
    pub fn new(record: Arc<SqliteStores>, mark: Arc<Untrusted>, policy: OutsidePolicy) -> Self {
        Self {
            passes: Arc::new(PassMarks::new(Arc::clone(&record))),
            record,
            mark,
            policy,
        }
    }

    /// The hook that reads the marks of each pass.
    #[must_use]
    pub fn notes(&self) -> Arc<dyn crate::memory::PassNote> {
        Arc::clone(&self.passes) as Arc<dyn crate::memory::PassNote>
    }

    /// `memory` and `episodes`, wrapped.
    #[must_use]
    pub fn wrap(
        self,
        memory: Arc<dyn MemoryStore>,
        episodes: Arc<dyn EpisodeStore>,
    ) -> (Arc<dyn MemoryStore>, Arc<dyn EpisodeStore>) {
        let episodes = Arc::new(MarkedEpisodes::new(
            episodes,
            Arc::clone(&self.record),
            Arc::clone(&self.mark),
        ));
        let memory = Arc::new(Held::new(
            memory,
            self.record,
            self.mark,
            self.passes,
            self.policy,
        ));
        (memory, episodes)
    }
}

/// The ids of the episodes in the request of a pass: each
/// `<episode id="...">` of its user messages. The engine escapes each id.
#[must_use]
pub fn episode_ids(request: &ChatRequest) -> Vec<String> {
    between(request, "<episode id=\"", "\"")
}

/// The block entries in the request of a pass: the text of each
/// `<fact id="...">`. The engine escapes each entry and puts it on one line.
fn listed_entries(request: &ChatRequest) -> Vec<String> {
    between(request, "<fact id=\"", "</fact>")
        .iter()
        .filter_map(|fact| fact.split_once("\">"))
        .map(|(_, entry)| entry.to_owned())
        .collect()
}

/// Each unescaped text between `open` and `close` in `request`.
fn between(request: &ChatRequest, open: &str, close: &str) -> Vec<String> {
    let mut found = Vec::new();
    for message in &request.messages {
        for part in &message.content {
            let ContentPart::Text(text) = part else {
                continue;
            };
            let mut rest = text.as_str();
            while let Some(at) = rest.find(open) {
                let after = &rest[at + open.len()..];
                let Some(end) = after.find(close) else {
                    break;
                };
                found.push(unescape(&after[..end]));
                rest = &after[end..];
            }
        }
    }
    found
}

/// `text` with each line break as a space, as the engine lists an entry.
fn one_line(text: &str) -> String {
    text.replace(['\n', '\r', '\u{2028}', '\u{2029}'], " ")
}

/// `text` with the entities of the engine escape undone.
fn unescape(text: &str) -> String {
    text.replace("&quot;", "\"")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

/// The episode ids that a fact of a pass names in its `[episodes: ...]`.
#[must_use]
pub fn sources_of(entry: &str) -> Vec<String> {
    const OPEN: &str = " [episodes: ";
    entry
        .rfind(OPEN)
        .and_then(|at| entry[at + OPEN.len()..].strip_suffix(']'))
        .map(|list| {
            list.split(", ")
                .filter(|id| !id.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// The episode store with the mark of the conversation at each op end.
#[derive(Debug)]
pub struct MarkedEpisodes {
    inner: Arc<dyn EpisodeStore>,
    record: Arc<SqliteStores>,
    mark: Arc<Untrusted>,
}

impl MarkedEpisodes {
    /// `inner`, with the mark of `mark` in `record` for each episode.
    #[must_use]
    pub fn new(
        inner: Arc<dyn EpisodeStore>,
        record: Arc<SqliteStores>,
        mark: Arc<Untrusted>,
    ) -> Self {
        Self {
            inner,
            record,
            mark,
        }
    }
}

impl EpisodeStore for MarkedEpisodes {
    fn load<'a>(&'a self, scope: &'a MemoryScope) -> BoxFuture<'a, Result<EpisodeLog, AgentError>> {
        self.inner.load(scope)
    }

    fn append<'a>(
        &'a self,
        scope: &'a MemoryScope,
        key: &'a EditKey,
        episode: Episode,
        max_episodes: u32,
    ) -> BoxFuture<'a, Result<Appended, AgentError>> {
        Box::pin(async move {
            // The mark goes first. A lost mark counts as outside text, so a
            // failure here only holds more.
            let outside = self.mark.seen() || self.mark.colleague().seen();
            if let Err(error) = self
                .record
                .mark_episode(&episode.id, outside, episode.at_ms)
            {
                tracing::warn!(%error, "the episode keeps no mark, so a pass holds its facts");
            }
            self.inner.append(scope, key, episode, max_episodes).await
        })
    }

    fn mark<'a>(
        &'a self,
        scope: &'a MemoryScope,
        mark: PassMark,
    ) -> BoxFuture<'a, Result<bool, AgentError>> {
        self.inner.mark(scope, mark)
    }

    fn clear<'a>(
        &'a self,
        scope: &'a MemoryScope,
        key: &'a EditKey,
    ) -> BoxFuture<'a, Result<Cleared, AgentError>> {
        self.inner.clear(scope, key)
    }
}

/// The memory store that holds each write from outside text apart.
pub struct Held {
    inner: Arc<dyn MemoryStore>,
    record: Arc<SqliteStores>,
    mark: Arc<Untrusted>,
    passes: Arc<PassMarks>,
    policy: OutsidePolicy,
}

impl std::fmt::Debug for Held {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Held")
            .field("policy", &self.policy)
            .finish_non_exhaustive()
    }
}

/// One write, read for the kernel.
struct Write {
    /// The whole entry that a replace or a remove changes, when exactly one
    /// entry holds its `old` text.
    old_entry: Option<String>,
    /// The kind that the write takes for the kernel. A fact whose key
    /// matches an entry reads as a change of that entry, since the store
    /// below turns it into a replace. From the pass it is a supersede, and
    /// from the `memory` tool a replace. A replace from the pass that keeps
    /// the key of its entry is the same change, so it is a supersede too.
    as_edit: Edit,
    /// The block that the write changes, or `None` when the scope has none.
    block: Option<MemoryBlock>,
}

impl Write {
    /// Whether the engine finds one entry for `old` in the block.
    fn finds(&self, old: &str) -> bool {
        self.block
            .as_ref()
            .is_some_and(|block| list_marker::find_unique(&block.entries, old).is_some())
    }
}

/// The edit of the engine that applies `edit` to the block `block`.
fn op_of(block: &str, edit: HeldEdit) -> MemoryOp {
    let block = block.to_owned();
    match edit {
        HeldEdit::Add { text } => MemoryOp::Add { block, text },
        HeldEdit::Replace { old, text } => MemoryOp::Replace { block, old, text },
        HeldEdit::Remove { old } => MemoryOp::Remove { block, old },
    }
}

/// Checks that `op` can apply to `block` (issue 332), with no change to the
/// block. The error is the one that the model reads on the clean path, so
/// the model can fix its edit.
///
/// A block that is full now is no error, because the owner can make room
/// before the keep. A text that is longer than the whole block never fits.
/// The check runs here, and does not send the edit to the store below. A
/// block that changes between the two would then take outside text.
fn appliable(block: &MemoryBlock, op: &MemoryOp) -> Result<(), AgentError> {
    let mut trial = block.clone();
    trial.limit_chars = usize::MAX;
    apply_op(&mut trial, op)?;
    let (MemoryOp::Add { text, .. } | MemoryOp::Replace { text, .. }) = op else {
        return Ok(());
    };
    let needs = stored_chars(text);
    if needs > block.limit_chars {
        return Err(AgentError::new(
            ErrorKind::Refused,
            format!(
                "this entry never fits in memory block {:?}: it needs {needs} of {} characters. \
                 Write a shorter entry.",
                block.label, block.limit_chars
            ),
        ));
    }
    Ok(())
}

/// The characters of `text` in its block. A build with `fact-conflicts`
/// adds a date to each entry of a guarded block (`facts::Superseding`).
fn stored_chars(text: &str) -> usize {
    let text = text.trim();
    if cfg!(feature = "fact-conflicts") {
        littleguy_core::conflict::with_date(text, "0000-00-00")
            .chars()
            .count()
    } else {
        text.chars().count()
    }
}

impl Held {
    /// `inner` with the writes of outside text held in `record`, under
    /// `policy`. `mark` is the mark of the conversation, and `passes` the
    /// marks of the consolidation passes.
    #[must_use]
    pub fn new(
        inner: Arc<dyn MemoryStore>,
        record: Arc<SqliteStores>,
        mark: Arc<Untrusted>,
        passes: Arc<PassMarks>,
        policy: OutsidePolicy,
    ) -> Self {
        Self {
            inner,
            record,
            mark,
            passes,
            policy,
        }
    }

    /// Whether the write of `op` under `key` came from outside text.
    fn marked(&self, op: &MemoryOp, key: &EditKey) -> bool {
        if key.as_str().starts_with(PASS_KEY) {
            match op {
                MemoryOp::Add { text, .. } | MemoryOp::Replace { text, .. } => {
                    self.passes.marked(&sources_of(text))
                }
                MemoryOp::Remove { old, .. } => self.passes.marked_remove(old),
            }
        } else {
            self.mark.seen() || self.mark.colleague().seen()
        }
    }

    /// The write of `op`, read against the block it changes.
    async fn read(
        &self,
        scope: &MemoryScope,
        op: &MemoryOp,
        pass: bool,
    ) -> Result<Write, AgentError> {
        let block = self
            .inner
            .load(scope)
            .await?
            .into_iter()
            .find(|held| held.label == op.block());
        let entries = block.as_ref().map_or(&[][..], |held| &held.entries);
        // The engine finds the entry of `old` this way (`find_unique`): it
        // trims `old`, and takes any of equal entries. The wrapper must find
        // the same entry. Otherwise a padded `old` reads as no entry, so as
        // a tagged one, and the engine still ends the clean entry.
        let unique = |old: &str| list_marker::find_unique(entries, old).cloned();
        // An exact copy counts too: the tag makes it differ, and the store
        // below then replaces the entry.
        let restates =
            |entry: &String, text: &str| entry == text || fact_key::same_fact(entry, text);
        let (as_edit, old_entry) = match op {
            MemoryOp::Add { text, .. } => {
                let replaces = fact_key::is_fact(text)
                    .then(|| entries.iter().find(|entry| restates(entry, text)).cloned())
                    .flatten();
                let as_edit = match (&replaces, pass) {
                    (None, _) => Edit::Add,
                    (Some(_), true) => Edit::Supersede,
                    (Some(_), false) => Edit::Replace,
                };
                (as_edit, replaces)
            }
            MemoryOp::Replace { old, text, .. } => {
                let changes = unique(old);
                // The model of the pass picks the verb. A fact that takes the
                // place of a fact of its key must not depend on that choice
                // (issue 572). A replace that changes the key stays a
                // replace: the same fact as an add ends no entry.
                let supersedes = pass
                    && fact_key::is_fact(text)
                    && changes.as_ref().is_some_and(|entry| restates(entry, text));
                let as_edit = if supersedes {
                    Edit::Supersede
                } else {
                    Edit::Replace
                };
                (as_edit, changes)
            }
            MemoryOp::Remove { old, .. } => (Edit::Remove, unique(old)),
        };
        Ok(Write {
            old_entry,
            as_edit,
            block,
        })
    }

    async fn apply_held(
        &self,
        scope: &MemoryScope,
        op: MemoryOp,
        key: &EditKey,
        labels: &BTreeSet<String>,
        route: Route,
    ) -> Result<Tracked, AgentError> {
        let guarded = held::guarded(op.block());
        let marked = guarded && self.marked(&op, key);
        if !marked || self.policy == OutsidePolicy::Off {
            return route
                .send(self.inner.as_ref(), scope, op, key, labels)
                .await;
        }
        let pass = key.as_str().starts_with(PASS_KEY);
        let write = self.read(scope, &op, pass).await?;
        // Under tag, an `old` that no single entry matches reads as tagged.
        // The edit goes to the store below, and its error reaches the model.
        // Under hold, `appliable` gives that error.
        let old_tagged = write.old_entry.as_deref().is_none_or(held::tagged);
        match held::choose(self.policy, guarded, marked, write.as_edit, old_tagged) {
            Choice::Write => {
                route
                    .send(self.inner.as_ref(), scope, op, key, labels)
                    .await
            }
            Choice::Tag => {
                let op = match op {
                    MemoryOp::Add { block, text } => MemoryOp::Add {
                        block,
                        text: held::with_tag(&text),
                    },
                    MemoryOp::Replace { block, old, text } => MemoryOp::Replace {
                        block,
                        old,
                        text: held::with_tag(&text),
                    },
                    remove @ MemoryOp::Remove { .. } => remove,
                };
                route
                    .send(self.inner.as_ref(), scope, op, key, labels)
                    .await
            }
            // Nothing went in, so there is nothing to undo.
            Choice::Hold => self
                .hold(scope, op, key, labels, &write)
                .await
                .map(|block| Tracked::new(block, None)),
        }
    }

    async fn hold(
        &self,
        scope: &MemoryScope,
        op: MemoryOp,
        key: &EditKey,
        labels: &BTreeSet<String>,
        write: &Write,
    ) -> Result<MemoryBlock, AgentError> {
        let pass = key.as_str().starts_with(PASS_KEY);
        let block = op.block().to_owned();
        let edit = match op {
            // A fact with the key of an entry replaces that entry below,
            // so it waits as a replace. The owner then sees the entry it
            // ends, and a keep fails when that entry changed meanwhile.
            // When another entry holds the text of that entry too, the store
            // below adds the fact beside it, so the fact waits as an add.
            MemoryOp::Add { text, .. } => match &write.old_entry {
                Some(old) if write.finds(old) => HeldEdit::Replace {
                    old: old.clone(),
                    text,
                },
                _ => HeldEdit::Add { text },
            },
            MemoryOp::Replace { old, text, .. } => HeldEdit::Replace {
                old: write.old_entry.clone().unwrap_or(old),
                text,
            },
            MemoryOp::Remove { old, .. } => HeldEdit::Remove {
                old: write.old_entry.clone().unwrap_or(old),
            },
        };
        // The model can fix an edit that can never apply. The owner cannot.
        if let Some(target) = &write.block {
            appliable(target, &op_of(&block, edit.clone()))?;
        }
        let id = self.record.hold(&NewHeld {
            scope: scope.as_str().to_owned(),
            block: block.clone(),
            edit,
            labels: labels.iter().cloned().collect(),
            source: if pass {
                HeldSource::Pass
            } else {
                HeldSource::Tool
            },
            key: key.as_str().to_owned(),
            at_ms: jiff::Timestamp::now().as_millisecond(),
        })?;
        tracing::info!(
            id,
            block = block.as_str(),
            "a memory write from outside text waits for the owner"
        );
        if !pass {
            // A refusal: the edit changed no memory. Another kind reads as an
            // unknown outcome under `enforce`, and holds the next edit.
            return Err(AgentError::refused(HELD_REPLY));
        }
        // The pass counts the fact as written, so its episodes do not stay
        // pending. The block stays as it was.
        let blocks = self.inner.load(scope).await?;
        Ok(blocks
            .into_iter()
            .find(|held| held.label == block)
            .unwrap_or_else(|| MemoryBlock::new(block, "", 0)))
    }
}

impl MemoryStore for Held {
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
            self.apply_held(scope, op, key, &BTreeSet::new(), Route::Plain)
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
            self.apply_held(scope, op, key, labels, Route::Plain)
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
        Box::pin(self.apply_held(scope, op, key, labels, Route::Tracked))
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

/// The digest of a held entry that the owner read: its id and its text.
/// zerg and the CLI send it back, so a keep applies only what was read.
#[must_use]
pub fn digest(entry: &HeldEntry) -> String {
    let mut text = format!("{}\n{}\n{}\n", entry.id, entry.block, entry.edit.name());
    text.push_str(entry.edit.old().unwrap_or(""));
    text.push('\n');
    text.push_str(entry.edit.text());
    format!("{:016x}", crate::fnv::fnv1a(&text))
}

/// Keeps the held entry `id`: applies its edit to `store`, the memory store
/// below [`Held`], with no labels, as an owner request. `digest` must be
/// the digest of the entry that the owner read.
///
/// # Errors
///
/// Returns a message for the owner when the entry is not waiting, the
/// digest differs, or the edit fails.
pub async fn keep(
    record: &SqliteStores,
    store: &dyn MemoryStore,
    id: i64,
    digest_read: &str,
) -> Result<HeldEntry, String> {
    let entry = waiting(record, id)?;
    if digest(&entry) != digest_read {
        return Err(format!(
            "held entry {id} changed since you read it: read it again"
        ));
    }
    if gone(store, &entry).await? {
        let now = jiff::Timestamp::now().as_millisecond();
        record
            .decide_held(id, HeldState::Stale, now)
            .map_err(|error| error.to_string())?;
        return Err(format!(
            "held entry {id} no longer applies: the entry it changes is no longer in memory, \
             so it was dropped"
        ));
    }
    let op = op_of(&entry.block, entry.edit.clone());
    let scope = MemoryScope::new(entry.scope.clone());
    apply_once(
        store,
        &scope,
        op,
        &format!("held:{id}"),
        entry.attempt,
        |state| record.save_held_attempt(id, state),
    )
    .await
    .map_err(|error| format!("held entry {id} did not apply: {error}"))?;
    let now = jiff::Timestamp::now().as_millisecond();
    record
        .decide_held(id, HeldState::Kept, now)
        .map_err(|error| error.to_string())?;
    Ok(entry)
}

/// Whether the entry that `entry` replaces or removes is gone from its
/// block. An add changes no entry, so it is never gone.
async fn gone(store: &dyn MemoryStore, entry: &HeldEntry) -> Result<bool, String> {
    let blocks = store
        .load(&MemoryScope::new(entry.scope.clone()))
        .await
        .map_err(|error| format!("held entry {} did not apply: {error}", entry.id))?;
    let entries: &[String] = blocks
        .iter()
        .find(|block| block.label == entry.block)
        .map_or(&[], |block| block.entries.as_slice());
    Ok(ended(entries, &entry.edit, entry.attempt.is_some()))
}

/// Whether `edit` must not apply to `entries`, because the entry that it
/// changes is gone. `tried` says that an earlier keep of it may have
/// applied.
///
/// The hold keeps the whole text of the entry, so only an equal entry is
/// that entry. The engine edits any entry that contains the text. A newer
/// entry can contain it, and the owner never read that entry (issue 571).
/// Two entries can contain the text when one is equal. The engine then
/// refuses the edit with its own reason.
///
/// A keep that applied before a crash also leaves no equal entry. Its retry
/// must reach the store, which replays the apply. But when another entry
/// contains the old text, a keep that did not apply would change that
/// entry. So the retry goes on only when that entry is the one that this
/// edit wrote.
fn ended(entries: &[String], edit: &HeldEdit, tried: bool) -> bool {
    let Some(old) = edit.old().map(str::trim) else {
        return false;
    };
    if entries.iter().any(|entry| entry.trim() == old) {
        return false;
    }
    if !tried {
        return true;
    }
    entries
        .iter()
        .filter(|entry| entry.contains(old))
        .any(|entry| match edit {
            HeldEdit::Replace { text, .. } => !entry.contains(text.trim()),
            HeldEdit::Add { .. } | HeldEdit::Remove { .. } => true,
        })
}

/// Applies `op`, the edit of an owner decision, once for its row (issue
/// 315). `row` names the row, such as `held:7`. `saved` is the block state
/// of its last attempt. `save` writes a state, or `None`, on the row.
///
/// The edit key names the block state, so a refused edit runs again when
/// the block changes. This function saves the state before the apply. A
/// retry after a crash then uses the same key, and the store replays the
/// apply (`littleguy_core::edit_attempt`).
///
/// # Errors
///
/// Returns an error when the row is decided, or the save, the load or the
/// apply fails.
pub async fn apply_once(
    store: &dyn MemoryStore,
    scope: &MemoryScope,
    op: MemoryOp,
    row: &str,
    saved: Option<u64>,
    save: impl Fn(Option<u64>) -> Result<bool, AgentError>,
) -> Result<MemoryBlock, AgentError> {
    // A retry needs no load: the saved state names the key.
    let now = match saved {
        Some(_) => 0,
        None => block_state(store, scope, op.block()).await?,
    };
    let state = edit_attempt::key_state(saved, now);
    if saved.is_none() && !save(Some(state))? {
        return Err(AgentError::new(
            ErrorKind::Tool,
            format!("{row} was decided already"),
        ));
    }
    let key = EditKey::new(format!("{row}:{state:016x}"));
    let applied = store.apply(scope, op, &key).await;
    let outcome = match &applied {
        Ok(_) => Outcome::Applied,
        // The store keeps a refusal under its key and changes nothing.
        // Engine 0.12 refuses an edit with `Refused` (autumn-harvest
        // #3012). An app store, and a refusal that an older engine kept
        // under its key, still give `Tool`.
        Err(error) if matches!(error.kind(), ErrorKind::Refused | ErrorKind::Tool) => {
            Outcome::Refused
        }
        Err(_) => Outcome::Broke,
    };
    let kept = edit_attempt::kept_state(state, outcome);
    if kept.is_none()
        && let Err(error) = save(kept)
    {
        // A retry then replays the refusal and clears the state.
        tracing::warn!(%error, row, "the state of a refused attempt stays");
    }
    applied
}

/// A hash of the entries and the limit of `block`, for an edit key that
/// must run again once the block changed. A missing block hashes to 0.
///
/// # Errors
///
/// Returns an error when the store does not load.
async fn block_state(
    store: &dyn MemoryStore,
    scope: &MemoryScope,
    block: &str,
) -> Result<u64, AgentError> {
    let blocks = store.load(scope).await?;
    Ok(blocks
        .iter()
        .find(|each| each.label == block)
        .map_or(0, |each| {
            let mut text = format!("{}\n", each.limit_chars);
            for line in &each.entries {
                text.push_str(line);
                text.push('\n');
            }
            crate::fnv::fnv1a(&text)
        }))
}

/// Drops the held entry `id`.
///
/// # Errors
///
/// Returns a message for the owner when the entry is not waiting.
pub fn drop_held(record: &SqliteStores, id: i64) -> Result<HeldEntry, String> {
    let entry = waiting(record, id)?;
    let now = jiff::Timestamp::now().as_millisecond();
    record
        .decide_held(id, HeldState::Dropped, now)
        .map_err(|error| error.to_string())?;
    Ok(entry)
}

/// The held entry `id`, when it waits.
fn waiting(record: &SqliteStores, id: i64) -> Result<HeldEntry, String> {
    match record.held_entry(id) {
        Ok(Some(entry)) if entry.state == HeldState::Waiting => Ok(entry),
        Ok(Some(_)) => Err(format!("held entry {id} was decided already")),
        Ok(None) => Err(format!("{id} is not a held memory entry")),
        Err(error) => Err(error.to_string()),
    }
}

#[cfg(test)]
pub mod crash;
#[cfg(test)]
mod tests;
