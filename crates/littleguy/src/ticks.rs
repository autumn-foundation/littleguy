//! A tick that writes its workspace (ADR `a-tick-writes-its-workspace`).
//!
//! The engine runs each tick read-only unless the heartbeat sets
//! `allow_actions`. Then the tick may call every tool: a mail send, an API
//! call, code. autumn-harvest-agent has nothing between the two. Its
//! `RunInfo` says that a tick is unattended, but it does not tell the op of
//! a person from the op of a one-way camel route: both are attended there.
//!
//! So with a grant of `[permissions]`, the daemon lets the engine
//! run each tick with actions, and [`TickRuns`] narrows it again. The daemon
//! names the run of each op of a person in [`Attended`] before the op
//! runs. Every other run is a tick to the policy. So is each run that the
//! engine marks as unattended, named or not. A tick may read, keep its
//! own notes (`Internal`), and call a `Write` tool that uses the workspace.
//! The policy refuses each other call, save the tools that the owner names
//! in `[permissions] tools` (ADR `one-permission-model`). A tool with a cap
//! in `[permissions.caps]` runs on a tick up to that many calls in a day
//! ([`TickCalls`], ADR `a-tick-calls-named-tools`).
//!
//! An error goes the safe way. A run that the daemon did not name, such as
//! an op that was in flight at a restart, gets the rules of a tick. It never
//! gets more.

pub mod refusals;

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use autumn_harvest_agent::{
    AgentState, BoxFuture, RunInfo, Tool, ToolCall, ToolDecision, ToolEffect, ToolPolicy,
};
use littleguy_core::permissions::{
    Answer, Capability, CodeAsk, PermissionsConfig, Why, classify, decide, refusal,
};
use littleguy_core::tick_calls::{DAY_MS, tick_verdict};
use littleguy_stores::SqliteStores;

/// The reason for a call of a tool that the owner has not named. The model
/// reads it.
pub const TICK_REFUSAL: &str = refusal(Why::Unnamed);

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
/// or with a wake that may take the next run, the run id is not known. Then
/// the daemon sets the first mode, and the first run that asks the policy
/// is the run of the op. A run that the engine marks as unattended is a
/// tick, so it never takes that place.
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

    /// Takes the next attended run that asks as the run of the op, while
    /// `on` is set.
    pub fn first(&self, on: bool) {
        self.first.store(on, Ordering::SeqCst);
    }

    /// Whether `run_id`, or the run that started it, is named as the run
    /// of an op of a person. It takes no run in the first mode: the tick
    /// rule named the run before the call ran.
    #[must_use]
    #[cfg_attr(
        not(feature = "projects"),
        expect(dead_code, reason = "only the project tools ask it")
    )]
    pub fn named(&self, run_id: &str) -> bool {
        self.runs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .any(|id| starts(id, run_id))
    }

    /// Whether the run of `info`, or the run that started it, is the run of
    /// an op of a person. In the first mode, it names the run first. A run
    /// that the engine marks as unattended is a tick, also when it took the
    /// run that the daemon named.
    #[must_use]
    pub fn holds(&self, info: &RunInfo) -> bool {
        if info.unattended {
            return false;
        }
        let run_id = info.run_id.as_str();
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
    /// No run yet, or a tick may come first. The first attended run that
    /// asks is the run of the op.
    First,
    /// The op takes this run.
    Run(String),
}

/// The most runs that [`Watched`] keeps. A sweep starts many child runs,
/// and each one that calls a tool takes a place.
pub const MAX_WATCHED_RUNS: usize = 1_024;

/// Whether a person watches each run (ADR `calls-through-a-grant`).
///
/// The outermost policy notes each run before its call runs, with what the
/// engine says about it. [`Attended`] cannot answer this: the daemon names
/// a run there only when an unattended run may act. A run that is not
/// here is a run that no person watches, so an error goes the safe way.
#[derive(Debug, Default)]
pub struct Watched {
    runs: Mutex<VecDeque<(String, bool)>>,
    /// The newest runs that the engine started on its own timer.
    #[cfg(feature = "gate")]
    ticks: Mutex<VecDeque<String>>,
}

impl Watched {
    /// Notes whether a person watches `run_id`.
    pub fn note(&self, run_id: &str, watched: bool) {
        let mut runs = self.runs.lock().unwrap_or_else(PoisonError::into_inner);
        // The newest runs stay at the back, so a run that still calls tools
        // keeps its place.
        runs.retain(|(id, _)| id != run_id);
        runs.push_back((run_id.to_owned(), watched));
        while runs.len() > MAX_WATCHED_RUNS {
            runs.pop_front();
        }
        drop(runs);
    }

    /// Notes `run_id` as a run that the engine started on its own timer.
    ///
    /// [`Self::note`] cannot tell a tick from an op of a camel route or of a
    /// side thread: no person watches those either. Each of those has a
    /// message, and the gate of messages asked about it.
    #[cfg(feature = "gate")]
    pub fn note_tick(&self, run_id: &str) {
        let mut ticks = self.ticks.lock().unwrap_or_else(PoisonError::into_inner);
        if ticks.iter().any(|id| id == run_id) {
            return;
        }
        ticks.push_back(run_id.to_owned());
        while ticks.len() > MAX_ATTENDED_RUNS {
            ticks.pop_front();
        }
        drop(ticks);
    }

    /// Whether the engine started `run_id` on its own timer.
    #[cfg(feature = "gate")]
    #[must_use]
    pub fn is_tick(&self, run_id: &str) -> bool {
        self.ticks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .any(|id| id == run_id)
    }

    /// Whether a person watches `run_id`. A run with no note of its own
    /// takes the note of the nearest run that started it.
    #[cfg(any(feature = "api", feature = "google", feature = "subthreads", test))]
    #[must_use]
    pub fn holds(&self, run_id: &str) -> bool {
        self.runs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|(id, _)| starts(id, run_id))
            .max_by_key(|(id, _)| id.len())
            .is_some_and(|(_, watched)| *watched)
    }
}

/// The reach of each provider call (ADR `calls-through-a-grant`), from who
/// watches its run and what the owner named in `[permissions]`.
#[cfg(any(feature = "api", feature = "google"))]
#[derive(Debug)]
pub struct CallReach {
    /// Whether a person watches each run.
    pub watched: Arc<Watched>,
    /// What the owner grants to unattended runs.
    pub grants: PermissionsConfig,
}

/// The tools whose each call waits for the owner. A run that no person
/// watches writes through one only after the owner approved that call.
#[cfg(any(feature = "api", feature = "google"))]
const ALWAYS_ASK: [&str; 3] = ["api_send", "mail_send", "calendar_invite"];

#[cfg(any(feature = "api", feature = "google"))]
impl littleguy_tools::Reaches for CallReach {
    fn reach(&self, run_id: &str, tool: &str) -> littleguy_core::grant_reach::Reach {
        let grants = self.grants.grants(tool);
        littleguy_core::grant_reach::reach(
            self.watched.holds(run_id),
            grants.named || grants.capped,
            ALWAYS_ASK.contains(&tool),
        )
    }
}

/// What the daemon knows about who watches each run.
#[derive(Debug, Clone, Default)]
pub struct Presence {
    /// The runs that may only read: the ops of camel reply routes (ADR 0054).
    pub held: Arc<crate::guard::Unattended>,
    /// The runs of the ops of a person.
    pub attended: Arc<Attended>,
    /// Whether a person watches each run that called a tool.
    pub watched: Arc<Watched>,
    /// The goal of each run that called a tool.
    pub goals: Arc<crate::purpose::Goals>,
    /// The turn of a side thread.
    pub turn: Arc<crate::guard::Turn>,
}

/// Whether `named` is `run_id`, or a run that started it. The engine names
/// a child run `<parent>:<name>`.
pub fn starts(named: &str, run_id: &str) -> bool {
    run_id
        .strip_prefix(named)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(':'))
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

/// The projects where an unattended run may code, for the tick rule.
#[derive(Debug, Clone, Default)]
pub struct ProjectTicks {
    on: Vec<String>,
}

impl ProjectTicks {
    /// The projects of `config` with `unattended = true`.
    #[must_use]
    pub fn of(config: &littleguy_core::ProjectsConfig) -> Self {
        Self {
            on: config
                .projects
                .iter()
                .filter(|p| p.unattended)
                .map(|p| p.name.clone())
                .collect(),
        }
    }

    /// The projects of `config`, or none when it has no `[projects]`.
    #[must_use]
    pub fn of_config(config: &littleguy_core::Config) -> Self {
        config.projects.as_ref().map(Self::of).unwrap_or_default()
    }

    /// Whether any project is on. A code call names no project, and code
    /// is what a project build needs.
    #[must_use]
    pub const fn any(&self) -> bool {
        !self.on.is_empty()
    }

    /// Whether the project that `arguments` name is on.
    #[must_use]
    pub fn names_one_on(&self, arguments: &serde_json::Value) -> bool {
        let project = arguments.get("project").and_then(serde_json::Value::as_str);
        project.is_some_and(|name| self.on.iter().any(|on| on == name))
    }
}

/// Whether a tick could call `tool` with some arguments, so the gate may
/// name it (ADR `a-tick-asks-the-gate-too`). With no `acts`, the engine
/// runs a tick read-only. The answer grants nothing: [`TickRuns`] decides
/// each call.
#[cfg(all(feature = "gate", feature = "catalog"))]
#[must_use]
pub fn may_call(
    tool: &dyn Tool,
    grants: &PermissionsConfig,
    projects: &ProjectTicks,
    acts: bool,
) -> bool {
    let effect = tool.effect();
    let quiet = matches!(effect, ToolEffect::ReadOnly | ToolEffect::Internal);
    if !acts {
        return quiet;
    }
    let mut cell = grants.grants(tool.name());
    cell.contained = quiet;
    // The arguments name the project, so any project that is on counts.
    cell.project = projects.any();
    cell.code_ask = CodeAsk::Never;
    let capability = classify(tool.name(), effect, tool.uses_workspace());
    decide(capability, false, cell).0 != Answer::Deny
}

/// The unattended column of the permission table (ADR
/// `one-permission-model`). `inner` decides each call of an attended run,
/// and each unattended call that the table lets through, so the colleague
/// mark and the flow rules still hold. A tool that the owner capped runs
/// up to its cap.
#[derive(Debug)]
pub struct TickRuns {
    inner: Arc<dyn ToolPolicy>,
    attended: Arc<Attended>,
    calls: Option<TickCalls>,
    grants: PermissionsConfig,
    projects: ProjectTicks,
    preapproved: Arc<crate::guard::Preapproved>,
}

impl TickRuns {
    /// `inner`, with the unattended column for each run that `attended`
    /// does not name, and the caps of `calls`.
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
            grants: PermissionsConfig::default(),
            projects: ProjectTicks::default(),
            preapproved: Arc::default(),
        }
    }

    /// The rule with the cell that tells the approval gate which code calls
    /// an unattended grant approved ahead of time.
    #[must_use]
    pub fn with_preapproved(mut self, preapproved: Arc<crate::guard::Preapproved>) -> Self {
        self.preapproved = preapproved;
        self
    }

    /// `inner` decides `call`. A code call that an unattended grant
    /// covers is approved ahead of time: the gate skips the sandbox
    /// question for it, and nothing else. No one would answer a wait, but
    /// the colleague mark and the flow rules still hold.
    async fn inner_decides(
        &self,
        call: &ToolCall,
        tool: Option<&dyn Tool>,
        info: &RunInfo,
        preapproved: bool,
    ) -> ToolDecision {
        if !preapproved {
            return self.inner.decide(call, tool, info).await;
        }
        let run = info.run_id.as_str();
        self.preapproved.grant(run, &call.id);
        let decision = self.inner.decide(call, tool, info).await;
        self.preapproved.clear(run, &call.id);
        decision
    }

    /// The rule with the grants of `[permissions]`.
    #[must_use]
    pub fn with_grants(mut self, grants: PermissionsConfig) -> Self {
        self.grants = grants;
        self
    }

    /// The rule with the projects where an unattended run may code.
    #[must_use]
    pub fn with_projects(mut self, projects: ProjectTicks) -> Self {
        self.projects = projects;
        self
    }

    /// The cell of the table for `call` of `tool` on an unattended run.
    fn cell(&self, tool: &dyn Tool, call: &ToolCall) -> (Capability, Answer, Why) {
        let effect = tool.effect();
        let capability = classify(tool.name(), effect, tool.uses_workspace());
        let mut grants = self.grants.grants(tool.name());
        grants.contained = matches!(effect, ToolEffect::ReadOnly | ToolEffect::Internal);
        grants.project = match capability {
            // A code call that names a project runs in that project (ADR
            // `a-project-runs-on-its-own-sprite`), so it needs its switch.
            Capability::Code if call.arguments.get("project").is_some() => {
                // The grant of code outside a project does not reach the
                // project Sprite of a project that is off.
                grants.code = false;
                self.projects.names_one_on(&call.arguments)
            }
            Capability::Code => self.projects.any(),
            Capability::Project | Capability::PullRequest => {
                self.projects.names_one_on(&call.arguments)
            }
            _ => false,
        };
        // The approval gate keeps the attended rule of code. The table
        // only decides whether the call may run at all.
        grants.code_ask = CodeAsk::Never;
        let (answer, why) = decide(capability, false, grants);
        (capability, answer, why)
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
            if self.attended.holds(info) {
                return self.inner.decide(call, tool, info).await;
            }
            let refuse = |reason: String| ToolDecision::Deny { reason };
            let (capability, answer, why) = self.cell(known, call);
            let preapproved =
                capability == Capability::Code && matches!(why, Why::ProjectOn | Why::CodeOn);
            match answer {
                Answer::Deny => return refuse(String::from(refusal(why))),
                Answer::Allow | Answer::Ask | Answer::AskAfterOutside => {
                    return self.inner_decides(call, tool, info, preapproved).await;
                }
                Answer::Capped => {}
            }
            let Some(calls) = &self.calls else {
                return refuse(String::from(TICK_COUNT_FAILED));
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
            let decision = self.inner_decides(call, tool, info, preapproved).await;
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

    #[test]
    fn a_run_is_watched_only_with_a_note_of_its_nearest_run() {
        let watched = Watched::default();
        assert!(!watched.holds("1:s0"), "a run with no note");
        watched.note("1:s0", true);
        assert!(watched.holds("1:s0"));
        assert!(watched.holds("1:s0:helper"), "a child of a watched run");
        assert!(!watched.holds("1:s01"), "another run");
        watched.note("1:s0:helper", false);
        assert!(!watched.holds("1:s0:helper"));
        assert!(watched.holds("1:s0"));
        watched.note("1:s0", false);
        assert!(!watched.holds("1:s0"));
        watched.note("1:s1", true);
        for n in 0..MAX_WATCHED_RUNS {
            watched.note(&format!("2:s{n}"), true);
        }
        assert!(!watched.holds("1:s1"), "the oldest run loses its place");
    }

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
            unattended: false,
        }
    }

    async fn decide(policy: &TickRuns, tool: &Arc<dyn Tool>, run: &str) -> ToolDecision {
        decide_as(policy, tool, info(run)).await
    }

    /// [`decide`] on a run that the engine marks as unattended.
    async fn decide_tick(policy: &TickRuns, tool: &Arc<dyn Tool>, run: &str) -> ToolDecision {
        let info = RunInfo {
            unattended: true,
            ..info(run)
        };
        decide_as(policy, tool, info).await
    }

    async fn decide_as(policy: &TickRuns, tool: &Arc<dyn Tool>, info: RunInfo) -> ToolDecision {
        let call = ToolCall {
            id: format!("c-{}", tool.name()),
            name: tool.name().to_owned(),
            arguments: json!({}),
        };
        policy.decide(&call, Some(tool.as_ref()), &info).await
    }

    /// The tick rule with the grants that the tests of a tick that writes
    /// assume: the workspace, and each capped tool named.
    fn tick_runs(
        inner: Arc<dyn ToolPolicy>,
        attended: Arc<Attended>,
        calls: Option<TickCalls>,
    ) -> TickRuns {
        let caps = calls.as_ref().map(|c| c.caps.clone()).unwrap_or_default();
        TickRuns::new(inner, attended, calls).with_grants(PermissionsConfig {
            workspace: true,
            code: false,
            tools: caps.keys().cloned().collect(),
            caps,
        })
    }

    fn denied(decision: &ToolDecision) -> bool {
        matches!(decision, ToolDecision::Deny { reason } if reason == TICK_REFUSAL)
    }

    #[cfg(all(feature = "gate", feature = "catalog"))]
    #[test]
    fn the_gate_names_only_the_tools_that_a_tick_may_call() {
        let mut grants = PermissionsConfig {
            workspace: false,
            code: false,
            tools: std::collections::BTreeSet::new(),
            caps: BTreeMap::new(),
        };
        let off = ProjectTicks::default();
        let on = ProjectTicks {
            on: vec![String::from("web")],
        };
        let read = tool("web_fetch", ToolEffect::ReadOnly, false);
        let send = tool("send", ToolEffect::External, false);
        let code = tool("run_code", ToolEffect::External, false);
        for acts in [false, true] {
            assert!(may_call(read.as_ref(), &grants, &off, acts));
            assert!(!may_call(send.as_ref(), &grants, &off, acts));
        }
        assert!(!may_call(code.as_ref(), &grants, &off, true));
        assert!(may_call(code.as_ref(), &grants, &on, true));
        grants.tools.insert(String::from("send"));
        assert!(may_call(send.as_ref(), &grants, &off, true));
        assert!(
            !may_call(send.as_ref(), &grants, &off, false),
            "the engine runs that tick read-only"
        );
    }

    #[cfg(feature = "gate")]
    #[test]
    fn only_a_run_of_the_timer_is_a_tick() {
        let watched = Watched::default();
        watched.note("1:s0", false);
        assert!(!watched.is_tick("1:s0"), "a camel op has a message");
        for n in 0..=MAX_ATTENDED_RUNS {
            watched.note_tick(&format!("2:s{n}"));
        }
        assert!(watched.is_tick("2:s1") && !watched.is_tick("2:s0"));
    }

    #[tokio::test]
    async fn a_tick_may_read_keep_notes_and_write_its_workspace() {
        let policy = tick_runs(Arc::new(AllowAll), Arc::new(Attended::default()), None);
        for (name, effect, workspace) in [
            ("read_file", ToolEffect::ReadOnly, true),
            ("web_fetch", ToolEffect::ReadOnly, false),
            ("note", ToolEffect::Internal, false),
            ("write_file", ToolEffect::Write, true),
            ("delete_file", ToolEffect::Write, true),
        ] {
            let tool = tool(name, effect, workspace);
            assert_eq!(
                decide(&policy, &tool, "r:s1").await,
                ToolDecision::Allow,
                "{name}"
            );
        }
    }

    #[tokio::test]
    async fn a_tick_may_not_write_outside_or_act_outside() {
        let policy = tick_runs(Arc::new(AllowAll), Arc::new(Attended::default()), None);
        // A mail draft is a write that leaves the workspace. A tool that
        // acts outside never runs unnamed, also when it reads the
        // workspace too.
        for (name, effect, workspace) in [
            ("mail_draft", ToolEffect::Write, false),
            ("api_send", ToolEffect::External, false),
            ("publish", ToolEffect::External, true),
        ] {
            let tool = tool(name, effect, workspace);
            assert!(denied(&decide(&policy, &tool, "r:s1").await), "{name}");
        }
    }

    #[tokio::test]
    async fn the_workspace_is_a_grant_of_its_own() {
        let policy = TickRuns::new(Arc::new(AllowAll), Arc::new(Attended::default()), None)
            .with_projects(projects());
        let write = tool("write_file", ToolEffect::Write, true);
        assert!(matches!(
            decide(&policy, &write, "r:s1").await,
            ToolDecision::Deny { reason } if reason == refusal(Why::WorkspaceOff)
        ));
    }

    #[tokio::test]
    async fn a_run_that_no_one_named_gets_the_tick_rules() {
        let attended = Arc::new(Attended::default());
        let policy = tick_runs(Arc::new(AllowAll), Arc::clone(&attended), None);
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
        let policy = tick_runs(Arc::new(AllowAll), Arc::clone(&attended), None);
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
        let policy = tick_runs(Arc::new(AllowAll), Arc::clone(&attended), None);
        let send = tool("api_send", ToolEffect::External, false);
        attended.first(true);
        assert_eq!(decide(&policy, &send, "r:s0").await, ToolDecision::Allow);
        assert!(
            denied(&decide(&policy, &send, "r:s1").await),
            "the mode ends"
        );
        assert_eq!(decide(&policy, &send, "r:s0").await, ToolDecision::Allow);
    }

    /// A tick that falls due just before an op runs first. It must not take
    /// the place of the op (issue #370).
    #[tokio::test]
    async fn the_first_mode_never_names_a_tick() {
        let attended = Arc::new(Attended::default());
        let policy = tick_runs(Arc::new(AllowAll), Arc::clone(&attended), None);
        let send = tool("api_send", ToolEffect::External, false);
        attended.first(true);
        assert!(denied(&decide_tick(&policy, &send, "r:s4").await));
        assert_eq!(decide(&policy, &send, "r:s5").await, ToolDecision::Allow);
        assert!(denied(&decide_tick(&policy, &send, "r:s6").await));
    }

    #[tokio::test]
    async fn a_tick_that_takes_a_named_run_gets_the_tick_rules() {
        let attended = Arc::new(Attended::default());
        let policy = tick_runs(Arc::new(AllowAll), Arc::clone(&attended), None);
        let send = tool("api_send", ToolEffect::External, false);
        attended.name("r:s4");
        assert!(denied(&decide_tick(&policy, &send, "r:s4").await));
    }

    #[tokio::test]
    async fn the_first_mode_waits_for_a_call_that_needs_it() {
        let attended = Arc::new(Attended::default());
        let policy = tick_runs(Arc::new(AllowAll), Arc::clone(&attended), None);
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
        let policy = tick_runs(Arc::new(deny), attended, None);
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
        tick_runs(inner, Arc::new(Attended::default()), Some(calls))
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

    fn projects() -> ProjectTicks {
        let project = |name: &str, unattended: bool| littleguy_core::Project {
            name: name.to_owned(),
            integration: String::from("github"),
            repo: String::from("acme/app"),
            base: None,
            unattended,
            ready_prs: false,
            sprite: false,
        };
        ProjectTicks::of(&littleguy_core::ProjectsConfig {
            mutants: littleguy_core::MutantsConfig::default(),
            review: littleguy_core::ReviewConfig::default(),
            dir: None,
            git_url: String::from("https://zerg.example/git"),
            agent: None,
            git_token_env: Some(String::from("ZERG_MCP_TOKEN")),
            tools: littleguy_core::ProjectTools::Typed,
            projects: vec![project("on", true), project("off", false)],
        })
    }

    fn with_projects(policy: TickRuns) -> TickRuns {
        policy.with_projects(projects())
    }

    /// `no_change_needed` keeps a verdict in the store of the daemon, so a
    /// tick may call it in every project, on or off, while a project write
    /// stays refused (ADR `no-change-is-a-pass`).
    #[tokio::test]
    async fn a_tick_may_conclude_no_change_in_a_project_that_is_off() {
        let policy = with_projects(TickRuns::new(
            Arc::new(AllowAll),
            Arc::new(Attended::default()),
            None,
        ));
        let verdict = tool("no_change_needed", ToolEffect::Internal, false);
        for project in ["on", "off"] {
            assert_eq!(
                decide_in(&policy, &verdict, "r:s1", project).await,
                ToolDecision::Allow,
                "{project}"
            );
        }
        let edit = tool("project_edit", ToolEffect::Write, false);
        assert!(matches!(
            decide_in(&policy, &edit, "r:s1", "off").await,
            ToolDecision::Deny { .. }
        ));
    }

    #[tokio::test]
    async fn a_tick_works_only_in_a_project_that_the_owner_turned_on() {
        let attended = Arc::new(Attended::default());
        let policy = with_projects(TickRuns::new(
            Arc::new(AllowAll),
            Arc::clone(&attended),
            None,
        ));
        let refused = |d: &ToolDecision| matches!(d, ToolDecision::Deny { reason } if reason == refusal(Why::ProjectOff));
        for (name, effect) in [
            ("project_sync", ToolEffect::Write),
            ("project_edit", ToolEffect::Write),
            ("propose_branch", ToolEffect::External),
            ("project_drop", ToolEffect::Write),
            ("answer_reviews", ToolEffect::External),
            // The writes of a project Sprite, and code that names a
            // project (ADR `a-project-runs-on-its-own-sprite`).
            ("project_checkpoint", ToolEffect::Write),
            ("project_restore", ToolEffect::Write),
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
        let list = tool("project_checkpoints", ToolEffect::ReadOnly, false);
        assert_eq!(
            decide_in(&policy, &list, "r:s1", "off").await,
            ToolDecision::Allow
        );
        // Code that names a project needs that project on. Code that names
        // none needs only one project on.
        let code = tool("run_code", ToolEffect::External, false);
        assert_eq!(
            decide_in(&policy, &code, "r:s1", "on").await,
            ToolDecision::Allow
        );
        assert!(matches!(
            decide_in(&policy, &code, "r:s1", "off").await,
            ToolDecision::Deny { .. }
        ));
        assert_eq!(decide(&policy, &code, "r:s1").await, ToolDecision::Allow);
    }

    #[tokio::test]
    async fn a_tick_opens_a_draft_only_under_its_cap_in_a_project_turned_on() {
        let open = tool("open_pr", ToolEffect::External, false);
        // Caps are off unless the owner sets one (ADR
        // `one-permission-model`).
        let uncapped = with_projects(TickRuns::new(
            Arc::new(AllowAll),
            Arc::new(Attended::default()),
            None,
        ));
        for run in ["r:s1", "r:s2", "r:s3", "r:s4", "r:s5"] {
            assert_eq!(
                decide_in(&uncapped, &open, run, "on").await,
                ToolDecision::Allow
            );
        }
        let capped = with_projects(named_policy(Arc::new(AllowAll), &[("open_pr", 1)]));
        assert!(matches!(
            decide_in(&capped, &open, "r:s1", "off").await,
            ToolDecision::Deny { reason } if reason == refusal(Why::ProjectOff)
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

    /// The acceptance test of Mark, through the approval gate that asks for
    /// each code call: a heartbeat in a project that is on syncs, edits,
    /// builds, pushes and opens a draft, with no other key and no cap.
    #[tokio::test]
    async fn a_heartbeat_codes_end_to_end_in_a_project_that_is_on() {
        let (gate, preapproved, _) = gate_with(crate::guard::Code::Always);
        let policy = TickRuns::new(Arc::new(gate), Arc::new(Attended::default()), None)
            .with_projects(projects())
            .with_preapproved(Arc::clone(&preapproved));
        for (name, effect) in [
            ("project_sync", ToolEffect::Write),
            ("project_edit", ToolEffect::Write),
            ("run_code", ToolEffect::External),
            ("propose_branch", ToolEffect::External),
            ("open_pr", ToolEffect::External),
        ] {
            let tool = tool(name, effect, false);
            assert_eq!(
                decide_in(&policy, &tool, "r:s1", "on").await,
                ToolDecision::Allow,
                "{name}"
            );
        }
        // The approval ahead of time ends with the call.
        assert!(!preapproved.holds("r:s1", "c-run_code"));
        // An attended code call still asks, as `approve = "always"` says.
        let attended = Arc::new(Attended::default());
        attended.name("r:op");
        let (gate, preapproved, _) = gate_with(crate::guard::Code::Always);
        let policy = TickRuns::new(Arc::new(gate), attended, None)
            .with_projects(projects())
            .with_preapproved(preapproved);
        let code = tool("run_code", ToolEffect::External, false);
        assert!(matches!(
            decide_in(&policy, &code, "r:op", "on").await,
            ToolDecision::RequireApproval { .. }
        ));
    }

    #[tokio::test]
    async fn a_grant_holds_only_for_the_call_of_its_own_run() {
        // A provider can use one call id in two runs at the same time.
        let (gate, preapproved, _) = gate_with(crate::guard::Code::Always);
        preapproved.grant("r:s1", "c-run_code");
        let code = tool("run_code", ToolEffect::External, false);
        let call = ToolCall {
            id: String::from("c-run_code"),
            name: String::from("run_code"),
            arguments: json!({"project": "on"}),
        };
        assert!(matches!(
            gate.decide(&call, Some(code.as_ref()), &info("r:op")).await,
            ToolDecision::RequireApproval { .. }
        ));
        assert_eq!(
            gate.decide(&call, Some(code.as_ref()), &info("r:s1")).await,
            ToolDecision::Allow
        );
    }

    /// A gate that asks for code as `code` says, with its cells.
    fn gate_with(
        code: crate::guard::Code,
    ) -> (
        crate::guard::ApprovalGate,
        Arc<crate::guard::Preapproved>,
        Arc<crate::guard::Colleague>,
    ) {
        let preapproved = Arc::new(crate::guard::Preapproved::default());
        let colleague = Arc::new(crate::guard::Colleague::default());
        let gate = crate::guard::ApprovalGate::new(code, crate::guard::Always::default())
            .with_colleague(Arc::clone(&colleague))
            .with_preapproved(Arc::clone(&preapproved));
        (gate, preapproved, colleague)
    }

    #[tokio::test]
    async fn a_grant_answers_the_sandbox_question_but_not_a_colleague() {
        let (gate, preapproved, colleague) = gate_with(crate::guard::Code::Always);
        colleague.see();
        let policy = TickRuns::new(Arc::new(gate), Arc::new(Attended::default()), None)
            .with_projects(projects())
            .with_preapproved(preapproved);
        let code = tool("run_code", ToolEffect::External, false);
        assert_eq!(
            decide_in(&policy, &code, "r:s1", "on").await,
            ToolDecision::RequireApproval {
                reason: String::from(crate::guard::COLLEAGUE_REASON)
            }
        );
    }

    #[tokio::test]
    async fn an_owner_cap_on_code_holds_on_a_project_that_is_on() {
        let (calls, _) = named(&[("run_code", 1)]);
        let (gate, preapproved, _) = gate_with(crate::guard::Code::Always);
        let mut grants = PermissionsConfig::default();
        grants.tools.insert(String::from("run_code"));
        grants.caps.insert(String::from("run_code"), 1);
        let policy = TickRuns::new(Arc::new(gate), Arc::new(Attended::default()), Some(calls))
            .with_grants(grants)
            .with_projects(projects())
            .with_preapproved(preapproved);
        let code = tool("run_code", ToolEffect::External, false);
        assert_eq!(
            decide_in(&policy, &code, "r:s1", "on").await,
            ToolDecision::Allow
        );
        assert!(matches!(
            decide_in(&policy, &code, "r:s1", "on").await,
            ToolDecision::Deny { reason } if reason.contains("cap")
        ));
    }

    /// Contained code needs no grant, but the cap of the owner still
    /// counts it (issue #362).
    #[tokio::test]
    async fn an_owner_cap_binds_contained_code() {
        let policy = named_policy(Arc::new(AllowAll), &[("run_code", 1)]);
        let code = tool("run_code", ToolEffect::Internal, true);
        assert_eq!(decide(&policy, &code, "r:s1").await, ToolDecision::Allow);
        assert!(matches!(
            decide(&policy, &code, "r:s2").await,
            ToolDecision::Deny { reason } if reason.contains("1 calls of run_code")
        ));
    }

    #[tokio::test]
    async fn a_draft_needs_a_project_that_is_on() {
        let policy = named_policy(Arc::new(AllowAll), &[("open_pr", 1)]);
        let open = tool("open_pr", ToolEffect::External, false);
        assert!(matches!(
            decide_in(&policy, &open, "r:s1", "x").await,
            ToolDecision::Deny { reason } if reason == refusal(Why::ProjectOff)
        ));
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
        let policy = tick_runs(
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
        let policy = tick_runs(Arc::new(AllowAll), Arc::clone(&attended), Some(calls));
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
        let policy = tick_runs(Arc::new(deny), Arc::new(Attended::default()), Some(calls));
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
        let first = tick_runs(
            Arc::new(AllowAll),
            Arc::new(Attended::default()),
            Some(calls),
        );
        let chat = tool("fleet__fleet_chat", ToolEffect::External, false);
        assert_eq!(decide(&first, &chat, "r:s1").await, ToolDecision::Allow);
        // A reload builds a new policy on the same store.
        let caps = BTreeMap::from([(String::from("fleet__fleet_chat"), 1)]);
        let again = tick_runs(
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
        assert!(!attended.holds(&info("r:s0")));
        assert!(attended.holds(&info(&format!("r:s{MAX_ATTENDED_RUNS}"))));
    }
}
