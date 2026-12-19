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

use std::sync::Arc;
use std::time::Instant;

use autumn_harvest_agent::reversibility::{
    Classified, CompensationStatus, Executed, Reconciled, UndoToken,
};
use autumn_harvest_agent::{
    AgentError, AgentModel, BoxFuture, ChatRequest, ChatResponse, StopReason, TokenUsage, Tool,
    ToolContext,
};
use tracing::Instrument as _;
use tracing::field::Empty;

#[cfg(feature = "otel")]
pub use otel::{Guard, Late, install, start};

/// Nothing waits to go out in a build without the `otel` feature.
#[cfg(not(feature = "otel"))]
#[derive(Debug)]
pub struct Guard;

/// A span for one job of the loop, named `kind`, whose parent is `from`,
/// the span that sent the job. With no sender span, the job starts a trace.
#[must_use]
pub fn job_span(from: &tracing::Span, kind: &'static str) -> tracing::Span {
    tracing::info_span!(parent: from, "lg.job", otel.name = kind, lg.job = kind)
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
        tracing::info_span!(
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
            error.type = Empty,
        )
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
                metrics::model_call(self.provider, model, started, Some(&response.usage), None);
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
        let span = tracing::info_span!(
            "gen_ai.execute_tool",
            otel.name = %format_args!("execute_tool {name}"),
            otel.status_code = Empty,
            gen_ai.operation.name = "execute_tool",
            gen_ai.tool.name = name,
            gen_ai.tool.call.id = ctx.call_id.as_str(),
            lg.run = ctx.run_id.as_str(),
            error.type = Empty,
        );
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

/// The metrics of `lg serve`: one model call, one tool call, one job of
/// the loop. Without the `otel` feature, each one does nothing.
pub mod metrics {
    #[cfg(feature = "otel")]
    pub use super::otel::{job, model_call, tool_call};

    #[cfg(not(feature = "otel"))]
    mod off {
        use std::time::Instant;

        use autumn_harvest_agent::TokenUsage;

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
        pub const fn job(_: &'static str, _: Instant) {}
    }

    #[cfg(not(feature = "otel"))]
    pub use off::{job, model_call, tool_call};
}

#[cfg(feature = "otel")]
mod otel;

#[cfg(test)]
mod tests;
