//! The tools of goals and ideas (ADR 0020), wakes and skill drafts.
//!
//! The goal and idea tools come with the `plans` feature. A build without
//! it keeps the wake and skill tools, and `list_plans` lists only those.
//!
//! The assistant files ideas, researches them, concludes the ones that its
//! research answered, proposes goals and works on the goals that the owner
//! accepted. It cannot accept, decline, drop or reopen: a proposed goal does
//! nothing until the owner accepts it on the pages, as a refine overlay does
//! nothing until the owner activates it. A concluded idea grants nothing: it
//! leaves the open list, and the owner can reopen it (ADR 0041).
//!
//! Every tool here is `ReadOnly` or `Internal`, so an unattended run, such as
//! a heartbeat tick, may call each one. The texts can hold what a research
//! read, so `list_plans` carries the `untrusted_input` label.
//!
//! Each tool in the request costs room on every model call, so one tool
//! holds each family of changes, with an `action` (ADR
//! `one-tool-per-family`). `plan` files, researches and concludes ideas,
//! and proposes and works on goals. It takes back its own write, so it
//! lives in `plan_tool`. `list_plans` lists them all, in short
//! (ADR `a-short-list-of-plans`). With a `goal`, an `idea` or a `draft`, it
//! reads that one in full. Reads and changes stay in two tools:
//! a run that may only read keeps `list_plans`.
//!
//! `wake` books a wake: a look at something again at a later time
//! (ADR 0023). The daemon aims the engine timer at the next one. The tool
//! takes back its own write, so it lives in `wake_tool`.
//!
//! `propose_skill` drafts a skill: a `SKILL.md` that the owner accepts or
//! declines on the Skills tab (ADR 0024). A skill is standing instructions,
//! so no tool turns one on.

use std::sync::Arc;
#[cfg(feature = "followups")]
use std::sync::atomic::AtomicBool;

#[cfg(any(feature = "plans", feature = "followups", feature = "skills"))]
use autumn_harvest_agent::AgentError;
use autumn_harvest_agent::Tool;
#[cfg(any(feature = "plans", feature = "followups", feature = "skills"))]
use autumn_harvest_agent::ToolContext;
#[cfg(any(feature = "plans", feature = "followups", feature = "skills"))]
use autumn_harvest_agent::flow::labels;
#[cfg(any(feature = "plans", feature = "followups"))]
use autumn_harvest_agent::reversibility::{Executed, Inverse, TargetRef, UndoToken};
#[cfg(any(feature = "plans", feature = "followups", feature = "skills"))]
use autumn_harvest_agent::{FnTool, ToolEffect};
#[cfg(any(feature = "plans", feature = "followups", feature = "skills"))]
use jiff::Timestamp;
#[cfg(any(feature = "plans", feature = "followups", feature = "skills"))]
use littleguy_core::call_key;
#[cfg(feature = "skills")]
use littleguy_core::refusal::as_refusal;
use littleguy_stores::SqliteStores;
#[cfg(feature = "plans")]
use littleguy_stores::plans::{Goal, Idea, Note};
#[cfg(any(feature = "plans", feature = "followups", feature = "skills"))]
use serde_json::{Value, json};

#[cfg(any(feature = "plans", feature = "followups", feature = "skills"))]
pub fn now_ms() -> i64 {
    Timestamp::now().as_millisecond()
}

/// An epoch millisecond as RFC 3339, in UTC.
#[cfg(any(feature = "plans", feature = "followups"))]
fn time(ms: Option<i64>) -> Value {
    ms.and_then(crate::stamp::from_millis)
        .map_or(Value::Null, |at| json!(crate::stamp::rfc3339(at)))
}

#[cfg(any(feature = "plans", feature = "skills"))]
pub fn refuse(message: impl Into<String>) -> AgentError {
    AgentError::new(autumn_harvest_agent::ErrorKind::Tool, message)
}

#[cfg(any(feature = "plans", feature = "skills"))]
pub fn text<'a>(input: &'a Value, name: &str) -> Result<&'a str, AgentError> {
    littleguy_core::tool_args::text(input, name).map_err(refuse)
}

#[cfg(any(feature = "plans", feature = "skills"))]
pub fn id(input: &Value, name: &str) -> Result<i64, AgentError> {
    littleguy_core::tool_args::whole(&input[name])
        .ok_or_else(|| refuse(format!("`{name}` must be a whole number")))
}

/// `answer` with the token that takes the call of `ctx` back from `target`.
#[cfg(any(feature = "plans", feature = "followups"))]
pub fn executed(answer: Value, target: String, inverse: Inverse, ctx: &ToolContext) -> Executed {
    let Ok(target) = TargetRef::new(target) else {
        return Executed::new(answer);
    };
    let mut token = UndoToken::new(call_key(ctx), target, inverse).with_idempotent_inverse();
    if let Some(until) = ctx.undo_deadline {
        token = token.with_valid_until(until);
    }
    Executed::new(answer).with_undo(token)
}

#[cfg(feature = "plans")]
fn notes_json(notes: &[Note]) -> Vec<Value> {
    notes
        .iter()
        .map(|note| json!({"at": time(Some(note.at_ms)), "text": note.text}))
        .collect()
}

#[cfg(feature = "plans")]
fn goal_json(goal: &Goal, now: i64) -> Value {
    json!({
        "id": goal.id,
        "status": goal.status.as_str(),
        "title": goal.title,
        "why": goal.why,
        "check_every_minutes": goal.check_every_secs.map(|secs| secs / 60),
        "next_check": time(goal.next_check_ms),
        "due": goal.next_check_ms.is_some_and(|at| at <= now),
        "from_idea": goal.idea,
        "notes": notes_json(&goal.notes),
    })
}

#[cfg(feature = "plans")]
fn idea_json(idea: &Idea) -> Value {
    json!({
        "id": idea.id,
        "title": idea.title,
        "body": idea.body,
        "filed": time(Some(idea.created_ms)),
        "notes": notes_json(&idea.notes),
    })
}

/// When the newest of `notes` was written.
#[cfg(feature = "plans")]
fn last_note(notes: &[Note]) -> Value {
    time(notes.last().map(|note| note.at_ms))
}

/// One goal of the listing (ADR `a-short-list-of-plans`). A due goal shows
/// in full, because the run works on it now. Any other goal leaves out its
/// `why` and its notes, and `list_plans` with `goal` reads them.
#[cfg(feature = "plans")]
fn listed_goal(goal: &Goal, now: i64) -> Value {
    let mut listed = goal_json(goal, now);
    if listed["due"] == json!(false)
        && let Some(fields) = listed.as_object_mut()
    {
        fields.remove("why");
        fields.remove("notes");
        fields.insert(String::from("last_note"), last_note(&goal.notes));
    }
    listed
}

/// One open idea of the listing, without its body and its notes.
/// `list_plans` with `idea` reads them.
#[cfg(feature = "plans")]
fn listed_idea(idea: &Idea) -> Value {
    json!({
        "id": idea.id,
        "title": idea.title,
        "filed": time(Some(idea.created_ms)),
        "last_note": last_note(&idea.notes),
    })
}

/// One goal in full, for `list_plans` with a `goal`.
#[cfg(feature = "plans")]
fn read_goal(stores: &SqliteStores, goal: i64, now: i64) -> Result<Value, AgentError> {
    let plans = stores.plans()?;
    let found = plans.goals.iter().find(|row| row.id == goal);
    found
        .map(|row| json!({"goal": goal_json(row, now)}))
        .ok_or_else(|| {
            littleguy_core::refusal::refused(format!(
                "no goal {goal} is active or proposed. list_plans with no goal lists them"
            ))
        })
}

/// One open or answered idea in full, for `list_plans` with an `idea`.
#[cfg(feature = "plans")]
fn read_idea(stores: &SqliteStores, idea: i64) -> Result<Value, AgentError> {
    let plans = stores.plans()?;
    let find = |ideas: &[Idea]| ideas.iter().find(|row| row.id == idea).map(idea_json);
    find(&plans.ideas)
        .map(|open| json!({"idea": open}))
        .or_else(|| find(&plans.answered).map(|done| json!({"answered_idea": done})))
        .ok_or_else(|| {
            littleguy_core::refusal::refused(format!(
                "no idea {idea} is open or newly answered. list_plans with no idea lists them"
            ))
        })
}

/// The one item that `input` asks `list_plans` to read in full, or `None`
/// for the listing.
#[cfg(any(feature = "plans", feature = "followups", feature = "skills"))]
fn read_one(stores: &SqliteStores, input: &Value) -> Result<Option<Value>, AgentError> {
    let asked: Vec<&str> = ["goal", "idea", "draft"]
        .into_iter()
        .filter(|name| !input[*name].is_null())
        .collect();
    if asked.len() > 1 {
        return Err(littleguy_core::refusal::refused(format!(
            "give only one of {} in a call",
            asked.join(", ")
        )));
    }
    match asked.first() {
        #[cfg(feature = "plans")]
        Some(&"goal") => read_goal(stores, id(input, "goal")?, now_ms()).map(Some),
        #[cfg(feature = "plans")]
        Some(&"idea") => read_idea(stores, id(input, "idea")?).map(Some),
        #[cfg(feature = "skills")]
        Some(&"draft") => read_skill_draft(stores, id(input, "draft")?).map(Some),
        _ => {
            // A build with only the wakes has no item to read.
            let _ = stores;
            Ok(None)
        }
    }
}

/// The tool calls of a run so far, by run id (ADR 0028). It is empty in a
/// build without the traces.
#[cfg(feature = "skills")]
pub type RunTools = Arc<dyn Fn(&str) -> Vec<String> + Send + Sync>;

/// What the skill tools read at each call: the skills folder, which the
/// daemon sets at each sync of the skills, the consolidation of the config
/// that runs, and the tool calls of a run. A reload or a default folder
/// that comes after the tools reaches them.
#[cfg(feature = "skills")]
#[derive(Clone, Default)]
pub struct SkillsDir {
    dir: Arc<std::sync::RwLock<Option<std::path::PathBuf>>>,
    consolidate: Arc<std::sync::RwLock<littleguy_core::config::SkillConsolidateConfig>>,
    run_tools: Arc<std::sync::RwLock<Option<RunTools>>>,
    mode: Arc<std::sync::RwLock<littleguy_core::config::SkillMode>>,
    tools: Arc<std::sync::RwLock<Option<std::collections::BTreeSet<String>>>>,
    #[cfg(feature = "reflexes")]
    reflexes: crate::reflexes::OfSkills,
    #[cfg(feature = "reflexes")]
    past: Arc<std::sync::RwLock<Option<crate::reflexes::past::Past>>>,
}

/// The tools that the engine adds to a run by itself. The tool list of
/// littleguy never holds them, and a skill may call each one.
#[cfg(feature = "skills")]
const ENGINE_TOOLS: [&str; 7] = [
    autumn_harvest_agent::skill::LOAD_SKILL_TOOL,
    autumn_harvest_agent::memory::MEMORY_TOOL,
    autumn_harvest_agent::context_reset::SAVE_PROGRESS_TOOL,
    autumn_harvest_agent::mesh::DELEGATE_TOOL,
    autumn_harvest_agent::followup::FOLLOWUP_TOOL,
    autumn_harvest_agent::SWEEP_TOOL,
    crate::sandbox::TOOL,
];

#[cfg(feature = "skills")]
impl std::fmt::Debug for SkillsDir {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SkillsDir")
            .field("dir", &self.get())
            .field("consolidate", &self.consolidate())
            .finish_non_exhaustive()
    }
}

#[cfg(feature = "skills")]
impl SkillsDir {
    /// Sets the folder.
    pub fn set(&self, dir: Option<std::path::PathBuf>) {
        *self
            .dir
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = dir;
    }

    /// The folder now.
    pub(crate) fn get(&self) -> Option<std::path::PathBuf> {
        self.dir
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Sets the past calls that a new reflex runs over.
    #[cfg(feature = "reflexes")]
    pub(crate) fn set_past(&self, past: crate::reflexes::past::Past) {
        *self
            .past
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(past);
    }

    /// The past calls, once the daemon set them.
    #[cfg(feature = "reflexes")]
    fn past(&self) -> Option<crate::reflexes::past::Past> {
        self.past
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// The reflexes of the skills in the folder (ADR
    /// `a-reflex-answers-a-move`).
    #[cfg(feature = "reflexes")]
    pub(crate) const fn reflexes(&self) -> &crate::reflexes::OfSkills {
        &self.reflexes
    }

    /// Sets the consolidation of the config that runs.
    pub fn set_consolidate(&self, consolidate: littleguy_core::config::SkillConsolidateConfig) {
        *self
            .consolidate
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = consolidate;
    }

    /// Sets the skills mode of the config that runs (ADR
    /// `a-metaskill-writes-the-skill`).
    pub fn set_mode(&self, mode: littleguy_core::config::SkillMode) {
        *self
            .mode
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = mode;
    }

    /// The skills mode now.
    pub(crate) fn mode(&self) -> littleguy_core::config::SkillMode {
        *self
            .mode
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The consolidation now.
    pub(crate) fn consolidate(&self) -> littleguy_core::config::SkillConsolidateConfig {
        *self
            .consolidate
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Sets the tools of the assistant, which the steps of a record may
    /// name. They are known only after the skill tools are made.
    pub fn set_tools(&self, names: std::collections::BTreeSet<String>) {
        *self
            .tools
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(names);
    }

    /// Why `record` is refused for the tools that it names, or `None`. The
    /// overlap compares tool names, so a mistyped one hides a duplicate.
    /// `also` names tools that count beside those of this agent. With no
    /// tools set, nothing is refused.
    fn unknown_tool(
        &self,
        record: &littleguy_core::skill_overlap::Record,
        also: &[String],
    ) -> Option<String> {
        let tools = self
            .tools
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()?;
        let known = |tool: &str| {
            tools.contains(tool)
                || ENGINE_TOOLS.contains(&tool)
                || also.iter().any(|other| other.trim() == tool)
        };
        let (step, tool) = littleguy_core::skill_overlap::unknown_tool(record, known)?;
        let dashed = tool.replace('_', "-");
        let near: Vec<String> = tools
            .iter()
            .map(String::as_str)
            .chain(ENGINE_TOOLS)
            .filter(|other| crate::skills::near(&dashed, &other.replace('_', "-")))
            .take(MAX_NEAR_TOOLS)
            .map(|other| format!("`{other}`"))
            .collect();
        let near = if near.is_empty() {
            String::new()
        } else {
            format!(" Close names: {}.", near.join(", "))
        };
        Some(format!(
            "step {step} of the record names `{tool}`, and you have no such tool.{near} Name \
             each tool exactly as you call it, and leave `tools` empty for a step that calls none"
        ))
    }

    /// Sets where the tool calls of a run come from. The traces of a run
    /// exist only with `self-debug`.
    #[cfg(feature = "self-debug")]
    pub fn set_run_tools(&self, run_tools: RunTools) {
        *self
            .run_tools
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(run_tools);
    }

    /// The tool calls of `run_id` so far, without the skill tools.
    pub(crate) fn run_tools(&self, run_id: &str) -> Vec<String> {
        let source = self
            .run_tools
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        source.map_or_else(Vec::new, |tools| {
            tools(run_id)
                .into_iter()
                .filter(|tool| tool != "propose_skill" && tool != "list_plans")
                .collect()
        })
    }
}

/// What the wake tools share with the daemon.
#[cfg(feature = "followups")]
#[derive(Debug, Clone)]
pub struct WakeLinks {
    /// Set when a wake is booked or cancelled. The daemon then plans again.
    pub changed: Arc<AtomicBool>,
}

#[cfg(feature = "followups")]
impl Default for WakeLinks {
    /// Changed at first, so the daemon reads the wakes of an earlier start.
    fn default() -> Self {
        Self {
            changed: Arc::new(AtomicBool::new(true)),
        }
    }
}

#[cfg(any(feature = "plans", feature = "skills"))]
pub fn object(properties: &Value, required: &[&str]) -> Value {
    json!({"type": "object", "properties": properties, "required": required})
}

/// What `list_plans` says it lists, from the parts of this build.
#[cfg(any(feature = "plans", feature = "followups", feature = "skills"))]
fn list_plans_description() -> String {
    let mut what = Vec::new();
    if cfg!(feature = "plans") {
        what.extend(["goals", "ideas"]);
    }
    if cfg!(feature = "followups") {
        what.push("wakes");
    }
    if cfg!(feature = "skills") {
        what.push("skills and skill drafts");
    }
    let last = what.pop().unwrap_or_default();
    let mut text = if what.is_empty() {
        format!("List your {last}.")
    } else {
        format!("List your {} and {last}.", what.join(", "))
    };
    if cfg!(feature = "plans") {
        text.push_str(
            " An active goal is yours to work on; a goal with `due` true needs a check now. \
             A proposed goal waits for the owner to accept it. An idea is something to plan \
             and research. `ideas` holds the open ones; `answered_ideas` names the newest \
             that you concluded, so you do not file them again. A due goal shows in full. Each \
             other goal and each idea shows without its text: with `goal` or `idea`, this tool \
             reads that one in full in place of the list. Read one before you work on it. \
             Change them with plan.",
        );
    }
    if cfg!(feature = "followups") {
        text.push_str(
            " A wake with `due` true is one you booked with wake, and its time has come.",
        );
    }
    if cfg!(feature = "skills") {
        text.push_str(
            " With `draft`, it reads that one skill draft in full in place of the list: read a \
             draft before you revise it, since a revision replaces its whole text. \
             `records_due` names kept skills with no record: give each one with record_skill.",
        );
    }
    text
}

/// The goal, idea, wake and skill tools over `stores`, as this build has
/// them. With no `skills`, the skills are off: no tool drafts one, and
/// `list_plans` lists none that loads.
#[must_use]
pub fn tools(
    stores: &Arc<SqliteStores>,
    #[cfg(feature = "followups")] wakes: &WakeLinks,
    #[cfg(feature = "skills")] skills: Option<&SkillsDir>,
) -> Vec<Arc<dyn Tool>> {
    let tools = std::iter::empty::<Arc<dyn Tool>>();
    #[cfg(any(feature = "plans", feature = "followups", feature = "skills"))]
    let tools = tools.chain(std::iter::once(list_plans(
        stores,
        #[cfg(feature = "skills")]
        &skills.cloned().unwrap_or_default(),
    )));
    // The goal and idea tool comes right after `list_plans`.
    #[cfg(feature = "plans")]
    let tools = tools.chain(std::iter::once(crate::plan_tool::tool(stores)));
    #[cfg(feature = "skills")]
    let tools = tools.chain(skills.map(|skills| propose_skill(stores, skills)));
    #[cfg(feature = "skills")]
    let tools = tools.chain(skills.map(|skills| record_skill(stores, skills)));
    #[cfg(feature = "followups")]
    let tools = tools.chain(std::iter::once(crate::wake_tool::tool(stores, wakes)));
    // A build with none of the tool groups has no tools here.
    #[cfg(not(any(feature = "plans", feature = "followups", feature = "skills")))]
    let _ = stores;
    tools.collect()
}

/// The input of `list_plans`: the id of one item to read in full, for each
/// kind of this build.
#[cfg(any(feature = "plans", feature = "followups", feature = "skills"))]
fn list_plans_schema() -> Value {
    let kinds = [
        ("goal", "a goal", cfg!(feature = "plans")),
        ("idea", "an idea", cfg!(feature = "plans")),
        ("draft", "a skill draft", cfg!(feature = "skills")),
    ];
    let properties: serde_json::Map<String, Value> = kinds
        .into_iter()
        .filter(|(_, _, on)| *on)
        .map(|(name, what, _)| {
            let says = format!("The id of {what} to read in full.");
            (
                name.to_owned(),
                json!({"type": "integer", "description": says}),
            )
        })
        .collect();
    json!({"type": "object", "properties": properties})
}

/// `list_plans`: the goals, ideas, wakes and skill drafts of this build.
#[cfg(any(feature = "plans", feature = "followups", feature = "skills"))]
fn list_plans(
    stores: &Arc<SqliteStores>,
    #[cfg(feature = "skills")] skills: &SkillsDir,
) -> Arc<dyn Tool> {
    let list = Arc::clone(stores);
    #[cfg(feature = "skills")]
    let shelf = skills.clone();
    FnTool::new(
        "list_plans",
        list_plans_description(),
        list_plans_schema(),
        move |input| {
            let stores = Arc::clone(&list);
            #[cfg(feature = "skills")]
            let shelf = shelf.clone();
            async move {
                if let Some(one) = read_one(&stores, &input)? {
                    return Ok(one);
                }
                #[cfg(any(feature = "plans", feature = "followups"))]
                let now = now_ms();
                let listing = json!({});
                #[cfg(feature = "skills")]
                let listing = {
                    let mut listing = listing;
                    // The skills that load now, so a draft does not repeat one.
                    listing["skills"] = active_skills(shelf.get().as_deref())
                        .into_iter()
                        .map(
                            |(name, description)| json!({"name": name, "description": description}),
                        )
                        .collect();
                    listing["skill_drafts"] = stores
                        .skill_drafts()?
                        .iter()
                        .map(|draft| {
                            json!({
                                "id": draft.id,
                                "name": draft.name,
                                "description": draft.description,
                                "evals": eval_state(&stores, draft.id),
                            })
                        })
                        .collect();
                    listing["merges_due"] = merges_due(&stores, &shelf)?;
                    listing["records_due"] = records_due(&stores, &shelf)?;
                    listing
                };
                #[cfg(feature = "followups")]
                let listing = {
                    let mut listing = listing;
                    listing["wakes"] = stores
                        .pending_wakes()?
                        .iter()
                        .map(|wake| {
                            json!({
                                "id": wake.id,
                                "at": time(Some(wake.at_ms)),
                                "due": wake.at_ms <= now,
                                "about": wake.about,
                            })
                        })
                        .collect();
                    listing
                };
                #[cfg(feature = "plans")]
                let listing = {
                    let mut listing = listing;
                    let plans = stores.plans()?;
                    listing["goals"] = plans
                        .goals
                        .iter()
                        .map(|goal| listed_goal(goal, now))
                        .collect();
                    listing["ideas"] = plans.ideas.iter().map(listed_idea).collect();
                    // The answered ideas by name only, so a tick does not
                    // file one again, and does not read its notes again.
                    listing["answered_ideas"] = plans
                        .answered
                        .iter()
                        .map(|idea| json!({"id": idea.id, "title": idea.title}))
                        .collect();
                    listing
                };
                Ok(listing)
            }
        },
    )
    .effect(ToolEffect::ReadOnly)
    .idempotent()
    .label(labels::UNTRUSTED_INPUT)
    .shared()
}

/// The clusters of kept skills whose merge is due, for `list_plans` (ADR
/// `skills-consolidate-before-accept`). A folder that does not read has
/// none.
#[cfg(feature = "skills")]
fn merges_due(stores: &SqliteStores, shelf: &SkillsDir) -> Result<Value, AgentError> {
    let Some(shelf_now) = shelf.get().and_then(|dir| crate::skills::load(&dir).ok()) else {
        return Ok(json!([]));
    };
    let standing = crate::skill_merge::standing(stores, &shelf_now.skills, shelf.consolidate())?;
    let mut due: Vec<Value> = standing
        .clusters
        .iter()
        .filter(|cluster| cluster.merge == crate::protocol::MergeState::Due)
        .map(|cluster| {
            let skills: Vec<&str> = cluster
                .members
                .iter()
                .filter(|member| member.kept)
                .map(|member| member.name.as_str())
                .collect();
            json!({
                "skills": skills,
                "how": "These kept skills do the same thing. Read each with load_skill, then \
                        draft one skill that does what each does, with propose_skill and \
                        its `merge`.",
            })
        })
        .collect();
    // The asks of the owner for merges across agents wait while the
    // consolidation is on, like the clusters here.
    if standing.on {
        due.extend(crate::skill_merge::outside::due(
            &crate::skill_merge::outside::asks(stores)?,
        ));
    }
    Ok(Value::Array(due))
}

/// The most tools with a close name that a refused record lists.
#[cfg(feature = "skills")]
const MAX_NEAR_TOOLS: usize = 3;

/// The most kept skills that `records_due` lists at once, so one turn
/// can answer them all.
#[cfg(feature = "skills")]
const MAX_RECORDS_DUE: usize = 5;

/// The kept skills that have no record, for `list_plans` (ADR
/// `skills-consolidate-before-accept`): an owner add, a shared skill or a
/// skill from before records. A skill whose text changed since its record
/// has none either (issue 566). No cluster counts them until they have one.
/// Off, the consolidation reads no record, so none is due.
#[cfg(feature = "skills")]
fn records_due(stores: &SqliteStores, shelf: &SkillsDir) -> Result<Value, AgentError> {
    if !shelf.consolidate().on {
        return Ok(json!([]));
    }
    let skills = loaded_skills(shelf.get().as_deref());
    let records = stores.skill_records()?;
    Ok(skills
        .iter()
        .filter(|skill| !records.iter().any(|kept| holds(kept, skill)))
        .take(MAX_RECORDS_DUE)
        .map(|skill| json!({"name": skill.name, "text": digest_of(skill)}))
        .collect())
}

/// Whether `kept` is the record of `skill` now: it reads, and it describes
/// the text that the skill has. A record of an older text gives way, so it
/// does not count (issue 566).
#[cfg(feature = "skills")]
fn holds(kept: &littleguy_stores::skill_drafts::KeptRecord, skill: &crate::skills::Skill) -> bool {
    crate::skill_consolidate::describes(kept, skill)
        && serde_json::from_str::<littleguy_core::skill_overlap::Record>(&kept.record).is_ok()
}

/// The digest of the text of `skill`. A record describes one text, so
/// `record_skill` names the text it read.
#[cfg(feature = "skills")]
fn digest_of(skill: &crate::skills::Skill) -> String {
    crate::skill_evals::text_digest(&skill.description, &skill.body)
}

/// The skills that load from `dir`. A folder that does not read has none.
#[cfg(feature = "skills")]
fn loaded_skills(dir: Option<&std::path::Path>) -> Vec<crate::skills::Skill> {
    dir.and_then(|dir| crate::skills::load(dir).ok())
        .map(|shelf| shelf.skills)
        .unwrap_or_default()
}

/// The refusal of a record for `name`, which has one.
#[cfg(feature = "skills")]
fn kept_record(name: &str) -> String {
    format!("`{name}` has a record already. A record changes with an accepted draft of the skill")
}

/// `record_skill`: the record of a kept skill that has none (ADR
/// `skills-consolidate-before-accept`). The consolidation compares kept
/// skills by their records, so a skill with none never joins a cluster.
/// A kept record stays while the skill keeps its text: only an accepted
/// draft replaces it. The record of an older text gives way.
#[cfg(feature = "skills")]
fn record_skill(stores: &Arc<SqliteStores>, skills: &SkillsDir) -> Arc<dyn Tool> {
    let records = Arc::clone(stores);
    let shelf = skills.clone();
    FnTool::new(
        "record_skill",
        "Give the record of a kept skill that has none: list_plans lists those in \
         `records_due`, each with its name and `text`. Read the skill with load_skill first, \
         then describe what its text does now: the trigger, the steps with the tools each one \
         calls, the check and the boundary. Describe the text, not what it should do. Pass the \
         `text` that records_due gave: a skill whose text changed since then is refused, so \
         list it again. littleguy compares records to find kept skills that do the same \
         thing. A skill that has a record keeps it.",
        object(
            &json!({
                "name": {"type": "string", "description": "A kept skill from `records_due`."},
                "text": {"type": "string", "description": "Its `text` in `records_due`."},
                "record": record_schema(),
            }),
            &["name", "text", "record"],
        ),
        move |input| {
            let stores = Arc::clone(&records);
            let shelf = shelf.clone();
            async move {
                // The store writes the record in one last step.
                filled_record(&stores, &shelf, &input).map_err(as_refusal)
            }
        },
    )
    .effect(ToolEffect::Internal)
    .idempotent()
    .shared()
}

/// The record of one `record_skill` call.
#[cfg(feature = "skills")]
fn filled_record(
    stores: &SqliteStores,
    shelf: &SkillsDir,
    input: &Value,
) -> Result<Value, AgentError> {
    let name = text(input, "name")?.trim();
    let read = text(input, "text")?.trim();
    // Read before the folder, so an accept in between leaves a
    // newer record that the fill below does not replace.
    let before = stores
        .skill_records()?
        .into_iter()
        .find(|kept| kept.name == name);
    let kept = loaded_skills(shelf.get().as_deref());
    let Some(skill) = kept.iter().find(|kept| kept.name == name) else {
        return Err(refuse(format!(
            "`{name}` is not a kept skill. list_plans lists the skills with no \
             record in `records_due`"
        )));
    };
    let (current, stale) = match &before {
        Some(kept) if holds(kept, skill) => (Some(kept), None),
        other => (None, other.as_ref()),
    };
    let now = digest_of(skill);
    // The record describes the text that the call read. A text
    // that changed since then would keep a record of another
    // one. The refusal gives the new digest: records_due lists a
    // few skills at a time, so it may leave this one out.
    if now != read {
        if current.is_some() {
            return Err(refuse(kept_record(name)));
        }
        return Err(refuse(format!(
            "the text of `{name}` changed since records_due listed it. Read it \
             again with load_skill, describe the new text, and pass \
             `text`: \"{now}\""
        )));
    }
    let record = parsed_record(&input["record"])?;
    let encoded = serde_json::to_string(&record)
        .map_err(|error| refuse(format!("the record does not encode: {error}")))?;
    // A call that a restart runs again finds its own record. A
    // tool of the record may be gone by then, such as one of a
    // server that is down, so this check comes first.
    if let Some(kept) = current {
        if kept.record == encoded {
            return Ok(json!({"recorded": name}));
        }
        return Err(refuse(kept_record(name)));
    }
    if let Some(reason) = shelf.unknown_tool(&record, &[]) {
        return Err(refuse(reason));
    }
    let text = (skill.description.as_str(), skill.body.as_str());
    if stores.fill_skill_record(name, &encoded, text, stale, now_ms())? {
        return Ok(json!({"recorded": name}));
    }
    Err(refuse(kept_record(name)))
}

/// One waiting draft in full, for `list_plans` with a `draft`.
///
/// `list_plans` lists each draft without its body, since a body can be long
/// and the listing is read every tick. A revision replaces the whole
/// draft, so the assistant reads a draft before it revises it.
/// `load_skill` reads the skills folder only, and a draft has no file there.
#[cfg(feature = "skills")]
fn read_skill_draft(stores: &SqliteStores, draft: i64) -> Result<Value, AgentError> {
    let found = stores.skill_draft(draft)?.ok_or_else(|| {
        refuse(format!(
            "no skill draft {draft} waits. list_plans with no draft lists the waiting drafts"
        ))
    })?;
    let evals: Value = serde_json::from_str(&found.evals).unwrap_or(Value::Null);
    Ok(json!({
        "skill_draft": found.id,
        "name": found.name,
        "description": found.description,
        "body": found.body,
        "scope": found.scope,
        "null_hypothesis": found.null_hypothesis,
        "evals": evals,
        "measured": eval_state(stores, found.id),
    }))
}

/// Where the evals of the draft `draft` stand, in words (ADR
/// `a-skill-proves-its-gain`). A store that does not read says nothing.
#[cfg(feature = "skills")]
fn eval_state(stores: &SqliteStores, draft: i64) -> Value {
    let Ok(Some(run)) = stores.draft_eval_run(draft) else {
        return Value::Null;
    };
    let mean = |m: Option<u32>| m.map_or(Value::Null, |m| json!(f64::from(m) / 1000.0));
    json!({
        "state": run.state,
        "with_mean": mean(run.with_mean),
        "without_mean": mean(run.without_mean),
        "note": run.note,
    })
}

/// The JSON Schema of eval cases.
#[cfg(feature = "skills")]
pub fn evals_schema() -> Value {
    json!({
        "type": "array",
        "minItems": 1,
        "maxItems": littleguy_core::skill_gate::MAX_CASES,
        "description": "Eval cases: each a task, sent as one message to a fresh agent, and checks on its answer. That agent has an empty workspace, an empty memory and no project tools, and it may only read. So put each text that the task needs into the task itself, and never name a file of yours. Write tasks that the agent fails today without the skill: a case that scores the same with and without it measures nothing.",
        "items": {
            "type": "object",
            "properties": {
                "task": {"type": "string"},
                "checks": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": littleguy_core::skill_gate::MAX_CHECKS,
                    "items": {
                        "type": "object",
                        "description": "Exactly one key: contains or absent. Text matches in any case. An absent text must not be part of a contains text of the same case: no answer passes both, so the case is refused.",
                        "properties": {
                            "contains": {"type": "string"},
                            "absent": {"type": "string"},
                        },
                    },
                },
            },
            "required": ["task", "checks"],
        },
    })
}

/// The JSON Schema of the eval cases of a skill draft: [`evals_schema`] with
/// the `differs` of a do-no-harm case.
#[cfg(feature = "skills")]
fn draft_evals_schema() -> Value {
    let mut schema = evals_schema();
    schema["description"] = json!(
        "Eval cases: each a task, sent as one message to a fresh agent, and checks on its answer. That agent has an empty workspace, an empty memory and no project tools, and it may only read. So put each text that the task needs into the task itself, and never name a file of yours. Write tasks that the agent fails today without the skill: a case that scores the same with and without it measures nothing. At least one more case must test that the skill does no harm: the agent meets its task today, and its task asks for something other than what the skill does by default. Mark it with `differs`."
    );
    schema["items"]["properties"]["differs"] = json!({
        "type": "string",
        "description": "Only on a do-no-harm case: how this task differs from what the skill does by default, for example `the skill writes a table, and this task asks for one plain sentence`. Its checks must pass only when the answer does what the task asks. Such a case can be the same job with another output format, or with a step that the task says to skip.",
    });
    schema
}

/// The JSON Schema of the `record` of a draft (ADR
/// `skills-consolidate-before-accept`).
#[cfg(feature = "skills")]
fn record_schema() -> Value {
    json!({
        "type": "object",
        "description": "What the skill does, beside its text: the gate compares skills by it.",
        "properties": {
            "trigger": {"type": "string", "description": "When the skill applies, in one sentence."},
            "steps": {
                "type": "array",
                "minItems": 1,
                "maxItems": littleguy_core::skill_overlap::MAX_STEPS,
                "items": {
                    "type": "object",
                    "properties": {
                        "verb": {"type": "string", "description": "What the step does."},
                        "tools": {
                            "type": "array",
                            "maxItems": littleguy_core::skill_overlap::MAX_STEP_TOOLS,
                            "items": {"type": "string"},
                            "description": "The tools that the step calls, each by its exact name. None for a step that only thinks.",
                        },
                    },
                    "required": ["verb"],
                },
            },
            "check": {"type": "string", "description": "How you know that it worked."},
            "boundary": {"type": "string", "description": "When not to use the skill."},
        },
        "required": ["trigger", "steps", "check", "boundary"],
    })
}

/// The record of a draft, checked. A record that does not parse or does
/// not hold refuses the draft.
#[cfg(feature = "skills")]
fn parsed_record(record: &Value) -> Result<littleguy_core::skill_overlap::Record, AgentError> {
    let record: littleguy_core::skill_overlap::Record = serde_json::from_value(record.clone())
        .map_err(|error| {
            refuse(format!(
                "`record` must be {{\"trigger\", \"steps\": [{{\"verb\", \"tools\"}}], \
                 \"check\", \"boundary\"}}: {error}"
            ))
        })?;
    littleguy_core::skill_overlap::refusal(&record).map_or(Ok(record), |reason| Err(refuse(reason)))
}

/// The kept skills and the waiting drafts that have a record. A kept
/// record counts only while its skill is in the folder.
#[cfg(feature = "skills")]
fn rivals(
    stores: &SqliteStores,
    dir: Option<&std::path::Path>,
) -> Result<Vec<crate::skill_consolidate::Rival>, AgentError> {
    crate::skill_consolidate::rivals(stores, &loaded_skills(dir))
}

/// The eval cases of `evals`, checked and encoded for the store. A case
/// that does not parse or does not hold refuses the draft.
#[cfg(feature = "skills")]
pub fn parsed_evals(hypothesis: &str, evals: &Value) -> Result<String, AgentError> {
    checked_evals(hypothesis, evals, littleguy_core::skill_gate::refusal)
}

/// The eval cases `evals`, encoded for the store, when they parse and
/// `refusal` gives no reason against them.
#[cfg(feature = "skills")]
fn checked_evals(
    hypothesis: &str,
    evals: &Value,
    refusal: fn(&str, &[littleguy_core::skill_gate::EvalCase]) -> Option<String>,
) -> Result<String, AgentError> {
    let cases: Vec<littleguy_core::skill_gate::EvalCase> = serde_json::from_value(evals.clone())
        .map_err(|error| {
            refuse(format!(
                "`evals` must be a list of {{\"task\", \"checks\"}}, each check \
                 {{\"contains\": text}} or {{\"absent\": text}}: {error}"
            ))
        })?;
    if let Some(reason) = refusal(hypothesis, &cases) {
        return Err(refuse(reason));
    }
    serde_json::to_string(&cases)
        .map_err(|error| refuse(format!("the evals do not encode: {error}")))
}

/// Refuses `name` when it is close to the name of a skill or a waiting
/// draft that the agent did not name in `checked`.
#[cfg(feature = "skills")]
fn near_name(
    stores: &SqliteStores,
    shelf: &SkillsDir,
    name: &str,
    checked: &Value,
) -> Result<(), AgentError> {
    let checked: Vec<&str> = checked
        .as_array()
        .map(|names| names.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let drafts = stores.skill_drafts()?;
    let others = active_skills(shelf.get().as_deref()).into_iter().chain(
        drafts
            .into_iter()
            .map(|draft| (draft.name, draft.description)),
    );
    for (other, about) in others {
        if other != name && crate::skills::near(name, &other) && !checked.contains(&other.as_str())
        {
            return Err(refuse(format!(
                "`{name}` is close to `{other}` ({about}). To revise it, draft with \
                 the name `{other}`. If yours is a different skill, call again with \
                 not_a_duplicate_of: [\"{other}\"]"
            )));
        }
    }
    Ok(())
}

/// Whether a draft does what a kept skill or a waiting draft does. A draft
/// that does what a waiting draft does is refused: the agent revises that
/// draft.
#[cfg(feature = "skills")]
fn distinct(
    stores: &SqliteStores,
    shelf: &SkillsDir,
    name: &str,
    record: &littleguy_core::skill_overlap::Record,
    trace: &[String],
) -> Result<crate::skill_consolidate::Distinct, AgentError> {
    let rivals = rivals(stores, shelf.get().as_deref())?;
    let distinct =
        crate::skill_consolidate::check(name, record, trace, &rivals, shelf.consolidate());
    if let crate::skill_consolidate::Distinct::VariantOfDraft { of, score } = &distinct {
        return Err(refuse(format!(
            "this draft does what the waiting draft `{of}` does (overlap {score} of 1000). \
             Read it with list_plans and its `draft` id, then revise it with the name `{of}`"
        )));
    }
    Ok(distinct)
}

/// The schema of the `merge` of `propose_skill`.
#[cfg(feature = "skills")]
fn merge_schema() -> Value {
    json!({
        "type": "object",
        "description": "Only to merge the kept skills of one cluster that list_plans lists in `merges_due`, or the skills of an ask of the owner there.",
        "properties": {
            "sources": {
                "type": "array",
                "items": {"type": "string"},
                "description": "Every kept skill of the cluster, or every `source` of the ask.",
            },
            "outside": {
                "type": "integer",
                "description": "The `outside` number of an ask of the owner in `merges_due`, for a merge across agents.",
            },
            "sections": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "heading": {"type": "string", "description": "A heading path of your body, such as `Deploy / Check`."},
                        "from": {"type": "array", "items": {"type": "string"}, "description": "The sources whose sections it replaces."},
                    },
                    "required": ["heading", "from"],
                },
            },
        },
        "required": ["sources", "sections"],
    })
}

/// The `merge` of a `propose_skill` call, if it has one.
#[cfg(feature = "skills")]
fn merge_ask(merge: &Value) -> Result<Option<crate::skill_merge::MergeAsk>, AgentError> {
    if merge.is_null() {
        return Ok(None);
    }
    serde_json::from_value(merge.clone())
        .map(Some)
        .map_err(|error| {
            refuse(format!(
                "`merge` must be {{\"sources\": [names], \"sections\": [{{\"heading\", \"from\"}}]}}: {error}"
            ))
        })
}

/// The record of a draft of `propose_skill`, checked. Its steps name only
/// tools of this agent, or of the sources of a merge across agents.
#[cfg(feature = "skills")]
fn drafted_record(
    stores: &SqliteStores,
    shelf: &SkillsDir,
    record: &Value,
    merge: Option<&crate::skill_merge::MergeAsk>,
) -> Result<littleguy_core::skill_overlap::Record, AgentError> {
    let record = parsed_record(record)?;
    shelf
        .unknown_tool(&record, &outside_tools(stores, merge)?)
        .map_or(Ok(record), |reason| Err(refuse(reason)))
}

/// The tools that the sources of a merge across agents name. Another agent
/// may have tools that this one lacks, and the merge keeps its steps.
#[cfg(feature = "skills")]
fn outside_tools(
    stores: &SqliteStores,
    merge: Option<&crate::skill_merge::MergeAsk>,
) -> Result<Vec<String>, AgentError> {
    let Some(ask) = merge.and_then(|merge| merge.outside) else {
        return Ok(Vec::new());
    };
    Ok(crate::skill_merge::outside::asks(stores)?
        .into_iter()
        .filter(|open| open.id == ask)
        .flat_map(|open| open.sources)
        .flat_map(|source| source.record.steps)
        .flat_map(|step| step.tools)
        .collect())
}

/// The names of `not_a_duplicate_of`, and the sources of a merge: a
/// merged skill may take a name close to the skills that it absorbs.
#[cfg(feature = "skills")]
fn checked_names(input: &Value, merge: Option<&crate::skill_merge::MergeAsk>) -> Value {
    let mut checked: Vec<Value> = input["not_a_duplicate_of"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    if let Some(merge) = merge {
        checked.extend(merge.sources.iter().cloned().map(Value::String));
        // A source of a merge across agents is `agent/name`. Its name may
        // be a kept skill here, or close to one.
        if merge.outside.is_some() {
            checked.extend(
                merge
                    .sources
                    .iter()
                    .filter_map(|source| source.rsplit_once('/'))
                    .map(|(_, name)| Value::String(name.to_owned())),
            );
        }
    }
    Value::Array(checked)
}

/// The parts of a draft of `propose_skill`.
#[cfg(feature = "skills")]
struct Drafted<'a> {
    key: String,
    name: &'a str,
    description: &'a str,
    body: &'a str,
    hypothesis: &'a str,
    evals: &'a str,
    record: &'a littleguy_core::skill_overlap::Record,
    trace: &'a [String],
    scope: &'static str,
}

/// The scope of a draft from `input`: a rule for every task, or the steps
/// of a kind of task (ADR `a-metaskill-writes-the-skill`). In `metaskill`
/// mode a procedure is refused, since the metaskill writes the steps of
/// each task.
#[cfg(feature = "skills")]
fn parsed_scope(
    input: &Value,
    mode: littleguy_core::config::SkillMode,
) -> Result<&'static str, AgentError> {
    use littleguy_stores::skill_drafts::{INVARIANT, PROCEDURE};
    let scope = match input["scope"].as_str().map(str::trim) {
        Some(INVARIANT) => INVARIANT,
        Some(PROCEDURE) => PROCEDURE,
        _ => {
            return Err(refuse(format!(
                "`scope` must be {INVARIANT:?}, a rule that holds for every task, or \
                 {PROCEDURE:?}, the steps of a kind of task"
            )));
        }
    };
    if scope == PROCEDURE && mode == littleguy_core::config::SkillMode::Metaskill {
        return Err(refuse(format!(
            "this agent writes the steps of each task from its metaskill, so it keeps no \
             procedure skill. Propose a change to how task skills are written with \
             {}, or draft a rule that holds for every task with scope {INVARIANT:?}",
            crate::metaskill::edit::TOOL
        )));
    }
    Ok(scope)
}

/// Encodes `value` as JSON, or refuses with what did not encode.
#[cfg(feature = "skills")]
fn encoded(what: &str, value: &impl serde::Serialize) -> Result<String, AgentError> {
    serde_json::to_string(value)
        .map_err(|error| refuse(format!("the {what} does not encode: {error}")))
}

/// Stores `drafted` after the distinctness gate: as a skill of its own, or
/// as a revision of the kept skill that it does what it does.
#[cfg(feature = "skills")]
fn propose_one(
    stores: &SqliteStores,
    shelf: &SkillsDir,
    drafted: &Drafted<'_>,
) -> Result<Value, AgentError> {
    let name = drafted.name;
    let distinct = distinct(stores, shelf, name, drafted.record, drafted.trace)?;
    let variant_of = match &distinct {
        crate::skill_consolidate::Distinct::VariantOfKept { of, .. } => of.as_str(),
        _ => "",
    };
    let stored_name = if variant_of.is_empty() {
        name
    } else {
        variant_of
    };
    let id = stores.add_shaped_skill_draft(
        &drafted.key,
        stored_name,
        drafted.description,
        drafted.body,
        littleguy_stores::skill_drafts::DraftEvals {
            null_hypothesis: drafted.hypothesis,
            evals: drafted.evals,
        },
        littleguy_stores::skill_drafts::DraftShape {
            record: &encoded("record", drafted.record)?,
            trace: &encoded("trace", &drafted.trace)?,
            variant_of,
            proposed_name: if variant_of.is_empty() { "" } else { name },
            merge_of: "",
            scope: drafted.scope,
        },
        now_ms(),
    )?;
    Ok(draft_answer(id, distinct))
}

/// Stores the merge `drafted` of the kept skills that `merge` names (ADR
/// `skills-consolidate-before-accept`). The distinctness gate does not
/// run: a merge does what its sources do.
#[cfg(feature = "skills")]
fn propose_merge(
    stores: &SqliteStores,
    shelf: &SkillsDir,
    drafted: &Drafted<'_>,
    merge: &crate::skill_merge::MergeAsk,
) -> Result<Value, AgentError> {
    let dir = shelf
        .get()
        .ok_or_else(|| refuse("the agent has no skills folder, so it has nothing to merge"))?;
    let kept = crate::skills::load(&dir)
        .map_err(|error| refuse(format!("the skills folder does not read: {error:#}")))?
        .skills;
    let standing = crate::skill_merge::standing(stores, &kept, shelf.consolidate())?;
    let context = crate::skill_merge::context(
        stores,
        kept.into_iter().map(|skill| skill.name).collect(),
        standing,
    )?;
    let own: Vec<littleguy_core::skill_gate::EvalCase> =
        serde_json::from_str(drafted.evals).unwrap_or_default();
    let (cases, merge_of) =
        crate::skill_merge::plan(merge, drafted.name, drafted.body, &own, &context)
            .map_err(refuse)?;
    let cases_json = encoded("evals", &cases)?;
    let id = stores.add_shaped_skill_draft(
        &drafted.key,
        drafted.name,
        drafted.description,
        drafted.body,
        littleguy_stores::skill_drafts::DraftEvals {
            null_hypothesis: drafted.hypothesis,
            evals: &cases_json,
        },
        littleguy_stores::skill_drafts::DraftShape {
            record: &encoded("record", drafted.record)?,
            trace: &encoded("trace", &drafted.trace)?,
            variant_of: "",
            proposed_name: "",
            merge_of: &encoded("merge", &merge_of)?,
            scope: drafted.scope,
        },
        now_ms(),
    )?;
    Ok(merge_answer(id, &merge_of))
}

/// What an accept of `merge` retires, for the assistant.
#[cfg(feature = "skills")]
fn retires(merge: &crate::skill_merge::MergeOf) -> String {
    if merge.outside.is_none() {
        return String::from("an accept retires the sources");
    }
    let here = merge.local();
    if here.is_empty() {
        return String::from(
            "an accept retires no skill, since each source is a skill of another agent",
        );
    }
    format!(
        "an accept retires only `{}`, your own source. The skills of the other agents stay",
        here.join("`, `")
    )
}

/// The answer of `propose_skill` for the merge draft `id` of `merge`.
#[cfg(feature = "skills")]
fn merge_answer(id: i64, merge: &crate::skill_merge::MergeOf) -> Value {
    let sources: Vec<&str> = merge
        .sources
        .iter()
        .map(|source| source.name.as_str())
        .collect();
    let cases = merge.case_sources.len();
    json!({
        "skill_draft": id,
        "merges": sources,
        "status": format!(
            "the harness measures the merge on {cases} cases, the kept cases of its \
             sources first. No trial on a case of a source may fall more than the margin \
             below that source's own mean. The owner sees each source beside the merge; \
             {}",
            retires(merge)
        ),
    })
}

/// The answer of `propose_skill` to a retried call, from the draft that
/// the first call stored.
#[cfg(feature = "skills")]
fn stored_answer(stored: &littleguy_stores::skill_drafts::SkillDraft) -> Value {
    if let Some(merge) = crate::skill_merge::of(stored) {
        return merge_answer(stored.id, &merge);
    }
    if stored.variant_of.is_empty() {
        return json!({
            "skill_draft": stored.id,
            "status": "the harness measures it with and without the skill; the owner sees it with the result",
        });
    }
    json!({
        "skill_draft": stored.id,
        "variant_of": stored.variant_of,
        "status": format!(
            "this draft does what the kept skill `{0}` does, so it waits as a revision of `{0}`",
            stored.variant_of
        ),
    })
}

/// The answer of `propose_skill` for the stored draft `id`.
#[cfg(feature = "skills")]
fn draft_answer(id: i64, distinct: crate::skill_consolidate::Distinct) -> Value {
    match distinct {
        crate::skill_consolidate::Distinct::VariantOfKept { of, score } => json!({
            "skill_draft": id,
            "variant_of": of,
            "status": format!(
                "this draft does what the kept skill `{of}` does (overlap {score} of 1000), so \
                 it waits as a revision of `{of}`. The owner sees it beside `{of}` and may keep \
                 it apart. Next time, revise `{of}` by its name"
            ),
        }),
        _ => json!({
            "skill_draft": id,
            "status": "the harness measures it with and without the skill; the owner sees it with the result",
        }),
    }
}

/// What `propose_skill` tells the model.
#[cfg(feature = "skills")]
const PROPOSE_SKILL: &str = "Draft a skill: know-how that you will load on demand later, written as the body \
     of a SKILL.md. Draft one when you find a way of doing something that you will \
     need again, and after a task that took many tool rounds, so the next time is \
     shorter. It does nothing until the owner accepts it on the Skills tab; tell them \
     you drafted it. Check list_plans first: a draft with the name of a skill or of a \
     waiting draft revises it, and replaces its whole text. Read a waiting draft with \
     list_plans and its `draft` id before you revise it. A name close to another one is refused, so \
     revise that one, or name it in not_a_duplicate_of when yours is a different skill. \
     In the body, name how this work goes wrong and why, with what to do instead. \
     Name the exact tools and what they really do, but no value that belongs to one \
     task. List the actions that do harm here, and say not to take them. \
     Self-written skills often make an agent worse, so each draft must show its gain: \
     say in null_hypothesis what you did before and what concretely changes, and give \
     1 to 5 evals, each a task with checks on its answer. The harness runs each task \
     at least 5 times with the skill and 5 times without it, read-only, and the owner \
     sees the draft only when it does at least as well. Write tasks whose answer shows \
     the difference. At least one eval must test that the skill does no harm: its task \
     asks for something other than what the skill does by default, such as another \
     output format, and its `differs` says how. The request wins over a skill, so write \
     the body as your default and say that a request may change it. Give its `record`: the trigger, the steps with the tools each one \
     calls, the check and the boundary. A draft whose steps do what a kept skill does \
     becomes a revision of that skill, and one that does what a waiting draft does is \
     refused: revise that draft. When list_plans lists `merges_due`, merge those kept \
     skills into one: give `merge` with every source and, for each heading of your \
     body, the sources whose sections it replaces. Keep what each source does and its \
     boundary. The merge is measured on the kept evals of its sources too, and no trial \
     may fall below a source's own mean; an accept retires the sources that are \
     your own skills. To use a script, put the line `<!-- lg:script <name> -->` in \
     the body: littleguy writes the section \
     of the script after it, with its arguments and exit codes, and keeps it current. \
     Never write inside that section. Give its `scope`: `invariant` for a rule that \
     holds for every task, `procedure` for the steps of a kind of task.";

/// What `propose_skill` says about the reflexes of a skill (ADR
/// `a-reflex-answers-a-move`).
#[cfg(all(feature = "skills", feature = "reflexes"))]
const SKILL_REFLEXES: &str = " A skill can come up by itself in the middle of a task. For that, \
     put one fenced block with the word `reflexes` in the body, with 1 to 4 TOML tables such \
     as `[[reflex]]`, `name = \"linker-fails\"`, `when = { move = \"fails\", command = \
     \"cargo *\", output = \"linking with .* failed\" }`. The result of a call that makes the \
     move then names the skill. A `move` is `searches` (with `pattern`), `reads` or `edits` \
     (`path`), `runs` or `fails` (`command`, `output`) or `calls` (`tool`). `*` stands for \
     any text in a path, a command and a tool; `pattern` and `output` are regular \
     expressions. Pick a move that rarely happens without the need for the skill. The answer \
     says in how many past tasks each one would have spoken. When that is most of them, \
     draft the skill again with a narrower move.";

/// A build without reflexes says nothing about them.
#[cfg(all(feature = "skills", not(feature = "reflexes")))]
const SKILL_REFLEXES: &str = "";

/// `propose_skill`: a draft that the owner accepts or declines.
#[cfg(feature = "skills")]
fn propose_skill(stores: &Arc<SqliteStores>, skills: &SkillsDir) -> Arc<dyn Tool> {
    let draft = Arc::clone(stores);
    let shelf = skills.clone();
    FnTool::with_context(
        "propose_skill",
        format!("{PROPOSE_SKILL}{SKILL_REFLEXES}"),
        object(
            &json!({
                "name": {"type": "string", "description": "lowercase-with-dashes, for example triage-inbox."},
                "description": {"type": "string", "description": "One line: when to load the skill."},
                "body": {"type": "string", "description": "The know-how, in markdown."},
                "not_a_duplicate_of": {
                    "type": "array",
                    "items": {"type": "string"},
                    "description": "Names of skills or drafts with a close name that you checked, and that are different skills.",
                },
                "null_hypothesis": {
                    "type": "string",
                    "description": "What you did before this skill existed, and what concretely changes with it.",
                },
                "scope": {
                    "type": "string",
                    "enum": [littleguy_stores::skill_drafts::INVARIANT, littleguy_stores::skill_drafts::PROCEDURE],
                    "description": "invariant: a rule that holds for every task, such as never pushing to main. procedure: the steps of a kind of task.",
                },
                "evals": draft_evals_schema(),
                "record": record_schema(),
                "merge": merge_schema(),
            }),
            &["name", "description", "body", "scope", "null_hypothesis", "evals", "record"],
        ),
        move |input, ctx| {
            let stores = Arc::clone(&draft);
            let shelf = shelf.clone();
            async move {
                // The store writes the draft in one last step.
                let drafted = draft_skill(&stores, &shelf, &input, &ctx).map_err(as_refusal);
                let outcome = if drafted.is_ok() { "drafted" } else { "refused" };
                crate::telemetry::metrics::skill_proposal(outcome);
                let answer = drafted?;
                #[cfg(feature = "reflexes")]
                let answer = add_tries(&shelf, &input, answer).await;
                Ok(answer)
            }
        },
    )
    .effect(ToolEffect::Internal)
    // Not idempotent: a later draft of the same name takes over the row
    // and its key. A call that a restart starts again would then miss its
    // key and write over the later draft, so the engine refuses it.
    .shared()
}

/// Adds to `answer` what each reflex of the draft in `input` would have done
/// on the past calls. The draft stands, so a read that fails only goes to
/// the log.
#[cfg(all(feature = "skills", feature = "reflexes"))]
async fn add_tries(shelf: &SkillsDir, input: &Value, mut answer: Value) -> Value {
    use crate::protocol::PastMatch;

    let field = |key: &str| input[key].as_str().unwrap_or_default();
    let rules = littleguy_core::reflex_skill::of_skill(field("name").trim(), field("body"));
    let (Ok(rules), Some(past)) = (rules, shelf.past()) else {
        return answer;
    };
    if rules.is_empty() {
        return answer;
    }
    match past.try_on(rules).await {
        Ok(tries) => {
            answer["reflexes_on_past_calls"] = tries
                .iter()
                .map(|tried| {
                    let calls: Vec<String> = tried.calls.iter().map(PastMatch::line).collect();
                    json!({"reflex": tried.name, "result": tried.words(), "calls": calls})
                })
                .collect();
        }
        Err(error) => {
            tracing::warn!(error = %format!("{error:#}"), "a try of a reflex on the past failed");
        }
    }
    answer
}

/// The draft of one `propose_skill` call.
#[cfg(feature = "skills")]
fn draft_skill(
    stores: &Arc<SqliteStores>,
    shelf: &SkillsDir,
    input: &Value,
    ctx: &ToolContext,
) -> Result<Value, AgentError> {
    let name = text(input, "name")?.trim();
    let merge = merge_ask(&input["merge"])?;
    near_name(stores, shelf, name, &checked_names(input, merge.as_ref()))?;
    // A retried call answers with the draft that it stored,
    // before any check that depends on the drafts that wait now.
    if let Some(stored) = stores.skill_draft_by_key(&call_key(ctx))? {
        return Ok(stored_answer(&stored));
    }
    let scope = parsed_scope(input, shelf.mode())?;
    let hypothesis = text(input, "null_hypothesis")?;
    let evals = checked_evals(
        hypothesis,
        &input["evals"],
        littleguy_core::skill_gate::draft_refusal,
    )?;
    let record = drafted_record(stores, shelf, &input["record"], merge.as_ref())?;
    let trace = crate::skill_consolidate::plain_trace(shelf.run_tools(ctx.run_id.as_str()));
    let body = script_sections(stores, text(input, "body")?)?;
    crate::skills::check_reflexes(name, &body).map_err(refuse)?;
    let drafted = Drafted {
        key: call_key(ctx),
        name,
        description: text(input, "description")?,
        body: &body,
        hypothesis,
        evals: &evals,
        record: &record,
        trace: &trace,
        scope,
    };
    merge.map_or_else(
        || propose_one(stores, shelf, &drafted),
        |merge| propose_merge(stores, shelf, &drafted, &merge),
    )
}

/// `body` with the `## Script <name>` section of each script that it
/// marks, as littleguy writes it (ADR `skills-consolidate-before-accept`).
/// A section edited by hand is refused. A build with no scripts keeps the
/// body as it is.
#[cfg(all(feature = "skills", feature = "scripts"))]
fn script_sections(stores: &SqliteStores, body: &str) -> Result<String, AgentError> {
    if let Some(reason) = crate::script_docs::refusal(stores, body) {
        return Err(refuse(reason));
    }
    Ok(crate::script_docs::fill(body, &|name| {
        crate::script_docs::doc_of(stores, name)
    }))
}

/// A build with no scripts keeps the body as it is.
#[cfg(all(feature = "skills", not(feature = "scripts")))]
#[expect(
    clippy::unnecessary_wraps,
    reason = "the build with scripts refuses a hand edit"
)]
fn script_sections(_stores: &SqliteStores, body: &str) -> Result<String, AgentError> {
    Ok(body.to_owned())
}

/// The name and description of each skill that loads from `dir`. A folder
/// that does not read has none: the check is a help, not a gate.
#[cfg(feature = "skills")]
fn active_skills(dir: Option<&std::path::Path>) -> Vec<(String, String)> {
    loaded_skills(dir)
        .into_iter()
        .map(|skill| (skill.name, skill.description))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "plans")]
    use crate::plan_tool::tool as plan_tool;

    /// The context of the call `call` in round `step` of one run.
    #[cfg(feature = "plans")]
    fn ctx(call: &str, step: u32) -> ToolContext {
        ToolContext {
            step,
            ..ToolContext::new(autumn_harvest_agent::RunId::new("run-1"), call.to_owned())
        }
    }

    /// Issue 545: an accept of a merge across agents retires only the
    /// sources of this agent, and the answer says so.
    #[cfg(feature = "skills")]
    #[test]
    fn a_merge_answer_names_what_an_accept_retires() {
        let source = |agent: &str, here: Option<&str>| crate::skill_merge::MergeSource {
            name: format!("{agent}/mail"),
            agent: Some(agent.to_owned()),
            here: here.map(str::to_owned),
            ..Default::default()
        };
        let status = |outside, sources| {
            let merge = crate::skill_merge::MergeOf {
                sources,
                outside,
                ..Default::default()
            };
            merge_answer(1, &merge)["status"]
                .as_str()
                .unwrap()
                .to_owned()
        };
        let local = status(None, vec![source("ana", None)]);
        assert!(local.ends_with("an accept retires the sources"), "{local}");
        let some = status(
            Some(1),
            vec![source("ana", Some("mail")), source("bo", None)],
        );
        assert!(some.contains("retires only `mail`"), "{some}");
        let none = status(Some(1), vec![source("bo", None), source("cy", None)]);
        assert!(none.contains("retires no skill"), "{none}");
    }

    /// Calls `plan` with action `add_idea` in `ctx`, and returns the id of
    /// the idea.
    #[cfg(feature = "plans")]
    async fn add_idea(stores: &Arc<SqliteStores>, title: &str, ctx: &ToolContext) -> i64 {
        let answer = plan_tool(stores)
            .execute(
                json!({"action": "add_idea", "title": title, "body": "why"}),
                ctx,
            )
            .await
            .unwrap();
        answer["idea"].as_i64().unwrap()
    }

    #[cfg(feature = "plans")]
    #[tokio::test]
    async fn plan_files_researches_concludes_proposes_and_progresses() {
        let stores = Arc::new(SqliteStores::open_in_memory().unwrap());
        let plan = plan_tool(&stores);
        let call = |n: &str| ctx(n, 0);
        let idea = add_idea(&stores, "Links", &call("c0")).await;
        let other = add_idea(&stores, "Cache", &call("c1")).await;
        let noted = plan
            .execute(
                json!({"action": "research_idea", "idea": idea, "note": "3 broken."}),
                &call("c2"),
            )
            .await
            .unwrap();
        assert_eq!(noted["noted"], true);
        let researched = stores.plans().unwrap();
        let found = researched.ideas.iter().find(|row| row.id == idea).unwrap();
        assert_eq!(found.notes[0].text, "3 broken.");
        let goal = plan
            .execute(
                json!({"action": "propose_goal", "title": "Fix links", "why": "Dead ends.",
                       "check_every_minutes": 60, "from_idea": idea}),
                &call("c3"),
            )
            .await
            .unwrap()["goal"]
            .as_i64()
            .unwrap();
        stores.accept_goal(goal, now_ms()).unwrap();
        let done = plan
            .execute(
                json!({"action": "goal_progress", "goal": goal, "note": "Fixed.", "finished": true}),
                &call("c4"),
            )
            .await
            .unwrap();
        assert_eq!(done["finished"], true);
        let answered = plan
            .execute(
                json!({"action": "conclude_idea", "idea": other, "note": "No need."}),
                &call("c5"),
            )
            .await
            .unwrap();
        assert_eq!(answered["status"], "answered");
        let plans = stores.plans().unwrap();
        assert_eq!(plans.answered.len(), 1);
        assert_eq!(plans.answered[0].id, other);
    }

    #[cfg(feature = "plans")]
    #[tokio::test]
    async fn plan_refuses_an_unknown_action_and_a_missing_field() {
        let stores = Arc::new(SqliteStores::open_in_memory().unwrap());
        let plan = plan_tool(&stores);
        let error = plan
            .execute(json!({"action": "drop_goal", "goal": 1}), &ctx("c0", 0))
            .await
            .unwrap_err();
        assert!(
            error.message().contains("add_idea, research_idea"),
            "{error}"
        );
        let error = plan
            .execute(json!({"action": "add_idea", "title": "T"}), &ctx("c1", 0))
            .await
            .unwrap_err();
        assert!(error.message().contains("`body`"), "{error}");
        assert_eq!(stores.plans().unwrap().ideas.len(), 0);
    }

    // Issue #140: the store refuses an interval out of bounds. The tool
    // refuses a value past `i64`, so that value never reads as no checks.
    #[cfg(feature = "plans")]
    #[tokio::test]
    async fn propose_goal_refuses_a_check_interval_out_of_bounds() {
        let stores = Arc::new(SqliteStores::open_in_memory().unwrap());
        let plan = plan_tool(&stores);
        let year = 365 * 24 * 60;
        assert_eq!(
            plan.input_schema()["properties"]["check_every_minutes"]["maximum"],
            year
        );
        let propose = |every: Value| {
            json!({"action": "propose_goal", "title": "g", "why": "w",
                   "check_every_minutes": every})
        };
        for (n, (every, says)) in [
            (json!(200_000_000_000_000_i64), "at most one year"),
            (json!(year + 1), "at most one year"),
            (json!(0), "at least one minute"),
            (json!(-5), "at least one minute"),
            (json!(u64::MAX), "`check_every_minutes`"),
        ]
        .into_iter()
        .enumerate()
        {
            let call = ctx(&format!("c{n}"), 0);
            let error = plan
                .execute(propose(every.clone()), &call)
                .await
                .unwrap_err();
            assert_eq!(
                error.kind(),
                autumn_harvest_agent::ErrorKind::Refused,
                "{every}"
            );
            assert!(error.message().contains(says), "{every}: {error}");
        }
        assert_eq!(stores.plans().unwrap().goals, []);
        let goal = plan
            .execute(propose(json!(year)), &ctx("ok", 0))
            .await
            .unwrap()["goal"]
            .as_i64()
            .unwrap();
        assert!(stores.accept_goal(goal, now_ms()).unwrap());
        assert_eq!(
            stores.plans().unwrap().goals[0].check_every_secs,
            Some(year * 60)
        );
    }

    // Issue 141: the tool refuses a number of the wrong type. It does not
    // drop it. A null field counts as an absent field.
    #[cfg(feature = "plans")]
    #[tokio::test]
    async fn propose_goal_refuses_a_number_of_the_wrong_type() {
        let stores = Arc::new(SqliteStores::open_in_memory().unwrap());
        let plan = plan_tool(&stores);
        let idea = add_idea(&stores, "Links", &ctx("c0", 0)).await;
        let base = json!({"action": "propose_goal", "title": "Fix", "why": "Dead ends."});
        for (n, (field, value)) in [
            ("check_every_minutes", json!(1.5)),
            ("check_every_minutes", json!("60")),
            ("check_every_minutes", json!(true)),
            ("from_idea", json!("1")),
            ("from_idea", json!(1.5)),
            ("from_idea", json!([idea])),
        ]
        .into_iter()
        .enumerate()
        {
            let mut input = base.clone();
            input[field] = value.clone();
            let error = plan
                .execute(input, &ctx(&format!("bad{n}"), 0))
                .await
                .unwrap_err();
            assert!(
                error.message().contains(&format!("`{field}`")),
                "{field}={value}: {error}"
            );
        }
        assert_eq!(stores.plans().unwrap().goals, [], "nothing is saved");

        let mut input = base.clone();
        input["check_every_minutes"] = Value::Null;
        input["from_idea"] = Value::Null;
        plan.execute(input, &ctx("null", 0)).await.unwrap();
        let goal = &stores.plans().unwrap().goals[0];
        assert_eq!((goal.check_every_secs, goal.idea), (None, None));
    }

    // Issue 141: the tool refuses a `finished` of the wrong type. The goal
    // stays active and gets no note.
    #[cfg(feature = "plans")]
    #[tokio::test]
    async fn goal_progress_refuses_a_finished_of_the_wrong_type() {
        let stores = Arc::new(SqliteStores::open_in_memory().unwrap());
        let plan = plan_tool(&stores);
        let goal = stores
            .propose_goal("g", "Fix", "Dead ends.", None, None, 0)
            .unwrap();
        stores.accept_goal(goal, 0).unwrap();
        for (n, finished) in [json!("true"), json!(1), json!("false")]
            .into_iter()
            .enumerate()
        {
            let error = plan
                .execute(
                    json!({"action": "goal_progress", "goal": goal, "note": "Done.",
                           "finished": finished}),
                    &ctx(&format!("p{n}"), 0),
                )
                .await
                .unwrap_err();
            assert!(error.message().contains("`finished`"), "{error}");
        }
        let plans = stores.plans().unwrap();
        assert_eq!(plans.goals[0].notes, []);
        assert_eq!(
            plans.goals[0].status,
            littleguy_stores::plans::GoalStatus::Active
        );
        let answer = plan
            .execute(
                json!({"action": "goal_progress", "goal": goal, "note": "Check.", "finished": null}),
                &ctx("null", 0),
            )
            .await
            .unwrap();
        assert_eq!(answer["finished"], false, "null is not finished");
        let plans = stores.plans().unwrap();
        assert_eq!(plans.goals[0].notes.len(), 1);
        assert_eq!(
            plans.goals[0].status,
            littleguy_stores::plans::GoalStatus::Active
        );
    }

    // Echo clone class `tool-call-key`: a retried call keeps its key, so the
    // store adds one row.
    #[cfg(feature = "plans")]
    #[tokio::test]
    async fn a_retried_add_idea_adds_one_idea() {
        let stores = Arc::new(SqliteStores::open_in_memory().unwrap());
        let first = add_idea(&stores, "A", &ctx("call_0", 0)).await;
        assert_eq!(add_idea(&stores, "A", &ctx("call_0", 0)).await, first);
        assert_ne!(add_idea(&stores, "B", &ctx("call_1", 0)).await, first);
    }

    // Issue #139: a provider may reuse a call id in a later round of one
    // run. That call is a new call, so it adds a new idea.
    #[cfg(feature = "plans")]
    #[tokio::test]
    async fn a_reused_call_id_in_a_later_round_adds_an_idea() {
        let stores = Arc::new(SqliteStores::open_in_memory().unwrap());
        let first = add_idea(&stores, "A", &ctx("call_0", 0)).await;
        assert_ne!(add_idea(&stores, "B", &ctx("call_0", 1)).await, first);
    }

    /// `list_plans` over `stores`, as this build has it.
    #[cfg(feature = "plans")]
    fn listing_tool(stores: &Arc<SqliteStores>) -> Arc<dyn Tool> {
        list_plans(
            stores,
            #[cfg(feature = "skills")]
            &SkillsDir::default(),
        )
    }

    /// Only a due goal shows its text in the listing. Each other goal and
    /// each idea opens by its id.
    #[cfg(feature = "plans")]
    #[tokio::test]
    async fn list_plans_shows_text_only_for_a_due_goal_and_reads_one_by_id() {
        let stores = Arc::new(SqliteStores::open_in_memory().unwrap());
        let plan = plan_tool(&stores);
        let idea = add_idea(&stores, "Links", &ctx("c0", 0)).await;
        plan.execute(
            json!({"action": "research_idea", "idea": idea, "note": "3 broken."}),
            &ctx("c1", 0),
        )
        .await
        .unwrap();
        let mut goals = Vec::new();
        for (n, title) in ["Due", "Later"].into_iter().enumerate() {
            let goal = plan
                .execute(
                    json!({"action": "propose_goal", "title": title, "why": "Dead ends.",
                           "check_every_minutes": 60}),
                    &ctx(&format!("g{n}"), 0),
                )
                .await
                .unwrap()["goal"]
                .as_i64()
                .unwrap();
            goals.push(goal);
        }
        // The first check of an accepted goal is due one interval later.
        let hour = 60 * 60 * 1000;
        stores.accept_goal(goals[0], now_ms() - 2 * hour).unwrap();
        stores.accept_goal(goals[1], now_ms()).unwrap();
        plan.execute(
            json!({"action": "goal_progress", "goal": goals[1], "note": "Fixed two."}),
            &ctx("c2", 0),
        )
        .await
        .unwrap();

        let list = listing_tool(&stores);
        let listed = list.execute(json!({}), &ctx("l0", 0)).await.unwrap();
        let row = |id: i64| {
            listed["goals"]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["id"] == json!(id))
                .unwrap()
                .clone()
        };
        let due = row(goals[0]);
        assert_eq!(
            (&due["due"], &due["why"]),
            (&json!(true), &json!("Dead ends."))
        );
        assert_eq!(due["notes"], json!([]));
        let later = row(goals[1]);
        assert_eq!(
            (&later["due"], &later["title"]),
            (&json!(false), &json!("Later"))
        );
        assert!(later["last_note"].is_string(), "{later}");
        assert!(later.get("why").is_none() && later.get("notes").is_none());
        let short = &listed["ideas"][0];
        assert_eq!(
            (&short["id"], &short["title"]),
            (&json!(idea), &json!("Links"))
        );
        assert!(short["last_note"].is_string(), "{short}");
        assert!(short.get("body").is_none() && short.get("notes").is_none());

        let read = |input: Value, call: &'static str| {
            let list = Arc::clone(&list);
            async move { list.execute(input, &ctx(call, 0)).await }
        };
        let goal = read(json!({"goal": goals[1]}), "l1").await.unwrap();
        assert_eq!(goal["goal"]["why"], "Dead ends.");
        assert_eq!(goal["goal"]["notes"][0]["text"], "Fixed two.");
        assert!(goal.get("ideas").is_none(), "a goal in place of the list");
        let full = read(json!({"idea": idea}), "l2").await.unwrap();
        assert_eq!(full["idea"]["body"], "why");
        assert_eq!(full["idea"]["notes"][0]["text"], "3 broken.");

        // An answered idea still opens by its id.
        plan.execute(
            json!({"action": "conclude_idea", "idea": idea, "note": "All fixed."}),
            &ctx("c3", 0),
        )
        .await
        .unwrap();
        let answered = read(json!({"idea": idea}), "l3").await.unwrap();
        assert_eq!(answered["answered_idea"]["notes"][1]["text"], "All fixed.");

        for (input, says) in [
            (json!({"goal": 99}), "no goal 99"),
            (json!({"idea": 99}), "no idea 99"),
            (json!({"idea": "1st"}), "`idea` must be a whole number"),
            (json!({"goal": 1, "idea": 1}), "only one of goal, idea"),
        ] {
            let error = read(input, "l4").await.unwrap_err();
            assert!(error.message().contains(says), "{error}");
        }
    }

    /// A context with no plans feature to need it.
    #[cfg(feature = "skills")]
    fn bare(call: &str) -> autumn_harvest_agent::ToolContext {
        autumn_harvest_agent::ToolContext::new(
            autumn_harvest_agent::RunId::new("run-1"),
            call.to_owned(),
        )
    }

    #[cfg(feature = "skills")]
    #[tokio::test]
    async fn list_plans_reads_one_draft_in_full_with_its_id() {
        let stores = Arc::new(SqliteStores::open_in_memory().unwrap());
        let id = stores
            .add_skill_draft(
                "k",
                "triage-inbox",
                "When mail piles up.",
                "Step one.",
                littleguy_stores::skill_drafts::DraftEvals::NONE,
                1,
            )
            .unwrap();
        let list = list_plans(&stores, &SkillsDir::default());
        let listed = list.execute(json!({}), &bare("c0")).await.unwrap();
        assert_eq!(listed["skill_drafts"][0]["name"], "triage-inbox");
        assert!(listed["skill_drafts"][0].get("body").is_none());
        let draft = list
            .execute(json!({"draft": id}), &bare("c1"))
            .await
            .unwrap();
        assert_eq!(draft["body"], "Step one.");
        assert!(
            draft.get("skill_drafts").is_none(),
            "a draft in place of the list"
        );
        let error = list
            .execute(json!({"draft": id + 1}), &bare("c2"))
            .await
            .unwrap_err();
        assert!(error.message().contains("no skill draft"), "{error}");
    }

    /// Opposite checks in one case score every answered trial alike, so
    /// both arms tie and the gate reads the tie as a gain. The draft
    /// refuses them before any trial runs.
    #[cfg(feature = "skills")]
    #[test]
    fn parsed_evals_refuse_checks_that_never_pass_together() {
        let opposite =
            json!([{"task": "Reply OK", "checks": [{"contains": "OK"}, {"absent": "ok"}]}]);
        let error = parsed_evals("I answered by hand.", &opposite).unwrap_err();
        assert!(
            error
                .message()
                .contains("case 1: check 1 requires text forbidden by check 2"),
            "{error}"
        );
        let apart = json!([
            {"task": "Reply OK", "checks": [{"contains": "OK"}]},
            {"task": "Reply no", "checks": [{"absent": "ok"}]},
        ]);
        assert!(parsed_evals("I answered by hand.", &apart).is_ok());
    }

    // Regression (#312): a retried call that the first call stored as a
    // variant answers with that draft. The waiting variant scores higher
    // than the kept skill, so the gate alone would refuse the retry.
    #[cfg(feature = "skills")]
    #[tokio::test]
    async fn a_retried_variant_returns_its_stored_draft() {
        let dir = tempfile::tempdir().unwrap();
        let stores = Arc::new(SqliteStores::open_in_memory().unwrap());
        let kept = stores
            .add_shaped_skill_draft(
                "k0",
                "fix-ci",
                "Fix a red run.",
                "1. Fetch.",
                littleguy_stores::skill_drafts::DraftEvals::NONE,
                littleguy_stores::skill_drafts::DraftShape {
                    record: r#"{"trigger": "t", "steps": [{"verb": "v", "tools": ["a"]}, {"verb": "v", "tools": ["b"]}], "check": "c", "boundary": "b"}"#,
                    trace: "[]",
                    variant_of: "",
                    proposed_name: "",
                    merge_of: "",
                    scope: "",
                },
                1,
            )
            .unwrap();
        assert!(stores.accept_skill_draft(kept, 2).unwrap());
        crate::skills::write(
            dir.path(),
            "fix-ci",
            "Fix a red run.",
            "1. Fetch.",
            "assistant",
        )
        .unwrap();
        let shelf = SkillsDir::default();
        shelf.set(Some(dir.path().to_path_buf()));
        let propose = propose_skill(&stores, &shelf);
        let input = json!({
            "name": "repair-ci",
            "description": "Repair a red run.",
            "body": "1. Fetch.\n2. Grep.\n3. Fix.",
            "scope": "procedure", "null_hypothesis": "I did it by hand.",
            "evals": [{"task": "Do it.", "checks": [{"contains": "done"}], "differs": "It asks for one word."}],
            "record": {"trigger": "t", "steps": [
                {"verb": "v", "tools": ["a"]},
                {"verb": "v", "tools": ["b"]},
                {"verb": "v", "tools": ["c"]}
            ], "check": "c", "boundary": "b"},
        });
        let first = propose
            .execute(input.clone(), &bare("call_7"))
            .await
            .unwrap();
        assert_eq!(first["variant_of"], "fix-ci");
        let again = propose.execute(input, &bare("call_7")).await.unwrap();
        assert_eq!(again["skill_draft"], first["skill_draft"]);
        assert_eq!(again["variant_of"], "fix-ci");
    }

    /// ADR `a-skill-names-what-goes-wrong`: the writer of a skill and the
    /// editor of the improvement loop read the same three points.
    #[cfg(feature = "skills")]
    #[test]
    fn a_skill_names_what_goes_wrong() {
        let stores = Arc::new(SqliteStores::open_in_memory().unwrap());
        let tool = propose_skill(&stores, &SkillsDir::default());
        for point in ["goes wrong and why", "exact tools", "actions that do harm"] {
            assert!(tool.description().contains(point), "{point}");
            #[cfg(feature = "skill-improve")]
            assert!(
                crate::prompt_evals::improve::EDIT_SYSTEM.contains(point),
                "{point}"
            );
        }
    }

    /// ADR `a-skill-proves-its-gain`: a draft with no case that tests for
    /// harm is refused with what to add, and the marked case is stored.
    #[cfg(feature = "skills")]
    #[tokio::test]
    async fn a_draft_needs_a_case_that_the_skill_does_no_harm() {
        let stores = Arc::new(SqliteStores::open_in_memory().unwrap());
        let propose = propose_skill(&stores, &SkillsDir::default());
        let input = |evals: Value| {
            json!({
                "name": "weekly-digest",
                "description": "Write the digest.",
                "body": "1. Write a table.",
                "scope": "procedure", "null_hypothesis": "I wrote prose.",
                "evals": evals,
                "record": {"trigger": "t", "steps": [{"verb": "v"}], "check": "c", "boundary": "b"},
            })
        };
        let gain = json!({"task": "Write the digest.", "checks": [{"contains": "|"}]});
        let error = propose
            .execute(input(json!([gain])), &bare("c1"))
            .await
            .unwrap_err();
        assert!(error.message().contains("does no harm"), "{error}");
        assert_eq!(error.kind(), autumn_harvest_agent::ErrorKind::Refused);
        assert!(error.message().contains("`differs`"), "{error}");
        assert_eq!(stores.skill_drafts().unwrap(), []);
        let harm = json!({
            "task": "Write the digest as one sentence, with no table.",
            "checks": [{"absent": "|"}],
            "differs": "It asks for a sentence, not a table.",
        });
        let answer = propose
            .execute(input(json!([gain, harm])), &bare("c2"))
            .await
            .unwrap();
        let id = answer["skill_draft"].as_i64().unwrap();
        let (draft, _) = stores.skill_draft_any(id).unwrap().unwrap();
        let kept: Value = serde_json::from_str(&draft.evals).unwrap();
        assert_eq!(kept, json!([gain, harm]));
        // The schema names the field that the refusal asks for. An edit of
        // the metaskill takes no such case.
        let schema = propose.input_schema();
        let case = |evals: &Value| evals["items"]["properties"]["differs"].clone();
        assert!(case(&schema["properties"]["evals"]).is_object());
        assert!(case(&evals_schema()).is_null());
        // The author learns that a trial sees no file of the workspace.
        for evals in [schema["properties"]["evals"].clone(), evals_schema()] {
            let text = evals["description"].as_str().unwrap().to_owned();
            assert!(text.contains("empty workspace"), "{text}");
        }
    }

    /// ADR `skills-consolidate-before-accept`, step 3b: a draft gets the
    /// section of each script that it marks, and a hand edit inside the
    /// markers is refused.
    #[cfg(all(feature = "skills", feature = "scripts"))]
    #[tokio::test]
    async fn a_draft_gets_the_sections_of_its_scripts_and_no_hand_edit() {
        let stores = Arc::new(SqliteStores::open_in_memory().unwrap());
        stores
            .put_owner_script(&littleguy_stores::scripts::Script {
                name: String::from("walk"),
                runtime: String::from("sh"),
                description: String::from("Walk."),
                file: String::from("walk.sh"),
                sha256: String::from("0123456789abcdef"),
                accepted_ms: 1,
                usage: String::from(
                    r#"{"args":[{"name":"repo","pattern":"[a-z]+/[a-z]+","required":true}],"exits":[{"code":0,"meaning":"walked"}]}"#,
                ),
            })
            .unwrap();
        let propose = propose_skill(&stores, &SkillsDir::default());
        let input = |body: &str| {
            json!({
                "name": "walk-it",
                "description": "Walk a repo.",
                "body": body,
                "scope": "procedure", "null_hypothesis": "I did it by hand.",
                "evals": [{"task": "Do it.", "checks": [{"contains": "done"}], "differs": "It asks for one word."}],
                "record": {"trigger": "t", "steps": [{"verb": "v", "tools": ["run_script"]}], "check": "c", "boundary": "b"},
            })
        };
        let answer = propose
            .execute(input("1. Walk.\n<!-- lg:script walk -->"), &bare("c1"))
            .await
            .unwrap();
        let id = answer["skill_draft"].as_i64().unwrap();
        let (draft, _) = stores.skill_draft_any(id).unwrap().unwrap();
        assert!(draft.body.contains("## Script walk\n"), "{}", draft.body);
        assert!(
            draft.body.contains("| repo | yes | `[a-z]+/[a-z]+` |"),
            "{}",
            draft.body
        );
        assert!(
            draft.body.ends_with("<!-- /lg:script walk -->"),
            "{}",
            draft.body
        );
        // The body as littleguy wrote it passes again; an edit inside the
        // markers is refused.
        let edited = draft
            .body
            .replace("| 0 | walked |", "| 0 | walked, and it is safe |");
        let error = propose
            .execute(input(&edited), &bare("c2"))
            .await
            .unwrap_err();
        assert!(
            error.message().contains("littleguy writes the section"),
            "{error}"
        );
        propose
            .execute(input(&draft.body), &bare("c3"))
            .await
            .unwrap();
    }

    /// ADR `a-metaskill-writes-the-skill`, step 4: a draft names its
    /// scope, and a metaskill agent keeps no procedure skill.
    #[cfg(feature = "skills")]
    #[tokio::test]
    async fn a_draft_names_its_scope_and_a_metaskill_agent_keeps_no_procedure() {
        use littleguy_core::config::SkillMode;
        let stores = Arc::new(SqliteStores::open_in_memory().unwrap());
        let shelf = SkillsDir::default();
        let propose = propose_skill(&stores, &shelf);
        let input = |scope: Option<&str>| {
            let mut input = json!({
                "name": "plain-words",
                "description": "Write plainly.",
                "body": "1. Use short words.",
                "null_hypothesis": "I wrote plainly anyway.",
                "evals": [{"task": "Do it.", "checks": [{"contains": "done"}], "differs": "It asks for one word."}],
                "record": {"trigger": "t", "steps": [{"verb": "v", "tools": ["a"]}], "check": "c", "boundary": "b"},
            });
            if let Some(scope) = scope {
                input["scope"] = json!(scope);
            }
            input
        };
        for (scope, call) in [(None, "c1"), (Some("both"), "c2")] {
            let refused = propose.execute(input(scope), &bare(call)).await;
            assert!(
                format!("{refused:?}").contains("`scope` must be"),
                "{refused:?}"
            );
        }
        shelf.set_mode(SkillMode::Metaskill);
        let refused = propose.execute(input(Some("procedure")), &bare("c3")).await;
        let refused = format!("{refused:?}");
        assert!(refused.contains(crate::metaskill::edit::TOOL), "{refused}");
        let answer = propose
            .execute(input(Some("invariant")), &bare("c4"))
            .await
            .unwrap();
        let id = answer["skill_draft"].as_i64().unwrap();
        let draft = stores.skill_draft(id).unwrap().unwrap();
        assert_eq!(draft.scope, "invariant");
    }

    /// Issue #261: with no `[refine]` the owner cannot accept a draft.
    #[cfg(feature = "skills")]
    #[test]
    fn no_tool_drafts_a_skill_when_the_skills_are_off() {
        let stores = Arc::new(SqliteStores::open_in_memory().unwrap());
        let tools = tools(
            &stores,
            #[cfg(feature = "followups")]
            &WakeLinks::default(),
            None,
        );
        assert!(tools.iter().any(|tool| tool.name() == "list_plans"));
        assert!(!tools.iter().any(|tool| tool.name().ends_with("_skill")));
    }

    #[test]
    fn every_tool_is_safe_unattended_and_none_accepts() {
        let stores = Arc::new(SqliteStores::open_in_memory().unwrap());
        let tools = tools(
            &stores,
            #[cfg(feature = "followups")]
            &WakeLinks::default(),
            #[cfg(feature = "skills")]
            Some(&SkillsDir::default()),
        );
        let names: Vec<&str> = tools.iter().map(|tool| tool.name()).collect();
        let lists = cfg!(any(
            feature = "plans",
            feature = "followups",
            feature = "skills"
        ));
        let want: Vec<&str> = lists
            .then_some("list_plans")
            .into_iter()
            .chain(cfg!(feature = "plans").then_some("plan"))
            .chain(cfg!(feature = "skills").then_some("propose_skill"))
            .chain(cfg!(feature = "skills").then_some("record_skill"))
            .chain(cfg!(feature = "followups").then_some("wake"))
            .collect();
        assert_eq!(names, want);
        for tool in &tools {
            assert!(
                tool.effect() <= autumn_harvest_agent::ToolEffect::Internal,
                "{} must run on a read-only tick",
                tool.name()
            );
            for retired in crate::wake::tests::RETIRED_TOOLS {
                assert!(
                    !tool.description().contains(retired),
                    "{} names {retired}",
                    tool.name()
                );
            }
        }
        // `list_plans` shows text that a research read and a draft that a
        // tainted run wrote, so it is untrusted. It only reads, so a run
        // that may only read keeps it.
        for tool in tools.iter().filter(|tool| tool.name() == "list_plans") {
            assert_eq!(tool.effect(), autumn_harvest_agent::ToolEffect::ReadOnly);
            assert!(
                tool.labels()
                    .iter()
                    .any(|label| label == autumn_harvest_agent::flow::labels::UNTRUSTED_INPUT)
            );
        }
    }
}
