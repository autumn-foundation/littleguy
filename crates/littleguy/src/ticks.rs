//! A tick that writes its workspace (ADR `a-tick-writes-its-workspace`).
//!
//! The engine runs each tick read-only unless the heartbeat sets
//! `allow_actions`. Then the tick may call every tool: a mail send, an API
//! call, code. autumn-harvest-agent 0.11 has nothing between the two. Its
//! tool policy also cannot tell a tick from an op, because `RunInfo` does
//! not say that a run is unattended.
//!
//! So with `[tools] tick_writes = "workspace"`, the daemon lets the engine
//! run each tick with actions, and [`TickRuns`] narrows it again. The daemon
//! names the run of each op of a person in [`Attended`] before the op
//! runs. Every other run is a tick to the policy. A tick may read, keep its
//! own notes (`Internal`), and call a `Write` tool that uses the workspace.
//! The policy refuses each other call, save the tools that the owner names
//! in `[tools.tick_calls]`. Each of those runs on a tick up to its cap of
//! calls in a day ([`TickCalls`], ADR `a-tick-calls-named-tools`).
//!
//! An error goes the safe way. A run that the daemon did not name, such as
//! an op that was in flight at a restart, gets the rules of a tick. It never
//! gets more.

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use autumn_harvest_agent::{
    AgentState, BoxFuture, RunInfo, Tool, ToolCall, ToolDecision, ToolEffect, ToolPolicy,
};
use littleguy_core::tick_calls::{DAY_MS, tick_verdict};
use littleguy_stores::SqliteStores;

/// The reason for a call that a tick may not make. The model reads it.
pub const TICK_REFUSAL: &str = "no one is present on this tick, so it may only read, keep \
     notes and change the files of its workspace. Leave this for when the owner writes";

/// The reason for a named call when the log of tick calls fails. The model
/// reads it. The call does not run, because an unknown count may be past
/// the cap.
pub const TICK_COUNT_FAILED: &str = "the count of the calls that ticks made today cannot be \
     read, so this tick may not make this call. Leave this for when the owner writes";

/// How near a wake may be when an op is sent, in milliseconds, before the
/// daemon treats the wake as the first to run.
pub const DUE_MARGIN_MS: i64 = 5_000;

/// Whether a tick or a follow-up of `state` is due within
/// [`DUE_MARGIN_MS`] of `now_ms`, or overdue.
#[must_use]
pub fn wake_near(state: &AgentState, now_ms: i64) -> bool {
    [state.next_heartbeat_ms, state.followup_due_ms]
        .into_iter()
        .flatten()
        .any(|at| at <= now_ms.saturating_add(DUE_MARGIN_MS))
}

/// The most attended runs that [`Attended`] keeps. A run that ended asks no
/// policy again, so the newest few are enough.
pub const MAX_ATTENDED_RUNS: usize = 64;

/// The runs of the ops of a person.
///
/// The daemon names the run of an op before the op runs. With no run yet,
/// the run id is not known. Then the daemon sets the first mode, and the
/// first run that asks the policy is the run of the op.
#[derive(Debug, Default)]
pub struct Attended {
    runs: Mutex<VecDeque<String>>,
    first: AtomicBool,
}

impl Attended {
    /// Names `run_id` as the run of an op of a person.
    pub fn name(&self, run_id: &str) {
        let mut runs = self.runs.lock().unwrap_or_else(PoisonError::into_inner);
        if runs.iter().any(|id| id == run_id) {
            return;
        }
        runs.push_back(run_id.to_owned());
        while runs.len() > MAX_ATTENDED_RUNS {
            runs.pop_front();
        }
        drop(runs);
    }

    /// Takes the next run that asks as the run of the op, while `on` is set.
    pub fn first(&self, on: bool) {
        self.first.store(on, Ordering::SeqCst);
    }

    /// Whether `run_id`, or the run that started it, is the run of an op of
    /// a person. In the first mode, it names the run first.
    #[must_use]
    pub fn holds(&self, run_id: &str) -> bool {
        if self.first.swap(false, Ordering::SeqCst) {
            self.name(run_id);
        }
        self.runs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .any(|id| starts(id, run_id))
    }
}

/// The run that an op of a person takes, as the daemon knows it before
/// the send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Attendance {
    /// No run to name: the tick rule is off, or a tick may come first.
    None,
    /// No run yet. The first run that asks is the run of the op.
    First,
    /// The op takes this run.
    Run(String),
}

/// What the daemon knows about who watches each run.
#[derive(Debug, Clone, Default)]
pub struct Presence {
    /// The runs that may only read: the ops of camel reply routes (ADR 0054).
    pub held: Arc<crate::guard::Unattended>,
    /// The runs of the ops of a person.
    pub attended: Arc<Attended>,
}

/// Whether `named` is `run_id`, or a run that started it. The engine names
/// a child run `<parent>:<name>`.
fn starts(named: &str, run_id: &str) -> bool {
    run_id
        .strip_prefix(named)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(':'))
}

/// Whether a tick may call `tool`: one that reads, one that changes the
/// own state of the assistant, or one that writes only the workspace.
#[must_use]
pub fn tick_may_call(tool: &dyn Tool) -> bool {
    match tool.effect() {
        ToolEffect::ReadOnly | ToolEffect::Internal => true,
        ToolEffect::Write => tool.uses_workspace(),
        ToolEffect::External => false,
    }
}

/// The tools that a tick may call beyond its workspace, each with its cap
/// of calls in a day, and the log that counts those calls.
#[derive(Debug, Clone)]
pub struct TickCalls {
    caps: BTreeMap<String, u32>,
    log: Arc<SqliteStores>,
}

/// What [`TickCalls::take`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Take {
    /// The tool has no cap: the owner did not name it.
    Unlisted,
    /// The ticks of the last day made `cap` calls of the tool already.
    Spent {
        /// The cap of the tool.
        cap: u32,
    },
    /// The call took its place in the log, as row `id`.
    Taken {
        /// The row of the call, to give back when a later rule refuses it.
        id: i64,
    },
}

impl TickCalls {
    /// The tools of `caps`, counted in `log`. `None` when `caps` names no
    /// tool.
    #[must_use]
    pub fn new(caps: &BTreeMap<String, u32>, log: Arc<SqliteStores>) -> Option<Self> {
        (!caps.is_empty()).then(|| Self {
            caps: caps.clone(),
            log,
        })
    }

    /// Takes one call of `tool` at `now_ms`, when the kernel allows it.
    ///
    /// # Errors
    ///
    /// Returns an error when the log fails.
    pub fn take(&self, tool: &str, now_ms: i64) -> Result<Take, autumn_harvest_agent::AgentError> {
        let Some(&cap) = self.caps.get(tool) else {
            return Ok(Take::Unlisted);
        };
        // The window holds the calls of the last day, the start included.
        let since = now_ms.saturating_sub(DAY_MS).saturating_add(1);
        let taken = self.log.take_tick_call(tool, now_ms, since, |used| {
            tick_verdict(false, true, used, cap)
        })?;
        Ok(taken.map_or(Take::Spent { cap }, |id| Take::Taken { id }))
    }

    /// Gives back the call of row `id`. A failure only logs, because the
    /// count then errs high, which is the safe way.
    pub fn give_back(&self, id: i64) {
        if let Err(error) = self.log.give_back_tick_call(id) {
            tracing::warn!(%error, "a refused tick call stays in the count");
        }
    }
}

/// The reason for a named call over its cap. The model reads it.
fn spent(tool: &str, cap: u32) -> String {
    format!(
        "ticks made {cap} calls of {tool} in the last day, which is its cap. \
         Leave this for when the owner writes"
    )
}

/// The tools that work in a project (ADR `coding-in-a-project`). A tick
/// may call them only in a project with `ticks = true`.
pub const PROJECT_TOOLS: [&str; 5] = [
    "project_sync",
    "project_edit",
    "propose_branch",
    "open_pr",
    "project_drop",
];

/// The project tool that a tick calls only up to its cap of
/// `[tools.tick_calls]`, even in a project with `ticks = true`.
pub const CAPPED_PROJECT_TOOL: &str = "open_pr";

/// The projects where a tick may work, for the tick rule.
#[derive(Debug, Clone, Default)]
pub struct ProjectTicks {
    /// Whether the config has `[projects]`. Without it, no tool is a
    /// project tool.
    active: bool,
    on: Vec<String>,
}

/// The reason for a project call that a tick may not make. The model
/// reads it.
pub const PROJECT_TICK_REFUSAL: &str = "the owner has not let ticks work in this project. \
     Leave it for when the owner writes, or ask the owner to turn on ticks for it";

impl ProjectTicks {
    /// The projects of `config` with `ticks = true`.
    #[must_use]
    pub fn of(config: &littleguy_core::ProjectsConfig) -> Self {
        Self {
            active: true,
            on: config
                .projects
                .iter()
                .filter(|p| p.ticks)
                .map(|p| p.name.clone())
                .collect(),
        }
    }

    /// The projects of `config`, or none when it has no `[projects]`.
    #[must_use]
    pub fn of_config(config: &littleguy_core::Config) -> Self {
        config.projects.as_ref().map(Self::of).unwrap_or_default()
    }

    /// Whether a tick may call `tool` with `arguments`. `None` when the
    /// tool is not a project tool, so the other tick rules decide.
    #[must_use]
    pub fn allows(&self, tool: &str, arguments: &serde_json::Value) -> Option<bool> {
        if !self.active || !PROJECT_TOOLS.contains(&tool) {
            return None;
        }
        let project = arguments.get("project").and_then(serde_json::Value::as_str);
        Some(project.is_some_and(|name| self.on.iter().any(|on| on == name)))
    }
}

/// A policy that gives a tick the workspace and nothing more. `inner`
/// decides each call of an attended run, and each call that a tick may
/// make, so a flow rule still holds it. With `calls`, a tick may also call
/// each named tool up to its cap.
#[derive(Debug)]
pub struct TickRuns {
    inner: Arc<dyn ToolPolicy>,
    attended: Arc<Attended>,
    calls: Option<TickCalls>,
    projects: ProjectTicks,
}

impl TickRuns {
    /// `inner`, with the tick rule for each run that `attended` does not
    /// name, and the named tools of `calls`.
    #[must_use]
    pub fn new(
        inner: Arc<dyn ToolPolicy>,
        attended: Arc<Attended>,
        calls: Option<TickCalls>,
    ) -> Self {
        Self {
            inner,
            attended,
            calls,
            projects: ProjectTicks::default(),
        }
    }

    /// The rule with the projects where a tick may work.
    #[must_use]
    pub fn with_projects(mut self, projects: ProjectTicks) -> Self {
        self.projects = projects;
        self
    }
}

impl ToolPolicy for TickRuns {
    fn decide<'a>(
        &'a self,
        call: &'a ToolCall,
        tool: Option<&'a dyn Tool>,
        info: &'a RunInfo,
    ) -> BoxFuture<'a, ToolDecision> {
        Box::pin(async move {
            // A tool that is not known fails in the engine, so only a known
            // tool needs the rule.
            let Some(known) = tool else {
                return self.inner.decide(call, tool, info).await;
            };
            let refuse = |reason: String| ToolDecision::Deny { reason };
            match self.projects.allows(known.name(), &call.arguments) {
                Some(_) if self.attended.holds(info.run_id.as_str()) => {
                    return self.inner.decide(call, tool, info).await;
                }
                Some(false) => return refuse(String::from(PROJECT_TICK_REFUSAL)),
                // The owner let ticks work here. Only a draft PR counts
                // against a cap.
                Some(true) if known.name() != CAPPED_PROJECT_TOOL => {
                    return self.inner.decide(call, tool, info).await;
                }
                Some(true) => {}
                None => {
                    if tick_may_call(known) || self.attended.holds(info.run_id.as_str()) {
                        return self.inner.decide(call, tool, info).await;
                    }
                }
            }
            let Some(calls) = &self.calls else {
                return refuse(String::from(TICK_REFUSAL));
            };
            let now = jiff::Timestamp::now().as_millisecond();
            let id = match calls.take(known.name(), now) {
                Ok(Take::Taken { id }) => id,
                Ok(Take::Unlisted) => return refuse(String::from(TICK_REFUSAL)),
                Ok(Take::Spent { cap }) => return refuse(spent(known.name(), cap)),
                Err(error) => {
                    tracing::warn!(%error, "the log of tick calls failed");
                    return refuse(String::from(TICK_COUNT_FAILED));
                }
            };
            let decision = self.inner.decide(call, tool, info).await;
            // A call that a later rule refused does not run, so it does not
            // count.
            if matches!(decision, ToolDecision::Deny { .. }) {
                calls.give_back(id);
            }
            decision
        })
    }
}

#[cfg(test)]
mod tests {
    use autumn_harvest_agent::{AllowAll, FnTool, RunId, TokenUsage, ToolRules};
    use serde_json::json;

    use super::*;

    fn tool(name: &str, effect: ToolEffect, workspace: bool) -> Arc<dyn Tool> {
        let tool = FnTool::new(name, "A test tool.", json!({}), |_| async {
            Ok(serde_json::Value::Null)
        })
        .effect(effect);
        if workspace {
            Arc::new(tool.uses_workspace())
        } else {
            Arc::new(tool)
        }
    }

    fn info(run_id: &str) -> RunInfo {
        RunInfo {
            run_id: RunId::new(run_id),
            session_id: None,
            steps_used: 0,
            max_steps: 8,
            usage: TokenUsage::default(),
        }
    }

    async fn decide(policy: &TickRuns, tool: &Arc<dyn Tool>, run: &str) -> ToolDecision {
        let call = ToolCall {
            id: format!("c-{}", tool.name()),
            name: tool.name().to_owned(),
            arguments: json!({}),
        };
        policy.decide(&call, Some(tool.as_ref()), &info(run)).await
    }

    fn denied(decision: &ToolDecision) -> bool {
        matches!(decision, ToolDecision::Deny { reason } if reason == TICK_REFUSAL)
    }

    #[test]
    fn a_tick_may_read_keep_notes_and_write_its_workspace() {
        assert!(tick_may_call(
            tool("read_file", ToolEffect::ReadOnly, true).as_ref()
        ));
        assert!(tick_may_call(
            tool("web_fetch", ToolEffect::ReadOnly, false).as_ref()
        ));
        assert!(tick_may_call(
            tool("note", ToolEffect::Internal, false).as_ref()
        ));
        assert!(tick_may_call(
            tool("write_file", ToolEffect::Write, true).as_ref()
        ));
        assert!(tick_may_call(
            tool("delete_file", ToolEffect::Write, true).as_ref()
        ));
    }

    #[test]
    fn a_tick_may_not_write_outside_or_act_outside() {
        // A mail draft or a calendar event is a write that leaves the
        // workspace.
        assert!(!tick_may_call(
            tool("mail_draft", ToolEffect::Write, false).as_ref()
        ));
        assert!(!tick_may_call(
            tool("api_send", ToolEffect::External, false).as_ref()
        ));
        // A tool that acts outside never runs on a tick, also when it reads
        // the workspace too.
        assert!(!tick_may_call(
            tool("publish", ToolEffect::External, true).as_ref()
        ));
    }

    #[tokio::test]
    async fn a_run_that_no_one_named_gets_the_tick_rules() {
        let attended = Arc::new(Attended::default());
        let policy = TickRuns::new(Arc::new(AllowAll), Arc::clone(&attended), None);
        let write = tool("write_file", ToolEffect::Write, true);
        let draft = tool("mail_draft", ToolEffect::Write, false);
        let send = tool("api_send", ToolEffect::External, false);
        assert_eq!(decide(&policy, &write, "r:s3").await, ToolDecision::Allow);
        assert!(denied(&decide(&policy, &draft, "r:s3").await));
        assert!(denied(&decide(&policy, &send, "r:s3").await));
    }

    #[tokio::test]
    async fn the_run_of_an_op_and_its_children_keep_every_tool() {
        let attended = Arc::new(Attended::default());
        let policy = TickRuns::new(Arc::new(AllowAll), Arc::clone(&attended), None);
        let send = tool("api_send", ToolEffect::External, false);
        attended.name("r:s4");
        assert_eq!(decide(&policy, &send, "r:s4").await, ToolDecision::Allow);
        assert_eq!(
            decide(&policy, &send, "r:s4:child").await,
            ToolDecision::Allow
        );
        // A run whose id only starts with the same text is another run.
        assert!(denied(&decide(&policy, &send, "r:s40").await));
        assert!(denied(&decide(&policy, &send, "r:s5").await));
    }

    #[tokio::test]
    async fn the_first_mode_names_the_first_run_that_asks() {
        let attended = Arc::new(Attended::default());
        let policy = TickRuns::new(Arc::new(AllowAll), Arc::clone(&attended), None);
        let send = tool("api_send", ToolEffect::External, false);
        attended.first(true);
        assert_eq!(decide(&policy, &send, "r:s0").await, ToolDecision::Allow);
        assert!(
            denied(&decide(&policy, &send, "r:s1").await),
            "the mode ends"
        );
        assert_eq!(decide(&policy, &send, "r:s0").await, ToolDecision::Allow);
    }

    #[tokio::test]
    async fn the_first_mode_waits_for_a_call_that_needs_it() {
        let attended = Arc::new(Attended::default());
        let policy = TickRuns::new(Arc::new(AllowAll), Arc::clone(&attended), None);
        let read = tool("read_file", ToolEffect::ReadOnly, true);
        let send = tool("api_send", ToolEffect::External, false);
        attended.first(true);
        // A read asks no question of the registry, so the mode stays.
        assert_eq!(decide(&policy, &read, "r:s0").await, ToolDecision::Allow);
        assert_eq!(decide(&policy, &send, "r:s0").await, ToolDecision::Allow);
    }

    #[tokio::test]
    async fn the_inner_policy_still_decides_a_call_that_a_tick_may_make() {
        let attended = Arc::new(Attended::default());
        let deny =
            ToolRules::only_effects(&std::collections::BTreeSet::from([ToolEffect::ReadOnly]));
        let policy = TickRuns::new(Arc::new(deny), attended, None);
        let write = tool("write_file", ToolEffect::Write, true);
        assert!(matches!(
            decide(&policy, &write, "r:s1").await,
            ToolDecision::Deny { reason } if reason != TICK_REFUSAL
        ));
    }

    fn named(caps: &[(&str, u32)]) -> (TickCalls, Arc<SqliteStores>) {
        let log = Arc::new(SqliteStores::open_in_memory().unwrap());
        let caps = caps
            .iter()
            .map(|(name, cap)| ((*name).to_owned(), *cap))
            .collect();
        (TickCalls::new(&caps, Arc::clone(&log)).unwrap(), log)
    }

    fn named_policy(inner: Arc<dyn ToolPolicy>, caps: &[(&str, u32)]) -> TickRuns {
        let (calls, _) = named(caps);
        TickRuns::new(inner, Arc::new(Attended::default()), Some(calls))
    }

    async fn decide_in(
        policy: &TickRuns,
        tool: &Arc<dyn Tool>,
        run: &str,
        project: &str,
    ) -> ToolDecision {
        let call = ToolCall {
            id: format!("c-{}", tool.name()),
            name: tool.name().to_owned(),
            arguments: json!({"project": project}),
        };
        policy.decide(&call, Some(tool.as_ref()), &info(run)).await
    }

    fn with_projects(policy: TickRuns) -> TickRuns {
        let project = |name: &str, ticks: bool| littleguy_core::Project {
            name: name.to_owned(),
            integration: String::from("github"),
            repo: String::from("acme/app"),
            base: String::from("main"),
            ticks,
        };
        policy.with_projects(ProjectTicks::of(&littleguy_core::ProjectsConfig {
            dir: None,
            git_url: String::from("https://zerg.example/git"),
            tools: littleguy_core::ProjectTools::Typed,
            projects: vec![project("on", true), project("off", false)],
        }))
    }

    #[tokio::test]
    async fn a_tick_works_only_in_a_project_that_the_owner_turned_on() {
        let attended = Arc::new(Attended::default());
        let policy = with_projects(TickRuns::new(
            Arc::new(AllowAll),
            Arc::clone(&attended),
            None,
        ));
        let refused = |d: &ToolDecision| matches!(d, ToolDecision::Deny { reason } if reason == PROJECT_TICK_REFUSAL);
        for (name, effect) in [
            ("project_sync", ToolEffect::Write),
            ("project_edit", ToolEffect::Write),
            ("propose_branch", ToolEffect::External),
            ("project_drop", ToolEffect::Write),
        ] {
            let tool = tool(name, effect, false);
            assert_eq!(
                decide_in(&policy, &tool, "r:s1", "on").await,
                ToolDecision::Allow
            );
            assert!(refused(&decide_in(&policy, &tool, "r:s1", "off").await));
            assert!(refused(&decide_in(&policy, &tool, "r:s1", "gone").await));
            assert!(refused(&decide(&policy, &tool, "r:s1").await));
        }
        // An attended run works in each project.
        attended.name("r:op");
        let sync = tool("project_sync", ToolEffect::Write, false);
        assert_eq!(
            decide_in(&policy, &sync, "r:op", "off").await,
            ToolDecision::Allow
        );
        // A read is plain everywhere.
        let read = tool("project_read", ToolEffect::ReadOnly, false);
        assert_eq!(
            decide_in(&policy, &read, "r:s1", "off").await,
            ToolDecision::Allow
        );
    }

    #[tokio::test]
    async fn a_tick_opens_a_draft_only_under_its_cap_in_a_project_turned_on() {
        let open = tool("open_pr", ToolEffect::External, false);
        let uncapped = with_projects(TickRuns::new(
            Arc::new(AllowAll),
            Arc::new(Attended::default()),
            None,
        ));
        assert!(denied(&decide_in(&uncapped, &open, "r:s1", "on").await));
        let capped = with_projects(named_policy(Arc::new(AllowAll), &[("open_pr", 1)]));
        assert!(matches!(
            decide_in(&capped, &open, "r:s1", "off").await,
            ToolDecision::Deny { reason } if reason == PROJECT_TICK_REFUSAL
        ));
        assert_eq!(
            decide_in(&capped, &open, "r:s1", "on").await,
            ToolDecision::Allow
        );
        assert!(matches!(
            decide_in(&capped, &open, "r:s2", "on").await,
            ToolDecision::Deny { reason } if reason.contains("1 calls of open_pr")
        ));
    }

    #[tokio::test]
    async fn without_projects_no_tool_is_a_project_tool() {
        let policy = named_policy(Arc::new(AllowAll), &[("open_pr", 1)]);
        let open = tool("open_pr", ToolEffect::External, false);
        assert_eq!(
            decide_in(&policy, &open, "r:s1", "x").await,
            ToolDecision::Allow
        );
    }

    #[test]
    fn no_named_tool_needs_no_log() {
        let log = Arc::new(SqliteStores::open_in_memory().unwrap());
        assert!(TickCalls::new(&BTreeMap::new(), log).is_none());
    }

    #[tokio::test]
    async fn a_tick_calls_a_named_tool_up_to_its_cap() {
        let policy = named_policy(Arc::new(AllowAll), &[("fleet__fleet_chat", 2)]);
        let chat = tool("fleet__fleet_chat", ToolEffect::External, false);
        assert_eq!(decide(&policy, &chat, "r:s1").await, ToolDecision::Allow);
        assert_eq!(decide(&policy, &chat, "r:s2").await, ToolDecision::Allow);
        let third = decide(&policy, &chat, "r:s3").await;
        assert!(matches!(
            &third,
            ToolDecision::Deny { reason } if reason.contains("2 calls of fleet__fleet_chat")
        ));
    }

    #[tokio::test]
    async fn a_tool_that_the_owner_did_not_name_stays_refused() {
        let policy = named_policy(Arc::new(AllowAll), &[("fleet__fleet_chat", 6)]);
        let send = tool("api_send", ToolEffect::External, false);
        let draft = tool("mail_draft", ToolEffect::Write, false);
        assert!(denied(&decide(&policy, &send, "r:s1").await));
        assert!(denied(&decide(&policy, &draft, "r:s1").await));
    }

    #[tokio::test]
    async fn a_plain_call_takes_no_place_under_a_cap() {
        let (calls, log) = named(&[("read_file", 1), ("fleet__fleet_chat", 1)]);
        let policy = TickRuns::new(
            Arc::new(AllowAll),
            Arc::new(Attended::default()),
            Some(calls),
        );
        // A read is plain on a tick, so it runs past the cap of its name.
        let read = tool("read_file", ToolEffect::ReadOnly, true);
        for run in ["r:s1", "r:s2", "r:s3"] {
            assert_eq!(decide(&policy, &read, run).await, ToolDecision::Allow);
        }
        let now = jiff::Timestamp::now().as_millisecond();
        let free = log
            .take_tick_call("read_file", now, now - DAY_MS + 1, |used| used == 0)
            .unwrap();
        assert!(free.is_some(), "no plain call was counted");
    }

    #[tokio::test]
    async fn an_attended_run_takes_no_place_under_a_cap() {
        let (calls, _) = named(&[("fleet__fleet_chat", 1)]);
        let attended = Arc::new(Attended::default());
        let policy = TickRuns::new(Arc::new(AllowAll), Arc::clone(&attended), Some(calls));
        let chat = tool("fleet__fleet_chat", ToolEffect::External, false);
        attended.name("r:s1");
        for _ in 0..3 {
            assert_eq!(decide(&policy, &chat, "r:s1").await, ToolDecision::Allow);
        }
        // The tick still has its one call.
        assert_eq!(decide(&policy, &chat, "r:s2").await, ToolDecision::Allow);
        assert!(!matches!(
            decide(&policy, &chat, "r:s3").await,
            ToolDecision::Allow
        ));
    }

    #[tokio::test]
    async fn a_call_that_the_inner_policy_refuses_is_given_back() {
        let deny =
            ToolRules::only_effects(&std::collections::BTreeSet::from([ToolEffect::ReadOnly]));
        let (calls, log) = named(&[("fleet__fleet_chat", 1)]);
        let policy = TickRuns::new(Arc::new(deny), Arc::new(Attended::default()), Some(calls));
        let chat = tool("fleet__fleet_chat", ToolEffect::External, false);
        for run in ["r:s1", "r:s2"] {
            assert!(matches!(
                decide(&policy, &chat, run).await,
                ToolDecision::Deny { reason } if reason != TICK_REFUSAL && !reason.contains("cap")
            ));
        }
        let now = jiff::Timestamp::now().as_millisecond();
        let free = log
            .take_tick_call("fleet__fleet_chat", now, now - DAY_MS + 1, |used| used == 0)
            .unwrap();
        assert!(free.is_some(), "each refused call was given back");
    }

    #[tokio::test]
    async fn the_cap_holds_across_a_new_policy_on_the_same_log() {
        let (calls, log) = named(&[("fleet__fleet_chat", 1)]);
        let first = TickRuns::new(
            Arc::new(AllowAll),
            Arc::new(Attended::default()),
            Some(calls),
        );
        let chat = tool("fleet__fleet_chat", ToolEffect::External, false);
        assert_eq!(decide(&first, &chat, "r:s1").await, ToolDecision::Allow);
        // A reload builds a new policy on the same store.
        let caps = BTreeMap::from([(String::from("fleet__fleet_chat"), 1)]);
        let again = TickRuns::new(
            Arc::new(AllowAll),
            Arc::new(Attended::default()),
            TickCalls::new(&caps, log),
        );
        assert!(!matches!(
            decide(&again, &chat, "r:s2").await,
            ToolDecision::Allow
        ));
    }

    #[test]
    fn the_registry_keeps_the_newest_runs() {
        let attended = Attended::default();
        for n in 0..=MAX_ATTENDED_RUNS {
            attended.name(&format!("r:s{n}"));
        }
        assert!(!attended.holds("r:s0"));
        assert!(attended.holds(&format!("r:s{MAX_ATTENDED_RUNS}")));
    }
}
