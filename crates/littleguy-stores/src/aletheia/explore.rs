//! Explore: read-only views of the memory through more engines of
//! AletheiaDB (ADR `explore-the-memory`).
//!
//! `recall` finds the nodes near one query, and `connect` finds what lies
//! between several. The views here ask other questions:
//!
//! - [`AletheiaStores::thread`]: how far a topic reaches along the edges
//!   of the store, through the Horizon engine.
//! - [`AletheiaStores::about`]: the facts and episodes of one entity, best
//!   first for a topic, through the hybrid query of the engine. It needs
//!   the entity graph.
//! - [`AletheiaStores::duplicates`]: the facts that say the same thing
//!   twice, through the nearest-node search that filters in the index.
//! - [`AletheiaStores::typical`]: the core and the outliers of a topic,
//!   through Archetype.
//! - [`AletheiaStores::stale`]: how long a fact lasts, through the
//!   Kaplan-Meier estimator of the half-life, and the oldest current facts.
//! - [`AletheiaStores::audit`]: the ends, replaces and disputes that join
//!   two entries that share little meaning, through Polygraph.
//! - `AletheiaStores::drift`: how what the memory held about a topic
//!   moved over time, through Kairos, Aura and Thermos on a copy. Ended
//!   facts count inside its centres and counts, and never show as rows.
//! - `AletheiaStores::changes`: what came, went and changed in the memory
//!   between two times. Its question is about the past, so it shows ended
//!   versions, each as it was at one of the two times.
//! - `AletheiaStores::unlinked`: the memories close in meaning that no
//!   entity or run ties together, through Wormhole on an indexed copy.
//! - `AletheiaStores::related`: the entities that share neighbours with
//!   one entity but no fact, through Prophet on a copy. It needs the
//!   entity graph and the copies. Its rows are entities, which no recall
//!   kind holds: each is a clean entity of the facts scope, and its
//!   bridges pass [`keep`].
//!
//! Every view only reads. Every node that it shows passes [`keep`]: the
//! right kind and the scope of that kind. So no view shows another scope.
//! `changes` asks [`keep`] for one of its two times, and every other view
//! for [`Window::Now`]: no end, so no ended version. The integer rules of
//! the views are in `littleguy_core::explore`, proved in
//! `formal/verus/src/explore.rs`.

#[cfg(feature = "entity-graph")]
mod about;
mod audit;
#[cfg(feature = "explore-history")]
mod changes;
#[cfg(feature = "explore-history")]
mod drift;
mod duplicates;
#[cfg(all(feature = "explore-copy", feature = "entity-graph"))]
mod related;
mod stale;
#[cfg(feature = "explore-copy")]
mod themes;
mod thread;
mod typical;
#[cfg(all(feature = "explore-copy", feature = "entity-graph"))]
mod unlinked;

use autumn_harvest_agent::{AgentError, ErrorKind};
use autumn_plugin_aletheiadb::{AletheiaDbError, ErrorKind as DbErrorKind, NodeView};
use littleguy_core::recall_window::Window;

#[cfg(feature = "entity-graph")]
pub use self::about::{About, AboutRow, Known, Role};
pub use self::audit::{Audit, Audited, Checked, Flag, Origin};
#[cfg(feature = "explore-history")]
pub use self::changes::{Changed, Changes, Diff, Ended, Listed};
#[cfg(feature = "explore-history")]
pub use self::drift::{Bucket, Drift, Drifted, Jump};
pub use self::duplicates::{CANDIDATES, Duplicates, NEIGHBOURS, Pair};
#[cfg(all(feature = "explore-copy", feature = "entity-graph"))]
pub use self::related::{Related, RelatedRow, Relation};
pub use self::stale::{MIN_OBSERVATIONS, Old, Stale, Staleness};
#[cfg(feature = "explore-copy")]
pub use self::themes::{Map, Theme, Themes};
pub use self::thread::{Thread, Threaded};
pub use self::typical::{Shape, Typical};
#[cfg(all(feature = "explore-copy", feature = "entity-graph"))]
pub use self::unlinked::{Gap, Gaps, Unlinked};

/// The limits of the `thread` view.
pub mod thread_limits {
    pub use super::thread::{
        DEFAULT_DEPTH, DEFAULT_THRESHOLD, MAX_DEPTH, MAX_THRESHOLD, MIN_DEPTH, MIN_THRESHOLD,
    };
}

/// The limits of the `audit` view.
pub mod audit_limits {
    pub use super::audit::{
        CONTRADICTS_THRESHOLD, ENDS_THRESHOLD, MAX_HOPS, MAX_THRESHOLD, MIN_THRESHOLD,
        REPLACES_THRESHOLD,
    };
}

/// The limits of the `duplicates` view.
pub mod duplicates_limits {
    pub use super::duplicates::{DEFAULT_THRESHOLD, MAX_THRESHOLD, MIN_THRESHOLD};
}

/// The limits of the `drift` view.
#[cfg(feature = "explore-history")]
pub mod drift_limits {
    pub use super::drift::{
        DEFAULT_BUCKETS, DEFAULT_POOL, DEFAULT_ROWS, DEFAULT_THRESHOLD, MAX_BUCKETS, MAX_POOL,
        MAX_ROWS, MAX_THRESHOLD, MIN_BUCKETS, MIN_HELD, MIN_POOL, MIN_THRESHOLD,
    };
}

/// The limits of the `unlinked` view.
#[cfg(all(feature = "explore-copy", feature = "entity-graph"))]
pub mod unlinked_limits {
    pub use super::unlinked::{
        DEFAULT_POOL, DEFAULT_THRESHOLD, DUPLICATE, MAX_DEGREE, MAX_HUBS, MAX_POOL, MAX_THRESHOLD,
        MIN_POOL, MIN_THRESHOLD, NEAREST,
    };
}

/// The limits of the `related` view.
#[cfg(all(feature = "explore-copy", feature = "entity-graph"))]
pub mod related_limits {
    pub use super::related::{MAX_DEGREE, MAX_ENTITIES, MAX_HUBS, MAX_VIA};
}

/// The limits of the `themes` view.
#[cfg(feature = "explore-copy")]
pub mod themes_limits {
    pub use super::themes::{
        DEFAULT_COUNT, DEFAULT_MEMBERS, DEFAULT_POOL, MAX_COUNT, MAX_MEMBERS, MAX_POOL, MIN_COUNT,
        MIN_POOL,
    };
}

/// The limits of the `typical` view.
pub mod typical_limits {
    pub use super::typical::{DEFAULT_POOL, DEFAULT_SIDE, MAX_POOL, MAX_SIDE, MIN_POOL};
}
use super::recall::keep;
use super::{AletheiaStores, Recall, RecallKind, Recalled, agent};

/// The most rows of one list of a view.
pub const MAX_ROWS: u64 = 20;

/// The rows of one list of a view when the call names no limit.
pub const DEFAULT_ROWS: u64 = 10;

fn refuse(message: impl Into<String>) -> AgentError {
    AgentError::new(ErrorKind::Tool, message)
}

/// `words` trimmed, or a `Tool` error that names `what` when none are left.
fn words(words: &str, what: &str) -> Result<String, AgentError> {
    let trimmed = words.trim();
    if trimmed.is_empty() {
        return Err(refuse(format!("`{what}` must hold words")));
    }
    Ok(trimmed.to_owned())
}

/// A number that is not finite is not a score.
fn finite(vector: &[f32]) -> bool {
    !vector.is_empty() && vector.iter().all(|x| x.is_finite())
}

impl AletheiaStores {
    /// The embedding of `text`, from one embedder call.
    async fn embed_one(&self, text: &str) -> Result<Vec<f32>, AgentError> {
        let mut vectors = self.embedder.embed(&[text.to_owned()]).await?;
        match (vectors.pop(), vectors.is_empty()) {
            (Some(vector), true) => Ok(vector),
            _ => Err(AgentError::new(
                ErrorKind::Unavailable,
                "the embedder answered the wrong number of vectors",
            )),
        }
    }

    /// The node of each id of `found` with its score, when it passes
    /// [`keep`] as a current node of `scopes` and `kinds`. A node that is
    /// gone is left out. The order of `found` stays.
    async fn current(
        &self,
        found: &[(u64, f32)],
        scopes: &Recall,
        kinds: &[RecallKind],
    ) -> Result<Vec<(u64, NodeView, Recalled)>, AgentError> {
        let found = found.to_vec();
        let (scopes, kinds) = (scopes.clone(), kinds.to_vec());
        self.db
            .read(move |tx| {
                let mut kept = Vec::with_capacity(found.len());
                for (id, score) in found {
                    let node = match tx.get_node(id) {
                        Ok(node) => node,
                        // A clear can retract a node after the engine read it.
                        Err(error) if error.kind() == DbErrorKind::NotFound => continue,
                        Err(error) => return Err(error),
                    };
                    if let Some(hit) = keep(&node, score, Window::Now, &scopes, &kinds) {
                        kept.push((id, node, hit));
                    }
                }
                Ok::<_, AletheiaDbError>(kept)
            })
            .await
            .map_err(|e| agent(&e))
    }
}

#[cfg(test)]
mod tests;
