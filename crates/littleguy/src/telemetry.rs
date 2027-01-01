//! Traces, metrics and logs of `lg serve` over OTLP (ADR `opentelemetry`).
//!
//! `main` installs the subscriber before it reads the config. So the
//! OpenTelemetry layers go in at once, and their exporters come later: a
//! [`Late`] span processor, log processor and sampler drop everything
//! until [`start`] gives them the `[telemetry]` section. A build without
//! the `otel` feature keeps the spans in `tracing` only.
//!
//! The spans here are plain `tracing` spans in every build:
//!
//! - [`job_span`]: one job of the loop, a child of the span that sent it.
//!   A hook from zerg carries a `traceparent`, and autumn-web makes it the
//!   parent of the request span. So a chat or a wake is one trace, from
//!   zerg through the daemon, the engine and each model and tool call.
//! - [`SpannedModel`]: one model call, with the `gen_ai` attributes of the
//!   OpenTelemetry semantic conventions. It records the cache reads and
//!   writes of the call, and `lg.cache.miss_reason` when the model says why
//!   the prompt cache missed (ADR `the-cache-is-measured-and-priced`).
//! - [`SpannedTool`]: one tool call. An MCP call sends the context on in
//!   its `_meta` (`littleguy_core::trace_context`).
//!
//! The metrics cover the four golden signals: latency, traffic, errors and
//! saturation (ADR `the-four-golden-signals`).

use std::sync::Arc;
use std::time::{Duration, Instant};

use autumn_harvest_agent::reversibility::{
    Classified, CompensationStatus, Executed, Reconciled, UndoToken,
};
use autumn_harvest_agent::{
    AgentError, AgentModel, BoxFuture, ChatRequest, ChatResponse, ContentPart, LOAD_SKILL_TOOL,
    StopReason, TokenUsage, Tool, ToolContext,
};
use tracing::Instrument as _;
use tracing::field::Empty;

#[cfg(feature = "otel")]
pub use otel::{Guard, Late, install, start};

/// Nothing waits to go out in a build without the `otel` feature.
#[cfg(not(feature = "otel"))]
#[derive(Debug)]
pub struct Guard;

/// The coding session that a side thread is (ADR
/// `a-thread-with-its-own-sprite`). Each span of its turns names it, so one
/// query adds up the tokens, the time and the errors of a session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodingSession {
    /// Its name: `session-<number>`.
    pub name: String,
    /// The repository that it works in, as `owner/name`.
    pub repository: Option<String>,
}

tokio::task_local! {
    /// The session of the turn that runs now.
    static SESSION: CodingSession;
}

/// Runs `turns`, the loop of a side thread. With a `session`, each span that
/// starts in it carries the name of the session.
#[cfg(any(feature = "subthreads", all(test, feature = "otel")))]
pub async fn in_session<F: Future>(session: Option<CodingSession>, turns: F) -> F::Output {
    match session {
        Some(session) => SESSION.scope(session, turns).await,
        None => turns.await,
    }
}

/// The name of the session that this turn belongs to.
#[cfg(any(feature = "otel", all(test, feature = "subthreads")))]
#[must_use]
pub fn session_now() -> Option<String> {
    SESSION.try_with(|session| session.name.clone()).ok()
}

/// Puts the session of this turn on `span`, which leaves `lg.session` and
/// `lg.repository` empty.
fn of_session(span: tracing::Span) -> tracing::Span {
    // Outside of a session there is no value, and the fields stay empty.
    let _ = SESSION.try_with(|session| {
        span.record("lg.session", session.name.as_str());
        if let Some(repository) = &session.repository {
            span.record("lg.repository", repository.as_str());
        }
    });
    span
}

/// A span for one job of the loop, named `kind`, whose parent is `from`,
/// the span that sent the job. With no sender span, the job starts a trace.
#[must_use]
pub fn job_span(from: &tracing::Span, kind: &'static str) -> tracing::Span {
    of_session(tracing::info_span!(
        parent: from,
        "lg.job",
        otel.name = kind,
        lg.job = kind,
        lg.queued_ms = Empty,
        lg.elapsed_ms = Empty,
        lg.paused_ms = Empty,
        lg.active_ms = Empty,
        lg.session = Empty,
        lg.repository = Empty,
    ))
}

/// A count as an `i64`. The layer writes an unsigned number as text.
#[cfg(any(feature = "council", feature = "reflection"))]
fn whole(count: usize) -> i64 {
    i64::try_from(count).unwrap_or(i64::MAX)
}

/// The span of the votes on one proposal of `kind` (ADR
/// `telemetry-of-the-learning-loop`). The model calls are its children.
#[cfg(feature = "council")]
#[must_use]
pub fn council_span(kind: &'static str, members: u32) -> tracing::Span {
    tracing::info_span!(
        "council",
        lg.proposal = kind,
        lg.members = i64::from(members),
        lg.accepts = Empty,
        lg.outcome = Empty,
    )
}

/// Ends the `span` of one decision, and counts it.
#[cfg(feature = "council")]
pub fn council_decided(
    span: &tracing::Span,
    kind: &'static str,
    outcome: &'static str,
    accepts: usize,
) {
    span.record("lg.accepts", whole(accepts));
    span.record("lg.outcome", outcome);
    metrics::council_decision(kind, outcome);
}

/// The span of one refine run. The model calls are its children.
#[cfg(feature = "refine")]
#[must_use]
pub fn refine_span() -> tracing::Span {
    tracing::info_span!(
        "refine",
        otel.name = "refine propose",
        lg.attempts = Empty,
        lg.outcome = Empty,
    )
}

/// Ends the `span` of one refine run, and counts it.
#[cfg(feature = "refine")]
pub fn refine_ended(span: &tracing::Span, outcome: &'static str) {
    span.record("lg.outcome", outcome);
    metrics::refine_run(outcome);
}

/// Records the plan of one reflection on `passes`, with the count of their
/// facts and of the long runs in its prompt. The model call comes in a
/// later tick, so the span marks the plan only.
#[cfg(feature = "reflection")]
pub fn reflection_planned(passes: usize, facts: usize, long_runs: usize) {
    tracing::info_span!(
        "reflection",
        lg.passes = whole(passes),
        lg.facts = whole(facts),
        lg.long_runs = whole(long_runs),
    )
    .in_scope(|| metrics::reflection("planned"));
}

/// The times of one job of the loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JobTimes {
    /// How long it waited for the loop.
    pub queued: Duration,
    /// How long it ran, on the clock of the wall.
    pub elapsed: Duration,
    /// How much of that time the Sprite stood still.
    pub paused: Duration,
}

impl JobTimes {
    /// The time that code ran: the elapsed time without the pauses. The
    /// watch counts a pause up to a second too long, so the pauses can
    /// pass the elapsed time. Then the active time is zero.
    #[must_use]
    pub const fn active(&self) -> Duration {
        self.elapsed.saturating_sub(self.paused)
    }
}

/// Ends one job of `kind`, which came at `sent` and started at `started`.
/// Its `span` and its metrics get its times. The pause watch of the SQL
/// profile knows the pauses (ADR `sql-profiling`).
pub fn end_job(span: &tracing::Span, kind: &'static str, sent: Instant, started: Instant) {
    let watch = littleguy_stores::sql_profile::global();
    let now = Instant::now();
    let times = JobTimes {
        queued: started
            .saturating_duration_since(sent)
            .saturating_sub(watch.paused_within(sent, started)),
        elapsed: now.saturating_duration_since(started),
        paused: watch.paused_within(started, now),
    };
    record_times(span, times);
    metrics::job(kind, times);
}

/// Puts `times` on the `span` of a job.
fn record_times(span: &tracing::Span, times: JobTimes) {
    let ms = |time: Duration| i64::try_from(time.as_millis()).unwrap_or(i64::MAX);
    span.record("lg.queued_ms", ms(times.queued));
    span.record("lg.elapsed_ms", ms(times.elapsed));
    span.record("lg.paused_ms", ms(times.paused));
    span.record("lg.active_ms", ms(times.active()));
}

/// What is known of the price of a model call (zerg roadmap entry
/// `model-pricing-coverage`). A total of the known prices is an estimate
/// while a call has none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Price {
    /// A subscription pays, so the call has no price of its own.
    Plan,
    /// The price, in millionths of a dollar.
    Known(u64),
    /// The model is known to cost nothing.
    Zero,
    /// Nothing knows the price.
    Missing,
}

impl Price {
    /// The word of the price, as the span and the metrics show it.
    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Plan => "plan",
            Self::Known(_) => "known",
            Self::Zero => "zero",
            Self::Missing => "missing",
        }
    }

    /// The price of a call to `model` of `provider` that used `usage`.
    ///
    /// A small call to a cheap model rounds to zero. So a zero counts as
    /// free only when a million tokens cost nothing too.
    fn of(provider: &str, model: &dyn AgentModel, usage: &TokenUsage) -> Self {
        const MANY: TokenUsage = TokenUsage {
            input_tokens: 1_000_000,
            output_tokens: 1_000_000,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
        };
        match provider {
            "chatgpt-plan" => return Self::Plan,
            "offline" => return Self::Zero,
            _ => {}
        }
        match model.cost_usd_micros(usage) {
            None => Self::Missing,
            Some(0) if model.cost_usd_micros(&MANY) == Some(0) => Self::Zero,
            Some(micros) => Self::Known(micros),
        }
    }

    /// The known dollars of the call. A call that costs more than four
    /// thousand dollars counts as that much.
    #[must_use]
    pub fn dollars(self) -> Option<f64> {
        match self {
            Self::Known(micros) => {
                Some(f64::from(u32::try_from(micros).unwrap_or(u32::MAX)) / 1_000_000.0)
            }
            Self::Zero => Some(0.0),
            Self::Plan | Self::Missing => None,
        }
    }
}

/// The skills that `answer` asks to load, in order. The engine runs
/// `load_skill` itself, so no tool span shows a load.
fn skills_asked(answer: &ChatResponse) -> Vec<&str> {
    answer
        .content
        .iter()
        .filter_map(|part| match part {
            ContentPart::ToolCall {
                name, arguments, ..
            } if name == LOAD_SKILL_TOOL => arguments.get("name")?.as_str(),
            _ => None,
        })
        .collect()
}

/// What one message op or one tick did with one skill.
#[cfg(feature = "gate")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Load {
    /// Whether the gate named the skill.
    pub routed: bool,
    /// Whether the op loaded it.
    pub loaded: bool,
}

/// One trial of the evals of a skill.
#[cfg(feature = "skills")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Trial {
    /// `with` or `without` the skill.
    pub arm: &'static str,
    /// The score, from 0 to 1000.
    pub score: u32,
    /// Whether the run of the trial ended well.
    pub ok: bool,
    /// The time of the trial, in milliseconds.
    pub ms: u64,
    /// Whether the trial loaded the skill.
    pub load: &'static str,
}

/// A model with a span and metrics for each call.
pub struct SpannedModel {
    inner: Arc<dyn AgentModel>,
    provider: &'static str,
}

impl std::fmt::Debug for SpannedModel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.inner.fmt(f)
    }
}

impl SpannedModel {
    /// `inner`, a model of `provider`, such as `anthropic`, with a span for
    /// each call.
    #[must_use]
    pub fn wrap(inner: Arc<dyn AgentModel>, provider: &'static str) -> Arc<dyn AgentModel> {
        Arc::new(Self { inner, provider })
    }

    fn span(&self) -> tracing::Span {
        let model = self.inner.model_id().unwrap_or("unknown");
        of_session(tracing::info_span!(
            "gen_ai.chat",
            otel.name = %format_args!("chat {model}"),
            otel.kind = "client",
            otel.status_code = Empty,
            gen_ai.operation.name = "chat",
            gen_ai.provider.name = self.provider,
            gen_ai.request.model = model,
            gen_ai.usage.input_tokens = Empty,
            gen_ai.usage.output_tokens = Empty,
            gen_ai.usage.cache_read.input_tokens = Empty,
            gen_ai.usage.cache_creation.input_tokens = Empty,
            gen_ai.response.finish_reasons = Empty,
            lg.cache.miss_reason = Empty,
            lg.usage.price = Empty,
            lg.usage.cost_usd = Empty,
            lg.skills.asked = Empty,
            lg.session = Empty,
            lg.repository = Empty,
            error.type = Empty,
        ))
    }

    async fn record(
        &self,
        span: &tracing::Span,
        started: Instant,
        call: impl Future<Output = Result<ChatResponse, AgentError>>,
    ) -> Result<ChatResponse, AgentError> {
        let answer = call.await;
        let model = self.inner.model_id().unwrap_or("unknown");
        match &answer {
            Ok(response) => {
                span.record(
                    "gen_ai.usage.input_tokens",
                    i64::from(response.usage.input_tokens),
                );
                span.record(
                    "gen_ai.usage.output_tokens",
                    i64::from(response.usage.output_tokens),
                );
                span.record(
                    "gen_ai.usage.cache_read.input_tokens",
                    i64::from(response.usage.cache_read_tokens),
                );
                span.record(
                    "gen_ai.usage.cache_creation.input_tokens",
                    i64::from(response.usage.cache_write_tokens),
                );
                span.record(
                    "gen_ai.response.finish_reasons",
                    finish_reason(response.stop_reason),
                );
                let price = Price::of(self.provider, self.inner.as_ref(), &response.usage);
                span.record("lg.usage.price", price.word());
                if let Some(dollars) = price.dollars() {
                    span.record("lg.usage.cost_usd", dollars);
                }
                let skills = skills_asked(response);
                if !skills.is_empty() {
                    span.record("lg.skills.asked", skills.join(",").as_str());
                }
                for skill in skills {
                    metrics::skill_load(skill);
                }
                metrics::model_call(self.provider, model, started, Some(&response.usage), None);
                metrics::priced(self.provider, model, price, &response.usage);
            }
            Err(error) => {
                let kind = format!("{:?}", error.kind());
                span.record("otel.status_code", "ERROR");
                span.record("error.type", kind.as_str());
                metrics::model_call(self.provider, model, started, None, Some(&kind));
            }
        }
        answer
    }
}

/// The finish reason of `stop`, as the span records it.
const fn finish_reason(stop: StopReason) -> &'static str {
    match stop {
        StopReason::EndTurn => "end_turn",
        StopReason::ToolUse => "tool_use",
        StopReason::MaxTokens => "max_tokens",
        StopReason::Unknown => "unknown",
    }
}

impl AgentModel for SpannedModel {
    fn chat<'a>(
        &'a self,
        request: &'a ChatRequest,
    ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        let span = self.span();
        let started = Instant::now();
        Box::pin(
            async move {
                let span = tracing::Span::current();
                self.record(&span, started, self.inner.chat(request)).await
            }
            .instrument(span),
        )
    }

    fn chat_stream<'a>(
        &'a self,
        request: &'a ChatRequest,
        on_delta: &'a (dyn Fn(&str) + Send + Sync),
    ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        let span = self.span();
        let started = Instant::now();
        Box::pin(
            async move {
                let span = tracing::Span::current();
                self.record(&span, started, self.inner.chat_stream(request, on_delta))
                    .await
            }
            .instrument(span),
        )
    }

    fn model_id(&self) -> Option<&str> {
        self.inner.model_id()
    }

    fn cost_usd_micros(&self, usage: &TokenUsage) -> Option<u64> {
        self.inner.cost_usd_micros(usage)
    }
}

/// A tool with a span and metrics for each call.
#[derive(Debug)]
pub struct SpannedTool {
    inner: Arc<dyn Tool>,
}

impl SpannedTool {
    /// `inner`, with a span for each call.
    #[must_use]
    pub fn wrap(inner: Arc<dyn Tool>) -> Arc<dyn Tool> {
        Arc::new(Self { inner })
    }
}

impl SpannedTool {
    /// `run`, inside a span of one call of the inner tool, with its metrics.
    fn observed<'a, T: Send + 'a>(
        &'a self,
        ctx: &'a ToolContext,
        run: BoxFuture<'a, Result<T, AgentError>>,
    ) -> BoxFuture<'a, Result<T, AgentError>> {
        let name = self.inner.name();
        let span = of_session(tracing::info_span!(
            "gen_ai.execute_tool",
            otel.name = %format_args!("execute_tool {name}"),
            otel.status_code = Empty,
            gen_ai.operation.name = "execute_tool",
            gen_ai.tool.name = name,
            gen_ai.tool.call.id = ctx.call_id.as_str(),
            lg.run = ctx.run_id.as_str(),
            lg.session = Empty,
            lg.repository = Empty,
            // The tool fills it in (`littleguy_core::fault`).
            lg.tool.fault = Empty,
            error.type = Empty,
        ));
        let started = Instant::now();
        Box::pin(
            async move {
                let answer = run.await;
                let error = answer
                    .as_ref()
                    .err()
                    .map(|error| format!("{:?}", error.kind()));
                if let Some(kind) = &error {
                    let span = tracing::Span::current();
                    span.record("otel.status_code", "ERROR");
                    span.record("error.type", kind.as_str());
                }
                metrics::tool_call(name, started, error.as_deref());
                answer
            }
            .instrument(span),
        )
    }
}

impl Tool for SpannedTool {
    crate::tools::forward_tool!();

    fn execute<'a>(
        &'a self,
        input: serde_json::Value,
        ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<serde_json::Value, AgentError>> {
        self.observed(ctx, self.inner.execute(input, ctx))
    }

    fn execute_effect<'a>(
        &'a self,
        input: serde_json::Value,
        ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<Executed, AgentError>> {
        self.observed(ctx, self.inner.execute_effect(input, ctx))
    }

    fn reconcile<'a>(
        &'a self,
        input: serde_json::Value,
        capture: Option<&'a Classified>,
        ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<Reconciled, AgentError>> {
        self.observed(ctx, self.inner.reconcile(input, capture, ctx))
    }

    fn compensate<'a>(
        &'a self,
        token: &'a UndoToken,
        ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<CompensationStatus, AgentError>> {
        self.observed(ctx, self.inner.compensate(token, ctx))
    }
}

/// The metrics of `lg serve`: each model call, tool call, job of the loop
/// and use of a skill, and the replicas. Without the `otel` feature, each
/// one does nothing.
pub mod metrics {
    #[cfg(feature = "otel")]
    pub use super::otel::{job, model_call, priced, tool_call};
    #[cfg(all(feature = "otel", feature = "refine"))]
    pub use super::signals::learning::refine_run;
    #[cfg(all(feature = "otel", feature = "reflection"))]
    pub use super::signals::learning::reflection;
    #[cfg(all(feature = "otel", feature = "skills"))]
    pub use super::signals::learning::skill_proposal;
    #[cfg(all(feature = "otel", feature = "council"))]
    pub use super::signals::learning::{council_decision, council_vote};
    #[cfg(all(feature = "otel", feature = "durability"))]
    pub use super::signals::replicas::{Freshness, replica_event, replica_ship, watch_replica};
    #[cfg(all(feature = "otel", feature = "disk"))]
    pub use super::signals::saturation::watch_disk;
    #[cfg(all(feature = "otel", feature = "gate"))]
    pub use super::signals::skills::skill_op;
    #[cfg(all(feature = "otel", feature = "skills"))]
    pub use super::signals::skills::{keep_skills, skill_trial, skill_verdict};
    #[cfg(feature = "otel")]
    pub use super::signals::{loop_error, skills::skill_load};

    #[cfg(not(feature = "otel"))]
    mod off {
        use std::time::Instant;

        use autumn_harvest_agent::TokenUsage;

        use crate::telemetry::{JobTimes, Price};

        /// Records one model call. This build has no meter.
        pub const fn model_call(
            _: &'static str,
            _: &str,
            _: Instant,
            _: Option<&TokenUsage>,
            _: Option<&str>,
        ) {
        }

        /// Records one tool call. This build has no meter.
        pub const fn tool_call(_: &str, _: Instant, _: Option<&str>) {}

        /// Records one job of the loop. This build has no meter.
        pub const fn job(_: &'static str, _: JobTimes) {}

        /// Records the price of one model call. This build has no meter.
        pub const fn priced(_: &'static str, _: &str, _: Price, _: &TokenUsage) {}

        /// Records one pass of the loop that failed. This build has no
        /// meter.
        pub const fn loop_error(_: &'static str) {}

        /// Records one `load_skill` call. This build has no meter.
        pub const fn skill_load(_: &str) {}

        /// Records one decision of the council. This build has no meter.
        #[cfg(feature = "council")]
        pub const fn council_decision(_: &'static str, _: &'static str) {}

        /// Records one vote of the council. This build has no meter.
        #[cfg(feature = "council")]
        pub const fn council_vote(_: &'static str, _: &'static str) {}

        /// Records the end of one refine run. This build has no meter.
        #[cfg(feature = "refine")]
        pub const fn refine_run(_: &'static str) {}

        /// Records a step of a reflection. This build has no meter.
        #[cfg(feature = "reflection")]
        pub const fn reflection(_: &'static str) {}

        /// Records one `propose_skill` call. This build has no meter.
        #[cfg(feature = "skills")]
        pub const fn skill_proposal(_: &'static str) {}

        /// Sets the skills of the folder. This build has no meter.
        #[cfg(feature = "skills")]
        pub fn keep_skills(_: std::collections::BTreeSet<String>) {}

        /// Records what one op did with a skill. This build has no meter.
        #[cfg(feature = "gate")]
        pub const fn skill_op(_: &str, _: crate::telemetry::Load) {}

        /// Records one trial of a skill. This build has no meter.
        #[cfg(feature = "skills")]
        pub const fn skill_trial(_: &str, _: crate::telemetry::Trial) {}

        /// Records the end of a run of a skill. This build has no meter.
        #[cfg(feature = "skills")]
        pub const fn skill_verdict(_: &str, _: &'static str, _: &str) {}

        /// Records an event of a replica. This build has no meter.
        #[cfg(feature = "durability")]
        pub const fn replica_event(_: &'static str, _: &'static str, _: u64) {}

        /// Notes a ship of a replica. This build has no meter.
        #[cfg(feature = "durability")]
        pub const fn replica_ship(_: &'static str, _: Option<u64>) {}
    }

    #[cfg(not(feature = "otel"))]
    pub use off::*;
}

#[cfg(feature = "otel")]
mod otel;
#[cfg(feature = "otel")]
mod signals;

#[cfg(test)]
mod tests;
