//! `related`: the entities that share neighbours with one entity, but no
//! fact, through Prophet on a copy (ADR `related-through-shared-entities`).
//!
//! In the store a fact points at its entities: `SUBJECT` and `OBJECT`. Two
//! entities never link to each other, so Prophet on the store would rank
//! the entities that already share a fact. The view copies the entity
//! graph that the current facts draw instead: one node for each `SAME_AS`
//! group, and one edge for each pair that a current fact names as subject
//! and object. On that copy two hops are two facts, and Prophet ranks the
//! pairs with no fact between them by the neighbours they share
//! (Adamic-Adar).
//!
//! The copy holds the ego graph of the entity: the entity, the entities
//! that share a fact with it, and theirs. That is all that Prophet reads
//! for one entity. A neighbour with more than [`MAX_DEGREE`] neighbours of
//! its own is a hub: it links almost everything, so the copy does not go
//! past it, and the answer names it. A candidate that is a hub does not
//! show either.
//!
//! Only clean facts count. A fact with an edge of outside text draws no
//! edge, and an entity that only outside text names does not show. The
//! copy carries no vectors, so the score is Adamic-Adar alone, and it is
//! not a probability.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use autumn_harvest_agent::AgentError;
use autumn_plugin_aletheiadb::aletheiadb::experimental::prophet::Prophet;
use autumn_plugin_aletheiadb::aletheiadb::{NodeId, PropertyMap};
use autumn_plugin_aletheiadb::{AletheiaDbError, EdgeView, ErrorKind as DbErrorKind, ReadTx};
use littleguy_core::explore::{hub, pair_key, related_shown, thousandths};
use littleguy_core::recall_window::Window;

use super::super::entities::{group, lookup, outside_of};
use super::super::graph::{ENTITY, OBJECT, SUBJECT, flag, text};
use super::super::projection::{Link, Row};
use super::super::recall::keep;
use super::{AletheiaStores, Recall, RecallKind, Recalled, agent, words};

/// The most neighbours of an entity that the copy goes past. Adamic-Adar
/// weighs a shared neighbour of degree `d` by `1 / ln(d)`, so a hub past
/// this cap adds less than 0.25 to a score.
pub const MAX_DEGREE: u64 = 64;

/// The most entities in one copy. Past it the call is refused whole.
pub const MAX_ENTITIES: usize = 2_000;

/// The most shared neighbours that a row names.
pub const MAX_VIA: usize = 3;

/// The most hubs that an answer names.
pub const MAX_HUBS: usize = 5;

/// The label of an edge of the copy.
const LINKED: &str = "LINKED";

/// How to ask `related` for less.
const HINT: &str = "ask about an entity with fewer facts";

/// One `related` query.
#[derive(Debug, Clone)]
pub struct Related {
    /// The scope of the facts. Its query, limit, kinds and time are not
    /// read.
    pub scopes: Recall,
    /// The name of the entity.
    pub entity: String,
    /// The most rows.
    pub limit: usize,
}

/// An entity that shares neighbours with the entity of the call, but no
/// fact.
#[derive(Debug, Clone, PartialEq)]
pub struct RelatedRow {
    /// The name of the entity.
    pub name: String,
    /// The Prophet score: the sum of `1 / ln(degree)` over the shared
    /// neighbours. Not a probability.
    pub strength: f64,
    /// How many neighbours the two share.
    pub shared: usize,
    /// The names of the shared neighbours, the rarest first, at most
    /// [`MAX_VIA`].
    pub via: Vec<String>,
    /// A current fact from the entity of the call to the first shared
    /// neighbour, and one from that neighbour to this entity.
    pub bridges: Vec<Recalled>,
}

/// The answer of `related`.
#[derive(Debug, Clone, PartialEq)]
pub enum Relation {
    /// No clean entity has the name.
    NoEntity,
    /// The entity, and the entities related to it.
    Entity {
        /// The name of the entity.
        name: String,
        /// The related entities, the strongest first.
        rows: Vec<RelatedRow>,
        /// Whether more rows pass the limit.
        more: bool,
        /// How many entities share a current fact with it.
        linked: usize,
        /// The hubs that the copy does not go past, or that a candidate
        /// was: at most [`MAX_HUBS`] names.
        hubs: Vec<String>,
        /// How many hubs there were.
        hub_count: usize,
    },
}

/// The current clean facts of one group, read once.
#[derive(Debug, Default, Clone)]
struct Links {
    /// Each group that a fact names as subject while this group is an
    /// object, or as object while this group is the subject: the newest
    /// such fact, with its id.
    neighbours: BTreeMap<u64, (u64, Recalled)>,
    /// Each group that shares a current clean fact with this one, the
    /// other objects of a list fact included.
    linked: BTreeSet<u64>,
}

/// The groups of the entities that a read met: the clean representative
/// of each entity, or `None` when no member is clean.
type Groups = HashMap<u64, Option<u64>>;

/// The representative of the group of `id`: its smallest clean member, or
/// `None`. A clear can retract an entity, so a missing one has none.
fn representative(
    tx: &ReadTx<'_>,
    id: u64,
    groups: &mut Groups,
) -> Result<Option<u64>, AletheiaDbError> {
    if let Some(found) = groups.get(&id) {
        return Ok(*found);
    }
    let members = match group(tx, id) {
        Ok(members) => members,
        Err(error) if error.kind() == DbErrorKind::NotFound => vec![],
        Err(error) => return Err(error),
    };
    let mut clean = None;
    for member in &members {
        match tx.get_node(*member) {
            Ok(node) if node.label == ENTITY && !flag(&node, "outside") => {
                clean = Some(*member);
                break;
            }
            Ok(_) => {}
            Err(error) if error.kind() == DbErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    for member in members {
        groups.insert(member, clean);
    }
    groups.insert(id, clean);
    Ok(clean)
}

/// The edges of `label` into `id`, or none when a clear retracted it.
fn into(tx: &ReadTx<'_>, id: u64, label: &str) -> Result<Vec<EdgeView>, AletheiaDbError> {
    match tx.incoming(id, Some(label)) {
        Err(error) if error.kind() == DbErrorKind::NotFound => Ok(Vec::new()),
        other => other,
    }
}

/// The current clean facts of the group of `rep`, in `scopes`. With
/// `stop`, the read stops once more than `stop` neighbours show: a hub
/// needs no more.
fn links(
    tx: &ReadTx<'_>,
    scopes: &Recall,
    rep: u64,
    stop: Option<u64>,
    groups: &mut Groups,
) -> Result<Links, AletheiaDbError> {
    let members = group(tx, rep)?;
    let mut facts: BTreeMap<u64, bool> = BTreeMap::new();
    for member in &members {
        for edge in into(tx, *member, SUBJECT)? {
            facts.insert(edge.source, true);
        }
        for edge in into(tx, *member, OBJECT)? {
            facts.entry(edge.source).or_insert(false);
        }
    }
    let mut found = Links::default();
    // The newest fact first, so each neighbour keeps its newest fact.
    for (fact, subject) in facts.into_iter().rev() {
        if stop.is_some_and(|stop| hub(found.neighbours.len() as u64, stop)) {
            break;
        }
        let node = match tx.get_node(fact) {
            Ok(node) => node,
            Err(error) if error.kind() == DbErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        let Some(hit) = keep(&node, 0.0, Window::Now, scopes, &[RecallKind::Fact]) else {
            continue;
        };
        let subjects = tx.outgoing(fact, Some(SUBJECT))?;
        let objects = tx.outgoing(fact, Some(OBJECT))?;
        if subjects.iter().chain(&objects).any(outside_of) {
            continue;
        }
        let mut subject_reps = Vec::new();
        for edge in &subjects {
            subject_reps.extend(representative(tx, edge.target, groups)?);
        }
        let mut object_reps = Vec::new();
        for edge in &objects {
            object_reps.extend(representative(tx, edge.target, groups)?);
        }
        let own = groups.get(&rep).copied().flatten().unwrap_or(rep);
        // The group is the subject when a member is: its neighbours are
        // the objects. As an object, its neighbour is the subject. The
        // other objects of a list share the fact, but no edge.
        let across = if subject && subject_reps.contains(&own) {
            &object_reps
        } else {
            &subject_reps
        };
        for other in across.iter().filter(|other| **other != own) {
            found
                .neighbours
                .entry(*other)
                .or_insert_with(|| (fact, hit.clone()));
        }
        found.linked.extend(
            subject_reps
                .iter()
                .chain(&object_reps)
                .filter(|other| **other != own),
        );
    }
    Ok(found)
}

/// What the first read gives: the entity, the copy to build, and what the
/// answer needs from the read.
#[derive(Debug, Default)]
struct Ego {
    rep: u64,
    name: String,
    /// The neighbours of the entity.
    first: Links,
    /// The neighbours of each neighbour that is no hub.
    second: BTreeMap<u64, Links>,
    /// The neighbours that are hubs.
    hubs: BTreeSet<u64>,
}

impl Ego {
    /// The rows and the links of the copy. Each pair is one edge.
    fn copy(&self) -> (Vec<Row>, Vec<Link>) {
        let mut nodes = BTreeSet::from([self.rep]);
        let mut pairs = BTreeSet::new();
        for near in self.first.neighbours.keys() {
            nodes.insert(*near);
            pairs.insert(pair_key(self.rep, *near));
        }
        for (near, links) in &self.second {
            for far in links.neighbours.keys() {
                nodes.insert(*far);
                pairs.insert(pair_key(*near, *far));
            }
        }
        let rows = nodes
            .into_iter()
            .map(|id| Row {
                id,
                label: ENTITY.to_owned(),
                properties: PropertyMap::new(),
            })
            .collect();
        let links = pairs
            .into_iter()
            .map(|(source, target)| Link {
                source,
                target,
                label: LINKED.to_owned(),
            })
            .collect();
        (rows, links)
    }

    /// The neighbours of the entity that `candidate` shares, the rarest
    /// first.
    fn shared(&self, candidate: u64) -> Vec<u64> {
        let mut shared: Vec<(usize, u64)> = self
            .second
            .iter()
            .filter(|(_, links)| links.neighbours.contains_key(&candidate))
            .map(|(near, links)| (links.neighbours.len(), *near))
            .collect();
        shared.sort_unstable();
        shared.into_iter().map(|(_, near)| near).collect()
    }
}

/// The name of the entity `id`, or its id when a clear retracted it.
fn name_of(tx: &ReadTx<'_>, id: u64) -> Result<String, AletheiaDbError> {
    match tx.get_node(id) {
        Ok(node) => Ok(text(&node, "name").unwrap_or_else(|| id.to_string())),
        Err(error) if error.kind() == DbErrorKind::NotFound => Ok(id.to_string()),
        Err(error) => Err(error),
    }
}

/// The fact `id` as it is now, or `None` when it ended or went.
fn current_fact(
    tx: &ReadTx<'_>,
    id: u64,
    scopes: &Recall,
) -> Result<Option<Recalled>, AletheiaDbError> {
    match tx.get_node(id) {
        Ok(node) => Ok(keep(&node, 0.0, Window::Now, scopes, &[RecallKind::Fact])),
        Err(error) if error.kind() == DbErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// The candidates of Prophet, the strongest first: by the score in
/// thousandths, then by the shared neighbours, then by the smaller id. Two
/// scores that differ in their last bits sort as one, so the order is the
/// same on each call.
fn rank(found: &mut [(u64, f64, usize)]) {
    found.sort_by(|a, b| {
        thousandths(b.1)
            .cmp(&thousandths(a.1))
            .then_with(|| b.2.cmp(&a.2))
            .then_with(|| a.0.cmp(&b.0))
    });
}

impl AletheiaStores {
    /// The entities that share neighbours with the entity of `related`,
    /// but no current fact, the strongest first.
    ///
    /// # Errors
    ///
    /// Returns a `Tool` error for a name with no words. Returns a
    /// `Refused` error when the copy would hold more than
    /// [`MAX_ENTITIES`], and an error when the store cannot read or the
    /// engine fails.
    pub async fn related(&self, related: &Related) -> Result<Relation, AgentError> {
        let entity = words(&related.entity, "entity")?;
        let scopes = related.scopes.clone();
        let ego = self
            .db
            .read(move |tx| {
                let scope = scopes.facts.as_str().to_owned();
                let Some((id, _)) = lookup(tx, &scope, &entity)? else {
                    return Ok::<_, AletheiaDbError>(None);
                };
                let mut groups = Groups::new();
                let Some(rep) = representative(tx, id, &mut groups)? else {
                    return Ok(None);
                };
                let first = links(tx, &scopes, rep, None, &mut groups)?;
                let mut ego = Ego {
                    rep,
                    name: name_of(tx, rep)?,
                    ..Ego::default()
                };
                for near in first.neighbours.keys() {
                    let second = links(tx, &scopes, *near, Some(MAX_DEGREE), &mut groups)?;
                    if hub(second.neighbours.len() as u64, MAX_DEGREE) {
                        ego.hubs.insert(*near);
                    } else {
                        ego.second.insert(*near, second);
                    }
                }
                ego.first = first;
                Ok(Some(ego))
            })
            .await
            .map_err(|e| agent(&e))?;
        let Some(ego) = ego else {
            return Ok(Relation::NoEntity);
        };
        let (rows, links) = ego.copy();
        let target = ego.rep;
        let found = self
            .with_copy(rows, links, MAX_ENTITIES, HINT, move |copy| {
                let Some(at) = copy.copied(target) else {
                    return Ok(Vec::new());
                };
                // A name with no vectors makes the score Adamic-Adar alone.
                let found = Prophet::new(copy.db())
                    .with_property("none")
                    .predict_links(at, usize::MAX)?;
                Ok(found
                    .into_iter()
                    .filter_map(|(id, score): (NodeId, f32)| {
                        Some((copy.real(id)?, f64::from(score)))
                    })
                    .collect::<Vec<_>>())
            })
            .await?;
        let mut found: Vec<(u64, f64, usize)> = found
            .into_iter()
            .map(|(id, score)| (id, score, ego.shared(id).len()))
            .collect();
        rank(&mut found);
        let scopes = related.scopes.clone();
        let limit = related.limit;
        self.db
            .read(move |tx| answer(tx, &ego, &found, &scopes, limit))
            .await
            .map_err(|e| agent(&e))
    }
}

/// The answer from the ranked candidates `found`, checked against the
/// store as it is now: a fact written while the copy ran can link a
/// candidate, and a candidate can be a hub.
fn answer(
    tx: &ReadTx<'_>,
    ego: &Ego,
    found: &[(u64, f64, usize)],
    scopes: &Recall,
    limit: usize,
) -> Result<Relation, AletheiaDbError> {
    let mut groups = Groups::new();
    let now = links(tx, scopes, ego.rep, None, &mut groups)?;
    let mut hubs = ego.hubs.clone();
    let mut rows = Vec::new();
    let mut more = false;
    for (candidate, strength, shared) in found {
        if representative(tx, *candidate, &mut groups)? != Some(*candidate) {
            continue;
        }
        let degree = links(tx, scopes, *candidate, Some(MAX_DEGREE), &mut groups)?
            .neighbours
            .len() as u64;
        let linked = now.linked.contains(candidate);
        if !related_shown(ego.rep, *candidate, linked, degree, MAX_DEGREE) {
            if hub(degree, MAX_DEGREE) {
                hubs.insert(*candidate);
            }
            continue;
        }
        if rows.len() == limit {
            more = true;
            break;
        }
        let via = ego.shared(*candidate);
        let mut bridges = Vec::new();
        if let Some(near) = via.first() {
            if let Some((_, hit)) = now.neighbours.get(near) {
                bridges.push(hit.clone());
            }
            let far = ego
                .second
                .get(near)
                .and_then(|links| links.neighbours.get(candidate));
            // The fact can end while the copy runs.
            if let Some((id, _)) = far
                && let Some(hit) = current_fact(tx, *id, scopes)?
            {
                bridges.push(hit);
            }
        }
        rows.push(RelatedRow {
            name: name_of(tx, *candidate)?,
            strength: *strength,
            shared: *shared,
            via: via
                .iter()
                .take(MAX_VIA)
                .map(|near| name_of(tx, *near))
                .collect::<Result<_, _>>()?,
            bridges,
        });
    }
    let hub_count = hubs.len();
    Ok(Relation::Entity {
        name: ego.name.clone(),
        rows,
        more,
        linked: now.linked.len(),
        hubs: hubs
            .iter()
            .take(MAX_HUBS)
            .map(|id| name_of(tx, *id))
            .collect::<Result<_, _>>()?,
        hub_count,
    })
}

#[cfg(test)]
mod tests;
