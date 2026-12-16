//! Connect: find what lies between several things the assistant knows.
//!
//! [`AletheiaStores::connect`] runs the Muse engine of AletheiaDB, from its
//! `semantic-reasoning` cohort. Each topic first finds its closest current
//! fact or episode, a seed. Muse takes the centroid of the seed embeddings
//! and lists the nodes nearest to it. The store keeps the current nodes of
//! the right scopes, so a bridge is a fact or an episode that sits between
//! the topics in meaning.
//!
//! The call only reads. Luna and the other engines of the cohort write new
//! nodes and edges, and a memory write must go through the engine rules, so
//! the store does not use them.

use autumn_harvest_agent::{AgentError, ErrorKind};
use autumn_plugin_aletheiadb::aletheiadb;
use autumn_plugin_aletheiadb::aletheiadb::core::id::NodeId;
use autumn_plugin_aletheiadb::aletheiadb::experimental::muse::Muse;
use littleguy_core::recall_window::Window;

use super::graph::EMBEDDING;
use super::recall::{MAX_SEARCH, keep};
use super::{AletheiaStores, Recall, RecallKind, Recalled, agent};

/// The fewest topics of one connect.
pub const MIN_TOPICS: usize = 2;

/// The most topics of one connect.
pub const MAX_TOPICS: usize = 6;

/// The most bridges that one connect returns.
pub const MAX_BRIDGES: usize = 20;

/// One connect query.
#[derive(Debug, Clone)]
pub struct Connect {
    /// The scopes of the facts and the episodes. Its query, limit, kinds
    /// and time are not read.
    pub scopes: Recall,
    /// The topics to connect, from [`MIN_TOPICS`] to [`MAX_TOPICS`].
    pub topics: Vec<String>,
    /// The most bridges, from 1 to [`MAX_BRIDGES`].
    pub limit: usize,
}

/// What a connect found.
#[derive(Debug, Clone, PartialEq)]
pub struct Connection {
    /// The seed of each topic, in the order of the topics. `None` when the
    /// memory holds nothing current for that topic.
    pub seeds: Vec<Option<Recalled>>,
    /// The current facts and episodes nearest to the centroid of the seeds,
    /// closest first. No seed is a bridge.
    pub bridges: Vec<Recalled>,
    /// How well the centroid sits between the seeds: the mean cosine
    /// similarity of the centroid to each seed, from -1 to 1.
    pub coherence: f32,
    /// How empty the memory is around the centroid: 1 minus the score of
    /// the closest current node, seeds included. A high value means that
    /// nothing the assistant knows joins the topics yet.
    pub novelty: f32,
    /// The shortest chain of facts between each pair of topics (ADR
    /// `memory-is-an-entity-graph`). Empty without the entity graph.
    pub paths: Vec<Link>,
}

/// What joins one pair of topics in the entity graph.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    /// The first topic.
    pub from: String,
    /// The second topic.
    pub to: String,
    /// The outcome.
    pub found: Found,
}

/// The outcome of the search for a path between two topics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Found {
    /// The shortest chain of clean, current facts, first step first.
    Path(Vec<Step>),
    /// Both topics name entities, and no chain of at most
    /// 4 facts joins them.
    NoPath,
    /// A topic names no entity.
    NoEntity,
    /// Both topics name this entity, or two names that a merge joined.
    SameEntity(String),
}

/// One step of a path: a fact between two entities.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    /// The entity where the step starts.
    pub from: String,
    /// The relation of the fact.
    pub relation: String,
    /// The entity where the step ends.
    pub to: String,
    /// Whether `from` is the subject of the fact.
    pub forward: bool,
}

impl std::fmt::Display for Step {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.forward {
            write!(f, "{} -{}-> {}", self.from, self.relation, self.to)
        } else {
            write!(f, "{} <-{}- {}", self.from, self.relation, self.to)
        }
    }
}

impl Connection {
    /// The connection of topics with no seed at all.
    fn empty(topics: usize, paths: Vec<Link>) -> Self {
        Self {
            seeds: vec![None; topics],
            bridges: Vec::new(),
            coherence: 0.0,
            novelty: 1.0,
            paths,
        }
    }
}

fn refuse(message: impl Into<String>) -> AgentError {
    AgentError::new(ErrorKind::Tool, message)
}

/// The topics of `connect`, trimmed, or a `Tool` error.
fn topics(connect: &Connect) -> Result<Vec<String>, AgentError> {
    let topics: Vec<String> = connect
        .topics
        .iter()
        .map(|topic| topic.trim().to_owned())
        .collect();
    if topics.iter().any(String::is_empty) {
        return Err(refuse("each topic must hold words"));
    }
    if !(MIN_TOPICS..=MAX_TOPICS).contains(&topics.len()) {
        return Err(refuse(format!(
            "connect takes {MIN_TOPICS} to {MAX_TOPICS} topics, not {}",
            topics.len()
        )));
    }
    Ok(topics)
}

impl AletheiaStores {
    /// The facts and episodes that sit between the topics of `connect`.
    ///
    /// # Errors
    ///
    /// Returns a `Tool` error for too few or too many topics, or an empty
    /// one. Returns an error when the embedder fails or the store cannot
    /// read.
    pub async fn connect(&self, connect: &Connect) -> Result<Connection, AgentError> {
        let topics = topics(connect)?;
        let limit = connect.limit.clamp(1, MAX_BRIDGES);
        let vectors = self.embedder.embed(&topics).await?;
        if vectors.len() != topics.len() {
            return Err(AgentError::new(
                ErrorKind::Unavailable,
                "the embedder answered the wrong number of vectors",
            ));
        }
        // Connect searches now: an ended node is no seed and no bridge.
        let now = &connect.scopes;
        let both = RecallKind::ALL;
        let mut seeds = Vec::with_capacity(topics.len());
        let mut seed_ids = Vec::with_capacity(topics.len());
        let mut ids = Vec::new();
        for vector in &vectors {
            let seed = self
                .nearest(vector, now, &both, 1)
                .await?
                .into_iter()
                .next();
            if let Some((id, _)) = &seed
                && !ids.contains(id)
            {
                ids.push(*id);
            }
            seed_ids.push(seed.as_ref().map(|(id, _)| *id));
            seeds.push(seed.map(|(_, hit)| hit));
        }
        #[cfg(feature = "entity-graph")]
        let paths = self.paths(&topics, now.facts.as_str(), &seed_ids).await?;
        #[cfg(not(feature = "entity-graph"))]
        let paths = {
            drop(seed_ids);
            Vec::new()
        };
        if ids.is_empty() {
            return Ok(Connection::empty(topics.len(), paths));
        }
        let mut want = (limit + ids.len()) * 4 + 16;
        loop {
            let Some((coherence, near)) = self.muse(&ids, want).await? else {
                return Ok(Connection::empty(topics.len(), paths));
            };
            let exhausted = near.len() < want;
            let nodes = self.nodes(&near).await?;
            let mut closest: Option<f32> = None;
            let mut bridges = Vec::new();
            for (id, node, score) in &nodes {
                let Some(hit) = keep(node, *score, Window::Now, now, &both) else {
                    continue;
                };
                closest.get_or_insert(*score);
                if !ids.contains(id) && bridges.len() < limit {
                    bridges.push(hit);
                }
            }
            if bridges.len() == limit || exhausted || want >= MAX_SEARCH {
                return Ok(Connection {
                    seeds,
                    bridges,
                    coherence,
                    novelty: 1.0 - closest.unwrap_or(0.0).max(0.0),
                    paths,
                });
            }
            want = (want * 2).min(MAX_SEARCH);
        }
    }

    /// The coherence and the `want` nodes nearest to the centroid of
    /// `seeds`, from Muse, or `None` when no seed has an embedding.
    async fn muse(
        &self,
        seeds: &[u64],
        want: usize,
    ) -> Result<Option<(f32, Vec<(u64, f32)>)>, AgentError> {
        let seeds = seeds.to_vec();
        self.db
            .with_engine("muse_inspire", move |engine| {
                let ids = seeds
                    .into_iter()
                    .map(|id| NodeId::new(id).map_err(aletheiadb::Error::from))
                    .collect::<Result<Vec<_>, _>>()?;
                let inspiration = Muse::new(engine).inspire(&ids, Some(EMBEDDING), want)?;
                Ok::<_, aletheiadb::Error>(inspiration.map(|found| {
                    let near = found
                        .nearby_concepts
                        .into_iter()
                        .map(|(id, score)| (id.as_u64(), score))
                        .collect();
                    (found.coherence_score, near)
                }))
            })
            .await
            .map_err(|e| agent(&e))
    }

    /// The node of each id of `near`, with its score. A node that is gone
    /// is left out.
    async fn nodes(
        &self,
        near: &[(u64, f32)],
    ) -> Result<Vec<(u64, autumn_plugin_aletheiadb::NodeView, f32)>, AgentError> {
        let near = near.to_vec();
        self.db
            .read(move |tx| {
                Ok(near
                    .into_iter()
                    .filter_map(|(id, score)| tx.get_node(id).ok().map(|node| (id, node, score)))
                    .collect())
            })
            .await
            .map_err(|e| agent(&e))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use autumn_harvest_agent::memory::{EditKey, MemoryOp, MemoryScope, MemoryStore};
    use littleguy_core::embed::HashingEmbedder;

    use super::*;

    fn scopes() -> Recall {
        Recall {
            facts: MemoryScope::new("agent:assistant/mark"),
            episodes: MemoryScope::new("agent:assistant/mark:episodes"),
            notes: MemoryScope::new("agent:assistant/mark:notes"),
            plans: MemoryScope::new("agent:assistant/mark:plans"),
            skills: MemoryScope::new("agent:assistant/mark:skills"),
            research: MemoryScope::new("agent:assistant/mark:research"),
            query: String::new(),
            limit: 1,
            kinds: Vec::new(),
            window: Window::Now,
            expand: true,
        }
    }

    fn connect(topics: &[&str], limit: usize) -> Connect {
        Connect {
            scopes: scopes(),
            topics: topics.iter().map(|t| (*t).to_owned()).collect(),
            limit,
        }
    }

    /// The paths of two topics that name no entity: one outcome with the
    /// entity graph, none without it.
    fn no_entity(from: &str, to: &str) -> Vec<Link> {
        if cfg!(feature = "entity-graph") {
            vec![Link {
                from: from.to_owned(),
                to: to.to_owned(),
                found: Found::NoEntity,
            }]
        } else {
            Vec::new()
        }
    }

    async fn stores(facts: &[&str]) -> AletheiaStores {
        let stores = AletheiaStores::open_in_memory(Arc::new(HashingEmbedder::default()), 0)
            .await
            .unwrap();
        let scope = scopes().facts;
        for (n, fact) in facts.iter().enumerate() {
            stores
                .apply(
                    &scope,
                    MemoryOp::Add {
                        block: "memory".into(),
                        text: (*fact).to_owned(),
                    },
                    &EditKey::new(format!("k{n}")),
                )
                .await
                .unwrap();
        }
        stores
    }

    #[tokio::test]
    async fn a_bridge_sits_between_two_topics() {
        let stores = stores(&[
            "Mark drinks green tea every morning",
            "Mark runs along the river on Sundays",
            "Mark drinks green tea after running along the river",
            "The car needs new tyres before winter",
        ])
        .await;
        let found = stores
            .connect(&connect(
                &["green tea every morning", "runs along the river"],
                3,
            ))
            .await
            .unwrap();
        assert_eq!(found.seeds.len(), 2);
        let seeds: Vec<String> = found
            .seeds
            .iter()
            .map(|seed| seed.as_ref().unwrap().text.clone())
            .collect();
        assert_eq!(seeds[0], "Mark drinks green tea every morning");
        assert_eq!(seeds[1], "Mark runs along the river on Sundays");
        assert_eq!(
            found.bridges[0].text,
            "Mark drinks green tea after running along the river"
        );
        assert!(found.bridges.iter().all(|b| !seeds.contains(&b.text)));
        assert!(found.coherence > 0.0 && found.coherence <= 1.0);
        assert!((0.0..=1.0).contains(&found.novelty));
    }

    #[tokio::test]
    async fn a_replaced_fact_is_no_bridge() {
        let stores = stores(&[
            "Mark drinks green tea",
            "Mark cycles to work",
            "Mark drinks green tea before he cycles to work",
        ])
        .await;
        stores
            .apply(
                &scopes().facts,
                MemoryOp::Remove {
                    block: "memory".into(),
                    old: "before he cycles".into(),
                },
                &EditKey::new("gone"),
            )
            .await
            .unwrap();
        let found = stores
            .connect(&connect(&["green tea", "cycles to work"], 5))
            .await
            .unwrap();
        assert!(found.bridges.iter().all(|b| b.current));
        assert!(
            found
                .bridges
                .iter()
                .all(|b| !b.text.contains("before he cycles"))
        );
    }

    #[tokio::test]
    async fn a_removed_fact_is_no_seed() {
        let stores = stores(&["Mark drinks green tea", "Mark cycles to work"]).await;
        stores
            .apply(
                &scopes().facts,
                MemoryOp::Remove {
                    block: "memory".into(),
                    old: "green tea".into(),
                },
                &EditKey::new("gone"),
            )
            .await
            .unwrap();
        let found = stores
            .connect(&connect(&["Mark drinks green tea", "cycles to work"], 5))
            .await
            .unwrap();
        assert_eq!(
            found.seeds.iter().flatten().count(),
            2,
            "a current fact seeds each topic"
        );
        assert!(found.seeds.iter().flatten().all(|seed| seed.current));
        assert!(found.bridges.iter().all(|bridge| bridge.current));
        assert!(
            found
                .seeds
                .iter()
                .flatten()
                .chain(&found.bridges)
                .all(|hit| !hit.text.contains("green tea"))
        );
    }

    /// Issue 130: a topic with no likeness to the memory seeds nothing.
    #[tokio::test]
    async fn a_topic_with_no_likeness_seeds_nothing() {
        let fact = "Mark drinks green tea";
        let hashing = HashingEmbedder::default();
        for topic in ["zebra", "quantum"] {
            let score =
                littleguy_core::embed::cosine(&hashing.vector(topic), &hashing.vector(fact));
            assert!(score <= 0.0, "the setup needs no likeness to {topic}");
        }
        let stores = stores(&[fact]).await;
        let found = stores
            .connect(&connect(&["zebra", "quantum"], 3))
            .await
            .unwrap();
        assert_eq!(found, Connection::empty(2, no_entity("zebra", "quantum")));
    }

    #[tokio::test]
    async fn an_empty_memory_connects_nothing() {
        let stores = stores(&[]).await;
        let found = stores
            .connect(&connect(&["tea", "rivers"], 3))
            .await
            .unwrap();
        assert_eq!(found, Connection::empty(2, no_entity("tea", "rivers")));
    }

    #[tokio::test]
    async fn another_scope_is_never_a_seed_or_a_bridge() {
        let stores = stores(&["Mark drinks green tea"]).await;
        stores
            .apply(
                &MemoryScope::new("agent:assistant/ana"),
                MemoryOp::Add {
                    block: "memory".into(),
                    text: "Ana drinks green tea by the river".into(),
                },
                &EditKey::new("ana"),
            )
            .await
            .unwrap();
        let found = stores
            .connect(&connect(&["green tea", "by the river"], 5))
            .await
            .unwrap();
        assert!(
            found
                .seeds
                .iter()
                .flatten()
                .all(|s| s.text.starts_with("Mark"))
        );
        assert!(found.bridges.iter().all(|b| b.text.starts_with("Mark")));
    }

    #[tokio::test]
    async fn a_bad_topic_list_is_refused() {
        let stores = stores(&[]).await;
        for topics in [
            vec!["tea"],
            vec!["tea", "  "],
            vec!["a", "b", "c", "d", "e", "f", "g"],
        ] {
            let error = stores.connect(&connect(&topics, 3)).await.unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Tool, "{topics:?}");
        }
    }
}
