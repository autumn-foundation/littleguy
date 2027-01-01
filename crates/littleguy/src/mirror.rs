//! The mirror of the ideas, goals, skills and scripts in AletheiaDB (ADR
//! 0050).
//!
//! `memory.db` stays the record of each idea, goal and script, and the
//! skills folder of each skill. Many writers change them: the plan tools,
//! the reflection, the council and the owner's pages and commands. They
//! queue each changed version in SQLite. Before a search, replay those
//! versions and reconcile with the records to catch outside edits too.
//!
//! A current idea is open, and a current goal is proposed or active. A
//! current skill loads from the folder, and a current script is accepted.
//! One that leaves its record ends in the mirror. Its versions stay, so
//! `recall` finds it, and says that it is not current.
//!
//! The mirror also holds each catalog tool, in a scope of its own. The
//! config is the record of a tool, so each load of the config brings the
//! tools level ([`ToolMirror`]). A [`MirrorSearch`] finds a tool or a
//! skill by its meaning for a discover call (ADR
//! `catalogs-search-by-meaning`).

#[cfg(any(feature = "plans", feature = "skills", feature = "scripts"))]
use std::sync::Arc;

#[cfg(any(feature = "plans", feature = "skills", feature = "scripts"))]
use autumn_harvest_agent::AgentError;
use autumn_harvest_agent::memory::MemoryScope;
use autumn_harvest_agent::model::BoxFuture;
#[cfg(any(feature = "plans", feature = "skills", feature = "scripts"))]
use littleguy_stores::SqliteStores;
#[cfg(any(feature = "plans", feature = "skills", feature = "scripts"))]
use littleguy_stores::aletheia::AletheiaStores;
#[cfg(any(feature = "plans", feature = "skills", feature = "scripts"))]
use littleguy_stores::aletheia::Mirrored;
#[cfg(feature = "plans")]
use littleguy_stores::plans::{goal_text, idea_text};

/// Brings a mirror level with its record before a search.
pub trait Refresh: Send + Sync {
    /// Brings the mirror level. A failure only logs: the search still
    /// runs, over what the mirror holds.
    fn refresh(&self) -> BoxFuture<'_, ()>;
}

/// The scope of the mirrored ideas and goals of `owner`.
#[must_use]
pub fn plans_scope(owner: &str) -> MemoryScope {
    MemoryScope::new(format!("{}:plans", crate::recall::scope_of(owner).as_str()))
}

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

    /// Brings the skills of the mirror level with the folder. Returns how
    /// many changes it wrote. A discover call needs the skills alone, so it
    /// skips the embedder calls of a changed idea or goal.
    ///
    /// # Errors
    ///
    /// Returns an error when a store fails.
    #[cfg(feature = "skills")]
    pub async fn sync_skills(&self) -> Result<usize, AgentError> {
        let Some(dir) = self
            .skills_dir
            .as_ref()
            .and_then(crate::plans::SkillsDir::get)
        else {
            return Ok(0);
        };
        self.stores
            .refresh_docs(&self.record, Mirrored::Skill, &self.skills, || {
                let _guard = lock_shelf();
                let loaded = crate::skills::load(&dir).map_err(|error| {
                    AgentError::new(
                        autumn_harvest_agent::ErrorKind::Unavailable,
                        error.to_string(),
                    )
                })?;
                Ok(loaded
                    .skills
                    .iter()
                    .map(|skill| (skill.name.clone(), skill_text(skill)))
                    .collect())
            })
            .await
    }

    /// The refresh of the skills alone, for `discover_skills`.
    #[cfg(feature = "skills")]
    #[must_use]
    pub const fn skills_only(self) -> SkillsOnly {
        SkillsOnly(self)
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
            wrote += self
                .stores
                .refresh_docs(&self.record, Mirrored::Idea, &self.plans, || {
                    Ok(self
                        .record
                        .current_plans()?
                        .ideas
                        .iter()
                        .map(|idea| (idea.id.to_string(), idea_text(idea)))
                        .collect())
                })
                .await?;
            wrote += self
                .stores
                .refresh_docs(&self.record, Mirrored::Goal, &self.plans, || {
                    Ok(self
                        .record
                        .current_plans()?
                        .goals
                        .iter()
                        .map(|goal| (goal.id.to_string(), goal_text(goal)))
                        .collect())
                })
                .await?;
        }
        #[cfg(feature = "skills")]
        {
            wrote += self.sync_skills().await?;
        }
        #[cfg(feature = "scripts")]
        {
            wrote += self
                .stores
                .refresh_docs(&self.record, Mirrored::Script, &self.skills, || {
                    Ok(self
                        .record
                        .scripts()?
                        .iter()
                        .map(|script| {
                            (
                                script.name.clone(),
                                littleguy_stores::scripts::script_text(script),
                            )
                        })
                        .collect())
                })
                .await?;
        }
        Ok(wrote)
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

/// The refresh of the skills alone, before a `discover_skills` search.
#[cfg(feature = "skills")]
pub struct SkillsOnly(KnowledgeMirror);

#[cfg(feature = "skills")]
impl Refresh for SkillsOnly {
    fn refresh(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            if let Err(error) = self.0.sync_skills().await {
                tracing::warn!(%error, "the skill mirror waits for the next search");
            }
        })
    }
}

/// The scope of the mirrored catalog tools of `owner`.
#[cfg(feature = "catalog")]
#[must_use]
pub fn tools_scope(owner: &str) -> autumn_harvest_agent::memory::MemoryScope {
    autumn_harvest_agent::memory::MemoryScope::new(format!(
        "{}:tools",
        crate::recall::scope_of(owner).as_str()
    ))
}

/// The mirror of the catalog tools: one reconcile at a time, in the order
/// of the loads of the config.
///
/// A reconcile reads the mirror and waits for the embedder before it
/// writes. So two reconciles of two quick loads could write in the wrong
/// order, and an old description could replace a new one. Each load takes
/// the next number. A reconcile runs only while it holds the turn, and
/// skips when a later load took a number since: that later reconcile
/// writes the newest catalog.
#[cfg(feature = "catalog")]
#[derive(Debug, Clone, Default)]
pub struct ToolMirror {
    /// The number of the newest load.
    latest: std::sync::Arc<std::sync::atomic::AtomicU64>,
    /// Held by the reconcile that runs.
    turn: std::sync::Arc<tokio::sync::Mutex<()>>,
}

#[cfg(feature = "catalog")]
impl ToolMirror {
    /// Brings the catalog tools of the mirror of `owner` level with
    /// `catalog`, in a background task that holds the Sprite (ADR 0051).
    /// The embedder embeds only a new or a changed tool. A failure logs,
    /// and the next load of the config tries again. Until the mirror is
    /// level, `discover_tools` ranks a missing tool by its words. A call
    /// outside a Tokio runtime mirrors nothing, and logs it.
    pub fn mirror(
        &self,
        stores: &std::sync::Arc<littleguy_stores::aletheia::AletheiaStores>,
        owner: &str,
        catalog: &crate::catalog::Catalog,
    ) {
        use std::sync::atomic::Ordering;

        if tokio::runtime::Handle::try_current().is_err() {
            tracing::warn!("no runtime: the tool mirror waits for the next load");
            return;
        }
        let load = self.latest.fetch_add(1, Ordering::SeqCst) + 1;
        let (latest, turn) = (
            std::sync::Arc::clone(&self.latest),
            std::sync::Arc::clone(&self.turn),
        );
        let stores = std::sync::Arc::clone(stores);
        let (scope, record) = (tools_scope(owner), catalog.records());
        crate::sprite_task::spawn(async move {
            let _turn = turn.lock().await;
            if latest.load(Ordering::SeqCst) != load {
                tracing::debug!(load, "a later load mirrors the tools");
                return;
            }
            let kind = littleguy_stores::aletheia::Mirrored::Tool;
            match stores.reconcile_docs(kind, &scope, &record).await {
                Ok(wrote) => tracing::debug!(wrote, "the tool mirror is level"),
                Err(error) => tracing::warn!(%error, "the tool mirror waits for the next load"),
            }
        });
    }
}

/// A meaning search over one kind of the mirror in one scope, for a
/// discover call.
#[cfg(any(feature = "catalog", feature = "skill-catalog"))]
pub struct MirrorSearch {
    /// The store of the mirror.
    stores: std::sync::Arc<littleguy_stores::aletheia::AletheiaStores>,
    /// The kind of the items.
    kind: littleguy_stores::aletheia::Mirrored,
    /// The scope of the items.
    scope: autumn_harvest_agent::memory::MemoryScope,
    /// Brings the mirror level before each search, when the record can
    /// change between two loads of the config.
    refresh: Option<std::sync::Arc<dyn Refresh>>,
}

#[cfg(any(feature = "catalog", feature = "skill-catalog"))]
impl std::fmt::Debug for MirrorSearch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MirrorSearch")
            .field("kind", &self.kind)
            .field("scope", &self.scope.as_str())
            .finish_non_exhaustive()
    }
}

#[cfg(any(feature = "catalog", feature = "skill-catalog"))]
impl MirrorSearch {
    /// The search of `kind` in `scope` of `stores`. `refresh` runs before
    /// each search.
    #[must_use]
    pub fn new(
        stores: &std::sync::Arc<littleguy_stores::aletheia::AletheiaStores>,
        kind: littleguy_stores::aletheia::Mirrored,
        scope: autumn_harvest_agent::memory::MemoryScope,
        refresh: Option<std::sync::Arc<dyn Refresh>>,
    ) -> Self {
        Self {
            stores: std::sync::Arc::clone(stores),
            kind,
            scope,
            refresh,
        }
    }
}

#[cfg(any(feature = "catalog", feature = "skill-catalog"))]
impl crate::discover::Meaning for MirrorSearch {
    fn closest<'a>(&'a self, query: &'a str, limit: usize) -> BoxFuture<'a, Option<Vec<String>>> {
        Box::pin(async move {
            if let Some(refresh) = &self.refresh {
                refresh.refresh().await;
            }
            match self
                .stores
                .closest_docs(self.kind, &self.scope, query, limit)
                .await
            {
                Ok(names) => Some(names),
                Err(error) => {
                    tracing::warn!(%error, kind = ?self.kind, "a discover call ranks by its words alone");
                    None
                }
            }
        })
    }
}

/// Keep refresh from seeing a half-installed skill. Never held over an await.
#[cfg(feature = "skills")]
pub fn lock_shelf() -> std::sync::MutexGuard<'static, ()> {
    static SHELF: std::sync::Mutex<()> = std::sync::Mutex::new(());
    SHELF
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A change to one folder may expose a duplicate or a skill beyond the limit.
#[cfg(feature = "skills")]
pub fn record_shelf(stores: &SqliteStores, before: &crate::skills::Shelf, dir: &std::path::Path) {
    let docs = |shelf: &crate::skills::Shelf| {
        shelf
            .skills
            .iter()
            .map(|s| (s.name.clone(), skill_text(s)))
            .collect()
    };
    // The file already changed. Do not skip validation and cleanup on failure.
    let result = crate::skills::load(dir)
        .and_then(|after| Ok(stores.record_skill_changes(&docs(before), &docs(&after))?));
    if let Err(error) = result {
        tracing::warn!(%error, "skill history missed a change; the next search repairs the current version");
    }
}

/// The text of `skill` in the mirror: when to load it, then the know-how.
#[cfg(feature = "skills")]
#[must_use]
pub fn skill_text(skill: &crate::skills::Skill) -> String {
    format!("{}\n\n{}", skill.description, skill.body)
}

#[cfg(all(test, any(feature = "plans", feature = "skills", feature = "scripts")))]
mod tests {
    use littleguy_core::embed::HashingEmbedder;
    use littleguy_stores::aletheia::RecallKind;
    use serde_json::json;

    use super::*;

    async fn stores() -> anyhow::Result<(Arc<SqliteStores>, Arc<AletheiaStores>)> {
        let record = SqliteStores::open_in_memory()?;
        record.set_mirror_scopes(Some((
            crate::mirror::plans_scope("mark"),
            crate::mirror::skills_scope("mark"),
        )));
        let record = Arc::new(record);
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
    async fn versions_between_searches_keep_their_dates() {
        let (record, stores) = stores().await.unwrap();
        let id = record
            .add_idea("first", "Walrus", "Rent a boat", 100)
            .unwrap();
        record
            .research_idea("second", id, "Check the pier", 200)
            .unwrap();
        record.drop_idea(id).unwrap();
        let mirror = KnowledgeMirror::new(&stores, &record, "mark");
        mirror.sync().await.unwrap();
        let mut query = recall("walrus", "ideas").unwrap();
        query.window = littleguy_stores::aletheia::Window::Then(150);
        let hits = stores.recall(&query).await.unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].at_ms, 100);
        assert!(!hits[0].current);
        assert!(!hits[0].text.contains("pier"));
        query.window = littleguy_stores::aletheia::Window::Then(200);
        assert!(
            stores.recall(&query).await.unwrap()[0]
                .text
                .contains("pier")
        );
        assert_eq!(mirror.sync().await.unwrap(), 0);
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
    #[tokio::test]
    async fn versions_between_searches_include_proposed_and_finished_goals() {
        use littleguy_stores::aletheia::Window;
        let (record, stores) = stores().await.unwrap();
        let id = record
            .propose_goal("proposal", "Walrus", "Visit the pier", None, None, 100)
            .unwrap();
        record.accept_goal(id, 200).unwrap();
        record
            .goal_progress("done", id, "Visited", true, 300)
            .unwrap();
        let mirror = KnowledgeMirror::new(&stores, &record, "mark");
        mirror.sync().await.unwrap();
        let mut query = recall("walrus", "goals").unwrap();
        for (then, status) in [(100, "proposed"), (200, "active")] {
            query.window = Window::Then(then);
            let hits = stores.recall(&query).await.unwrap();
            assert_eq!(hits.len(), 1);
            assert!(hits[0].text.contains(status));
            assert!(!hits[0].current);
        }
        query.window = Window::Then(300);
        assert_eq!(stores.recall(&query).await.unwrap().len(), 0);
    }

    #[cfg(feature = "plans")]
    #[test]
    fn a_goal_text_names_its_status_and_progress() {
        use littleguy_stores::plans::{Goal, Note};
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
        let mut changed = script.clone();
        changed.description = "Sorts files by age.".into();
        changed.accepted_ms = 5;
        record.put_owner_script(&changed).unwrap();
        mirror.refresh().await;
        let hits = stores
            .recall(&recall("files of a repository by size", "scripts").unwrap())
            .await
            .unwrap();
        assert_eq!(hits[0].kind, RecallKind::Script);
        assert_eq!(hits[0].at_ms, 2);
        assert!(!hits[0].current);
        assert_eq!(hits[0].name.as_deref(), Some("walk-repo"));
        assert!(!hits[0].text.contains("import os"));
        let mut query = recall("Sorts files by age", "scripts").unwrap();
        query.window = littleguy_stores::aletheia::Window::Then(5);
        let replacement = stores.recall(&query).await.unwrap();
        assert_eq!(replacement[0].at_ms, 5);
        assert!(replacement[0].text.contains("Sorts files by age"));
        record.retire_script("walk-repo").unwrap();
        let gap = jiff::Timestamp::now().as_millisecond();
        changed.accepted_ms = gap + 1;
        record.put_owner_script(&changed).unwrap();
        mirror.refresh().await;
        query.window = littleguy_stores::aletheia::Window::Then(gap);
        assert_eq!(stores.recall(&query).await.unwrap(), []);
    }
}

#[cfg(all(test, any(feature = "catalog", feature = "skill-catalog")))]
mod search_tests {
    use std::sync::Arc;

    use autumn_harvest_agent::{RunId, ToolContext};
    use littleguy_core::embed::HashingEmbedder;
    use littleguy_stores::aletheia::{AletheiaStores, Mirrored};
    use serde_json::json;

    use super::*;
    use crate::discover::ByMeaning;
    #[cfg(feature = "catalog")]
    use crate::discover::Meaning;

    async fn stores() -> anyhow::Result<Arc<AletheiaStores>> {
        Ok(Arc::new(
            AletheiaStores::open_in_memory(Arc::new(HashingEmbedder::default()), 0).await?,
        ))
    }

    fn ctx() -> ToolContext {
        ToolContext::new(RunId::new("r"), String::from("c"))
    }

    #[cfg(feature = "catalog")]
    #[tokio::test]
    async fn each_load_mirrors_the_catalog_tools_and_discover_finds_them() {
        use autumn_harvest_agent::{FnTool, Tool, ToolEffect};

        let tool = |name: &str, about: &str| -> Arc<dyn Tool> {
            Arc::new(
                FnTool::new(name, about, json!({}), |_| async { Ok(json!("done")) })
                    .effect(ToolEffect::ReadOnly),
            )
        };
        let catalog = crate::catalog::Catalog::new(
            &[
                tool("mail_send", "Sends a mail to a person."),
                tool("tide_table", "Gives the high water times of a harbour."),
            ],
            &[],
        );
        let stores = stores().await.unwrap();
        ToolMirror::default().mirror(&stores, "mark", &catalog);
        let scope = tools_scope("mark");
        assert_eq!(
            scope.as_str(),
            format!("{}:tools", crate::recall::scope_of("mark").as_str())
        );
        for _ in 0..200 {
            if stores.mirrored_docs(Mirrored::Tool, &scope).await.unwrap() == catalog.records() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        assert_eq!(
            stores.mirrored_docs(Mirrored::Tool, &scope).await.unwrap(),
            catalog.records()
        );
        let search = MirrorSearch::new(&stores, Mirrored::Tool, scope, None);
        assert!(format!("{search:?}").contains("Tool"));
        assert_eq!(
            search.closest("harbour water", 5).await,
            Some(vec![String::from("tide_table")])
        );
        let catalog = Arc::new(catalog);
        catalog.search_by(ByMeaning::new(Arc::new(search)));
        let discover = crate::catalog::tools(&catalog)
            .into_iter()
            .find(|tool| tool.name() == littleguy_core::catalog::DISCOVER_TOOLS)
            .unwrap();
        let out = discover
            .execute(json!({"query": "harbour water"}), &ctx())
            .await
            .unwrap();
        assert_eq!(out["tools"][0]["name"], "tide_table");
    }

    #[cfg(feature = "catalog")]
    #[test]
    fn a_mirror_outside_a_runtime_writes_nothing() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let stores = runtime.block_on(stores()).unwrap();
        let catalog = one_tool("Gives the high water times.");
        ToolMirror::default().mirror(&stores, "mark", &catalog);
        let mirrored = runtime
            .block_on(stores.mirrored_docs(Mirrored::Tool, &tools_scope("mark")))
            .unwrap();
        assert_eq!(mirrored, std::collections::BTreeMap::new());
    }

    #[cfg(feature = "catalog")]
    fn one_tool(about: &str) -> crate::catalog::Catalog {
        let tool: Arc<dyn autumn_harvest_agent::Tool> = Arc::new(
            autumn_harvest_agent::FnTool::new("tide_table", about, json!({}), |_| async {
                Ok(json!("done"))
            }),
        );
        crate::catalog::Catalog::new(&[tool], &[])
    }

    /// The tools of the mirror of "mark", once they equal `want` or after
    /// a second.
    #[cfg(feature = "catalog")]
    async fn settled(
        stores: &AletheiaStores,
        want: &std::collections::BTreeMap<String, String>,
    ) -> anyhow::Result<std::collections::BTreeMap<String, String>> {
        let mut mirrored = std::collections::BTreeMap::new();
        for _ in 0..200 {
            mirrored = stores
                .mirrored_docs(Mirrored::Tool, &tools_scope("mark"))
                .await?;
            if mirrored == *want {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        Ok(mirrored)
    }

    #[cfg(feature = "catalog")]
    #[tokio::test]
    async fn a_superseded_load_writes_nothing() {
        let stores = stores().await.unwrap();
        let mirror = ToolMirror::default();
        let turn = Arc::clone(&mirror.turn);
        let held = turn.lock().await;
        mirror.mirror(&stores, "mark", &one_tool("Old high water times."));
        // A later load takes the next number before the first reconcile runs.
        mirror
            .latest
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        drop(held);
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let _wait = turn.lock().await;
        let mirrored = stores
            .mirrored_docs(Mirrored::Tool, &tools_scope("mark"))
            .await
            .unwrap();
        assert_eq!(mirrored, std::collections::BTreeMap::new());
    }

    #[cfg(feature = "catalog")]
    #[tokio::test]
    async fn the_newest_load_wins_whatever_order_the_tasks_run() {
        let stores = stores().await.unwrap();
        let mirror = ToolMirror::default();
        let held = mirror.turn.lock().await;
        let old = one_tool("Old high water times.");
        let new = one_tool("New high water times.");
        mirror.mirror(&stores, "mark", &old);
        mirror.mirror(&stores, "mark", &new);
        drop(held);
        assert_eq!(
            settled(&stores, &new.records()).await.unwrap(),
            new.records()
        );
        // The old reconcile never writes after the new one.
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let _wait = mirror.turn.lock().await;
        assert_eq!(
            settled(&stores, &new.records()).await.unwrap(),
            new.records()
        );
    }

    #[cfg(feature = "skill-catalog")]
    #[tokio::test]
    async fn discover_skills_finds_a_skill_by_the_words_of_its_body() {
        let stores = stores().await.unwrap();
        let record = Arc::new(SqliteStores::open_in_memory().unwrap());
        let dir = tempfile::tempdir().unwrap();
        crate::skills::write(
            dir.path(),
            "refund",
            "Pay a customer back.",
            "Open the billing portal and fill in the form.",
            "mark",
        )
        .unwrap();
        let skills_dir = crate::plans::SkillsDir::default();
        skills_dir.set(Some(dir.path().to_path_buf()));
        let words = crate::skill_catalog::tool(&skills_dir, None);
        let out = words
            .execute(json!({"query": "billing portal"}), &ctx())
            .await
            .unwrap();
        assert_eq!(
            out["matches"], 0,
            "the body holds the words, not the description"
        );
        // The refresh mirrors the skill at the first search.
        let refresh = KnowledgeMirror::new(&stores, &record, "mark")
            .with_skills(&skills_dir)
            .skills_only();
        let search = MirrorSearch::new(
            &stores,
            Mirrored::Skill,
            skills_scope("mark"),
            Some(Arc::new(refresh)),
        );
        let meaning =
            crate::skill_catalog::tool(&skills_dir, Some(ByMeaning::new(Arc::new(search))));
        let out = meaning
            .execute(json!({"query": "billing portal"}), &ctx())
            .await
            .unwrap();
        assert_eq!(out["skills"][0]["name"], "refund");
        assert_eq!(out["matches"], 1);
    }

    #[cfg(feature = "skill-catalog")]
    #[tokio::test]
    async fn a_skills_only_sync_with_no_folder_writes_nothing() {
        let stores = stores().await.unwrap();
        let record = Arc::new(SqliteStores::open_in_memory().unwrap());
        let mirror = KnowledgeMirror::new(&stores, &record, "mark")
            .with_skills(&crate::plans::SkillsDir::default());
        assert_eq!(mirror.sync_skills().await.unwrap(), 0);
        mirror.skills_only().refresh().await;
    }
}
