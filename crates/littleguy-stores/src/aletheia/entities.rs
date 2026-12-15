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

use autumn_harvest_agent::memory::MemoryScope;
use autumn_harvest_agent::{AgentError, ErrorKind};
use autumn_plugin_aletheiadb::{
    AletheiaDbError, EdgeView, ErrorKind as DbErrorKind, ReadTx, WriteTx,
};
use littleguy_core::entity::{Needle, Text, episode_ids, hop_score, key, triple, weigh};
use serde_json::{Map, Value};

use super::edges::{episodes_of, link, paged, touch_meta};
use super::graph::{
    ENTITIES, ENTITY, EPISODE, FACT, MENTIONS, META, OBJECT, Reads, SAME_AS, SUBJECT, find_all,
    find_one, flag, int, join, props, text,
};
use super::recall::{Recall, RecallKind, Recalled, Via, keep};
use super::{AletheiaStores, agent, now, now_ms, put_version};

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

/// The entity of `name` in `scope`: the one with its key, or a new one. A
/// clean fact makes an outside entity clean. An entity changes only then.
fn entity(
    tx: &mut WriteTx<'_>,
    scope: &str,
    name: &str,
    key: &str,
    outside: bool,
) -> Result<u64, AletheiaDbError> {
    let eid = join(&[scope, key]);
    if let Some(node) = find_one(tx, ENTITY, "eid", &eid)? {
        if !outside && flag(&node, "outside") {
            let mut clean = Map::new();
            clean.insert("outside".to_owned(), Value::Bool(false));
            tx.update_node(node.id, &clean)?;
        }
        return Ok(node.id);
    }
    tx.create_node(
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
    )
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

/// Links the fact `fact` of `scope` to its entities. Then it links each
/// episode of its list to each entity of the fact that the episode names.
/// Returns whether the fact names entities.
pub(super) fn link_fact(
    tx: &mut WriteTx<'_>,
    scope: &str,
    fact: u64,
    entry: &str,
) -> Result<bool, AletheiaDbError> {
    let Some(triple) = triple(entry) else {
        return Ok(false);
    };
    let Some(subject_key) = key(&triple.subject) else {
        return Ok(false);
    };
    let outside = triple.outside;
    let subject = entity(tx, scope, &triple.subject, &subject_key, outside)?;
    marked(tx, fact, subject, SUBJECT, outside)?;
    let mut named = vec![(subject, Needle::new(&triple.subject, &subject_key))];
    for object in &triple.objects {
        // A fact about itself names its entity once.
        let Some(object_key) = key(object).filter(|k| *k != subject_key) else {
            continue;
        };
        let id = entity(tx, scope, object, &object_key, outside)?;
        marked(tx, fact, id, OBJECT, outside)?;
        named.push((id, Needle::new(object, &object_key)));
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
            let mut held: Vec<u64> = tx
                .out(episode, MENTIONS)?
                .iter()
                .map(|e| e.target)
                .collect();
            for (id, needle) in &named {
                if held.len() >= MAX_MENTIONS {
                    break;
                }
                if !held.contains(id) && needle.as_ref().is_some_and(|n| n.in_text(&body)) {
                    link(tx, episode, *id, MENTIONS)?;
                    held.push(*id);
                }
            }
        }
    }
    Ok(true)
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

/// Links the episode `episode` to each entity of `needles` that `body`
/// names. The episode keeps at most [`MAX_MENTIONS`] mentions, and an
/// entity that it mentions already gets no second edge.
pub(super) fn link_mentions(
    tx: &mut WriteTx<'_>,
    needles: &[(u64, Needle)],
    episode: u64,
    body: &str,
) -> Result<(), AletheiaDbError> {
    let body = Text::new(body);
    let mut held: Vec<u64> = tx
        .out(episode, MENTIONS)?
        .iter()
        .map(|e| e.target)
        .collect();
    for (id, needle) in needles {
        if held.len() >= MAX_MENTIONS {
            break;
        }
        if !held.contains(id) && needle.in_text(&body) {
            link(tx, episode, *id, MENTIONS)?;
            held.push(*id);
        }
    }
    Ok(())
}

/// Links a new episode of the log of `scope` to the entities that its
/// text names. `cache` keeps the entities of the memory for the rest of
/// the write, so a write reads them once.
pub(super) fn mention_new(
    tx: &mut WriteTx<'_>,
    scope: &str,
    cache: &mut Option<Vec<(u64, Needle)>>,
    episode: u64,
    body: &str,
) -> Result<(), AletheiaDbError> {
    let Some(memory) = memory_scope(scope) else {
        return Ok(());
    };
    if cache.is_none() {
        *cache = Some(needles(tx, memory)?);
    }
    cache
        .as_deref()
        .map_or(Ok(()), |found| link_mentions(tx, found, episode, body))
}

/// Records the mention layout `version` in the `Meta` node. It writes
/// nothing when the node records `version` already.
pub fn set_marker(tx: &mut WriteTx<'_>, version: i64) -> Result<(), AletheiaDbError> {
    if let Some(meta) = find_one(tx, META, "kind", META)?
        && int(&meta, ENTITIES) != version
    {
        put_version(
            tx,
            META,
            "",
            Some(&meta),
            vec![(ENTITIES, Value::from(version))],
            now()?,
        )?;
    }
    Ok(())
}

/// The facts of `ids` that name entities and have no `SUBJECT` edge.
fn unlinked(tx: &ReadTx<'_>, ids: &[u64], out: &mut Vec<u64>) -> Result<(), AletheiaDbError> {
    for id in ids {
        let Some(entry) = text(&tx.node(*id)?, "text") else {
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
fn unmentioned(tx: &ReadTx<'_>, ids: &[u64], out: &mut Vec<u64>) -> Result<(), AletheiaDbError> {
    for id in ids {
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
/// other path gave it more.
fn offer(
    tx: &ReadTx<'_>,
    best: &mut BTreeMap<u64, Recalled>,
    (id, score): (u64, u16),
    recall: &Recall,
    kinds: &[RecallKind],
    via: Via,
) -> Result<(), AletheiaDbError> {
    let score = f32::from(score) / 1000.0;
    if score <= 0.0 || best.get(&id).is_some_and(|hit| hit.score >= score) {
        return Ok(());
    }
    if let Some(mut hit) = keep(&tx.node(id)?, score, recall.window, recall, kinds) {
        hit.via = Some(via);
        best.insert(id, hit);
    }
    Ok(())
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
                let mut naming = tx.inward(member, SUBJECT)?;
                naming.extend(tx.inward(member, OBJECT)?);
                let degree = u32::try_from(naming.len()).unwrap_or(u32::MAX);
                naming.sort_by_key(|e| std::cmp::Reverse(e.source));
                naming.dedup_by_key(|e| e.source);
                let fact_score = weigh(hop_score(*score, 1), degree);
                for edge in naming
                    .iter()
                    .filter(|e| !known.contains(&e.source))
                    .take(MAX_NEIGHBOURS)
                {
                    let via = Via {
                        entity: name.clone(),
                        seed: seed_text.clone(),
                        outside: outside_of(edge),
                    };
                    offer(tx, &mut best, (edge.source, fact_score), recall, kinds, via)?;
                }
                let mut mentions = tx.inward(member, MENTIONS)?;
                mentions.sort_by_key(|e| std::cmp::Reverse(e.source));
                let episode_score = weigh(hop_score(*score, 2), degree);
                for edge in mentions
                    .iter()
                    .filter(|e| !known.contains(&e.source))
                    .take(MAX_NEIGHBOURS)
                {
                    let via = Via {
                        entity: name.clone(),
                        seed: seed_text.clone(),
                        outside: false,
                    };
                    offer(
                        tx,
                        &mut best,
                        (edge.source, episode_score),
                        recall,
                        kinds,
                        via,
                    )?;
                }
            }
        }
    }
    let mut hits: Vec<(u64, Recalled)> = best.into_iter().collect();
    hits.sort_by(|(a, x), (b, y)| y.score.total_cmp(&x.score).then(a.cmp(b)));
    Ok(hits)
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
                    for id in chunk {
                        let Some(node) = still_there(tx, id)? else {
                            continue;
                        };
                        let (Some(scope), Some(entry)) =
                            (text(&node, "scope"), text(&node, "text"))
                        else {
                            continue;
                        };
                        if tx.out(id, SUBJECT)?.is_empty() && link_fact(tx, &scope, id, &entry)? {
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
        for chunk in paged(self, &episodes, unmentioned)
            .await?
            .chunks(LINKS_PER_WRITE)
        {
            let chunk = chunk.to_vec();
            let _writer = self.writer.lock().await;
            self.db
                .write(move |tx| {
                    let mut by_scope: HashMap<String, Vec<(u64, Needle)>> = HashMap::new();
                    for id in chunk {
                        let Some(node) = still_there(tx, id)? else {
                            continue;
                        };
                        let scope = text(&node, "scope").unwrap_or_default();
                        let Some(memory) = memory_scope(&scope) else {
                            continue;
                        };
                        if !by_scope.contains_key(memory) {
                            let found = needles(tx, memory)?;
                            by_scope.insert(memory.to_owned(), found);
                        }
                        let body = text(&node, "text").unwrap_or_default();
                        if let Some(found) = by_scope.get(memory) {
                            link_mentions(tx, found, id, &body)?;
                        }
                    }
                    Ok(())
                })
                .await
                .map_err(|e| agent(&e))?;
        }
        let _writer = self.writer.lock().await;
        self.db
            .write(|tx| set_marker(tx, ENTITIES_VERSION))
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
        let mut shown: Vec<(u64, Recalled)> = hits.into_iter().take(limit).collect();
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
        let mut graph = self
            .db
            .read(move |tx| reach(tx, &seeds, &known, &recall, &kinds))
            .await
            .map_err(|e| agent(&e))?;
        graph.truncate(limit.div_ceil(3));
        shown.truncate(limit.saturating_sub(graph.len()));
        shown.extend(graph);
        shown.sort_by(|(_, a), (_, b)| b.score.total_cmp(&a.score));
        Ok(shown)
    }
}
