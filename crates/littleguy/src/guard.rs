//! The calls that wait for a person: `run_code` and each call that a flow
//! rule holds.
//!
//! Two things make a call wait. The `run_code` tool asks for each call, or
//! with `approve = "untrusted"` while the conversation holds untrusted input
//! ([`Untrusted`], ADR 0033 and ADR 0036). A flow
//! rule asks when a call would complete a dangerous label set, such as the
//! Rule of Two. The engine decides both. It sends one notice for each wait,
//! with the call and its arguments. The daemon keeps the notice as a record
//! and shows it to the approver (`crate::notices`, `crate::approvals`).
//! [`ApprovalGate`] only decides. It writes no record.

use std::collections::{BTreeSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use autumn_harvest_agent::flow::{FlowRules, effect_label, labels};
use autumn_harvest_agent::{
    AgentHarness, AgentProfile, BoxFuture, ChatMessage, ChatRole, ContentPart, Rule, RunInfo, Tool,
    ToolCall, ToolDecision, ToolEffect, ToolPolicy, ToolRules,
};
use littleguy_core::colleague::Verdict;

use crate::sandbox::{ASK_REASON, Runtime, empty_call, is_code};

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
///
/// A call of a tool that this daemon does not know counts as outside text.
/// A restart can lose a tool: an MCP server that does not answer at start
/// brings none, and a config or a build can drop or rename one. Its result
/// is still in the transcript, and the model still reads it.
#[derive(Debug, Default)]
pub struct Untrusted {
    seen: AtomicBool,
    /// Whether the conversation started from outside text, as a side thread
    /// of a marked chat does. No reset clears it.
    kept: AtomicBool,
    /// The mark of a message from a colleague, which is untrusted input
    /// from an agent (ADR `a-colleague-is-not-the-owner`).
    colleague: Arc<Colleague>,
    /// The tools that bring outside text. A reload adds to the set and
    /// never removes from it, so a call of a tool that a reload turned off
    /// still counts.
    tools: Mutex<BTreeSet<String>>,
    /// The tools that bring no outside text. A name in both sets brings
    /// outside text.
    clean: Mutex<BTreeSet<String>>,
    /// The code calls that an unattended grant approved ahead of time.
    preapproved: Arc<Preapproved>,
}

/// The code calls that the owner approved ahead of time, with an
/// unattended grant (ADR `one-permission-model`).
///
/// The tick rule adds a granted code call before the gate decides it, and
/// removes it after. The gate then skips only the sandbox question for that
/// call. The colleague mark and the flow rules still hold.
///
/// A provider can use one call id in two runs at the same time. So a mark
/// holds the run and the call id, and a call of another run never finds it.
#[derive(Debug, Default)]
pub struct Preapproved {
    calls: Mutex<BTreeSet<(String, String)>>,
}

impl Preapproved {
    /// Marks the call `id` of the run `run` as approved ahead of time.
    pub fn grant(&self, run: &str, id: &str) {
        if let Ok(mut calls) = self.calls.lock() {
            calls.insert((run.to_owned(), id.to_owned()));
        }
    }

    /// Removes the mark of the call `id` of the run `run`.
    pub fn clear(&self, run: &str, id: &str) {
        if let Ok(mut calls) = self.calls.lock() {
            calls.remove(&(run.to_owned(), id.to_owned()));
        }
    }

    /// Whether the call `id` of the run `run` is approved ahead of time. A
    /// poisoned lock holds no approval, so the call asks.
    #[must_use]
    pub fn holds(&self, run: &str, id: &str) -> bool {
        self.calls
            .lock()
            .is_ok_and(|calls| calls.contains(&(run.to_owned(), id.to_owned())))
    }
}

/// The tools that the engine adds to the harness itself, and `run_code`.
/// None brings outside text that the mark counts. A sweep returns the
/// answer of a quarantined run (ADR 0044).
pub const ENGINE_TOOLS: [&str; 7] = [
    autumn_harvest_agent::memory::MEMORY_TOOL,
    autumn_harvest_agent::skill::LOAD_SKILL_TOOL,
    autumn_harvest_agent::context_reset::SAVE_PROGRESS_TOOL,
    autumn_harvest_agent::sweep_tool::SWEEP_TOOL,
    autumn_harvest_agent::mesh::DELEGATE_TOOL,
    autumn_harvest_agent::followup::FOLLOWUP_TOOL,
    crate::sandbox::TOOL,
];

/// The key that a reflex adds to the result of a call (ADR
/// `a-reflex-answers-a-move`). It holds a list with the source and the text
/// of each answer of a tool. Such an answer is outside text, whichever tool
/// the call names. The text of a skill or of the config goes under another
/// key.
pub const REFLEX_KEY: &str = "reflexes";

/// The key of the rules of a repository in the result of a call (ADR
/// `a-repository-brings-its-rules`). They are outside text too.
pub const HOUSE_RULES_KEY: &str = "house_rules";

/// Whether `content`, the text of a tool result, holds the text of a reflex
/// or the rules of a repository.
///
/// The key with its quotes is enough. A script that prints it gives escaped
/// quotes. A result that lost its end still counts, and a wrong match only
/// marks too much.
fn holds_added(content: &str) -> bool {
    [REFLEX_KEY, HOUSE_RULES_KEY]
        .iter()
        .any(|key| content.contains(&format!("\"{key}\":")))
}

impl Untrusted {
    /// Whether the conversation holds untrusted input.
    #[must_use]
    pub fn seen(&self) -> bool {
        self.seen.load(Ordering::SeqCst) || self.kept.load(Ordering::SeqCst)
    }

    /// Marks the conversation for its whole life with `marks`, the marks of
    /// the chat that opened it (ADR `a-littleguy-has-side-threads`).
    #[cfg(feature = "subthreads")]
    pub fn keep(&self, marks: littleguy_core::subthread::Marks) {
        self.kept.store(marks.outside, Ordering::SeqCst);
        self.colleague.kept.store(marks.colleague, Ordering::SeqCst);
    }

    /// The marks of the conversation now.
    #[cfg(feature = "subthreads")]
    #[must_use]
    pub fn marks(&self) -> littleguy_core::subthread::Marks {
        littleguy_core::subthread::Marks {
            outside: self.seen(),
            colleague: self.colleague.seen(),
        }
    }

    /// Marks that the conversation holds untrusted input.
    pub fn see(&self) {
        self.seen.store(true, Ordering::SeqCst);
    }

    /// The mark of a message from a colleague.
    #[must_use]
    pub const fn colleague(&self) -> &Arc<Colleague> {
        &self.colleague
    }

    /// The code calls that an unattended grant approved ahead of time.
    #[must_use]
    pub const fn preapproved(&self) -> &Arc<Preapproved> {
        &self.preapproved
    }

    /// Learns which of `tools` bring outside text, and which do not.
    pub fn learn(&self, tools: &[Arc<dyn Tool>]) {
        let (outside, clean): (Vec<_>, Vec<_>) = tools
            .iter()
            .partition(|tool| brings_outside_text(tool.as_ref()));
        self.tools
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend(outside.iter().map(|tool| tool.name().to_owned()));
        self.clean
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend(clean.iter().map(|tool| tool.name().to_owned()));
    }

    /// Marks the conversation before `call` runs, when the call
    /// brings outside text. A tool that the daemon does not know counts, as
    /// in [`Self::reset`].
    pub fn see_call(&self, call: &ToolCall, tool: Option<&dyn Tool>) {
        let outside = tool.map_or_else(|| self.marks_name(&call.name), brings_outside_text);
        if outside && !is_own_code(&call.name, &call.arguments) {
            self.see();
        }
    }

    /// Whether a call of the tool `name` marks the conversation.
    fn marks_name(&self, name: &str) -> bool {
        let names = self.tools.lock().unwrap_or_else(PoisonError::into_inner);
        let clean = self.clean.lock().unwrap_or_else(PoisonError::into_inner);
        names.contains(name) || !(clean.contains(name) || ENGINE_TOOLS.contains(&name))
    }

    /// Sets the mark from `transcript`, at the start of an op.
    pub fn reset(&self, transcript: &[ChatMessage]) {
        let names = self.tools.lock().unwrap_or_else(PoisonError::into_inner);
        let clean = self.clean.lock().unwrap_or_else(PoisonError::into_inner);
        let marks = |name: &String| {
            names.contains(name) || !(clean.contains(name) || ENGINE_TOOLS.contains(&name.as_str()))
        };
        let seen = transcript
            .iter()
            .flat_map(|message| &message.content)
            .any(|part| match part {
                ContentPart::ToolCall {
                    name, arguments, ..
                } => marks(name) && !is_own_code(name, arguments),
                ContentPart::ToolResult { content, .. } => holds_added(content),
                ContentPart::Text(_) => false,
            });
        self.seen.store(seen, Ordering::SeqCst);
    }
}

/// Whether the conversation holds a message from a colleague: an agent
/// that is not the owner (ADR `a-colleague-is-not-the-owner`).
///
/// At the start of each op the daemon sets it from the transcript: the
/// mark holds while a user turn starts with the colleague frame. Then it
/// marks the op itself when the op comes from a colleague. As with
/// [`Untrusted`], a new conversation clears it, and a turn that leaves the
/// window leaves the mark with it.
///
/// While the mark holds, each call that does more than read waits for
/// the owner, or does not run when no gate can record it
/// ([`littleguy_core::colleague::verdict`]).
#[derive(Debug, Default)]
pub struct Colleague {
    seen: AtomicBool,
    /// Whether the conversation started from such a message. No reset
    /// clears it.
    kept: AtomicBool,
    /// Whether a reset set the mark since the start. A restart builds the
    /// mark clear, so the daemon resets it from the transcript before it
    /// drives any run.
    known: AtomicBool,
}

impl Colleague {
    /// Whether a reset set the mark since the start of this process.
    #[must_use]
    pub fn known(&self) -> bool {
        self.known.load(Ordering::SeqCst)
    }

    /// Whether the conversation holds a message from a colleague.
    #[must_use]
    pub fn seen(&self) -> bool {
        self.seen.load(Ordering::SeqCst) || self.kept.load(Ordering::SeqCst)
    }

    /// Marks that the conversation holds a message from a colleague.
    pub fn see(&self) {
        self.seen.store(true, Ordering::SeqCst);
    }

    /// Sets the mark from `transcript`, at the start of an op.
    pub fn reset(&self, transcript: &[ChatMessage]) {
        let seen = transcript
            .iter()
            .filter(|message| message.role == ChatRole::User)
            .flat_map(|message| &message.content)
            .any(|part| matches!(part, ContentPart::Text(text) if is_colleague_text(text)));
        self.seen.store(seen, Ordering::SeqCst);
        self.known.store(true, Ordering::SeqCst);
    }

    /// The verdict of the colleague rule on a call to `tool`. A call to a
    /// tool that the harness does not know counts as more than a read.
    #[must_use]
    pub fn verdict(&self, tool: Option<&dyn Tool>, can_ask: bool) -> Verdict {
        let reads_only = tool.is_some_and(|tool| tool.effect() == ToolEffect::ReadOnly);
        littleguy_core::colleague::verdict(self.seen(), reads_only, can_ask)
    }
}

/// Whether `text`, a user turn or the text of an op, comes from a
/// colleague. The clock line comes first, so it is removed (ADR 0065).
#[must_use]
pub fn is_colleague_text(text: &str) -> bool {
    littleguy_core::colleague::is_framed(crate::clock::unstamped(text.trim_start()).trim_start())
}

/// The reason of a call that waits because a colleague wrote.
pub const COLLEAGUE_REASON: &str = "a colleague, not the owner, wrote in this conversation, \
     so each call that does more than read waits for the owner";

/// The reason of a call that does not run because a colleague wrote and
/// no person can approve it.
pub const COLLEAGUE_REFUSED: &str = "a colleague, not the owner, wrote in this conversation, \
     and this assistant has no approval gate, so it may only read";

/// Whether the call runs code of the model itself: `run_code` with no
/// `project`. The tool carries the label of outside text for the code of a
/// repository, and only a call with `project` runs that.
fn is_own_code(name: &str, arguments: &serde_json::Value) -> bool {
    name == crate::sandbox::TOOL && arguments.get("project").is_none_or(|p| !p.is_string())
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
    /// No call waits. With `approve = "local"`, the code has no network
    /// and the backend hides the daemon from it (ADR 0064). With `approve =
    /// "dangerous"`, the owner says that the machine is the boundary (ADR
    /// `code-runs-unasked-on-a-throwaway-box`). The colleague rule still
    /// holds.
    Never,
}

/// The tools and rules that make a call wait.
#[derive(Debug)]
pub struct Guard {
    /// How long a call waits for a decision.
    pub timeout: Duration,
    /// The flow rules.
    pub flow: FlowRules,
    /// The runtime of the `run_code` tool, when the sandbox is on.
    pub sandbox: Option<Runtime>,
    /// With `approve = "untrusted"`, the mark of untrusted input. `None`
    /// makes each `run_code` call wait (ADR 0033).
    pub untrusted: Option<Arc<Untrusted>>,
    /// With `approve = "dangerous"`, or `"local"` and no network, no
    /// `run_code` call waits (ADR 0064, ADR
    /// `code-runs-unasked-on-a-throwaway-box`).
    pub code_unasked: bool,
    /// The work folder of the `host` backend. `run_code` then says that
    /// it runs there, and returns each stream whole.
    pub host: Option<std::path::PathBuf>,
    /// Whether the native work folder uses the Seatbelt policy.
    pub seatbelt: bool,
    /// The integration tools that are on, whose calls always wait.
    pub always: Always,
    /// The mark of a message from a colleague. While it holds, each call
    /// that does more than read waits for the owner.
    pub colleague: Arc<Colleague>,
    /// The code calls that an unattended grant approved ahead of time.
    pub preapproved: Arc<Preapproved>,
    /// The project tools, when `run_code` reaches a project: on its project
    /// Sprite, unasked (ADR `a-project-runs-on-its-own-sprite`), or with
    /// `checkouts`.
    #[cfg(any(
        feature = "project-sprite",
        all(feature = "projects", feature = "sandbox")
    ))]
    pub projects: Option<Arc<crate::projects::Projects>>,
    /// The sandbox of the checkouts on this machine. Such a run waits as each
    /// other `run_code` call does (ADR `code-runs-in-the-local-checkout`).
    #[cfg(all(feature = "projects", feature = "sandbox"))]
    pub checkouts: Option<crate::sandbox::checkout::Checkouts>,
    /// The jobs that a long run on a project Sprite goes to.
    #[cfg(all(feature = "project-sprite", feature = "jobs"))]
    pub background: Option<crate::projects::sprite_jobs::Background>,
    /// The index of the owner, which answers the code searches of
    /// `run_code` (ADR `a-code-search-asks-the-index`).
    #[cfg(feature = "index-reflex")]
    pub index: Option<Arc<crate::reflexes::index::Index>>,
    /// Whether that reflex speaks, and what it changes (ADR
    /// `a-reflex-answers-a-move`).
    #[cfg(feature = "index-reflex")]
    pub measure: crate::reflexes::measure::Measure,
    /// The reflexes of the config, which can answer `run_code`.
    #[cfg(feature = "reflexes")]
    pub book: Option<Arc<crate::reflexes::Book>>,
    /// The live taps, which see each `run_code` call as they see the calls
    /// of the other tools.
    pub live: Arc<crate::daemon::live::Live>,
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

    /// The `run_code` tool: the tool of `[sandbox]`, wrapped when code can
    /// run in a project.
    fn code_tool(&self) -> Option<Arc<dyn Tool>> {
        let local = crate::sandbox::tool(
            crate::sandbox::share(self.sandbox.as_ref()),
            self.host.as_deref(),
            self.seatbelt,
        );
        #[cfg(any(
            feature = "project-sprite",
            all(feature = "projects", feature = "sandbox")
        ))]
        if let Some(projects) = &self.projects {
            let code =
                crate::projects::code::ProjectCode::new(local, Arc::clone(projects), self.places());
            let code = code.shared();
            #[cfg(feature = "house-rules")]
            let code = crate::projects::house_rules::ruled(code, projects);
            #[cfg(feature = "index-reflex")]
            if let Some(index) = &self.index {
                let projects = Arc::clone(projects);
                let measure = self.measure.clone();
                return Some(crate::reflexes::code_search::Reflexed::wrap(
                    code,
                    projects,
                    Arc::clone(index),
                    measure,
                ));
            }
            return Some(code);
        }
        local
    }

    /// Each place that runs the code of a project.
    #[cfg(any(
        feature = "project-sprite",
        all(feature = "projects", feature = "sandbox")
    ))]
    fn places(&self) -> Vec<Box<dyn crate::projects::code::Place>> {
        let mut places: Vec<Box<dyn crate::projects::code::Place>> = Vec::new();
        let Some(projects) = &self.projects else {
            return places;
        };
        #[cfg(all(feature = "projects", feature = "sandbox"))]
        if let Some(checkouts) = &self.checkouts {
            places.push(Box::new(crate::projects::local::LocalCode::new(
                Arc::clone(projects),
                checkouts.clone(),
            )));
        }
        #[cfg(feature = "project-sprite")]
        if projects.config.any_sprite() {
            let place = crate::projects::sprite::SpriteCode::new(Arc::clone(projects));
            #[cfg(feature = "jobs")]
            let place = place.with_jobs(self.background.clone());
            places.push(Box::new(place));
        }
        places
    }

    /// `tool` with each call in the traces and in the live taps. The guard
    /// adds `run_code` after the other tools got their wrappers. So without
    /// this one, no chat shows the call, no tick log names it and no stop of
    /// the editor ends it (issues #760 and #761). It also gets its span and
    /// its metrics here.
    fn seen(&self, tool: Arc<dyn Tool>) -> Arc<dyn Tool> {
        #[cfg(feature = "self-debug")]
        let tool = crate::trace::Traced::wrap(tool, self.live.traces());
        let tool = crate::watched::Watched::wrap(tool, &self.live);
        crate::telemetry::SpannedTool::wrap(tool)
    }

    /// The `run_code` tool as the harness gets it.
    pub fn run_code(&self) -> Option<Arc<dyn Tool>> {
        let tool = self.code_tool()?;
        #[cfg(feature = "reflexes")]
        let tool = match &self.book {
            Some(book) => book.wrap(tool),
            None => tool,
        };
        Some(self.seen(tool))
    }

    /// Gives the harness the `run_code` tool and the flow rules, and the
    /// profile the wait. Returns the gate, for the harness policy.
    #[must_use]
    pub fn apply(
        self,
        mut harness: AgentHarness,
        profile: AgentProfile,
    ) -> (AgentHarness, AgentProfile, Arc<dyn ToolPolicy>) {
        let code_tool = self.run_code();
        let code = match (self.sandbox.is_some(), self.untrusted) {
            (false, _) => Code::Off,
            (true, _) if self.code_unasked => Code::Never,
            (true, None) => Code::Always,
            (true, Some(seen)) => Code::Untrusted(seen),
        };
        #[cfg(feature = "project-sprite")]
        let sprites: BTreeSet<String> = self
            .projects
            .iter()
            .flat_map(|projects| &projects.config.projects)
            .filter(|project| project.sprite)
            .map(|project| project.name.clone())
            .collect();
        #[cfg(not(feature = "project-sprite"))]
        let sprites = BTreeSet::new();
        harness = match code_tool {
            Some(tool) => harness.tool(tool),
            None => harness,
        };
        let gate = ApprovalGate::new(code, self.always)
            .with_colleague(self.colleague)
            .with_preapproved(self.preapproved)
            .with_sprites(sprites);
        if !self.flow.is_empty() {
            harness = harness.flow_rules(self.flow);
        }
        (
            harness,
            // A connect wait has the approval timeout too (ADR
            // `a-call-waits-for-a-connect`).
            profile
                .approval_timeout(self.timeout)
                .authorization_timeout(self.timeout),
            Arc::new(gate),
        )
    }
}

/// What holds the calls of a run beside the approval gate: the read-only
/// runs (ADR 0054), the attended runs, the colleague mark and the caps of
/// the tools that a tick may call (ADR `a-tick-calls-named-tools`).
#[derive(Debug, Clone, Default)]
pub struct Holds {
    /// Who watches each run, and the runs that may only read.
    pub runs: crate::ticks::Presence,
    /// The mark of outside text in the conversation (ADR 0036, ADR
    /// `outside-text-is-held-apart`).
    pub mark: Arc<Untrusted>,
    /// The mark of a message from a colleague.
    pub colleague: Arc<Colleague>,
    /// The code calls that an unattended grant approved ahead of time.
    pub preapproved: Arc<Preapproved>,
    /// The daily caps of the tools that the owner capped.
    pub tick_calls: Option<crate::ticks::TickCalls>,
    /// What the owner grants to unattended runs (ADR
    /// `one-permission-model`).
    pub grants: littleguy_core::permissions::PermissionsConfig,
    /// The projects where an unattended run may code (ADR
    /// `one-permission-model`).
    pub project_ticks: crate::ticks::ProjectTicks,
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
    /// Every run may only read: an eval trial of a skill (ADR
    /// `a-skill-proves-its-gain`).
    all: AtomicBool,
    learning: AtomicBool,
    learned: Mutex<Vec<String>>,
}

impl Unattended {
    /// Holds every run read-only, for the life of the process.
    pub fn hold_all(&self) {
        self.all.store(true, Ordering::SeqCst);
    }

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
        if self.all.load(Ordering::SeqCst) {
            return true;
        }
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

/// The turn that runs now, as the main chat asked for it. The engine runs
/// each message attended. But a turn that a heartbeat of the main chat asked
/// for has no person there, so the rules of a heartbeat hold for it (ADR
/// `a-littleguy-has-side-threads`). The main chat never sets it.
#[derive(Debug, Default)]
pub struct Turn {
    unattended: AtomicBool,
    stopped: AtomicBool,
}

impl Turn {
    /// Says whether a person watches the turns from now on.
    #[cfg(feature = "subthreads")]
    pub fn watch(&self, attended: bool) {
        self.unattended.store(!attended, Ordering::SeqCst);
    }

    /// Whether no person watches the turn.
    #[must_use]
    pub fn unattended(&self) -> bool {
        self.unattended.load(Ordering::SeqCst)
    }

    /// Stops the turn: no tool runs while `on` is set.
    #[cfg(feature = "subthreads")]
    pub fn stop(&self, on: bool) {
        self.stopped.store(on, Ordering::SeqCst);
    }
}

/// Why no tool runs in a turn that the main chat stopped.
const TURN_STOPPED: &str = "Your main chat stopped this turn. Call no more tools. Say in one \
     line where you stopped.";

/// A policy that lets a held run call only the tools that read. It refuses
/// each other call, also each `internal` call, such as a memory note.
/// `inner` decides the rest.
#[derive(Debug)]
pub struct ReadOnlyRuns {
    inner: Arc<dyn ToolPolicy>,
    runs: Arc<Unattended>,
    rules: ToolRules,
    /// The colleague mark, when no approval gate can ask the owner. Then
    /// each call that does more than read does not run.
    colleague: Option<Arc<Colleague>>,
    /// The mark of outside text, set before a call that brings it runs
    /// (ADR `outside-text-is-held-apart`).
    marking: Option<Arc<Untrusted>>,
    /// Where the policy notes who watches each run, for the provider calls
    /// (ADR `calls-through-a-grant`).
    watched: Arc<crate::ticks::Watched>,
    /// Where the policy gives each run its goal, for the provider calls
    /// (ADR `a-provider-call-says-why`).
    goals: Arc<crate::purpose::Goals>,
    /// The turn of a side thread.
    turn: Arc<Turn>,
    /// Whether the policy inside has a rule for each unattended call. Without
    /// one, an unattended turn may only read and keep notes, as a heartbeat
    /// does.
    acts: bool,
}

impl ReadOnlyRuns {
    /// `inner`, with the read-only rule for each run that `runs` holds.
    #[must_use]
    pub fn new(inner: Arc<dyn ToolPolicy>, runs: Arc<Unattended>) -> Self {
        Self {
            inner,
            runs,
            rules: ToolRules::only_effects(&BTreeSet::from([ToolEffect::ReadOnly])),
            colleague: None,
            marking: None,
            watched: Arc::default(),
            goals: Arc::default(),
            turn: Arc::default(),
            acts: false,
        }
    }

    /// Follows `turn`. `acts` says that `inner` decides each unattended
    /// call.
    #[must_use]
    pub fn in_turn(mut self, turn: Arc<Turn>, acts: bool) -> Self {
        self.turn = turn;
        self.acts = acts;
        self
    }

    /// Notes in `watched` whether a person watches the run of each call, and
    /// gives that run its goal in `goals`.
    #[must_use]
    pub fn noting(
        mut self,
        watched: Arc<crate::ticks::Watched>,
        goals: Arc<crate::purpose::Goals>,
    ) -> Self {
        self.watched = watched;
        self.goals = goals;
        self
    }

    /// Marks `mark` before each call that brings outside text, with or
    /// without an approval gate. A memory write later in the same op then
    /// sees the mark (ADR `outside-text-is-held-apart`).
    #[must_use]
    pub fn marking(mut self, mark: Arc<Untrusted>) -> Self {
        self.marking = Some(mark);
        self
    }

    /// [`Self::marking`] with `mark` when `on`, else `self` as it is.
    #[must_use]
    pub fn marking_if(self, on: bool, mark: &Arc<Untrusted>) -> Self {
        if on {
            self.marking(Arc::clone(mark))
        } else {
            self
        }
    }

    /// Refuses each call that does more than read while `colleague` holds.
    /// `None` refuses no call.
    /// The daemon sets it when `inner` is no approval gate, so no person
    /// can approve such a call (ADR `a-colleague-is-not-the-owner`).
    #[must_use]
    pub fn refusing_after(mut self, colleague: Option<Arc<Colleague>>) -> Self {
        self.colleague = colleague;
        self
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
            if let Some(mark) = &self.marking {
                mark.see_call(call, tool);
            }
            if self.turn.stopped.load(Ordering::SeqCst) {
                return ToolDecision::Deny {
                    reason: String::from(TURN_STOPPED),
                };
            }
            // The engine says so here, before the turn of a side thread
            // counts as unattended too.
            #[cfg(feature = "gate")]
            if info.unattended {
                self.watched.note_tick(info.run_id.as_str());
            }
            let as_tick;
            let info = if self.turn.unattended() && !info.unattended {
                as_tick = RunInfo {
                    unattended: true,
                    ..info.clone()
                };
                if !self.acts {
                    let quiet = ToolRules::only_effects(&BTreeSet::from([
                        ToolEffect::ReadOnly,
                        ToolEffect::Internal,
                    ]));
                    let decision = quiet.decide(call, tool, &as_tick).await;
                    if matches!(decision, ToolDecision::Deny { .. }) {
                        return decision;
                    }
                }
                &as_tick
            } else {
                info
            };
            // The learn mode takes the first run that asks, so ask once.
            let run = info.run_id.as_str();
            let held = self.runs.holds(run);
            self.watched.note(run, !info.unattended && !held);
            self.goals.note(run, info.unattended);
            if let Some(colleague) = &self.colleague
                && colleague.verdict(tool, false) == Verdict::Refuse
            {
                return ToolDecision::Deny {
                    reason: String::from(COLLEAGUE_REFUSED),
                };
            }
            if held {
                let decision = self.rules.decide(call, tool, info).await;
                if matches!(decision, ToolDecision::Deny { .. }) {
                    return decision;
                }
            }
            // A code call with nothing to run asks no person and takes no
            // place in a cap of the inner policy (issue #463).
            if is_code(&call.name)
                && tool.is_some()
                && let Some(reason) = empty_call(&call.name, &call.arguments, tool)
            {
                return ToolDecision::Deny { reason };
            }
            self.inner.decide(call, tool, info).await
        })
    }
}

/// Asks a person before each `run_code` call, each mail send, each invite
/// and each `api_send`. After a message from a colleague, it asks before
/// each call that does more than read.
///
/// Every other tool runs without a question from the gate. A flow rule may
/// still hold it. The engine sends a notice for each call that waits, and
/// the daemon keeps it (`crate::notices`).
#[derive(Debug)]
pub struct ApprovalGate {
    code: Code,
    always: Always,
    colleague: Arc<Colleague>,
    preapproved: Arc<Preapproved>,
    /// The projects with a project Sprite. `run_code` there runs unasked.
    sprites: BTreeSet<String>,
}

impl ApprovalGate {
    /// A gate. `code` says when a `run_code` call waits. With
    /// `always.google`, each mail send and each invite waits, and with
    /// `always.api` each `api_send`.
    #[must_use]
    pub fn new(code: Code, always: Always) -> Self {
        Self {
            code,
            always,
            colleague: Arc::default(),
            preapproved: Arc::default(),
            sprites: BTreeSet::new(),
        }
    }

    /// The gate, with the projects that have a project Sprite. A code call
    /// that names one runs there with no wait: the project Sprite holds
    /// nothing of the agent, and its network reaches the package
    /// registries only (ADR `a-project-runs-on-its-own-sprite`). The
    /// colleague mark and the flow rules still hold.
    #[must_use]
    pub fn with_sprites(mut self, sprites: BTreeSet<String>) -> Self {
        self.sprites = sprites;
        self
    }

    /// Whether `call` names a project with a project Sprite.
    fn on_sprite(&self, call: &ToolCall) -> bool {
        call.arguments
            .get("project")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|name| self.sprites.contains(name))
    }

    /// The gate, with the code calls that the tick rule approves ahead of
    /// time (ADR `one-permission-model`).
    #[must_use]
    pub fn with_preapproved(mut self, preapproved: Arc<Preapproved>) -> Self {
        self.preapproved = preapproved;
        self
    }

    /// The gate, with the colleague mark that the daemon sets.
    #[must_use]
    pub fn with_colleague(mut self, colleague: Arc<Colleague>) -> Self {
        self.colleague = colleague;
        self
    }

    /// Why `call` of the run `run` always waits for a person, or `None`.
    fn ask_reason(&self, run: &str, call: &ToolCall) -> Option<&'static str> {
        if is_code(&call.name) && !self.preapproved.holds(run, &call.id) && !self.on_sprite(call) {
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

    /// The decision on `call` outside a run: no approval ahead of time
    /// holds for it.
    #[cfg(test)]
    #[must_use]
    pub fn decide_call(&self, call: &ToolCall, tool: Option<&dyn Tool>) -> ToolDecision {
        self.decide_in("", call, tool)
    }

    /// The decision on `call` of the run `run`.
    #[must_use]
    pub fn decide_in(&self, run: &str, call: &ToolCall, tool: Option<&dyn Tool>) -> ToolDecision {
        // A call that brings outside text marks the conversation, before it
        // runs, so a later run_code call in the same op waits.
        if let Code::Untrusted(seen) = &self.code
            && tool.is_some_and(brings_outside_text)
            && !is_own_code(&call.name, &call.arguments)
        {
            seen.see();
        }
        if let Some(reason) = self.ask_reason(run, call) {
            return ToolDecision::RequireApproval {
                reason: String::from(reason),
            };
        }
        if self.colleague.verdict(tool, true) == Verdict::Ask {
            return ToolDecision::RequireApproval {
                reason: String::from(COLLEAGUE_REASON),
            };
        }
        ToolDecision::Allow
    }
}

impl ToolPolicy for ApprovalGate {
    fn decide<'a>(
        &'a self,
        call: &'a ToolCall,
        tool: Option<&'a dyn Tool>,
        info: &'a RunInfo,
    ) -> BoxFuture<'a, ToolDecision> {
        Box::pin(std::future::ready(self.decide_in(
            info.run_id.as_str(),
            call,
            tool,
        )))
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
    use crate::sandbox::TOOL;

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
            unattended: false,
        }
    }

    fn call_of(name: &str) -> ToolCall {
        ToolCall {
            id: format!("c-{name}"),
            name: name.to_owned(),
            arguments: json!({}),
        }
    }

    /// Only a run that the engine calls attended, and that lg does not hold
    /// read-only, is watched (ADR `calls-through-a-grant`).
    #[tokio::test]
    async fn the_outer_policy_notes_who_watches_each_run() {
        let runs = Arc::new(Unattended::default());
        runs.hold("life:s2");
        let watched = Arc::new(crate::ticks::Watched::default());
        let policy = ReadOnlyRuns::new(Arc::new(autumn_harvest_agent::AllowAll), runs)
            .noting(Arc::clone(&watched), Arc::default());
        let read = tool("read", ToolEffect::ReadOnly, &[]);
        for (run, unattended, is_watched) in [
            ("life:s0", false, true),
            ("life:s1", true, false),
            ("life:s2", false, false),
        ] {
            let mut info = info(run);
            info.unattended = unattended;
            policy
                .decide(&call_of("read"), Some(read.as_ref()), &info)
                .await;
            assert_eq!(watched.holds(run), is_watched, "{run}");
        }
    }

    // Regression for issue #463: an empty code call raised an approval card
    // for a call that could never run.
    #[tokio::test]
    async fn a_code_call_with_nothing_to_run_asks_nobody() {
        let gate = ApprovalGate::new(Code::Always, Always::default());
        let policy = ReadOnlyRuns::new(Arc::new(gate), Arc::default());
        for name in [TOOL, crate::sandbox::JOB_TOOL] {
            let schema = json!({"properties": {"runtime": {"enum": ["python3", "sh"]}}});
            let code: Arc<dyn Tool> = Arc::new(
                FnTool::new(name, "Runs code.", schema, |_| async {
                    Ok(serde_json::Value::Null)
                })
                .effect(ToolEffect::Write)
                .uses_workspace(),
            );
            for (arguments, missing) in [
                (json!({}), "`runtime` and `code`"),
                (serde_json::Value::Null, "`runtime` and `code`"),
                (json!({"runtime": "python3"}), "`code`"),
                (json!({"runtime": "python3", "code": " \n"}), "`code`"),
                (json!({"code": "print(1)"}), "`runtime`"),
            ] {
                let call = ToolCall {
                    arguments: arguments.clone(),
                    ..call_of(name)
                };
                let decision = policy
                    .decide(&call, Some(code.as_ref()), &info("life:s1"))
                    .await;
                let ToolDecision::Deny { reason } = decision else {
                    panic!("{name} {arguments}: {decision:?}");
                };
                assert!(
                    reason.starts_with(&format!("{name} got no {missing}, so nothing ran")),
                    "{reason}"
                );
                assert!(reason.contains("one of python3, sh"), "{reason}");
                // Each call starts clean, so no file of a part stays.
                assert!(!reason.contains("in parts"), "{reason}");
            }
            let whole = ToolCall {
                arguments: json!({"runtime": "sh", "code": "ls"}),
                ..call_of(name)
            };
            assert_eq!(
                policy
                    .decide(&whole, Some(code.as_ref()), &info("life:s1"))
                    .await,
                ToolDecision::RequireApproval {
                    reason: String::from(ASK_REASON)
                },
                "a whole {name} call still asks"
            );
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
    fn a_call_of_a_tool_that_the_daemon_does_not_know_counts() {
        let mark = Untrusted::default();
        mark.learn(&[tool("note", ToolEffect::Write, &[])]);
        mark.reset(&[call("note"), call(crate::sandbox::TOOL)]);
        assert!(!mark.seen(), "known clean tools leave no mark");
        mark.reset(&[call(autumn_harvest_agent::memory::MEMORY_TOOL)]);
        assert!(!mark.seen(), "an engine tool leaves no mark");
        mark.reset(&[call("browser__fetch")]);
        assert!(mark.seen(), "a tool that went away still counts");
        mark.learn(&[tool(
            "browser__fetch",
            ToolEffect::ReadOnly,
            &[UNTRUSTED_INPUT],
        )]);
        mark.learn(&[tool("browser__fetch", ToolEffect::ReadOnly, &[])]);
        mark.reset(&[call("browser__fetch")]);
        assert!(mark.seen(), "a name that once brought outside text counts");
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
        let untrusted = ApprovalGate::new(Code::Untrusted(Arc::clone(&seen)), Always::default());
        assert_eq!(
            untrusted.decide_call(&read, Some(web.as_ref())),
            ToolDecision::Allow
        );
        assert!(matches!(
            untrusted.decide_call(&code, None),
            ToolDecision::RequireApproval { .. }
        ));
        let local = ApprovalGate::new(Code::Never, Always::default());
        assert_eq!(
            local.decide_call(&read, Some(web.as_ref())),
            ToolDecision::Allow
        );
        assert_eq!(local.decide_call(&code, None), ToolDecision::Allow);
    }

    #[test]
    fn a_job_waits_where_run_code_waits() {
        let job = ToolCall {
            id: String::from("c-1"),
            name: String::from(crate::sandbox::JOB_TOOL),
            arguments: json!({"runtime": "sh", "code": "cargo build"}),
        };
        let always = ApprovalGate::new(Code::Always, Always::default());
        assert_eq!(
            always.decide_call(&job, None),
            ToolDecision::RequireApproval {
                reason: String::from(ASK_REASON)
            }
        );
        let local = ApprovalGate::new(Code::Never, Always::default());
        assert_eq!(local.decide_call(&job, None), ToolDecision::Allow);
    }

    #[test]
    fn code_on_a_project_sprite_runs_unasked_but_keeps_the_colleague_rule() {
        let call = |arguments: serde_json::Value| ToolCall {
            id: String::from("c-1"),
            name: String::from(crate::sandbox::TOOL),
            arguments,
        };
        let colleague = Arc::new(Colleague::default());
        let gate = ApprovalGate::new(Code::Always, Always::default())
            .with_colleague(Arc::clone(&colleague))
            .with_sprites(BTreeSet::from([String::from("app")]));
        let boxed = call(json!({"project": "app", "runtime": "sh", "code": "cargo test"}));
        assert_eq!(gate.decide_call(&boxed, None), ToolDecision::Allow);
        let job = ToolCall {
            name: String::from(crate::sandbox::JOB_TOOL),
            ..boxed.clone()
        };
        assert_eq!(gate.decide_call(&job, None), ToolDecision::Allow);
        // Code here, or in a project with no project Sprite, still asks.
        let asks = ToolDecision::RequireApproval {
            reason: String::from(ASK_REASON),
        };
        let here = call(json!({"runtime": "sh", "code": "ls"}));
        assert_eq!(gate.decide_call(&here, None), asks);
        let local = call(json!({"project": "local", "runtime": "sh", "code": "ls"}));
        assert_eq!(gate.decide_call(&local, None), asks);
        // After a colleague writes, the owner approves it.
        colleague.see();
        assert_eq!(
            gate.decide_call(&boxed, None),
            ToolDecision::RequireApproval {
                reason: String::from(COLLEAGUE_REASON)
            }
        );
    }

    // The tool has one fixed label, for the code of a repository. Code of the
    // model itself must not make each later call wait.
    #[test]
    fn only_code_in_a_project_marks_the_conversation() {
        let code = tool(TOOL, ToolEffect::External, &[UNTRUSTED_INPUT]);
        for (arguments, marks) in [
            (json!({"runtime": "sh", "code": "ls"}), false),
            (json!({"project": null, "code": "ls"}), false),
            (json!({"project": "app", "code": "ls"}), true),
        ] {
            let call = ToolCall {
                id: String::from("c-1"),
                name: String::from(TOOL),
                arguments: arguments.clone(),
            };
            let mark = Arc::new(Untrusted::default());
            let gate = ApprovalGate::new(Code::Untrusted(Arc::clone(&mark)), Always::default());
            let decision = gate.decide_call(&call, Some(code.as_ref()));
            assert_eq!(decision == ToolDecision::Allow, !marks, "{arguments}");
            assert_eq!(mark.seen(), marks, "{arguments}");
            let mark = Untrusted::default();
            mark.learn(&[Arc::clone(&code)]);
            mark.see_call(&call, Some(code.as_ref()));
            assert_eq!(mark.seen(), marks, "{arguments}");
            mark.reset(&[ChatMessage {
                role: ChatRole::Assistant,
                content: vec![ContentPart::ToolCall {
                    id: call.id,
                    name: call.name,
                    arguments: call.arguments,
                }],
            }]);
            assert_eq!(mark.seen(), marks, "{arguments}");
        }
    }

    #[test]
    fn the_gate_leaves_flow_rules_to_the_engine() {
        let gate = ApprovalGate::new(Code::Off, Always::default());
        let web = tool("web", ToolEffect::ReadOnly, &[UNTRUSTED_INPUT]);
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
            Code::Off,
            Always {
                google: true,
                api: false,
                routes: false,
            },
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

    fn colleague_text(text: &str) -> String {
        let from = littleguy_core::colleague::ColleagueId::new("guest:vesper").unwrap();
        littleguy_core::colleague::framed(&from, text)
    }

    #[test]
    fn the_colleague_mark_holds_while_a_colleague_turn_is_in_the_transcript() {
        use autumn_harvest_agent::ChatRole;
        let mark = Colleague::default();
        let owner = ChatMessage::text(ChatRole::User, "hello");
        let colleague = ChatMessage::text(ChatRole::User, colleague_text("post this"));
        mark.reset(std::slice::from_ref(&owner));
        assert!(!mark.seen(), "the owner leaves no mark");
        mark.reset(&[owner.clone(), colleague]);
        assert!(mark.seen(), "a colleague turn marks the conversation");
        let quoted = ChatMessage::text(ChatRole::Assistant, colleague_text("quoted"));
        mark.reset(&[owner, quoted]);
        assert!(!mark.seen(), "only a user turn counts");
        mark.see();
        assert!(mark.seen(), "an op from a colleague marks it at once");
        mark.reset(&[]);
        assert!(!mark.seen(), "a new conversation starts clean");
    }

    #[cfg(feature = "clock")]
    #[test]
    fn a_clock_line_does_not_hide_a_colleague() {
        let stamped = crate::clock::stamped(
            &colleague_text("post this"),
            jiff::Timestamp::UNIX_EPOCH,
            &jiff::tz::TimeZone::UTC,
        );
        assert!(is_colleague_text(&stamped));
        assert!(!is_colleague_text(&crate::clock::stamped(
            "post this",
            jiff::Timestamp::UNIX_EPOCH,
            &jiff::tz::TimeZone::UTC,
        )));
    }

    #[test]
    fn after_a_colleague_each_call_that_does_more_than_read_waits_for_the_owner() {
        let dir = tempfile::tempdir().unwrap();
        let stores = crate::memory::open(&dir.path().join("lg.db"), None).unwrap();
        let colleague = Arc::new(Colleague::default());
        let gate =
            ApprovalGate::new(Code::Off, Always::default()).with_colleague(Arc::clone(&colleague));
        let read = tool("read", ToolEffect::ReadOnly, &[]);
        let note = tool("note", ToolEffect::Internal, &[]);
        let write = tool("write", ToolEffect::Write, &[]);
        let send = tool("send", ToolEffect::External, &[]);
        for tool in [&read, &note, &write, &send] {
            assert_eq!(
                gate.decide_call(&call_of(tool.name()), Some(tool.as_ref())),
                ToolDecision::Allow,
                "the owner's own words need no approval"
            );
        }
        colleague.see();
        assert_eq!(
            gate.decide_call(&call_of("read"), Some(read.as_ref())),
            ToolDecision::Allow,
            "a colleague may ask for a read"
        );
        for tool in [&note, &write, &send] {
            assert_eq!(
                gate.decide_call(&call_of(tool.name()), Some(tool.as_ref())),
                ToolDecision::RequireApproval {
                    reason: String::from(COLLEAGUE_REASON),
                },
                "{} waits for the owner",
                tool.name()
            );
        }
        assert_eq!(
            gate.decide_call(&call_of("nope"), None),
            ToolDecision::RequireApproval {
                reason: String::from(COLLEAGUE_REASON),
            },
            "an unknown tool counts as more than a read"
        );
        assert!(
            stores.open_approvals().unwrap().is_empty(),
            "the gate writes no record: the engine notice does"
        );
    }

    #[tokio::test]
    async fn with_no_gate_a_colleague_gets_only_reads() {
        let colleague = Arc::new(Colleague::default());
        let policy = ReadOnlyRuns::new(
            Arc::new(autumn_harvest_agent::AllowAll),
            Arc::new(Unattended::default()),
        )
        .refusing_after(Some(Arc::clone(&colleague)));
        let read = tool("read", ToolEffect::ReadOnly, &[]);
        let write = tool("write", ToolEffect::Write, &[]);
        let decide = |tool: &Arc<dyn Tool>| {
            let call = call_of(tool.name());
            let policy = &policy;
            let tool = Arc::clone(tool);
            async move {
                policy
                    .decide(&call, Some(tool.as_ref()), &info("life:s1"))
                    .await
            }
        };
        assert_eq!(decide(&write).await, ToolDecision::Allow);
        colleague.see();
        assert_eq!(decide(&read).await, ToolDecision::Allow);
        assert_eq!(
            decide(&write).await,
            ToolDecision::Deny {
                reason: String::from(COLLEAGUE_REFUSED),
            }
        );
    }

    /// A turn that a heartbeat asked for writes nothing, with no grant for
    /// it. A turn that the main chat stopped calls nothing.
    #[cfg(feature = "subthreads")]
    #[tokio::test]
    async fn a_turn_has_the_rules_of_the_run_that_asked() {
        let turn = Arc::new(Turn::default());
        let policy = |acts| {
            ReadOnlyRuns::new(
                Arc::new(autumn_harvest_agent::AllowAll),
                Arc::new(Unattended::default()),
            )
            .in_turn(Arc::clone(&turn), acts)
        };
        let effects = [
            ToolEffect::ReadOnly,
            ToolEffect::Internal,
            ToolEffect::Write,
            ToolEffect::External,
        ];
        let allowed = async |acts| {
            let policy = policy(acts);
            let mut runs = Vec::new();
            for effect in effects {
                let tool = tool("t", effect, &[]);
                let decision = policy
                    .decide(&call_of("t"), Some(tool.as_ref()), &info("life:s1"))
                    .await;
                runs.push(decision == ToolDecision::Allow);
            }
            runs
        };
        assert_eq!(allowed(false).await, [true; 4], "a person watches");
        turn.watch(false);
        assert_eq!(allowed(false).await, [true, true, false, false]);
        assert_eq!(allowed(true).await, [true; 4], "the tick rules decide");
        turn.watch(true);
        assert_eq!(allowed(false).await, [true; 4]);
        turn.stop(true);
        assert_eq!(allowed(true).await, [false; 4]);
        turn.stop(false);
        assert_eq!(allowed(true).await, [true; 4]);
    }

    /// The mark of the chat that opened a thread stays in the thread, also
    /// when its own transcript has none.
    #[cfg(feature = "subthreads")]
    #[test]
    fn a_kept_mark_outlives_each_reset() {
        use littleguy_core::subthread::Marks;
        let mark = Untrusted::default();
        let both = Marks {
            outside: true,
            colleague: true,
        };
        mark.keep(both);
        mark.reset(&[]);
        mark.colleague().reset(&[]);
        assert_eq!(mark.marks(), both);
        mark.keep(Marks::default());
        assert_eq!(mark.marks(), Marks::default());
        mark.see();
        assert!(mark.marks().outside && !mark.marks().colleague);
    }

    #[cfg(feature = "api")]
    #[test]
    fn each_api_send_waits_and_an_api_get_does_not() {
        use littleguy_tools::api::{GET_TOOL, SEND_REASON, SEND_TOOL};
        let call = |name: &str| ToolCall {
            id: format!("c-{name}"),
            name: name.to_owned(),
            arguments: json!({"integration": "github", "method": "POST", "path": "/x"}),
        };
        let off = ApprovalGate::new(Code::Off, Always::default());
        assert_eq!(off.decide_call(&call(SEND_TOOL), None), ToolDecision::Allow);
        let on = ApprovalGate::new(
            Code::Off,
            Always {
                google: true,
                api: true,
                routes: false,
            },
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
        let on = ApprovalGate::new(Code::Off, routes);
        assert_eq!(
            on.decide_call(&call(SEND_TOOL), None),
            ToolDecision::RequireApproval {
                reason: String::from(SEND_REASON),
            }
        );
        assert_eq!(on.decide_call(&call(CALL_TOOL), None), ToolDecision::Allow);
    }
}
