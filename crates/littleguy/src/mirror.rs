//! The mirror of the ideas and goals in AletheiaDB (ADR 0050).
//!
//! `memory.db` stays the record of each idea and goal. Many writers change
//! them: the plan tools, the reflection, the council and the owner's pages.
//! So the mirror does not follow each writer. `recall` and `connect` call
//! [`Refresh::refresh`] before they search, and the refresh brings the
//! mirror level with `memory.db`. Only a changed idea or goal costs an
//! embedding call.
//!
//! A current idea is open, and a current goal is proposed or active. An
//! idea that is answered or dropped, and a goal that is done, declined or
//! dropped, ends in the mirror. Its versions stay, so `as_of` finds it.

#[cfg(feature = "plans")]
use std::collections::BTreeMap;
#[cfg(feature = "plans")]
use std::sync::Arc;

#[cfg(feature = "plans")]
use autumn_harvest_agent::AgentError;
#[cfg(feature = "plans")]
use autumn_harvest_agent::memory::MemoryScope;
use autumn_harvest_agent::model::BoxFuture;
#[cfg(feature = "plans")]
use littleguy_stores::SqliteStores;
#[cfg(feature = "plans")]
use littleguy_stores::aletheia::{AletheiaStores, Mirrored};
#[cfg(feature = "plans")]
use littleguy_stores::plans::{Goal, Idea, Note};

/// Brings a mirror level with its record before a search.
pub trait Refresh: Send + Sync {
    /// Brings the mirror level. A failure only logs: the search still
    /// runs, over what the mirror holds.
    fn refresh(&self) -> BoxFuture<'_, ()>;
}

#[cfg(feature = "plans")]
/// The scope of the mirrored ideas and goals of `owner`.
#[must_use]
pub fn plans_scope(owner: &str) -> MemoryScope {
    MemoryScope::new(format!("{}:plans", crate::recall::scope_of(owner).as_str()))
}

#[cfg(feature = "plans")]
/// The ideas and goals of one owner, mirrored from `memory.db`.
pub struct PlansMirror {
    stores: Arc<AletheiaStores>,
    record: Arc<SqliteStores>,
    scope: MemoryScope,
}

#[cfg(feature = "plans")]
impl PlansMirror {
    /// The mirror of the plans of `owner` in `record`.
    #[must_use]
    pub fn new(stores: &Arc<AletheiaStores>, record: &Arc<SqliteStores>, owner: &str) -> Self {
        Self {
            stores: Arc::clone(stores),
            record: Arc::clone(record),
            scope: plans_scope(owner),
        }
    }

    /// Brings the mirror level with `memory.db`. Returns how many changes
    /// it wrote.
    ///
    /// # Errors
    ///
    /// Returns an error when either store fails.
    pub async fn sync(&self) -> Result<usize, AgentError> {
        let plans = self.record.plans()?;
        let ideas: BTreeMap<String, String> = plans
            .ideas
            .iter()
            .map(|idea| (idea.id.to_string(), idea_text(idea)))
            .collect();
        let goals: BTreeMap<String, String> = plans
            .goals
            .iter()
            .map(|goal| (goal.id.to_string(), goal_text(goal)))
            .collect();
        let wrote = self
            .stores
            .reconcile_docs(Mirrored::Idea, &self.scope, &ideas)
            .await?;
        Ok(wrote
            + self
                .stores
                .reconcile_docs(Mirrored::Goal, &self.scope, &goals)
                .await?)
    }
}

#[cfg(feature = "plans")]
impl Refresh for PlansMirror {
    fn refresh(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            if let Err(error) = self.sync().await {
                tracing::warn!(%error, "the plans mirror waits for the next search");
            }
        })
    }
}

#[cfg(feature = "plans")]
/// The notes of a plan as a list under `heading`, or nothing.
fn listed(heading: &str, notes: &[Note]) -> String {
    if notes.is_empty() {
        return String::new();
    }
    let mut text = format!("\n\n{heading}:");
    for note in notes {
        text.push_str("\n- ");
        text.push_str(&note.text);
    }
    text
}

#[cfg(feature = "plans")]
/// The text of `idea` in the mirror: its title, its body and its newest
/// research notes.
#[must_use]
pub fn idea_text(idea: &Idea) -> String {
    format!(
        "{}\n\n{}{}",
        idea.title,
        idea.body,
        listed("Research", &idea.notes)
    )
}

#[cfg(feature = "plans")]
/// The text of `goal` in the mirror: its title, why it matters, where it
/// stands and its newest progress notes.
#[must_use]
pub fn goal_text(goal: &Goal) -> String {
    format!(
        "{}\n\n{}\n\nStatus: {}{}",
        goal.title,
        goal.why,
        goal.status.as_str(),
        listed("Progress", &goal.notes)
    )
}

#[cfg(all(test, feature = "plans"))]
mod tests {
    use littleguy_core::embed::HashingEmbedder;
    use littleguy_stores::aletheia::RecallKind;
    use serde_json::json;

    use super::*;

    #[tokio::test]
    async fn an_open_idea_is_found_and_ends_when_it_is_dropped() {
        let record = Arc::new(SqliteStores::open_in_memory().unwrap());
        let stores = Arc::new(
            AletheiaStores::open_in_memory(Arc::new(HashingEmbedder::default()), 0)
                .await
                .unwrap(),
        );
        let mirror = PlansMirror::new(&stores, &record, "mark");
        let recall = |query: &str| {
            crate::recall::parse(
                &json!({"query": query, "kind": "ideas"}),
                &crate::recall::scope_of("mark"),
            )
            .unwrap()
        };
        let id = record
            .add_idea(
                "k1",
                "Tide tables",
                "Learn when the tide is high at the cove.",
                1,
            )
            .unwrap();
        assert_eq!(mirror.sync().await.unwrap(), 1);
        assert_eq!(mirror.sync().await.unwrap(), 0);
        let hits = stores.recall(&recall("tide cove")).await.unwrap();
        assert_eq!(hits[0].kind, RecallKind::Idea);
        assert_eq!(hits[0].name.as_deref(), Some(id.to_string().as_str()));
        assert!(hits[0].text.starts_with("Tide tables"));
        record.drop_idea(id).unwrap();
        mirror.refresh().await;
        let hits = stores.recall(&recall("tide cove")).await.unwrap();
        assert_eq!(hits.len(), 0);
    }

    #[test]
    fn a_goal_text_names_its_status_and_progress() {
        let goal = Goal {
            id: 4,
            status: littleguy_stores::plans::GoalStatus::Active,
            title: "Swim weekly".into(),
            why: "Mark wants to swim more.".into(),
            check_every_secs: None,
            next_check_ms: None,
            idea: None,
            created_ms: 1,
            notes: vec![Note {
                at_ms: 2,
                text: "Booked the pool.".into(),
            }],
        };
        assert_eq!(
            goal_text(&goal),
            "Swim weekly\n\nMark wants to swim more.\n\nStatus: active\n\nProgress:\n- Booked the pool."
        );
    }
}
