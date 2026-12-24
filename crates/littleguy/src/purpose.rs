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

#[derive(Debug, Default)]
struct Known {
    expected: Option<Expected>,
    tick: Option<String>,
    /// The goal of each run, the newest at the back.
    runs: VecDeque<(String, String)>,
}

impl Known {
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
    /// the first attended run that calls a tool is the run of the op.
    pub fn expect(&self, run: Option<String>, ask: String) {
        self.known().expected = Some(Expected { run, ask });
    }

    /// Ends the wait for the first run, when the op ended. A named run
    /// keeps its goal, because the engine can try the op again later.
    pub fn end_first(&self) {
        self.known()
            .expected
            .take_if(|expected| expected.run.is_none());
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
        let ours = known.expected.as_ref().is_some_and(|expected| {
            expected
                .run
                .as_deref()
                .is_none_or(|named| starts(named, run_id))
        });
        let goal = match source(unattended, ours) {
            Source::Timer => known.tick.clone().unwrap_or_else(|| String::from(TIMER)),
            Source::Ask => {
                let ask = known.expected.as_ref().map(|e| e.ask.clone());
                known.expected.take_if(|expected| expected.run.is_none());
                ask.unwrap_or_else(|| String::from(UNKNOWN))
            }
            Source::Unknown => String::from(UNKNOWN),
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
        return fit(&format!("a message from {}", inbound.sender));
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
