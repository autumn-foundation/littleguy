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
//! The policy refuses each other call.
//!
//! An error goes the safe way. A run that the daemon did not name, such as
//! an op that was in flight at a restart, gets the rules of a tick. It never
//! gets more.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use autumn_harvest_agent::{
    AgentState, BoxFuture, RunInfo, Tool, ToolCall, ToolDecision, ToolEffect, ToolPolicy,
};

/// The reason for a call that a tick may not make. The model reads it.
pub const TICK_REFUSAL: &str = "no one is present on this tick, so it may only read, keep \
     notes and change the files of its workspace. Leave this for when the owner writes";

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

/// A policy that gives a tick the workspace and nothing more. `inner`
/// decides each call of an attended run, and each call that a tick may
/// make, so a flow rule still holds it.
#[derive(Debug)]
pub struct TickRuns {
    inner: Arc<dyn ToolPolicy>,
    attended: Arc<Attended>,
}

impl TickRuns {
    /// `inner`, with the tick rule for each run that `attended` does not
    /// name.
    #[must_use]
    pub fn new(inner: Arc<dyn ToolPolicy>, attended: Arc<Attended>) -> Self {
        Self { inner, attended }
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
            let refused = tool.is_some_and(|tool| !tick_may_call(tool));
            if refused && !self.attended.holds(info.run_id.as_str()) {
                return ToolDecision::Deny {
                    reason: String::from(TICK_REFUSAL),
                };
            }
            self.inner.decide(call, tool, info).await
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
            tool("write_note", ToolEffect::Internal, false).as_ref()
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
        let policy = TickRuns::new(Arc::new(AllowAll), Arc::clone(&attended));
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
        let policy = TickRuns::new(Arc::new(AllowAll), Arc::clone(&attended));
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
        let policy = TickRuns::new(Arc::new(AllowAll), Arc::clone(&attended));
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
        let policy = TickRuns::new(Arc::new(AllowAll), Arc::clone(&attended));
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
        let policy = TickRuns::new(Arc::new(deny), attended);
        let write = tool("write_file", ToolEffect::Write, true);
        assert!(matches!(
            decide(&policy, &write, "r:s1").await,
            ToolDecision::Deny { reason } if reason != TICK_REFUSAL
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
