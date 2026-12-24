//! The purpose of each provider call (ADR `a-provider-call-says-why`).
//!
//! [`Goals`] keeps the goal of each run: the message that started it, or
//! the name of its timer. The daemon names both, and the outermost policy
//! gives each run its goal at the first call. The model has no part in it,
//! so no tool result and no wake note can reach a goal.
//!
//! [`Purposed`] puts the goal of the run and the intent of the call around
//! each tool call. [`current`] reads them where the call goes to San Mateo.

use std::collections::VecDeque;
use std::sync::{Mutex, PoisonError};

use littleguy_core::Inbound;
#[cfg(feature = "camel")]
use littleguy_core::SenderId;
use littleguy_core::call_purpose::{MAX_GOAL_CHARS, Source, line, source};

use crate::ticks::{MAX_WATCHED_RUNS, starts};

#[cfg(any(feature = "api", feature = "google"))]
pub use call::{Purposed, current};

/// The goal of a run that no message and no timer of this process
/// started, such as an op that was in flight at a crash.
const UNKNOWN: &str = "a task that lg did not see start";

/// The goal of a tick when no timer is named.
const TIMER: &str = "a timer";

/// The run that the op of a message takes, and the words of that message.
#[derive(Debug)]
struct Expected {
    /// The run, or `None` when the first attended run that asks is it.
    run: Option<String>,
    ask: String,
}

/// The part of `run_id` after the life of the assistant, such as `:s3`.
fn segment_of(run_id: &str) -> &str {
    run_id.find(':').map_or(run_id, |at| &run_id[at..])
}

/// `run_id` as `named` writes it. A new assistant has no life in its state
/// until its first op ends. A run that is named before that starts with
/// `:`, and it matches by its segment.
fn like<'a>(named: &str, run_id: &'a str) -> &'a str {
    if named.starts_with(':') {
        segment_of(run_id)
    } else {
        run_id
    }
}

#[derive(Debug, Default)]
struct Known {
    /// The runs that wait for their first tool call, the oldest first. At
    /// most one has no run, and it is the last.
    expected: VecDeque<Expected>,
    /// The sender of each camel message whose run is not known yet. One
    /// batch can start more than one run.
    #[cfg(feature = "camel")]
    batch: Vec<SenderId>,
    tick: Option<String>,
    /// The goal of each run, the newest at the back.
    runs: VecDeque<(String, String)>,
}

impl Known {
    /// The goal of the attended run `run_id`, or `None` when no op that lg
    /// sent takes it.
    fn ask(&mut self, run_id: &str) -> Option<String> {
        if let Some(named) = self.named(run_id) {
            return Some(named.ask.clone());
        }
        if let Some(first) = self.take_first() {
            return Some(first);
        }
        #[cfg(feature = "camel")]
        if !self.batch.is_empty() {
            return Some(from_senders(&self.batch));
        }
        None
    }

    /// The op that takes `run_id`, or the run that started it.
    fn named(&self, run_id: &str) -> Option<&Expected> {
        self.expected.iter().find(|expected| {
            expected
                .run
                .as_deref()
                .is_some_and(|named| starts(named, like(named, run_id)))
        })
    }

    /// Takes the ask of the op whose run is not known.
    fn take_first(&mut self) -> Option<String> {
        self.expected
            .pop_back_if(|expected| expected.run.is_none())
            .map(|expected| expected.ask)
    }

    fn expect(&mut self, run: Option<String>, ask: String) {
        self.expected.push_back(Expected { run, ask });
        while self.expected.len() > MAX_WATCHED_RUNS {
            self.expected.pop_front();
        }
    }

    /// Names the next `count` runs of the assistant life `life` that no
    /// other op takes, from the segment `next` on.
    fn name(&mut self, life: &str, next: u64, count: usize, ask: &str) {
        // The life is known now, so each older name gets it.
        if !life.is_empty() {
            for run in self.expected.iter_mut().filter_map(|e| e.run.as_mut()) {
                if run.starts_with(':') {
                    run.insert_str(0, life);
                }
            }
        }
        let mut left = count;
        for segment in next.. {
            if left == 0 {
                return;
            }
            let run = format!("{life}:s{segment}");
            let noted = self.runs.iter().find(|(id, _)| like(&run, id) == run);
            if let Some((_, goal)) = noted {
                // The run called a tool already, so it has its goal.
                if goal == ask {
                    left -= 1;
                }
            } else if self.named(&run).is_none() {
                self.expect(Some(run), ask.to_owned());
                left -= 1;
            }
        }
    }

    fn keep(&mut self, run_id: &str, goal: String) {
        self.runs.push_back((run_id.to_owned(), goal));
        while self.runs.len() > MAX_WATCHED_RUNS {
            self.runs.pop_front();
        }
    }
}

/// The goal of each run that called a tool.
#[derive(Debug, Default)]
pub struct Goals {
    known: Mutex<Known>,
}

impl Goals {
    fn known(&self) -> std::sync::MutexGuard<'_, Known> {
        self.known.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The op of a message with the goal `ask` takes `run`. With `None`,
    /// the first attended run that calls a tool is the run of the op. An
    /// older op that waits to try again keeps its run, so then the run of
    /// this op is not known either.
    pub fn expect(&self, run: Option<String>, ask: String) {
        let mut known = self.known();
        known.take_first();
        #[cfg(feature = "camel")]
        known.batch.clear();
        let run = run.filter(|run| known.named(run).is_none());
        known.expect(run, ask);
        drop(known);
    }

    /// The attended runs from now on answer the camel messages of
    /// `senders`, one run for each message. Nobody can know which message a
    /// run takes, so with more than one sender the goal names each of them.
    #[cfg(feature = "camel")]
    pub fn expect_batch(&self, senders: Vec<SenderId>) {
        self.known().batch = senders;
    }

    /// Ends the wait for runs that nobody knows, when no op of lg can take
    /// the next run.
    pub fn end(&self) {
        let mut known = self.known();
        known.take_first();
        #[cfg(feature = "camel")]
        known.batch.clear();
        drop(known);
    }

    /// Settles the ops of [`Self::expect`] and [`Self::expect_batch`] after
    /// their drive. An op can wait past the drive: for the next try of a
    /// failed model call, or behind a decision. Its run is known now, so it
    /// keeps its goal until then.
    ///
    /// `life` is the incarnation of the assistant, or empty before its
    /// first op ends. `next` is the segment of the next run, and `ended` is
    /// how many runs ended in the drive. A tick in the drive counts too, so
    /// an op can lose its goal, but no run gets the goal of another op.
    pub fn settle(&self, life: &str, next: u64, ended: u64) {
        let ended = usize::try_from(ended).unwrap_or(usize::MAX);
        let mut known = self.known();
        let first = known.take_first();
        let left = usize::from(first.is_some()).saturating_sub(ended);
        known.name(life, next, left, first.as_deref().unwrap_or_default());
        #[cfg(feature = "camel")]
        {
            let batch = std::mem::take(&mut known.batch);
            let left = batch.len().saturating_sub(ended);
            known.name(life, next, left, &from_senders(&batch));
        }
        drop(known);
    }

    /// Each unattended run from now on has the goal `timer`.
    pub fn set_tick(&self, timer: String) {
        self.known().tick = Some(timer);
    }

    /// Gives `run_id` its goal, unless it or the run that started it has
    /// one. `unattended` says that the engine started the run on its own.
    pub fn note(&self, run_id: &str, unattended: bool) {
        let mut known = self.known();
        if let Some(at) = known.runs.iter().position(|(id, _)| starts(id, run_id)) {
            // A run that still calls tools keeps its place.
            if let Some(run) = known.runs.remove(at) {
                known.runs.push_back(run);
            }
            return;
        }
        // A tick never takes the ask of a message.
        let ask = if unattended { None } else { known.ask(run_id) };
        let goal = match source(unattended, ask.is_some()) {
            Source::Timer => known.tick.clone().unwrap_or_else(|| String::from(TIMER)),
            Source::Ask | Source::Unknown => ask.unwrap_or_else(|| String::from(UNKNOWN)),
        };
        known.keep(run_id, goal);
        drop(known);
    }

    /// Gives `run_id` the goal that the store kept over a restart.
    pub fn restore(&self, run_id: &str, goal: String) {
        let mut known = self.known();
        if !known.runs.iter().any(|(id, _)| starts(id, run_id)) {
            known.keep(run_id, goal);
        }
    }

    /// The goal of `run_id`, or of the run that started it.
    #[must_use]
    pub fn of(&self, run_id: &str) -> Option<String> {
        self.known()
            .runs
            .iter()
            .find(|(id, _)| starts(id, run_id))
            .map(|(_, goal)| goal.clone())
    }
}

/// The goal of the op of `inbound`: the words of the owner, cut to fit.
///
/// The words of a colleague and of a camel route come from outside, so the
/// goal names their sender only.
#[must_use]
pub fn ask_of(inbound: &Inbound) -> String {
    #[cfg(feature = "camel")]
    if inbound.channel.as_str() == crate::camel::CAMEL_CHANNEL {
        return from_senders(std::slice::from_ref(&inbound.sender));
    }
    if crate::guard::is_colleague_text(&inbound.text) {
        return littleguy_core::colleague::sender(crate::clock::unstamped(
            inbound.text.trim_start(),
        ))
        .map_or_else(
            || String::from("a message from a colleague"),
            |from| format!("a message from the colleague {from}"),
        );
    }
    #[cfg(feature = "acp")]
    let words = crate::editor::unframed(&inbound.text);
    #[cfg(not(feature = "acp"))]
    let words = inbound.text.as_str();
    fit(words)
}

/// The goal of a run on camel messages from `senders`.
#[cfg(feature = "camel")]
fn from_senders(senders: &[SenderId]) -> String {
    let mut names: Vec<_> = senders.iter().map(ToString::to_string).collect();
    names.sort_unstable();
    names.dedup();
    match names.as_slice() {
        [one] => fit(&format!("a message from {one}")),
        many => fit(&format!("messages from {}", many.join(", "))),
    }
}

fn fit(text: &str) -> String {
    line(text, MAX_GOAL_CHARS).unwrap_or_else(|| String::from("a message with no text"))
}

/// The goal of a tick on the wakes `ids` that the assistant booked. The
/// text of a wake can hold words from outside, so the goal names the
/// numbers only.
#[cfg(feature = "followups")]
#[must_use]
pub fn followup(ids: &[i64]) -> String {
    let label = crate::wake::Kind::Followup.label();
    let numbers: Vec<_> = ids.iter().map(i64::to_string).collect();
    match numbers.as_slice() {
        [] => String::from(label),
        [one] => format!("{label} on wake {one}"),
        many => fit(&format!("{label} on wakes {}", many.join(", "))),
    }
}

#[cfg(any(feature = "api", feature = "google"))]
mod call {
    use std::sync::Arc;

    use autumn_harvest_agent::reversibility::{
        Classified, CompensationStatus, Executed, Reconciled, UndoToken,
    };
    use autumn_harvest_agent::{AgentError, BoxFuture, Tool, ToolContext};
    use littleguy_core::call_purpose::{MAX_INTENT_CHARS, line};
    use san_mateo::CallPurpose;
    use serde_json::Value;

    use super::{Goals, UNKNOWN, fit};

    tokio::task_local! {
        /// The purpose of the tool call that runs.
        static CALL: CallPurpose;
    }

    /// The purpose of the tool call that runs. A call of the daemon itself,
    /// such as the open of a patch that the owner approved, says so.
    #[must_use]
    pub fn current() -> CallPurpose {
        CALL.try_with(Clone::clone).unwrap_or_else(|_| {
            CallPurpose::new("work of the lg daemon outside a task", "call a provider")
        })
    }

    /// A tool whose calls know their purpose.
    #[derive(Debug)]
    pub struct Purposed {
        inner: Arc<dyn Tool>,
        goals: Arc<Goals>,
    }

    impl Purposed {
        /// `inner`, with the goals of `goals`.
        #[must_use]
        pub fn wrap(inner: Arc<dyn Tool>, goals: &Arc<Goals>) -> Arc<dyn Tool> {
            Arc::new(Self {
                inner,
                goals: Arc::clone(goals),
            })
        }

        /// What a call of the tool with `input` is for. The model says it
        /// for the API tools. Each other tool has one fixed text, so a
        /// grant that requires a purpose takes each call.
        fn intent(&self, input: &Value) -> String {
            let name = self.inner.name();
            #[cfg(feature = "api")]
            if [
                littleguy_tools::api::GET_TOOL,
                littleguy_tools::api::SEND_TOOL,
            ]
            .contains(&name)
                && let Some(said) = input.get("intent").and_then(Value::as_str)
                && let Some(said) = line(said, MAX_INTENT_CHARS)
            {
                return said;
            }
            #[cfg(not(feature = "api"))]
            let _ = input;
            #[cfg(feature = "google")]
            if let Some(fixed) = littleguy_tools::google::intent(name) {
                return String::from(fixed);
            }
            format!("call {name}")
        }

        /// Runs `call` with its purpose. `intent` can come from the model,
        /// so it is cut here too.
        fn scoped<'a, T: 'a>(
            &self,
            intent: &str,
            ctx: &ToolContext,
            call: BoxFuture<'a, T>,
        ) -> BoxFuture<'a, T> {
            let goal = self.goals.of(ctx.run_id.as_str());
            let purpose = CallPurpose {
                goal: Some(fit(goal.as_deref().unwrap_or(UNKNOWN))),
                intent: line(intent, MAX_INTENT_CHARS),
            };
            Box::pin(CALL.scope(purpose, call))
        }
    }

    impl Tool for Purposed {
        crate::tools::forward_tool!();

        fn execute<'a>(
            &'a self,
            input: Value,
            ctx: &'a ToolContext,
        ) -> BoxFuture<'a, Result<Value, AgentError>> {
            let intent = self.intent(&input);
            self.scoped(&intent, ctx, self.inner.execute(input, ctx))
        }

        fn execute_effect<'a>(
            &'a self,
            input: Value,
            ctx: &'a ToolContext,
        ) -> BoxFuture<'a, Result<Executed, AgentError>> {
            let intent = self.intent(&input);
            self.scoped(&intent, ctx, self.inner.execute_effect(input, ctx))
        }

        fn reconcile<'a>(
            &'a self,
            input: Value,
            capture: Option<&'a Classified>,
            ctx: &'a ToolContext,
        ) -> BoxFuture<'a, Result<Reconciled, AgentError>> {
            let intent = self.intent(&input);
            self.scoped(&intent, ctx, self.inner.reconcile(input, capture, ctx))
        }

        fn compensate<'a>(
            &'a self,
            token: &'a UndoToken,
            ctx: &'a ToolContext,
        ) -> BoxFuture<'a, Result<CompensationStatus, AgentError>> {
            let intent = format!("take back: {}", self.intent(&Value::Null));
            self.scoped(&intent, ctx, self.inner.compensate(token, ctx))
        }
    }
}

#[cfg(test)]
mod tests;
