//! The entity graph of the memory (ADR `memory-is-an-entity-graph`).
//!
//! A fact of the shape `subject | relation | object` names its entities.
//! The store reads them with the kernel `littleguy_core::entity`, with no
//! model call. It writes them in the transaction of the fact:
//!
//! - `Entity`: one node for each key in one memory scope.
//! - `SUBJECT` and `OBJECT`: from a fact to its entities. Each edge records
//!   whether the fact is outside text.
//! - `MENTIONS`: from an episode to each clean entity that its text names.
//! - `SAME_AS`: from an entity to another name of the same thing. Only the
//!   owner writes it.
//!
//! A fact that ends keeps its edges, and a recall filters each node by its
//! own times. A clear of the memory retracts the entities of its scope.
//!
//! [`AletheiaStores::link_entities`] links the facts that an import or an
//! older build wrote. The daemon runs it in the background after the open.
//! The paths of `connect` are in `paths`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use autumn_harvest_agent::memory::MemoryScope;
use autumn_harvest_agent::{AgentError, ErrorKind};
use autumn_plugin_aletheiadb::{
    AletheiaDbError, EdgeView, ErrorKind as DbErrorKind, ReadTx, WriteTx, aletheiadb,
};
use littleguy_core::entity::{Needle, Text, episode_ids, hop_score, key, triple, weigh};
use serde_json::{Map, Value};

use super::edges::{episodes_of, link, paged, touch_meta};
use super::graph::{
    ENTITIES, ENTITY, EPISODE, FACT, MENTIONS, META, OBJECT, Reads, SAME_AS, SUBJECT, find_all,
    find_one, flag, int, join, props, text,
};
use super::recall::{Recall, RecallKind, Recalled, Via, keep};
use super::{AletheiaStores, agent, now, now_ms};

/// The mention layout that this build writes. A directory that records an
/// older one gets the mentions of its episodes at the next pass.
pub const ENTITIES_VERSION: i64 = 1;

/// The most entities that one episode mentions.
pub const MAX_MENTIONS: usize = 16;

/// The most entities in one `SAME_AS` group.
pub const MAX_GROUP: usize = 8;

/// The most facts of the vectors that a recall expands.
pub const MAX_SEEDS: usize = 8;

/// The most facts, and the most episodes, that one entity gives a recall.
pub const MAX_NEIGHBOURS: usize = 32;

/// The most edges of one entity that a recall reads to find its
/// [`MAX_NEIGHBOURS`]. An ended fact or a hit out of the window costs a
/// read and gives no place.
pub const MAX_INSPECT: usize = 256;

/// The newest episodes that a new entity reads for its mentions.
pub const RECENT_EPISODES: usize = 64;

/// The most facts or episodes in one write of the background pass.
const LINKS_PER_WRITE: usize = 256;

/// The end of the scope of an episode log.
const EPISODES: &str = ":episodes";

/// The memory scope of the episode scope `episodes`, or `None`.
#[must_use]
fn memory_scope(episodes: &str) -> Option<&str> {
    episodes.strip_suffix(EPISODES)
}

/// Whether `edge` records outside text.
pub(super) fn outside_of(edge: &EdgeView) -> bool {
    edge.properties
        .get("outside")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// A `Tool` error.
fn refuse(message: impl Into<String>) -> AgentError {
    AgentError::new(ErrorKind::Tool, message)
}

/// The property lookups of the entity graph that the engine indexes. The
/// engine keeps no index on disk, so each open enables them again.
const INDEXED: [(&str, &str); 3] = [(ENTITY, "eid"), (ENTITY, "scope"), (EPISODE, "scope")];

/// Enables the property indexes of [`INDEXED`], so a write finds an entity,
/// and the entities or the episodes of a scope, with no scan of the label.
///
/// # Errors
///
/// Returns an error when the engine refuses an index for another reason
/// than that it has it already.
pub(super) async fn index(db: &super::health::Db) -> Result<(), AletheiaDbError> {
    db.with_engine("entity_index", |engine| {
        for (label, property) in INDEXED {
            match engine.property_index(label, property).enable() {
                Err(aletheiadb::Error::FailedPrecondition(_)) | Ok(()) => {}
                Err(error) => return Err(error),
            }
        }
        Ok::<_, aletheiadb::Error>(())
    })
    .await
}

/// The entity of `name` in `scope`: the one with its key, or a new one. A
/// clean fact makes an outside entity clean and gives it its own
/// spelling. An entity changes only then.
///
/// Returns the entity and whether it is clean from this write on: new and
/// clean, or clean now and outside before.
fn entity(
    tx: &mut WriteTx<'_>,
    scope: &str,
    name: &str,
    key: &str,
    outside: bool,
) -> Result<(u64, bool), AletheiaDbError> {
    let eid = join(&[scope, key]);
    if let Some(node) = find_one(tx, ENTITY, "eid", &eid)? {
        let cleaned = !outside && flag(&node, "outside");
        if cleaned {
            let mut clean = Map::new();
            clean.insert("outside".to_owned(), Value::Bool(false));
            clean.insert("name".to_owned(), Value::from(name));
            tx.update_node(node.id, &clean)?;
        }
        return Ok((node.id, cleaned));
    }
    let id = tx.create_node(
        ENTITY,
        &props(
            ENTITY,
            scope,
            vec![
                ("eid", Value::from(eid)),
                ("key", Value::from(key)),
                ("name", Value::from(name)),
                ("outside", Value::Bool(outside)),
            ],
        ),
    )?;
    Ok((id, !outside))
}

/// Writes the edge `label` from `source` to `target`, with its mark.
fn marked(
    tx: &mut WriteTx<'_>,
    source: u64,
    target: u64,
    label: &str,
    outside: bool,
) -> Result<(), AletheiaDbError> {
    let mut map = Map::new();
    map.insert("outside".to_owned(), Value::Bool(outside));
    tx.create_edge(source, target, label, &map).map(drop)
}

/// The mentions that one write made. A write reads only the edges that a
/// write before it made, so it checks its own here.
#[derive(Debug, Default)]
pub(super) struct Made(HashSet<(u64, u64)>);

/// Links the fact `fact` of `scope` to its entities. Then it links each
/// episode of its list to each entity of the fact that the episode names.
/// Returns whether the fact names entities.
pub(super) fn link_fact(
    tx: &mut WriteTx<'_>,
    scope: &str,
    fact: u64,
    entry: &str,
    made: &mut Made,
) -> Result<bool, AletheiaDbError> {
    let Some(triple) = triple(entry) else {
        return Ok(false);
    };
    let Some(subject_key) = key(&triple.subject) else {
        return Ok(false);
    };
    let outside = triple.outside;
    let (subject, fresh) = entity(tx, scope, &triple.subject, &subject_key, outside)?;
    marked(tx, fact, subject, SUBJECT, outside)?;
    let mut named = vec![(subject, Needle::new(&triple.subject, &subject_key), fresh)];
    for object in &triple.objects {
        // A fact about itself names its entity once.
        let Some(object_key) = key(object).filter(|k| *k != subject_key) else {
            continue;
        };
        let (id, fresh) = entity(tx, scope, object, &object_key, outside)?;
        marked(tx, fact, id, OBJECT, outside)?;
        named.push((id, Needle::new(object, &object_key), fresh));
    }
    // An outside fact names outside entities, and no episode mentions one.
    if outside {
        return Ok(true);
    }
    let episodes = format!("{scope}{EPISODES}");
    for run in episode_ids(entry) {
        for episode in episodes_of(tx, run)? {
            let node = tx.node(episode)?;
            if text(&node, "scope").as_deref() != Some(episodes.as_str()) {
                continue;
            }
            let body = Text::new(&text(&node, "text").unwrap_or_default());
            let found = named
                .iter()
                .filter_map(|(id, needle, _)| needle.as_ref().map(|n| (*id, n)))
                .filter(|(_, needle)| needle.in_text(&body))
                .map(|(id, needle)| (id, needle.specific()))
                .collect();
            add_mentions(tx, episode, found, made)?;
        }
    }
    // An entity that is new to the memory links the recent episodes that
    // name it. An older episode named it before it was an entity.
    for (id, needle, fresh) in &named {
        if let (Some(needle), true) = (needle, fresh) {
            mention_recent(tx, &episodes, *id, needle, made)?;
        }
    }
    Ok(true)
}

/// Links the episode `episode` to each entity of `found` that it does not
/// mention yet, until it holds [`MAX_MENTIONS`]. A specific name goes
/// first, then the newest entity. So the common words of early facts do
/// not take each place.
fn add_mentions(
    tx: &mut WriteTx<'_>,
    episode: u64,
    mut found: Vec<(u64, bool)>,
    made: &mut Made,
) -> Result<(), AletheiaDbError> {
    if found.is_empty() {
        return Ok(());
    }
    let mut held: Vec<u64> = tx
        .out(episode, MENTIONS)?
        .iter()
        .map(|e| e.target)
        .collect();
    held.extend(
        made.0
            .iter()
            .filter(|(from, _)| *from == episode)
            .map(|(_, to)| *to),
    );
    found.sort_by_key(|(id, specific)| (std::cmp::Reverse(*specific), std::cmp::Reverse(*id)));
    for (id, _) in found {
        if held.len() >= MAX_MENTIONS {
            break;
        }
        if !held.contains(&id) {
            link(tx, episode, id, MENTIONS)?;
            made.0.insert((episode, id));
            held.push(id);
        }
    }
    Ok(())
}

/// Links the entity `id` to the newest [`RECENT_EPISODES`] episodes of the
/// log scope `episodes` that name it with `needle`.
fn mention_recent(
    tx: &mut WriteTx<'_>,
    episodes: &str,
    id: u64,
    needle: &Needle,
    made: &mut Made,
) -> Result<(), AletheiaDbError> {
    let ids = tx.find(EPISODE, "scope", &Value::from(episodes))?;
    for episode in ids.iter().rev().take(RECENT_EPISODES) {
        let body = Text::new(&text(&tx.node(*episode)?, "text").unwrap_or_default());
        if needle.in_text(&body) {
            add_mentions(tx, *episode, vec![(id, needle.specific())], made)?;
        }
    }
    Ok(())
}

/// The clean entities of the memory scope `scope` that an episode can
/// mention, in id order.
pub(super) fn needles(tx: &impl Reads, scope: &str) -> Result<Vec<(u64, Needle)>, AletheiaDbError> {
    Ok(find_all(tx, ENTITY, "scope", scope)?
        .iter()
        .filter(|node| !flag(node, "outside"))
        .filter_map(|node| {
            let needle = Needle::new(&text(node, "name")?, &text(node, "key")?)?;
            Some((node.id, needle))
        })
        .collect())
}

/// The entities of `needles` that `body` names, each with whether its name
/// is specific.
fn matches(needles: &[(u64, Needle)], body: &Text) -> Vec<(u64, bool)> {
    needles
        .iter()
        .filter(|(_, needle)| needle.in_text(body))
        .map(|(id, needle)| (*id, needle.specific()))
        .collect()
}

/// The entities that the new episodes of one log write can mention, read
/// once, and the mentions that the write made.
#[derive(Debug, Default)]
pub(super) struct LogMentions {
    needles: Option<Vec<(u64, Needle)>>,
    made: Made,
}

/// Links a new episode of the log of `scope` to the entities that its
/// text names. `state` keeps the entities of the memory for the rest of
/// the write, so a write reads them once.
pub(super) fn mention_new(
    tx: &mut WriteTx<'_>,
    scope: &str,
    state: &mut LogMentions,
    episode: u64,
    body: &str,
) -> Result<(), AletheiaDbError> {
    let Some(memory) = memory_scope(scope) else {
        return Ok(());
    };
    if state.needles.is_none() {
        state.needles = Some(needles(tx, memory)?);
    }
    let found = state
        .needles
        .as_deref()
        .map(|needles| matches(needles, &Text::new(body)))
        .unwrap_or_default();
    add_mentions(tx, episode, found, &mut state.made)
}

/// The facts of `ids` that name entities and have no `SUBJECT` edge.
pub(super) fn unlinked(
    tx: &ReadTx<'_>,
    ids: &[u64],
    out: &mut Vec<u64>,
) -> Result<(), AletheiaDbError> {
    for id in ids {
        // A clear can retract a node after the read of its id.
        let node = match tx.get_node(*id) {
            Err(error) if error.kind() == DbErrorKind::NotFound => continue,
            other => other?,
        };
        let Some(entry) = text(&node, "text") else {
            continue;
        };
        if triple(&entry).is_some() && tx.out(*id, SUBJECT)?.is_empty() {
            out.push(*id);
        }
    }
    Ok(())
}

/// The episodes of `ids` that can take one more mention. A fact that
/// lists an episode links some of its mentions before this pass.
pub(super) fn unmentioned(
    tx: &ReadTx<'_>,
    ids: &[u64],
    out: &mut Vec<u64>,
) -> Result<(), AletheiaDbError> {
    for id in ids {
        // A clear can retract a node after the read of its id.
        match tx.get_node(*id) {
            Err(error) if error.kind() == DbErrorKind::NotFound => continue,
            other => drop(other?),
        }
        if tx.out(*id, MENTIONS)?.len() < MAX_MENTIONS {
            out.push(*id);
        }
    }
    Ok(())
}

/// The node `id`, or `None` when a write retracted it since a read.
fn still_there(
    tx: &WriteTx<'_>,
    id: u64,
) -> Result<Option<autumn_plugin_aletheiadb::NodeView>, AletheiaDbError> {
    match tx.get_node(id) {
        Ok(node) => Ok(Some(node)),
        Err(error) if error.kind() == DbErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// The `SAME_AS` group of the entity `id`: the entity and each entity that
/// a chain of `SAME_AS` edges joins to it, at most [`MAX_GROUP`], in id
/// order.
pub(super) fn group(tx: &impl Reads, id: u64) -> Result<Vec<u64>, AletheiaDbError> {
    let mut members = vec![id];
    let mut at = 0;
    while at < members.len() && members.len() < MAX_GROUP {
        let member = members[at];
        let mut next: Vec<u64> = tx
            .out(member, SAME_AS)?
            .iter()
            .map(|e| e.target)
            .chain(tx.inward(member, SAME_AS)?.iter().map(|e| e.source))
            .collect();
        next.sort_unstable();
        for other in next {
            if members.len() < MAX_GROUP && !members.contains(&other) {
                members.push(other);
            }
        }
        at += 1;
    }
    members.sort_unstable();
    Ok(members)
}

/// The entity of `name` in `scope` and its group, or `None`.
pub(super) fn lookup(
    tx: &impl Reads,
    scope: &str,
    name: &str,
) -> Result<Option<(u64, Vec<u64>)>, AletheiaDbError> {
    let Some(key) = key(name) else {
        return Ok(None);
    };
    match find_one(tx, ENTITY, "eid", &join(&[scope, &key]))? {
        Some(node) => Ok(Some((node.id, group(tx, node.id)?))),
        None => Ok(None),
    }
}

/// The entity that a read means by `name` in `scope` and its group, or
/// `None`. The exact key goes first. With no such key, it is the entity
/// whose key is `name` but for the accents (issue #471).
///
/// Outside text cannot take the place of a clean entity: an outside entity
/// counts only when no clean one fits. When the entities that fit are not
/// one group, the read does not guess, and gives `None`.
///
/// A write, such as a merge, uses [`lookup`]: a guess must not join two
/// entities.
#[cfg(any(feature = "explore", feature = "semantic-reasoning"))]
pub(super) fn lookup_read(
    tx: &impl Reads,
    scope: &str,
    name: &str,
) -> Result<Option<(u64, Vec<u64>)>, AletheiaDbError> {
    if let Some(found) = lookup(tx, scope, name)? {
        return Ok(Some(found));
    }
    let Some(asked) = key(name).map(|key| littleguy_core::entity::unaccented(&key)) else {
        return Ok(None);
    };
    let (outside, clean): (Vec<_>, Vec<_>) = find_all(tx, ENTITY, "scope", scope)?
        .into_iter()
        .filter(|node| {
            text(node, "key").is_some_and(|key| littleguy_core::entity::unaccented(&key) == asked)
        })
        .partition(|node| flag(node, "outside"));
    let fits = if clean.is_empty() { outside } else { clean };
    let Some(first) = fits.first() else {
        return Ok(None);
    };
    let members = group(tx, first.id)?;
    Ok(fits
        .iter()
        .all(|node| members.contains(&node.id))
        .then_some((first.id, members)))
}

/// A score from 0 to 1 in thousandths.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the clamp keeps the value from 0 to 1000"
)]
fn permille(score: f32) -> u16 {
    (score.clamp(0.0, 1.0) * 1000.0).round() as u16
}

/// One fact of the vectors that a recall expands: its node, its score in
/// thousandths and its text.
type Seed = (u64, u16, String);

/// Keeps the hit `id` of `score` thousandths, when it fits `recall` and no
/// other path gave it more. Returns whether the hit fits `recall`.
fn offer(
    tx: &ReadTx<'_>,
    best: &mut BTreeMap<u64, Recalled>,
    (id, score): (u64, u16),
    recall: &Recall,
    kinds: &[RecallKind],
    via: Via,
) -> Result<bool, AletheiaDbError> {
    let score = f32::from(score) / 1000.0;
    if score <= 0.0 {
        return Ok(false);
    }
    if best.contains_key(&id) {
        if best.get(&id).is_some_and(|hit| hit.score < score)
            && let Some(hit) = best.get_mut(&id)
        {
            hit.score = score;
            hit.via = Some(via);
        }
        return Ok(true);
    }
    let Some(mut hit) = keep(&tx.node(id)?, score, recall.window, recall, kinds) else {
        return Ok(false);
    };
    hit.via = Some(via);
    best.insert(id, hit);
    Ok(true)
}

/// The edges into the entity `id`, read once: the facts that name it,
/// clean ones first, and the episodes that mention it. Each list is newest
/// first, each source once.
fn neighbours(tx: &ReadTx<'_>, id: u64) -> Result<(Vec<EdgeView>, Vec<u64>), AletheiaDbError> {
    let mut clean = Vec::new();
    let mut outside = Vec::new();
    let mut mentions = Vec::new();
    for edge in tx.incoming(id, None)? {
        match edge.label.as_str() {
            SUBJECT | OBJECT if outside_of(&edge) => outside.push(edge),
            SUBJECT | OBJECT => clean.push(edge),
            MENTIONS => mentions.push(edge.source),
            _ => {}
        }
    }
    for list in [&mut clean, &mut outside] {
        list.sort_by_key(|e| std::cmp::Reverse(e.source));
        list.dedup_by_key(|e| e.source);
    }
    // A fact that names the entity as clean text is not outside text too.
    outside.retain(|e| !clean.iter().any(|c| c.source == e.source));
    clean.extend(outside);
    mentions.sort_unstable_by(|a, b| b.cmp(a));
    mentions.dedup();
    Ok((clean, mentions))
}

/// The hits that the entities of `seeds` reach, best first. No node of
/// `known` is a hit. An outside seed and an outside entity give nothing.
fn reach(
    tx: &ReadTx<'_>,
    seeds: &[Seed],
    known: &HashSet<u64>,
    recall: &Recall,
    kinds: &[RecallKind],
) -> Result<Vec<(u64, Recalled)>, AletheiaDbError> {
    let mut best = BTreeMap::new();
    let mut expanded = HashSet::new();
    for (seed, score, seed_text) in seeds {
        // A recall as of a past time can find a fact that a clear retracted
        // since. Its edges ended with it.
        match tx.get_node(*seed) {
            Err(error) if error.kind() == DbErrorKind::NotFound => continue,
            other => drop(other?),
        }
        let mut links = tx.out(*seed, SUBJECT)?;
        links.extend(tx.out(*seed, OBJECT)?);
        if links.iter().any(outside_of) {
            continue;
        }
        for link in links {
            for member in group(tx, link.target)? {
                // The best seed comes first and gives the best score.
                if !expanded.insert(member) {
                    continue;
                }
                let node = tx.node(member)?;
                if flag(&node, "outside") {
                    continue;
                }
                let name = text(&node, "name").unwrap_or_default();
                let (naming, mentions) = neighbours(tx, member)?;
                // Outside text gives the entity no weight: only the clean
                // facts count toward its degree.
                let clean = naming.iter().filter(|e| !outside_of(e)).count();
                let degree = u32::try_from(clean).unwrap_or(u32::MAX);
                let fact_score = weigh(hop_score(*score, 1), degree);
                let mut taken = 0;
                for edge in naming
                    .iter()
                    .filter(|e| !known.contains(&e.source))
                    .take(MAX_INSPECT)
                {
                    let via = Via {
                        entity: name.clone(),
                        seed: seed_text.clone(),
                        outside: outside_of(edge),
                    };
                    // Outside text scores less than each clean fact.
                    let score = if via.outside {
                        fact_score / 2
                    } else {
                        fact_score
                    };
                    if offer(tx, &mut best, (edge.source, score), recall, kinds, via)? {
                        taken += 1;
                        if taken == MAX_NEIGHBOURS {
                            break;
                        }
                    }
                }
                let episode_score = weigh(hop_score(*score, 2), degree);
                let mut taken = 0;
                for source in mentions
                    .iter()
                    .filter(|id| !known.contains(id))
                    .take(MAX_INSPECT)
                {
                    let via = Via {
                        entity: name.clone(),
                        seed: seed_text.clone(),
                        outside: false,
                    };
                    if offer(tx, &mut best, (*source, episode_score), recall, kinds, via)? {
                        taken += 1;
                        if taken == MAX_NEIGHBOURS {
                            break;
                        }
                    }
                }
            }
        }
    }
    let mut hits: Vec<(u64, Recalled)> = best.into_iter().collect();
    hits.sort_by(|(a, x), (b, y)| y.score.total_cmp(&x.score).then(a.cmp(b)));
    Ok(hits)
}

/// Links each episode of `found` to the entities that it names. The read
/// of `found` holds no lock, so a clear can retract an episode or an entity
/// before this write. The write skips each of them. Returns whether it
/// skipped an entity.
pub(super) fn link_found(tx: &mut WriteTx<'_>, found: Named) -> Result<bool, AletheiaDbError> {
    let mut made = Made::default();
    let mut skipped = false;
    for (id, names) in found {
        if still_there(tx, id)?.is_none() {
            continue;
        }
        let mut live = Vec::with_capacity(names.len());
        for (entity, specific) in names {
            if still_there(tx, entity)?.is_some() {
                live.push((entity, specific));
            } else {
                skipped = true;
            }
        }
        add_mentions(tx, id, live, &mut made)?;
    }
    Ok(skipped)
}

/// The entities of each memory, by its scope.
pub(super) type ByScope = HashMap<String, Arc<Vec<(u64, Needle)>>>;

/// The entities that each episode names: the episode id, then each entity
/// id with `true` when its name is specific.
pub(super) type Named = Vec<(u64, Vec<(u64, bool)>)>;

/// The entities that each episode of `ids` names. `known` holds the
/// entities of each memory that an earlier chunk read; the answer gives it
/// back with the scopes of this chunk.
pub(super) fn mentions_of(
    tx: &ReadTx<'_>,
    ids: &[u64],
    mut known: ByScope,
) -> Result<(Named, ByScope), AletheiaDbError> {
    let mut found = Vec::new();
    for id in ids {
        // A clear can retract a node after the read of its id.
        let node = match tx.get_node(*id) {
            Err(error) if error.kind() == DbErrorKind::NotFound => continue,
            other => other?,
        };
        let scope = text(&node, "scope").unwrap_or_default();
        let Some(memory) = memory_scope(&scope) else {
            continue;
        };
        if !known.contains_key(memory) {
            known.insert(memory.to_owned(), Arc::new(needles(tx, memory)?));
        }
        let body = Text::new(&text(&node, "text").unwrap_or_default());
        if let Some(needles) = known.get(memory) {
            let names = matches(needles, &body);
            if !names.is_empty() {
                found.push((*id, names));
            }
        }
    }
    Ok((found, known))
}

impl AletheiaStores {
    /// Links each fact that names entities and has no `SUBJECT` edge, the
    /// ended facts too. Then, once for the directory, it links the mentions
    /// of each episode. Returns how many facts it linked. A second call
    /// links nothing.
    ///
    /// It reads in pages and writes at most a few hundred nodes at a time,
    /// each write with the write lock. So it never blocks the memory for
    /// long.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot read or write.
    pub async fn link_entities(&self) -> Result<usize, AgentError> {
        let (facts, episodes, marker) = self
            .db
            .read(|tx| {
                let marker = find_one(tx, META, "kind", META)?.map_or(0, |m| int(&m, ENTITIES));
                Ok((
                    tx.find(FACT, "kind", &Value::from(FACT))?,
                    tx.find(EPISODE, "kind", &Value::from(EPISODE))?,
                    marker,
                ))
            })
            .await
            .map_err(|e| agent(&e))?;
        let mut linked = 0;
        for chunk in paged(self, &facts, unlinked).await?.chunks(LINKS_PER_WRITE) {
            let chunk = chunk.to_vec();
            let _writer = self.writer.lock().await;
            linked += self
                .db
                .write(move |tx| {
                    let mut linked = 0;
                    let mut made = Made::default();
                    for id in chunk {
                        let Some(node) = still_there(tx, id)? else {
                            continue;
                        };
                        let (Some(scope), Some(entry)) =
                            (text(&node, "scope"), text(&node, "text"))
                        else {
                            continue;
                        };
                        if tx.out(id, SUBJECT)?.is_empty()
                            && link_fact(tx, &scope, id, &entry, &mut made)?
                        {
                            linked += 1;
                        }
                    }
                    Ok(linked)
                })
                .await
                .map_err(|e| agent(&e))?;
        }
        if marker >= ENTITIES_VERSION {
            return Ok(linked);
        }
        // The entities of each memory, read once for the pass. An entity
        // that a write makes during the pass links its recent episodes
        // itself.
        let mut by_scope = ByScope::new();
        for chunk in paged(self, &episodes, unmentioned)
            .await?
            .chunks(LINKS_PER_WRITE)
        {
            // The text search reads with no lock. Only the writes of the
            // edges hold the write lock.
            let (chunk, known) = (chunk.to_vec(), by_scope.clone());
            let (found, known) = self
                .db
                .read(move |tx| mentions_of(tx, &chunk, known))
                .await
                .map_err(|e| agent(&e))?;
            by_scope = known;
            let _writer = self.writer.lock().await;
            let skipped = self
                .db
                .write(move |tx| link_found(tx, found))
                .await
                .map_err(|e| agent(&e))?;
            // A clear retracted an entity. The next chunk reads the entities
            // again.
            if skipped {
                by_scope.clear();
            }
        }
        let _writer = self.writer.lock().await;
        self.db
            .write(|tx| super::set_marker(tx, ENTITIES_VERSION))
            .await
            .map_err(|e| agent(&e))?;
        Ok(linked)
    }

    /// Records that the names `a` and `b` of `scope` are one thing: a
    /// `SAME_AS` edge from the entity of `a` to the entity of `b`. Only the
    /// owner asks for it. [`unmerge_entity`](Self::unmerge_entity) undoes
    /// it.
    ///
    /// # Errors
    ///
    /// Returns a `Tool` error when a name has no entity in `scope`, when
    /// both are one entity already, or when the group would hold more than
    /// [`MAX_GROUP`] entities. Returns an error when the store fails.
    pub async fn merge_entities(
        &self,
        scope: &MemoryScope,
        a: &str,
        b: &str,
    ) -> Result<(), AgentError> {
        let _writer = self.writer.lock().await;
        let (scope, a, b) = (
            scope.as_str().to_owned(),
            a.trim().to_owned(),
            b.trim().to_owned(),
        );
        let (found_a, found_b) = {
            let (a, b) = (a.clone(), b.clone());
            self.db
                .read(move |tx| Ok((lookup(tx, &scope, &a)?, lookup(tx, &scope, &b)?)))
                .await
                .map_err(|e| agent(&e))?
        };
        let Some((from, group_a)) = found_a else {
            return Err(refuse(format!("no entity is named {a:?} in this memory")));
        };
        let Some((to, group_b)) = found_b else {
            return Err(refuse(format!("no entity is named {b:?} in this memory")));
        };
        if group_a.contains(&to) {
            return Err(refuse(format!("{a:?} and {b:?} are one entity already")));
        }
        if group_a.len() + group_b.len() > MAX_GROUP {
            return Err(refuse(format!(
                "a merge group holds at most {MAX_GROUP} entities: unmerge one first"
            )));
        }
        let at_ms = now_ms();
        self.db
            .write(move |tx| {
                let mut map = Map::new();
                map.insert("by".to_owned(), Value::from("owner"));
                map.insert("at_ms".to_owned(), Value::from(at_ms));
                tx.create_edge(from, to, SAME_AS, &map).map(drop)
            })
            .await
            .map_err(|e| agent(&e))
    }

    /// Ends each `SAME_AS` edge of the entity of `name` in `scope`. Returns
    /// how many it ended. The history keeps them.
    ///
    /// # Errors
    ///
    /// Returns a `Tool` error when the name has no entity in `scope`.
    /// Returns an error when the store fails.
    pub async fn unmerge_entity(
        &self,
        scope: &MemoryScope,
        name: &str,
    ) -> Result<usize, AgentError> {
        let _writer = self.writer.lock().await;
        let (scope, name) = (scope.as_str().to_owned(), name.trim().to_owned());
        let found = {
            let name = name.clone();
            self.db
                .read(move |tx| lookup(tx, &scope, &name))
                .await
                .map_err(|e| agent(&e))?
        };
        let Some((id, _)) = found else {
            return Err(refuse(format!(
                "no entity is named {name:?} in this memory"
            )));
        };
        self.db
            .write(move |tx| {
                let mut edges: Vec<u64> = tx
                    .outgoing(id, Some(SAME_AS))?
                    .iter()
                    .chain(tx.incoming(id, Some(SAME_AS))?.iter())
                    .map(|e| e.id)
                    .collect();
                edges.sort_unstable();
                edges.dedup();
                if edges.is_empty() {
                    return Ok(0);
                }
                let at = now()?;
                for edge in &edges {
                    tx.retract_edge(*edge, at)?;
                }
                touch_meta(tx)?;
                Ok(edges.len())
            })
            .await
            .map_err(|e| agent(&e))
    }

    /// `hits` of the vectors, best first, with at most a third of `limit`
    /// hits of the entity graph in place of the last ones. A hit of the
    /// vectors keeps its own score. Returns at most `limit` hits.
    pub(super) async fn expand(
        &self,
        hits: Vec<(u64, Recalled)>,
        recall: &Recall,
        kinds: &[RecallKind],
        limit: usize,
    ) -> Result<Vec<(u64, Recalled)>, AgentError> {
        let shown: Vec<(u64, Recalled)> = hits.into_iter().take(limit).collect();
        let seeds: Vec<Seed> = shown
            .iter()
            .filter(|(_, hit)| hit.kind == RecallKind::Fact)
            .take(MAX_SEEDS)
            .map(|(id, hit)| (*id, permille(hit.score), hit.text.clone()))
            .collect();
        if seeds.is_empty() {
            return Ok(shown);
        }
        let known: HashSet<u64> = shown.iter().map(|(id, _)| *id).collect();
        let (recall, kinds) = (recall.clone(), kinds.to_vec());
        let graph = self
            .db
            .read(move |tx| reach(tx, &seeds, &known, &recall, &kinds))
            .await
            .map_err(|e| agent(&e))?;
        Ok(place(shown, graph, limit))
    }
}

/// The hits of a recall: the vector hits `shown`, best first, with hits of
/// the entity graph `graph`, best first, in place of the last ones. The
/// graph takes at most a third of the `limit` places, and never the place
/// of the best vector hit. A graph hit cites its seed, so it takes a place
/// only when its seed keeps one. The most graph hits that fit take the
/// places.
pub(super) fn place(
    mut shown: Vec<(u64, Recalled)>,
    graph: Vec<(u64, Recalled)>,
    limit: usize,
) -> Vec<(u64, Recalled)> {
    shown.truncate(limit);
    let mut room = limit.div_ceil(3).min(limit.saturating_sub(1));
    let fits = loop {
        let kept: HashSet<&str> = shown
            .iter()
            .take(limit.saturating_sub(room))
            .map(|(_, hit)| hit.text.as_str())
            .collect();
        let fits: Vec<usize> = graph
            .iter()
            .enumerate()
            .filter(|(_, (_, hit))| {
                hit.via
                    .as_ref()
                    .is_some_and(|via| kept.contains(via.seed.as_str()))
            })
            .map(|(at, _)| at)
            .take(room)
            .collect();
        if fits.len() == room {
            break fits;
        }
        room -= 1;
    };
    shown.truncate(limit.saturating_sub(fits.len()));
    let mut graph: Vec<Option<(u64, Recalled)>> = graph.into_iter().map(Some).collect();
    shown.extend(fits.iter().filter_map(|&at| graph[at].take()));
    shown.sort_by(|(_, a), (_, b)| b.score.total_cmp(&a.score));
    shown
}
