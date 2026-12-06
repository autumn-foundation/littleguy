//! The calls that wait for a person: `run_code` and each call that a flow
//! rule holds.
//!
//! Two things make a call wait. The `run_code` tool asks for each call, or
//! with `approve = "untrusted"` while the conversation holds untrusted input
//! ([`Untrusted`], ADR 0033 and ADR 0036). A flow
//! rule asks when a call would complete a dangerous label set, such as the
//! Rule of Two. The engine decides both, and names the wait. It does not
//! show the call. So [`ApprovalGate`] records each call that may wait,
//! with its arguments, in `memory.db`. The daemon claims the record when
//! the wait starts and shows it to the approver (`crate::approvals`).
//!
//! The gate runs before the flow check of the engine, and it cannot see the
//! labels that the run holds. So it records each call whose labels a flow
//! rule names. A record whose call never waits is never claimed, and the
//! store drops it later.

use std::collections::{BTreeSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use autumn_harvest_agent::flow::{FlowRules, effect_label, labels};
use autumn_harvest_agent::{
    AgentHarness, AgentProfile, BoxFuture, ChatMessage, ContentPart, Rule, RunInfo, Tool, ToolCall,
    ToolDecision, ToolEffect, ToolPolicy, ToolRules,
};
use littleguy_stores::SqliteStores;

use crate::sandbox::{ASK_REASON, Runtime, TOOL};

/// The reason that a `run_code` call waits under `approve = "untrusted"`.
pub const UNTRUSTED_CODE_REASON: &str =
    "the assistant wants to run code, and the conversation holds outside text";

/// Whether the conversation holds untrusted input, for `approve =
/// "untrusted"` (ADR 0033).
///
/// The gate cannot see the transcript. So it marks this when it lets a call
/// with [`labels::UNTRUSTED_INPUT`] run. At the start of each op the daemon
/// sets it from the transcript: the mark holds while the transcript holds a
/// call of such a tool. A new conversation clears the transcript, and a
/// call that leaves the window leaves the mark with it.
///
/// The mark belongs to the conversation, not to the run (ADR 0036). The
/// labels of the engine outlive the window, so a page that the model no
/// longer sees still holds them. A clear of the transcript keeps the labels
/// of the workspace and of the memory notes, so one file that the assistant
/// wrote after a page would hold them forever.
#[derive(Debug, Default)]
pub struct Untrusted {
    seen: AtomicBool,
    /// The tools that bring outside text. A reload adds to the set and
    /// never removes from it, so a call of a tool that a reload turned off
    /// still counts.
    tools: Mutex<BTreeSet<String>>,
}

impl Untrusted {
    /// Whether the conversation holds untrusted input.
    #[must_use]
    pub fn seen(&self) -> bool {
        self.seen.load(Ordering::SeqCst)
    }

    /// Marks that the conversation holds untrusted input.
    pub fn see(&self) {
        self.seen.store(true, Ordering::SeqCst);
    }

    /// Learns which of `tools` bring outside text.
    pub fn learn(&self, tools: &[Arc<dyn Tool>]) {
        let mut names = self.tools.lock().unwrap_or_else(PoisonError::into_inner);
        names.extend(
            tools
                .iter()
                .filter(|tool| brings_outside_text(tool.as_ref()))
                .map(|tool| tool.name().to_owned()),
        );
    }

    /// Sets the mark from `transcript`, at the start of an op.
    pub fn reset(&self, transcript: &[ChatMessage]) {
        let names = self.tools.lock().unwrap_or_else(PoisonError::into_inner);
        let seen = transcript
            .iter()
            .flat_map(|message| &message.content)
            .any(|part| matches!(part, ContentPart::ToolCall { name, .. } if names.contains(name)));
        self.seen.store(seen, Ordering::SeqCst);
    }
}

/// Whether `tool` brings outside text.
fn brings_outside_text(tool: &dyn Tool) -> bool {
    tool.labels()
        .iter()
        .any(|label| label == labels::UNTRUSTED_INPUT)
}

/// When a `run_code` call waits.
#[derive(Debug, Clone)]
pub enum Code {
    /// There is no `run_code` tool.
    Off,
    /// Each call waits.
    Always,
    /// A call waits once the conversation holds untrusted input. The gate
    /// and the daemon share the mark.
    Untrusted(Arc<Untrusted>),
    /// No call waits: the code has no network, and the backend hides the
    /// daemon from it (ADR 0064).
    Never,
}

/// The reason of a call that a flow rule may hold, for the approver.
pub const FLOW_REASON: &str = "a flow rule holds this call: the conversation would hold \
     untrusted input, private data and a write or an outside effect together";

/// The tools and rules that make a call wait, and the store that keeps
/// each call that waits.
#[derive(Debug)]
pub struct Guard {
    /// The store of the calls that wait.
    pub stores: Arc<SqliteStores>,
    /// How long a call waits for a decision.
    pub timeout: Duration,
    /// The flow rules.
    pub flow: FlowRules,
    /// The runtime of the `run_code` tool, when the sandbox is on.
    pub sandbox: Option<Runtime>,
    /// With `approve = "untrusted"`, the mark of untrusted input. `None`
    /// makes each `run_code` call wait (ADR 0033).
    pub untrusted: Option<Arc<Untrusted>>,
    /// With `approve = "local"` and no network, no `run_code` call waits
    /// (ADR 0064).
    pub code_unasked: bool,
    /// The integration tools that are on, whose calls always wait.
    pub always: Always,
}

/// The integration tools that are on. Each one has calls that always wait
/// for a person.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Always {
    /// The Google tools: each mail send and each invite waits.
    pub google: bool,
    /// The API tools: each `api_send` waits (ADR 0031).
    pub api: bool,
    /// The camel route tools: each `send_route` waits (ADR 0055).
    pub routes: bool,
}

impl Always {
    /// Whether any of these tools is on.
    #[must_use]
    pub const fn any(self) -> bool {
        self.google || self.api || self.routes
    }
}

impl Guard {
    /// Whether anything can make a call wait: a tool that always asks
    /// (`always`), or a flow rule that `tools` can complete.
    ///
    /// A rule can trip only when the tools carry each label of its set. The
    /// default tools carry no private data, so the Rule of Two alone needs
    /// no store until a tool such as an MCP server brings that label.
    #[must_use]
    pub fn asks(flow: &FlowRules, tools: &[Arc<dyn Tool>], always: bool) -> bool {
        let carried: BTreeSet<&str> = tools
            .iter()
            .flat_map(|tool| {
                tool.labels()
                    .iter()
                    .map(String::as_str)
                    .chain([effect_label(tool.effect())])
            })
            .collect();
        always
            || flow.rules().iter().any(|rule| {
                *rule.rule() == Rule::Ask
                    && rule.labels().iter().all(|l| carried.contains(l.as_str()))
            })
    }

    /// Gives the harness the `run_code` tool and the flow rules, and the
    /// profile the wait. Returns the gate, for the harness policy.
    #[must_use]
    pub fn apply(
        self,
        mut harness: AgentHarness,
        profile: AgentProfile,
    ) -> (AgentHarness, AgentProfile, Arc<dyn ToolPolicy>) {
        let code = match (self.sandbox.is_some(), self.untrusted) {
            (false, _) => Code::Off,
            (true, _) if self.code_unasked => Code::Never,
            (true, None) => Code::Always,
            (true, Some(seen)) => Code::Untrusted(seen),
        };
        harness = crate::sandbox::give(harness, self.sandbox);
        let gate = ApprovalGate::new(self.stores, code, self.always, &self.flow);
        if !self.flow.is_empty() {
            harness = harness.flow_rules(self.flow);
        }
        (
            harness,
            profile.approval_timeout(self.timeout),
            Arc::new(gate),
        )
    }
}

/// The most read-only runs that [`Unattended`] holds. A run that ended
/// asks no policy again, so the newest few are enough.
pub const MAX_HELD_RUNS: usize = 64;

/// The runs that stay read-only: the runs of the ops that a camel reply
/// route sends with no person there (ADR 0054).
///
/// The engine runs each message op attended, and it cannot mark one op
/// read-only. So the daemon holds the run id of such an op before it runs.
/// With no run yet, the run id is not known. Then the daemon sets the
/// learn mode, and holds each run that calls a tool while it is set.
#[derive(Debug, Default)]
pub struct Unattended {
    held: Mutex<VecDeque<String>>,
    learning: AtomicBool,
    learned: Mutex<Vec<String>>,
}

impl Unattended {
    /// Holds `run_id` read-only.
    pub fn hold(&self, run_id: &str) {
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        if held.iter().any(|id| id == run_id) {
            return;
        }
        held.push_back(run_id.to_owned());
        while held.len() > MAX_HELD_RUNS {
            held.pop_front();
        }
        drop(held);
    }

    /// Releases `run_id`, when no op ran in it.
    #[cfg(feature = "camel")]
    pub fn release(&self, run_id: &str) {
        self.held
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|id| id != run_id);
    }

    /// Holds each run that calls a tool while `on` is set.
    #[cfg(feature = "camel")]
    pub fn learn(&self, on: bool) {
        self.learning.store(on, Ordering::SeqCst);
    }

    /// The runs that [`Unattended::learn`] held since the last call.
    #[cfg(feature = "camel")]
    pub fn take_learned(&self) -> Vec<String> {
        std::mem::take(&mut *self.learned.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Whether `run_id`, or the run that started it, is read-only. While
    /// learning, it holds the run.
    pub fn holds(&self, run_id: &str) -> bool {
        if self.learning.load(Ordering::SeqCst) {
            self.hold(run_id);
            let mut learned = self.learned.lock().unwrap_or_else(PoisonError::into_inner);
            if !learned.iter().any(|id| id == run_id) {
                learned.push(run_id.to_owned());
            }
            drop(learned);
            return true;
        }
        self.held
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .any(|id| starts(id, run_id))
    }
}

/// Whether `held` is `run_id`, or a run that started it. The engine names
/// a child run `<parent>:<name>`.
fn starts(held: &str, run_id: &str) -> bool {
    run_id
        .strip_prefix(held)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(':'))
}

/// A policy that lets a held run call only the tools that read. It refuses
/// each other call, also each `internal` call, such as a memory note.
/// `inner` decides the rest.
#[derive(Debug)]
pub struct ReadOnlyRuns {
    inner: Arc<dyn ToolPolicy>,
    runs: Arc<Unattended>,
    rules: ToolRules,
}

impl ReadOnlyRuns {
    /// `inner`, with the read-only rule for each run that `runs` holds.
    #[must_use]
    pub fn new(inner: Arc<dyn ToolPolicy>, runs: Arc<Unattended>) -> Self {
        Self {
            inner,
            runs,
            rules: ToolRules::only_effects(&BTreeSet::from([ToolEffect::ReadOnly])),
        }
    }
}

impl ToolPolicy for ReadOnlyRuns {
    fn decide<'a>(
        &'a self,
        call: &'a ToolCall,
        tool: Option<&'a dyn Tool>,
        info: &'a RunInfo,
    ) -> BoxFuture<'a, ToolDecision> {
        Box::pin(async move {
            if self.runs.holds(info.run_id.as_str()) {
                let decision = self.rules.decide(call, tool, info).await;
                if matches!(decision, ToolDecision::Deny { .. }) {
                    return decision;
                }
            }
            self.inner.decide(call, tool, info).await
        })
    }
}

/// Asks a person before each `run_code` call, each mail send, each invite
/// and each `api_send`, and records each call that may wait.
///
/// Every other tool runs without a question from the gate. A flow rule may
/// still hold it. A call that cannot be recorded is denied, so no call
/// waits that the approver cannot read.
#[derive(Debug)]
pub struct ApprovalGate {
    stores: Arc<SqliteStores>,
    code: Code,
    always: Always,
    watched: BTreeSet<String>,
}

impl ApprovalGate {
    /// A gate that records in `stores`. `code` says when a `run_code` call
    /// waits. With `always.google`, each mail send and each invite
    /// waits, and with `always.api` each `api_send`. Each call with a label
    /// of a rule in `flow` is recorded.
    #[must_use]
    pub fn new(stores: Arc<SqliteStores>, code: Code, always: Always, flow: &FlowRules) -> Self {
        let watched = flow
            .rules()
            .iter()
            .filter(|rule| *rule.rule() == Rule::Ask)
            .flat_map(|rule| rule.labels().iter().cloned())
            .collect();
        Self {
            stores,
            code,
            always,
            watched,
        }
    }

    /// Why `call` always waits for a person, or `None`.
    fn ask_reason(&self, call: &ToolCall) -> Option<&'static str> {
        if call.name == TOOL {
            match &self.code {
                Code::Off | Code::Never => {}
                Code::Always => return Some(ASK_REASON),
                Code::Untrusted(seen) => {
                    if seen.seen() {
                        return Some(UNTRUSTED_CODE_REASON);
                    }
                }
            }
        }
        if self.always.api
            && let Some(reason) = api_reason(call)
        {
            return Some(reason);
        }
        if self.always.routes
            && let Some(reason) = route_reason(call)
        {
            return Some(reason);
        }
        if self.always.google {
            return google_reason(call);
        }
        None
    }

    /// Whether a flow rule may hold a call to `tool`.
    fn watches(&self, tool: Option<&dyn Tool>) -> bool {
        tool.is_some_and(|tool| {
            self.watched.contains(effect_label(tool.effect()))
                || tool
                    .labels()
                    .iter()
                    .any(|label| self.watched.contains(label))
        })
    }

    /// Records `call` with `reason`. Returns `false` when the store fails.
    fn record(&self, call: &ToolCall, reason: &str) -> bool {
        match self
            .stores
            .record_approval(&call.id, &call.name, &call.arguments, reason)
        {
            Ok(id) => {
                tracing::debug!(approval = id, tool = %call.name, "a call that may wait is recorded");
                true
            }
            Err(error) => {
                tracing::error!(%error, "a call that may wait was not recorded");
                false
            }
        }
    }

    /// The decision on `call`. The policy runs inside the model-turn
    /// activity, and replay reads its answer. So a call is recorded once
    /// for each attempt of that activity.
    #[must_use]
    pub fn decide_call(&self, call: &ToolCall, tool: Option<&dyn Tool>) -> ToolDecision {
        let refused = || ToolDecision::Deny {
            reason: String::from("the call could not be recorded for approval, so it did not run"),
        };
        // A call that brings outside text marks the conversation, before it
        // runs, so a later run_code call in the same op waits.
        if let Code::Untrusted(seen) = &self.code
            && tool.is_some_and(brings_outside_text)
        {
            seen.see();
        }
        if let Some(reason) = self.ask_reason(call) {
            if !self.record(call, reason) {
                return refused();
            }
            return ToolDecision::RequireApproval {
                reason: String::from(reason),
            };
        }
        if self.watches(tool) && !self.record(call, FLOW_REASON) {
            return refused();
        }
        ToolDecision::Allow
    }
}

impl ToolPolicy for ApprovalGate {
    fn decide<'a>(
        &'a self,
        call: &'a ToolCall,
        tool: Option<&'a dyn Tool>,
        _info: &'a RunInfo,
    ) -> BoxFuture<'a, ToolDecision> {
        Box::pin(std::future::ready(self.decide_call(call, tool)))
    }
}

/// Why the Google call `call` always waits, or `None`.
#[cfg(feature = "google")]
fn google_reason(call: &ToolCall) -> Option<&'static str> {
    littleguy_tools::google::approval_reason(&call.name, &call.arguments)
}

/// Why the Google call `call` always waits. This build has no Google
/// tools, so no call waits for that.
#[cfg(not(feature = "google"))]
const fn google_reason(_call: &ToolCall) -> Option<&'static str> {
    None
}

/// Why the API call `call` always waits, or `None`.
#[cfg(feature = "api")]
fn api_reason(call: &ToolCall) -> Option<&'static str> {
    littleguy_tools::api::approval_reason(&call.name)
}

/// Why the API call `call` always waits. This build has no API tools, so
/// no call waits for that.
#[cfg(not(feature = "api"))]
const fn api_reason(_call: &ToolCall) -> Option<&'static str> {
    None
}

/// Why the camel route call `call` always waits, or `None`.
#[cfg(feature = "camel")]
fn route_reason(call: &ToolCall) -> Option<&'static str> {
    crate::camel::tools::approval_reason(&call.name)
}

/// Why the camel route call `call` always waits. This build has no camel
/// routes, so no call waits for that.
#[cfg(not(feature = "camel"))]
const fn route_reason(_call: &ToolCall) -> Option<&'static str> {
    None
}

#[cfg(test)]
mod tests {
    use autumn_harvest_agent::flow::labels::{PRIVATE_DATA, UNTRUSTED_INPUT};
    use autumn_harvest_agent::{FnTool, ToolEffect};
    use serde_json::json;

    use super::*;

    fn tool(name: &str, effect: ToolEffect, labels: &[&str]) -> Arc<dyn Tool> {
        let mut tool = FnTool::new(name, "A test tool.", json!({}), |_| async {
            Ok(serde_json::Value::Null)
        })
        .effect(effect);
        for label in labels {
            tool = tool.label(*label);
        }
        Arc::new(tool)
    }

    fn call(name: &str) -> ChatMessage {
        ChatMessage {
            role: autumn_harvest_agent::ChatRole::Assistant,
            content: vec![ContentPart::ToolCall {
                id: String::from("c-1"),
                name: String::from(name),
                arguments: json!({}),
            }],
        }
    }

    #[test]
    fn the_mark_holds_while_the_transcript_holds_a_call_that_brings_outside_text() {
        let mark = Untrusted::default();
        mark.learn(&[
            tool("web", ToolEffect::ReadOnly, &[UNTRUSTED_INPUT]),
            tool("note", ToolEffect::Write, &[]),
        ]);
        let said = ChatMessage::text(autumn_harvest_agent::ChatRole::User, "use web");
        mark.reset(&[said.clone(), call("note")]);
        assert!(!mark.seen(), "a clean tool leaves no mark");
        mark.reset(&[said.clone(), call("web")]);
        assert!(mark.seen(), "the web call marks the conversation");
        mark.reset(&[said]);
        assert!(!mark.seen(), "the call left the transcript");
        mark.see();
        assert!(mark.seen(), "a call in the op marks it at once");
        mark.reset(&[]);
        assert!(!mark.seen(), "a new conversation starts clean");
    }

    fn info(run_id: &str) -> RunInfo {
        RunInfo {
            run_id: autumn_harvest_agent::RunId::new(run_id),
            session_id: None,
            steps_used: 0,
            max_steps: 8,
            usage: autumn_harvest_agent::TokenUsage::default(),
        }
    }

    fn call_of(name: &str) -> ToolCall {
        ToolCall {
            id: format!("c-{name}"),
            name: name.to_owned(),
            arguments: json!({}),
        }
    }

    #[tokio::test]
    async fn a_held_run_may_only_read() {
        let runs = Arc::new(Unattended::default());
        let policy = ReadOnlyRuns::new(Arc::new(autumn_harvest_agent::AllowAll), Arc::clone(&runs));
        let read = tool("read", ToolEffect::ReadOnly, &[]);
        let note = tool("note", ToolEffect::Internal, &[]);
        let write = tool("write", ToolEffect::Write, &[]);
        let send = tool("send", ToolEffect::External, &[]);
        let decide = |tool: &Arc<dyn Tool>, run: &str| {
            let call = call_of(tool.name());
            let info = info(run);
            let policy = &policy;
            let tool = Arc::clone(tool);
            async move { policy.decide(&call, Some(tool.as_ref()), &info).await }
        };
        assert_eq!(
            decide(&send, "life:s1").await,
            ToolDecision::Allow,
            "not held"
        );
        runs.hold("life:s1");
        assert_eq!(decide(&read, "life:s1").await, ToolDecision::Allow);
        assert!(
            matches!(decide(&note, "life:s1").await, ToolDecision::Deny { .. }),
            "a held run keeps no note"
        );
        assert!(
            matches!(decide(&send, "life:s1:d0").await, ToolDecision::Deny { .. }),
            "a child run of a held run is held"
        );
        assert_eq!(
            decide(&send, "life:s10").await,
            ToolDecision::Allow,
            "only the run and its children"
        );
        assert!(matches!(
            decide(&write, "life:s1").await,
            ToolDecision::Deny { .. }
        ));
        assert!(matches!(
            decide(&send, "life:s1").await,
            ToolDecision::Deny { .. }
        ));
        assert_eq!(
            decide(&send, "life:s2").await,
            ToolDecision::Allow,
            "another run acts"
        );
        let unknown = policy
            .decide(&call_of("nope"), None, &info("life:s1"))
            .await;
        assert!(matches!(unknown, ToolDecision::Deny { .. }));
    }

    #[tokio::test]
    async fn a_held_run_still_asks_the_gate() {
        #[derive(Debug)]
        struct Ask;
        impl ToolPolicy for Ask {
            fn decide<'a>(
                &'a self,
                _call: &'a ToolCall,
                _tool: Option<&'a dyn Tool>,
                _info: &'a RunInfo,
            ) -> BoxFuture<'a, ToolDecision> {
                Box::pin(std::future::ready(ToolDecision::RequireApproval {
                    reason: String::from("ask"),
                }))
            }
        }
        let runs = Arc::new(Unattended::default());
        runs.hold("life:s1");
        let policy = ReadOnlyRuns::new(Arc::new(Ask), runs);
        let read = tool("read", ToolEffect::ReadOnly, &[]);
        let decision = policy
            .decide(&call_of("read"), Some(read.as_ref()), &info("life:s1"))
            .await;
        assert!(matches!(decision, ToolDecision::RequireApproval { .. }));
    }

    #[cfg(feature = "camel")]
    #[test]
    fn learning_holds_each_run_that_calls_a_tool() {
        let runs = Unattended::default();
        assert!(!runs.holds("life:s0"));
        runs.learn(true);
        assert!(runs.holds("life:s0"));
        assert!(runs.holds("life:s0"));
        runs.learn(false);
        assert!(runs.holds("life:s0"), "a learned run stays held");
        assert!(!runs.holds("life:s1"));
        assert_eq!(runs.take_learned(), ["life:s0"]);
        assert_eq!(runs.take_learned(), Vec::<String>::new());
    }

    #[cfg(feature = "camel")]
    #[test]
    fn a_released_run_is_free() {
        let runs = Unattended::default();
        runs.hold("life:s1");
        runs.hold("life:s2");
        runs.release("life:s1");
        assert!(!runs.holds("life:s1"));
        assert!(runs.holds("life:s2"));
    }

    #[test]
    fn the_newest_runs_stay_held() {
        let runs = Unattended::default();
        for n in 0..=MAX_HELD_RUNS {
            runs.hold(&format!("life:s{n}"));
        }
        runs.hold("life:s5");
        assert!(!runs.holds("life:s0"), "the oldest went");
        assert!(runs.holds("life:s1"));
        assert!(runs.holds(&format!("life:s{MAX_HELD_RUNS}")));
    }

    #[test]
    fn a_reload_never_forgets_a_tool_that_brings_outside_text() {
        let mark = Untrusted::default();
        mark.learn(&[tool("web", ToolEffect::ReadOnly, &[UNTRUSTED_INPUT])]);
        mark.learn(&[tool("note", ToolEffect::Write, &[])]);
        mark.reset(&[call("web")]);
        assert!(mark.seen(), "a call of a tool that is off now still counts");
    }

    #[test]
    fn a_guard_is_needed_only_when_a_rule_can_trip() {
        let two = FlowRules::rule_of_two();
        let web = tool("web", ToolEffect::ReadOnly, &[UNTRUSTED_INPUT]);
        let mail = tool("mail", ToolEffect::ReadOnly, &[PRIVATE_DATA]);
        let send = tool("send", ToolEffect::External, &[]);
        assert!(!Guard::asks(&two, &[], false));
        assert!(Guard::asks(&two, &[], true), "the sandbox always asks");
        assert!(!Guard::asks(
            &two,
            &[Arc::clone(&web), Arc::clone(&send)],
            false
        ));
        assert!(!Guard::asks(
            &two,
            &[Arc::clone(&web), Arc::clone(&mail)],
            false
        ));
        let all = [web, mail, send];
        assert!(Guard::asks(&two, &all, false));
        assert!(!Guard::asks(&FlowRules::new(), &all, false));
    }

    #[test]
    fn local_code_runs_unasked_even_after_outside_text() {
        let dir = tempfile::tempdir().unwrap();
        let stores = crate::memory::open(&dir.path().join("lg.db"), None).unwrap();
        let web = tool("web", ToolEffect::ReadOnly, &[UNTRUSTED_INPUT]);
        let read = ToolCall {
            id: String::from("c-1"),
            name: String::from("web"),
            arguments: json!({"url": "https://example.com"}),
        };
        let code = ToolCall {
            id: String::from("c-2"),
            name: String::from(TOOL),
            arguments: json!({"runtime": "sh", "code": "echo hi"}),
        };
        let seen = Arc::new(Untrusted::default());
        let untrusted = ApprovalGate::new(
            Arc::clone(&stores),
            Code::Untrusted(Arc::clone(&seen)),
            Always::default(),
            &FlowRules::new(),
        );
        assert_eq!(
            untrusted.decide_call(&read, Some(web.as_ref())),
            ToolDecision::Allow
        );
        assert!(matches!(
            untrusted.decide_call(&code, None),
            ToolDecision::RequireApproval { .. }
        ));
        let local = ApprovalGate::new(stores, Code::Never, Always::default(), &FlowRules::new());
        assert_eq!(
            local.decide_call(&read, Some(web.as_ref())),
            ToolDecision::Allow
        );
        assert_eq!(local.decide_call(&code, None), ToolDecision::Allow);
    }

    #[test]
    fn the_gate_watches_the_labels_of_ask_rules() {
        let dir = tempfile::tempdir().unwrap();
        let stores = crate::memory::open(&dir.path().join("lg.db"), None).unwrap();
        let gate = ApprovalGate::new(
            Arc::clone(&stores),
            Code::Off,
            Always::default(),
            &FlowRules::rule_of_two(),
        );
        let web = tool("web", ToolEffect::ReadOnly, &[UNTRUSTED_INPUT]);
        let note = tool("note", ToolEffect::Internal, &[]);
        assert!(gate.watches(Some(web.as_ref())));
        assert!(!gate.watches(Some(note.as_ref())));
        assert!(!gate.watches(None));
        let call = ToolCall {
            id: String::from("c-1"),
            name: String::from("web"),
            arguments: json!({"url": "https://example.com"}),
        };
        assert_eq!(
            gate.decide_call(&call, Some(web.as_ref())),
            ToolDecision::Allow
        );
        let call = ToolCall {
            name: String::from(TOOL),
            ..call
        };
        assert_eq!(
            gate.decide_call(&call, None),
            ToolDecision::Allow,
            "without the sandbox, run_code is not asked"
        );
        let send = ToolCall {
            id: String::from("c-2"),
            name: String::from("mail_send"),
            arguments: json!({"to": "a@x.org", "subject": "s", "body": "b"}),
        };
        assert_eq!(gate.decide_call(&send, None), ToolDecision::Allow);
        let mailing = ApprovalGate::new(
            stores,
            Code::Off,
            Always {
                google: true,
                api: false,
                routes: false,
            },
            &FlowRules::new(),
        );
        #[cfg(feature = "google")]
        assert_eq!(
            mailing.decide_call(&send, None),
            ToolDecision::RequireApproval {
                reason: String::from(littleguy_tools::google::SEND_REASON),
            }
        );
        #[cfg(not(feature = "google"))]
        assert_eq!(mailing.decide_call(&send, None), ToolDecision::Allow);
    }

    #[cfg(feature = "api")]
    #[test]
    fn each_api_send_waits_and_an_api_get_does_not() {
        use littleguy_tools::api::{GET_TOOL, SEND_REASON, SEND_TOOL};
        let dir = tempfile::tempdir().unwrap();
        let stores = crate::memory::open(&dir.path().join("lg.db"), None).unwrap();
        let call = |name: &str| ToolCall {
            id: format!("c-{name}"),
            name: name.to_owned(),
            arguments: json!({"integration": "github", "method": "POST", "path": "/x"}),
        };
        let off = ApprovalGate::new(
            Arc::clone(&stores),
            Code::Off,
            Always::default(),
            &FlowRules::new(),
        );
        assert_eq!(off.decide_call(&call(SEND_TOOL), None), ToolDecision::Allow);
        let on = ApprovalGate::new(
            stores,
            Code::Off,
            Always {
                google: true,
                api: true,
                routes: false,
            },
            &FlowRules::new(),
        );
        assert_eq!(
            on.decide_call(&call(SEND_TOOL), None),
            ToolDecision::RequireApproval {
                reason: String::from(SEND_REASON),
            }
        );
        assert_eq!(on.decide_call(&call(GET_TOOL), None), ToolDecision::Allow);
        assert!(
            Always {
                google: false,
                api: true,
                routes: false,
            }
            .any()
        );
        assert!(!Always::default().any());
    }

    #[cfg(feature = "camel")]
    #[test]
    fn each_send_route_waits_and_a_call_route_does_not() {
        use crate::camel::tools::{CALL_TOOL, SEND_REASON, SEND_TOOL};
        let dir = tempfile::tempdir().unwrap();
        let stores = crate::memory::open(&dir.path().join("lg.db"), None).unwrap();
        let call = |name: &str| ToolCall {
            id: format!("c-{name}"),
            name: name.to_owned(),
            arguments: json!({"route": "issue", "body": {"title": "tea"}}),
        };
        let routes = Always {
            routes: true,
            ..Always::default()
        };
        assert!(routes.any());
        let on = ApprovalGate::new(stores, Code::Off, routes, &FlowRules::new());
        assert_eq!(
            on.decide_call(&call(SEND_TOOL), None),
            ToolDecision::RequireApproval {
                reason: String::from(SEND_REASON),
            }
        );
        assert_eq!(on.decide_call(&call(CALL_TOOL), None), ToolDecision::Allow);
    }
}
