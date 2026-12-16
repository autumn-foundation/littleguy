//! The mirror of the ideas, goals, skills and scripts in AletheiaDB (ADR
//! 0050).
//!
//! `memory.db` stays the record of each idea, goal and script, and the
//! skills folder of each skill. Many writers change them: the plan tools,
//! the reflection, the council and the owner's pages and commands. So the
//! mirror does not follow each writer. `recall` and `connect` call
//! [`Refresh::refresh`] before they search, and the refresh brings the
//! mirror level with `memory.db`. Only a changed idea or goal costs an
//! embedding call.
//!
//! A current idea is open, and a current goal is proposed or active. A
//! current skill loads from the folder, and a current script is accepted.
//! One that leaves its record ends in the mirror. Its versions stay, so
//! `recall` finds it, and says that it is not current.

#[cfg(any(feature = "plans", feature = "skills", feature = "scripts"))]
use std::collections::BTreeMap;
#[cfg(any(feature = "plans", feature = "skills", feature = "scripts"))]
use std::sync::Arc;

#[cfg(any(feature = "plans", feature = "skills", feature = "scripts"))]
use autumn_harvest_agent::AgentError;
#[cfg(any(feature = "plans", feature = "skills", feature = "scripts"))]
use autumn_harvest_agent::memory::MemoryScope;
use autumn_harvest_agent::model::BoxFuture;
#[cfg(any(feature = "plans", feature = "skills", feature = "scripts"))]
use littleguy_stores::SqliteStores;
#[cfg(any(feature = "plans", feature = "skills", feature = "scripts"))]
use littleguy_stores::aletheia::AletheiaStores;
#[cfg(any(feature = "plans", feature = "skills", feature = "scripts"))]
use littleguy_stores::aletheia::Mirrored;
#[cfg(feature = "plans")]
use littleguy_stores::plans::{Goal, Idea, Note};

/// Brings a mirror level with its record before a search.
pub trait Refresh: Send + Sync {
    /// Brings the mirror level. A failure only logs: the search still
    /// runs, over what the mirror holds.
    fn refresh(&self) -> BoxFuture<'_, ()>;
}

#[cfg(any(feature = "plans", feature = "skills", feature = "scripts"))]
/// The scope of the mirrored ideas and goals of `owner`.
#[must_use]
pub fn plans_scope(owner: &str) -> MemoryScope {
    MemoryScope::new(format!("{}:plans", crate::recall::scope_of(owner).as_str()))
}

#[cfg(any(feature = "plans", feature = "skills", feature = "scripts"))]
/// The scope of the mirrored skills and scripts of `owner`.
#[must_use]
pub fn skills_scope(owner: &str) -> MemoryScope {
    MemoryScope::new(format!(
        "{}:skills",
        crate::recall::scope_of(owner).as_str()
    ))
}

#[cfg(any(feature = "plans", feature = "skills", feature = "scripts"))]
/// The ideas, goals, skills and scripts of one owner, mirrored from
/// `memory.db` and the skills folder.
pub struct KnowledgeMirror {
    stores: Arc<AletheiaStores>,
    #[cfg_attr(
        not(any(feature = "plans", feature = "scripts")),
        expect(dead_code, reason = "only the plans and the scripts read memory.db")
    )]
    record: Arc<SqliteStores>,
    #[cfg_attr(
        not(feature = "plans"),
        expect(dead_code, reason = "only the ideas and goals use it")
    )]
    plans: MemoryScope,
    #[cfg_attr(
        not(any(feature = "skills", feature = "scripts")),
        expect(dead_code, reason = "only the skills and scripts use it")
    )]
    skills: MemoryScope,
    #[cfg(feature = "skills")]
    skills_dir: Option<crate::plans::SkillsDir>,
}

#[cfg(any(feature = "plans", feature = "skills", feature = "scripts"))]
impl KnowledgeMirror {
    /// The mirror of the knowledge of `owner` in `record`.
    #[must_use]
    pub fn new(stores: &Arc<AletheiaStores>, record: &Arc<SqliteStores>, owner: &str) -> Self {
        Self {
            stores: Arc::clone(stores),
            record: Arc::clone(record),
            plans: plans_scope(owner),
            skills: skills_scope(owner),
            #[cfg(feature = "skills")]
            skills_dir: None,
        }
    }

    /// Mirrors the accepted skills of the folder that `dir` names.
    #[cfg(feature = "skills")]
    #[must_use]
    pub fn with_skills(mut self, dir: &crate::plans::SkillsDir) -> Self {
        self.skills_dir = Some(dir.clone());
        self
    }

    /// Brings the mirror level with its records. Returns how many changes
    /// it wrote.
    ///
    /// # Errors
    ///
    /// Returns an error when a store fails.
    pub async fn sync(&self) -> Result<usize, AgentError> {
        let mut wrote = 0;
        #[cfg(feature = "plans")]
        {
            let plans = self.record.current_plans()?;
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
            wrote += self
                .stores
                .reconcile_docs(Mirrored::Idea, &self.plans, &ideas)
                .await?;
            wrote += self
                .stores
                .reconcile_docs(Mirrored::Goal, &self.plans, &goals)
                .await?;
        }
        #[cfg(feature = "skills")]
        if let Some(skills) = self.skills()? {
            wrote += self
                .stores
                .reconcile_docs(Mirrored::Skill, &self.skills, &skills)
                .await?;
        }
        #[cfg(feature = "scripts")]
        {
            let scripts: BTreeMap<String, String> = self
                .record
                .scripts()?
                .iter()
                .map(|script| (script.name.clone(), script_text(script)))
                .collect();
            wrote += self
                .stores
                .reconcile_docs(Mirrored::Script, &self.skills, &scripts)
                .await?;
        }
        Ok(wrote)
    }

    /// The skills that load from the folder now, by name, or `None` when
    /// no folder is set yet. A folder that fails to read is an error, so
    /// a read error never ends every skill in the mirror.
    #[cfg(feature = "skills")]
    fn skills(&self) -> Result<Option<BTreeMap<String, String>>, AgentError> {
        let Some(dir) = self
            .skills_dir
            .as_ref()
            .and_then(crate::plans::SkillsDir::get)
        else {
            return Ok(None);
        };
        let loaded = crate::skills::load(&dir).map_err(|error| {
            AgentError::new(
                autumn_harvest_agent::ErrorKind::Unavailable,
                error.to_string(),
            )
        })?;
        Ok(Some(
            loaded
                .skills
                .iter()
                .map(|skill| (skill.name.clone(), skill_text(skill)))
                .collect(),
        ))
    }
}

#[cfg(any(feature = "plans", feature = "skills", feature = "scripts"))]
impl Refresh for KnowledgeMirror {
    fn refresh(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            if let Err(error) = self.sync().await {
                tracing::warn!(%error, "the knowledge mirror waits for the next search");
            }
        })
    }
}

/// The text of `skill` in the mirror: when to load it, then the know-how.
#[cfg(feature = "skills")]
#[must_use]
pub fn skill_text(skill: &crate::skills::Skill) -> String {
    format!("{}\n\n{}", skill.description, skill.body)
}

/// The text of `script` in the mirror: its name, its runtime and what it
/// does. The code stays out: code embeds poorly, and `read_script` shows it.
#[cfg(feature = "scripts")]
#[must_use]
pub fn script_text(script: &littleguy_stores::scripts::Script) -> String {
    format!(
        "{} ({})\n\n{}",
        script.name, script.runtime, script.description
    )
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

#[cfg(all(test, any(feature = "plans", feature = "skills", feature = "scripts")))]
mod tests {
    use littleguy_core::embed::HashingEmbedder;
    use littleguy_stores::aletheia::RecallKind;
    use serde_json::json;

    use super::*;

    async fn stores() -> anyhow::Result<(Arc<SqliteStores>, Arc<AletheiaStores>)> {
        let record = Arc::new(SqliteStores::open_in_memory()?);
        let stores = Arc::new(
            AletheiaStores::open_in_memory(Arc::new(HashingEmbedder::default()), 0).await?,
        );
        Ok((record, stores))
    }

    fn recall(query: &str, kind: &str) -> Result<littleguy_stores::aletheia::Recall, AgentError> {
        crate::recall::parse(
            &json!({"query": query, "kind": kind}),
            &crate::recall::scope_of("mark"),
        )
    }

    #[cfg(feature = "plans")]
    #[tokio::test]
    async fn an_open_idea_is_found_and_ends_when_it_is_dropped() {
        let (record, stores) = stores().await.unwrap();
        let mirror = KnowledgeMirror::new(&stores, &record, "mark");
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
        let hits = stores
            .recall(&recall("tide cove", "ideas").unwrap())
            .await
            .unwrap();
        assert_eq!(hits[0].kind, RecallKind::Idea);
        assert_eq!(hits[0].name.as_deref(), Some(id.to_string().as_str()));
        assert!(hits[0].text.starts_with("Tide tables"));
        record.drop_idea(id).unwrap();
        mirror.refresh().await;
        let hits = stores
            .recall(&recall("tide cove", "ideas").unwrap())
            .await
            .unwrap();
        assert_eq!(hits.len(), 1, "one version of the idea: {hits:?}");
        assert!(!hits[0].current, "the drop ended it");
    }

    #[cfg(feature = "plans")]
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

    #[cfg(feature = "skills")]
    #[tokio::test]
    async fn a_skill_of_the_folder_is_found_and_ends_when_retired() {
        let (record, stores) = stores().await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let skills_dir = crate::plans::SkillsDir::default();
        let mirror = KnowledgeMirror::new(&stores, &record, "mark").with_skills(&skills_dir);
        crate::skills::write(
            dir.path(),
            "weekly-digest",
            "Write the Friday digest.",
            "Collect the week's notes and send a short digest on Friday.",
            "owner",
        )
        .unwrap();
        // No folder is set yet, so the mirror leaves the skills alone.
        mirror.sync().await.unwrap();
        assert_eq!(
            stores
                .recall(&recall("Friday digest", "skills").unwrap())
                .await
                .unwrap()
                .len(),
            0
        );
        skills_dir.set(Some(dir.path().to_path_buf()));
        mirror.refresh().await;
        let hits = stores
            .recall(&recall("Friday digest", "skills").unwrap())
            .await
            .unwrap();
        assert_eq!(hits[0].kind, RecallKind::Skill);
        assert_eq!(hits[0].name.as_deref(), Some("weekly-digest"));
        crate::skills::retire(dir.path(), "weekly-digest").unwrap();
        mirror.refresh().await;
        let hits = stores
            .recall(&recall("Friday digest", "skills").unwrap())
            .await
            .unwrap();
        assert_eq!(hits.len(), 1, "{hits:?}");
        assert!(!hits[0].current, "the retire ended it");
    }

    #[cfg(feature = "scripts")]
    #[tokio::test]
    async fn an_accepted_script_is_found_by_what_it_does_and_not_by_code() {
        use littleguy_stores::scripts::{Script, ScriptDraft};

        let (record, stores) = stores().await.unwrap();
        let mirror = KnowledgeMirror::new(&stores, &record, "mark");
        let draft = ScriptDraft {
            id: 0,
            name: "walk-repo".into(),
            runtime: "python3".into(),
            description: "Lists the files of a repository by size.".into(),
            code: "import os\nprint(sorted(os.listdir()))".into(),
            created_ms: 1,
            usage: String::new(),
            purpose: String::new(),
        };
        let id = record.add_script_draft("k1", &draft, 1).unwrap();
        let script = Script {
            name: draft.name.clone(),
            runtime: draft.runtime.clone(),
            description: draft.description.clone(),
            file: "walk-repo.py".into(),
            sha256: "0".repeat(64),
            accepted_ms: 2,
            usage: String::new(),
        };
        assert!(record.accept_script_draft(id, &script).unwrap());
        mirror.refresh().await;
        let hits = stores
            .recall(&recall("files of a repository by size", "scripts").unwrap())
            .await
            .unwrap();
        assert_eq!(hits[0].kind, RecallKind::Script);
        assert_eq!(hits[0].name.as_deref(), Some("walk-repo"));
        assert!(!hits[0].text.contains("import os"));
        record.retire_script("walk-repo").unwrap();
        mirror.refresh().await;
        let hits = stores
            .recall(&recall("files of a repository by size", "scripts").unwrap())
            .await
            .unwrap();
        assert_eq!(hits.len(), 1, "{hits:?}");
        assert!(!hits[0].current, "the retire ended it");
    }
}
