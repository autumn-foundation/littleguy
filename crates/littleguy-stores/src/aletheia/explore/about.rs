//! `about`: the facts and episodes of one entity, through the hybrid query
//! of AletheiaDB.
//!
//! The name finds its entity and its `SAME_AS` group in the facts scope
//! (ADR `memory-is-an-entity-graph`). Each role reads the nodes that point
//! at the group: the facts that name it as subject (`SUBJECT`) or as
//! object (`OBJECT`), and the episodes that mention it (`MENTIONS`). With a
//! topic, one hybrid query for each role filters by scope and ranks by
//! meaning inside the engine, and asks for more when ended facts take
//! places. With no topic, each role lists the edges of the group and reads
//! their nodes newest first, up to a cap.
//!
//! A fact of outside text names its entity through an edge marked
//! `outside`. Its row says so.

use std::cmp::Reverse;
use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

use autumn_harvest_agent::AgentError;
use autumn_plugin_aletheiadb::aletheiadb;
use autumn_plugin_aletheiadb::aletheiadb::core::id::NodeId;
use autumn_plugin_aletheiadb::aletheiadb::query::Predicate;
use autumn_plugin_aletheiadb::{AletheiaDbError, ErrorKind as DbErrorKind, ReadTx};
use littleguy_core::recall_window::Window;

use super::super::entities::{lookup_read, outside_of};
use super::super::graph::{MENTIONS, OBJECT, SUBJECT, text};
use super::super::recall::{MAX_SEARCH, keep};
use super::{AletheiaStores, Recall, RecallKind, Recalled, agent, words};

/// The most nodes that a listing with no topic reads for one role, so a
/// hub entity stays cheap. Past it, the answer says that there may be
/// more.
pub const MAX_QUERY_ROWS: usize = 5_000;

/// How long one query of the engine may run.
const QUERY_TIME: Duration = Duration::from_secs(5);

/// One `about` query.
#[derive(Debug, Clone)]
pub struct About {
    /// The scopes of the facts and the episodes. Its query, limit, kinds
    /// and time are not read.
    pub scopes: Recall,
    /// The name of the entity.
    pub entity: String,
    /// The topic to rank by, or `None` for the newest first.
    pub topic: Option<String>,
    /// The most rows.
    pub limit: usize,
}

/// How a row names the entity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// A fact with the entity as its subject.
    Subject,
    /// A fact with the entity as an object.
    Object,
    /// An episode that mentions the entity.
    Mentions,
}

impl Role {
    /// Every role, in the order a fact that holds two keeps the first.
    const ALL: [Self; 3] = [Self::Subject, Self::Object, Self::Mentions];

    /// The edge from the node of the row to the entity.
    const fn edge(self) -> &'static str {
        match self {
            Self::Subject => SUBJECT,
            Self::Object => OBJECT,
            Self::Mentions => MENTIONS,
        }
    }

    /// The kind of the node of the row.
    const fn kind(self) -> RecallKind {
        match self {
            Self::Subject | Self::Object => RecallKind::Fact,
            Self::Mentions => RecallKind::Episode,
        }
    }
}

/// One node about the entity.
#[derive(Debug, Clone, PartialEq)]
pub struct AboutRow {
    /// The fact or the episode. With a topic, its score is its closeness
    /// to the topic. With none, its score is 0.
    pub hit: Recalled,
    /// How it names the entity.
    pub role: Role,
    /// Whether outside text names the entity: each edge of the fact to the
    /// group is marked `outside`.
    pub outside: bool,
}

/// What `about` knows.
#[derive(Debug, Clone, PartialEq)]
pub enum Known {
    /// The name is no entity of the facts scope.
    NoEntity,
    /// The entity, by the name that its facts write.
    Entity {
        /// The name of the entity.
        name: String,
        /// The rows, the closest to the topic first, or the newest first.
        rows: Vec<AboutRow>,
        /// Whether more rows are past the limit.
        more: bool,
    },
}

impl AletheiaStores {
    /// The facts and episodes of the entity of `about`.
    ///
    /// # Errors
    ///
    /// Returns a `Tool` error for a name or a topic with no words. Returns
    /// an error when the embedder fails or the store cannot read. With a
    /// topic, returns an error when a node of the entity holds a vector of
    /// another size, as during a move to new embeddings. A node that waits
    /// for its vector shows only with no topic.
    pub async fn about(&self, about: &About) -> Result<Known, AgentError> {
        let entity = words(&about.entity, "entity")?;
        let topic = about
            .topic
            .as_deref()
            .map(|topic| words(topic, "topic"))
            .transpose()?;
        let scope = about.scopes.facts.as_str().to_owned();
        let found = self
            .db
            .read(move |tx| {
                let Some((id, members)) = lookup_read(tx, &scope, &entity)? else {
                    return Ok::<_, AletheiaDbError>(None);
                };
                let name = text(&tx.get_node(id)?, "name").unwrap_or(entity);
                Ok(Some((name, members)))
            })
            .await
            .map_err(|e| agent(&e))?;
        let Some((name, members)) = found else {
            return Ok(Known::NoEntity);
        };
        let vector = match &topic {
            Some(topic) => Some(self.embed_one(topic).await?),
            None => None,
        };
        let limit = about.limit;
        let mut rows = Vec::new();
        let mut seen = HashSet::new();
        let mut more = false;
        for role in Role::ALL {
            let (found, full) = self
                .role(&about.scopes, &members, role, vector.as_deref(), limit)
                .await?;
            more |= full;
            for row in found {
                if seen.insert(row.0) {
                    rows.push(row);
                }
            }
        }
        if vector.is_some() {
            rows.sort_by(|a, b| {
                b.1.hit
                    .score
                    .total_cmp(&a.1.hit.score)
                    .then_with(|| b.1.hit.at_ms.cmp(&a.1.hit.at_ms))
            });
        } else {
            rows.sort_by_key(|row| Reverse(row.1.hit.at_ms));
        }
        more |= rows.len() > limit;
        rows.truncate(limit);
        Ok(Known::Entity {
            name,
            rows: rows.into_iter().map(|(_, row)| row).collect(),
            more,
        })
    }

    /// The current rows of `role` for the group `members`, and whether the
    /// store may hold more. With `vector`, the closest come first. With no
    /// vector, the newest come first.
    async fn role(
        &self,
        scopes: &Recall,
        members: &[u64],
        role: Role,
        vector: Option<&[f32]>,
        limit: usize,
    ) -> Result<(Vec<(u64, AboutRow)>, bool), AgentError> {
        match vector {
            Some(vector) => self.ranked(scopes, members, role, vector, limit).await,
            None => self.newest(scopes, members, role, limit).await,
        }
    }

    /// The current rows of `role` closest to `vector`, through the hybrid
    /// query. It asks for more when ended versions take places, up to
    /// [`MAX_SEARCH`]. A node that waits for its vector is no row here,
    /// since the engine has nothing to rank it by.
    async fn ranked(
        &self,
        scopes: &Recall,
        members: &[u64],
        role: Role,
        vector: &[f32],
        limit: usize,
    ) -> Result<(Vec<(u64, AboutRow)>, bool), AgentError> {
        let kind = role.kind();
        let scope = match kind {
            RecallKind::Episode => scopes.episodes.as_str(),
            _ => scopes.facts.as_str(),
        };
        let mut want = (limit * 4 + 16).min(MAX_SEARCH);
        loop {
            let found = self
                .query(members, role, scope, vector.to_vec(), want)
                .await?;
            let exhausted = found.len() < want;
            // The walk starts again at each member of the group, so a node
            // that names two members comes once for each.
            let found = unique(found);
            let kept = self.current(&found, scopes, &[kind]).await?;
            if kept.len() > limit || exhausted || want >= MAX_SEARCH {
                // Past the last search, more current rows can wait.
                let more = kept.len() > limit || !exhausted;
                let ids: Vec<u64> = kept.iter().map(|(id, _, _)| *id).collect();
                let outside = self.outside(&ids, members, role).await?;
                let rows = kept
                    .into_iter()
                    .zip(outside)
                    .map(|((id, _, hit), outside)| (id, AboutRow { hit, role, outside }))
                    .collect();
                return Ok((rows, more));
            }
            want = (want * 2).min(MAX_SEARCH);
        }
    }

    /// The newest current rows of `role`, at most one past `limit`. The
    /// edges of the group are cheap to list, so this reads them all. It
    /// reads at most [`MAX_QUERY_ROWS`] of their nodes, so a hub entity
    /// stays cheap.
    async fn newest(
        &self,
        scopes: &Recall,
        members: &[u64],
        role: Role,
        limit: usize,
    ) -> Result<(Vec<(u64, AboutRow)>, bool), AgentError> {
        let kinds = [role.kind()];
        let (scopes, members) = (scopes.clone(), members.to_vec());
        self.db
            .read(move |tx: &ReadTx<'_>| {
                let mut edges = Vec::new();
                for member in &members {
                    match tx.incoming(*member, Some(role.edge())) {
                        Ok(found) => edges.extend(found),
                        // A clear can retract a member after the lookup.
                        Err(error) if error.kind() == DbErrorKind::NotFound => {}
                        Err(error) => return Err(error),
                    }
                }
                // Each write takes a larger id, so the largest source is the
                // newest node.
                edges.sort_by_key(|edge| Reverse(edge.source));
                let mut rows = Vec::new();
                let mut more = false;
                for (read, group) in edges.chunk_by(|a, b| a.source == b.source).enumerate() {
                    if rows.len() > limit || read == MAX_QUERY_ROWS {
                        more = true;
                        break;
                    }
                    let source = group[0].source;
                    let node = match tx.get_node(source) {
                        Ok(node) => node,
                        Err(error) if error.kind() == DbErrorKind::NotFound => continue,
                        Err(error) => return Err(error),
                    };
                    if let Some(hit) = keep(&node, 0.0, Window::Now, &scopes, &kinds) {
                        // An episode mentions only clean entities.
                        let outside = role != Role::Mentions && group.iter().all(outside_of);
                        rows.push((source, AboutRow { hit, role, outside }));
                    }
                }
                more |= rows.len() > limit;
                Ok::<_, AletheiaDbError>((rows, more))
            })
            .await
            .map_err(|e| agent(&e))
    }

    /// The nodes of `scope` with an edge of `role` to a member of the
    /// group, with their scores: the closest `want` to `vector`.
    async fn query(
        &self,
        members: &[u64],
        role: Role,
        scope: &str,
        vector: Vec<f32>,
        want: usize,
    ) -> Result<Vec<(u64, f32)>, AgentError> {
        let members = members.to_vec();
        let scope = scope.to_owned();
        self.db
            .with_engine("explore_about", move |engine| {
                let start = members
                    .into_iter()
                    .map(|id| NodeId::new(id).map_err(aletheiadb::Error::from))
                    .collect::<Result<Vec<_>, _>>()?;
                // The rank keeps at most `want` rows, so the query answers
                // no more. The timeout bounds the nodes that it reads.
                let query = engine
                    .query()
                    .start_from(start)
                    .traverse_in(role.edge())
                    .filter(Predicate::eq("scope", scope.as_str()))
                    .rank_by_similarity(&vector, want.max(1))
                    .with_timeout(QUERY_TIME)
                    .build();
                Ok::<_, aletheiadb::Error>(
                    engine
                        .execute_query(query)?
                        .collect_nodes_with_scores()?
                        .into_iter()
                        .map(|(node, score)| (node.id.as_u64(), score))
                        .collect(),
                )
            })
            .await
            .map_err(|e| agent(&e))
    }

    /// For each fact of `ids`, whether each of its `role` edges to the
    /// group is marked `outside`. An episode mentions only clean entities,
    /// so it is never outside.
    async fn outside(
        &self,
        ids: &[u64],
        members: &[u64],
        role: Role,
    ) -> Result<Vec<bool>, AgentError> {
        if role == Role::Mentions {
            return Ok(vec![false; ids.len()]);
        }
        let (ids, members) = (ids.to_vec(), members.to_vec());
        self.db
            .read(move |tx: &ReadTx<'_>| {
                ids.iter()
                    .map(|id| {
                        let edges = tx.outgoing(*id, Some(role.edge()))?;
                        let mut to_group = edges
                            .iter()
                            .filter(|edge| members.contains(&edge.target))
                            .peekable();
                        Ok(to_group.peek().is_some() && to_group.all(outside_of))
                    })
                    .collect::<Result<Vec<bool>, AletheiaDbError>>()
            })
            .await
            .map_err(|e| agent(&e))
    }
}

/// Each id of `found` once, with its best score, in the order of the best
/// score.
pub(super) fn unique(found: Vec<(u64, f32)>) -> Vec<(u64, f32)> {
    let mut best: BTreeMap<u64, f32> = BTreeMap::new();
    for (id, score) in found {
        let at = best.entry(id).or_insert(score);
        *at = at.max(score);
    }
    let mut found: Vec<(u64, f32)> = best.into_iter().collect();
    found.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    found
}
