//! The OpenTelemetry pipeline: the layers, the late exporters and the
//! meters (ADR `opentelemetry`).

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use littleguy_core::TelemetryConfig;
use opentelemetry::logs::Severity;
use opentelemetry::metrics::{Counter, Histogram, Meter, MeterProvider as _};
use opentelemetry::propagation::{Injector, TextMapPropagator as _};
use opentelemetry::trace::{Link, SpanKind, TraceContextExt as _, TraceId, TracerProvider as _};
use opentelemetry::{Context, InstrumentationScope, KeyValue};
use opentelemetry_otlp::{WithExportConfig as _, WithHttpConfig as _};
use opentelemetry_sdk::Resource;
use opentelemetry_sdk::error::OTelSdkResult;
use opentelemetry_sdk::logs::{
    BatchLogProcessor, LogExporter as _, LogProcessor, SdkLogRecord, SdkLoggerProvider,
};
use opentelemetry_sdk::metrics::{PeriodicReader, SdkMeterProvider};
use opentelemetry_sdk::propagation::TraceContextPropagator;
use opentelemetry_sdk::trace::{
    BatchSpanProcessor, Sampler, SamplingDecision, SamplingResult, SdkTracerProvider, ShouldSample,
    Span, SpanData, SpanExporter as _, SpanProcessor,
};
use tracing_opentelemetry::OpenTelemetrySpanExt as _;
use tracing_subscriber::Layer;

use super::{JobTimes, Price};

/// How long one export may take.
const EXPORT_TIMEOUT: Duration = Duration::from_secs(10);

/// The scope name of each span, log line and meter.
const SCOPE: &str = "littleguy";

/// The targets whose log lines never go out. The exporters log through
/// them, so a line of theirs could feed itself.
const QUIET_TARGETS: [&str; 6] = ["opentelemetry", "reqwest", "hyper", "h2", "rustls", "tonic"];

/// The exporters of a process, set once by [`start`]. Until then, the
/// sampler drops each new trace and the processors drop each record.
#[derive(Debug, Default)]
pub struct Late {
    sampler: OnceLock<Sampler>,
    spans: OnceLock<Box<dyn SpanProcessor>>,
    logs: OnceLock<BatchLogProcessor>,
}

/// The span processor that hands each span to the late exporter.
#[derive(Debug, Clone)]
struct LateSpans(Arc<Late>);

impl SpanProcessor for LateSpans {
    fn on_start(&self, span: &mut Span, cx: &Context) {
        if let Some(spans) = self.0.spans.get() {
            spans.on_start(span, cx);
        }
    }

    fn on_end(&self, span: SpanData) {
        if let Some(spans) = self.0.spans.get() {
            spans.on_end(span);
        }
    }

    fn force_flush(&self) -> OTelSdkResult {
        self.0
            .spans
            .get()
            .map_or(Ok(()), |spans| spans.force_flush())
    }

    fn shutdown_with_timeout(&self, timeout: Duration) -> OTelSdkResult {
        self.0
            .spans
            .get()
            .map_or(Ok(()), |spans| spans.shutdown_with_timeout(timeout))
    }
}

/// The sampler that drops each new trace until [`start`] sets one.
#[derive(Debug, Clone)]
struct LateSampler(Arc<Late>);

impl ShouldSample for LateSampler {
    fn should_sample(
        &self,
        parent_context: Option<&Context>,
        trace_id: TraceId,
        name: &str,
        span_kind: &SpanKind,
        attributes: &[KeyValue],
        links: &[Link],
    ) -> SamplingResult {
        self.0.sampler.get().map_or_else(
            || SamplingResult {
                decision: SamplingDecision::Drop,
                attributes: Vec::new(),
                trace_state: parent_context
                    .map(|cx| cx.span().span_context().trace_state().clone())
                    .unwrap_or_default(),
            },
            |sampler| {
                sampler.should_sample(parent_context, trace_id, name, span_kind, attributes, links)
            },
        )
    }
}

/// The log processor that hands each line to the late exporter.
#[derive(Debug, Clone)]
struct LateLogs(Arc<Late>);

impl LogProcessor for LateLogs {
    fn emit(&self, data: &mut SdkLogRecord, instrumentation: &InstrumentationScope) {
        let Some(logs) = self.0.logs.get() else {
            return;
        };
        let target = data.target().map_or("", |target| target.as_ref());
        if quiet(target) {
            return;
        }
        logs.emit(data, instrumentation);
    }

    fn force_flush(&self) -> OTelSdkResult {
        self.0.logs.get().map_or(Ok(()), LogProcessor::force_flush)
    }

    fn shutdown_with_timeout(&self, timeout: Duration) -> OTelSdkResult {
        self.0
            .logs
            .get()
            .map_or(Ok(()), |logs| logs.shutdown_with_timeout(timeout))
    }

    fn event_enabled(&self, _level: Severity, target: &str, _name: Option<&str>) -> bool {
        self.0.logs.get().is_some() && !quiet(target)
    }
}

/// Whether the lines of `target` stay home: a quiet crate, or a crate
/// whose name goes on from it with `_`, as `opentelemetry_sdk` does.
pub(super) fn quiet(target: &str) -> bool {
    QUIET_TARGETS.iter().any(|quiet| {
        target
            .strip_prefix(quiet)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with("::") || rest.starts_with('_'))
    })
}

/// Installs the global subscriber: `filter`, the log lines on stderr, and
/// the OpenTelemetry layers with late exporters. It sets the W3C trace
/// context propagator, and the reader of `littleguy_core::trace_context`.
///
/// # Errors
///
/// Returns an error when a subscriber is already installed.
pub fn install(filter: tracing_subscriber::EnvFilter) -> Result<Arc<Late>> {
    use tracing_subscriber::layer::SubscriberExt as _;
    use tracing_subscriber::util::SubscriberInitExt as _;
    let late = Arc::new(Late::default());
    tracing_subscriber::registry()
        .with(filter)
        .with(tracing_subscriber::fmt::layer().with_writer(std::io::stderr))
        .with(layers(&late))
        .try_init()
        .context("installing the subscriber")?;
    opentelemetry::global::set_text_map_propagator(TraceContextPropagator::new());
    littleguy_core::trace_context::install(read_context);
    Ok(late)
}

/// The span layer and the log layer that feed `late`.
fn layers<S>(late: &Arc<Late>) -> impl Layer<S>
where
    S: tracing::Subscriber + for<'a> tracing_subscriber::registry::LookupSpan<'a>,
{
    let tracer = SdkTracerProvider::builder()
        .with_sampler(LateSampler(Arc::clone(late)))
        .with_span_processor(LateSpans(Arc::clone(late)))
        .build()
        .tracer(SCOPE);
    let logger = SdkLoggerProvider::builder()
        .with_log_processor(LateLogs(Arc::clone(late)))
        .build();
    tracing_opentelemetry::layer()
        .with_tracer(tracer)
        .and_then(opentelemetry_appender_tracing::layer::OpenTelemetryTracingBridge::new(&logger))
}

/// The trace context of the current span, as `traceparent` and
/// `tracestate`, and the coding session of the turn as `baggage`. A server
/// sees one trace for each message, so the baggage says which messages are
/// one session.
pub(super) fn read_context() -> Vec<(String, String)> {
    struct Fields(Vec<(String, String)>);
    impl Injector for Fields {
        fn set(&mut self, key: &str, value: String) {
            self.0.push((key.to_owned(), value));
        }
    }
    let cx = tracing::Span::current().context();
    let mut fields = Fields(Vec::new());
    TraceContextPropagator::new().inject_context(&cx, &mut fields);
    if let Some(session) = super::session_now() {
        // The name is `session-<number>`, so it needs no encoding.
        fields.set("baggage", format!("lg.session={session}"));
    }
    fields.0
}

/// The exporters of one `lg serve`. Dropping it sends what waits.
#[derive(Debug)]
pub struct Guard {
    late: Arc<Late>,
    meters: Option<SdkMeterProvider>,
}

impl Drop for Guard {
    fn drop(&mut self) {
        let _ = SpanProcessor::force_flush(&LateSpans(Arc::clone(&self.late)));
        let _ = LogProcessor::force_flush(&LateLogs(Arc::clone(&self.late)));
        if let Some(meters) = self.meters.take() {
            let _ = meters.shutdown();
        }
    }
}

/// What [`start`] sends, and where: the plan of one `[telemetry]`
/// section with the token read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    /// The headers of each export.
    pub headers: HashMap<String, String>,
    /// The attributes of the resource.
    pub resource: Vec<(&'static str, String)>,
}

/// The plan of `config` for the agent of `owner`. `var` reads one
/// environment variable. A `trial` marks its resource, because it runs
/// under the token and the name of its agent: with no mark, its lines read
/// as faults of the daemon.
///
/// # Errors
///
/// Returns an error when `bearer_env` names an unset variable.
pub fn plan(
    config: &TelemetryConfig,
    owner: &str,
    trial: bool,
    var: impl Fn(&str) -> Option<String>,
) -> Result<Plan> {
    let mut headers = HashMap::new();
    if let Some(name) = &config.bearer_env {
        let token = var(name)
            .filter(|token| !token.trim().is_empty())
            .with_context(|| format!("[telemetry] bearer_env names {name}, which is not set"))?;
        headers.insert(String::from("authorization"), format!("Bearer {token}"));
    }
    let mut resource = vec![
        ("service.name", config.service_name.clone()),
        ("service.version", String::from(env!("CARGO_PKG_VERSION"))),
        ("lg.owner", owner.to_owned()),
    ];
    if let Some(commit) = revision(REVISION) {
        resource.push(("vcs.ref.head.revision", commit));
    }
    if trial {
        resource.push(("lg.trial", String::from("true")));
    }
    Ok(Plan { headers, resource })
}

/// The commit of this build, as `cargo xtask dist` stamps it. The index of
/// an owner resolves the code location of a span at this commit (zerg ADR
/// `runtime-in-the-index`). A build with no stamp sends none.
const REVISION: Option<&str> = option_env!("LG_GIT_REVISION");

/// `stamp` when it is a whole commit id: 40 lowercase hex characters. A
/// short or malformed stamp is no revision, so the index never pins a span
/// to the wrong commit.
fn revision(stamp: Option<&str>) -> Option<String> {
    let stamp = stamp?.trim();
    (stamp.len() == 40
        && stamp
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)))
    .then(|| stamp.to_owned())
}

/// Starts the exporters of `config` into `late`, for the agent of `owner`.
/// `trial` marks an eval trial, as in [`plan`]. A second start of a process
/// changes nothing.
///
/// # Errors
///
/// Returns an error when the token is not set, or an exporter does not
/// build.
pub fn start(
    late: &Arc<Late>,
    config: &TelemetryConfig,
    owner: &str,
    trial: bool,
    var: impl Fn(&str) -> Option<String>,
) -> Result<Guard> {
    let plan = plan(config, owner, trial, var)?;
    let resource = Resource::builder()
        .with_attributes(
            plan.resource
                .iter()
                .map(|(key, value)| KeyValue::new(*key, value.clone())),
        )
        .build();
    let client = blocking_client()?;
    if config.traces {
        let mut exporter = opentelemetry_otlp::SpanExporter::builder()
            .with_http()
            .with_http_client(client.clone())
            .with_endpoint(config.signal_url("traces"))
            .with_headers(plan.headers.clone())
            .with_timeout(EXPORT_TIMEOUT)
            .build()
            .context("building the span exporter")?;
        exporter.set_resource(&resource);
        let _ = late
            .spans
            .set(Box::new(BatchSpanProcessor::builder(exporter).build()));
        let ratio = f64::from(config.sample_percent) / 100.0;
        let _ = late
            .sampler
            .set(Sampler::ParentBased(Box::new(Sampler::TraceIdRatioBased(
                ratio,
            ))));
    }
    if config.logs {
        let mut exporter = opentelemetry_otlp::LogExporter::builder()
            .with_http()
            .with_http_client(client.clone())
            .with_endpoint(config.signal_url("logs"))
            .with_headers(plan.headers.clone())
            .with_timeout(EXPORT_TIMEOUT)
            .build()
            .context("building the log exporter")?;
        exporter.set_resource(&resource);
        let _ = late.logs.set(BatchLogProcessor::builder(exporter).build());
    }
    let meters = if config.metrics {
        let exporter = opentelemetry_otlp::MetricExporter::builder()
            .with_http()
            .with_http_client(client)
            .with_endpoint(config.signal_url("metrics"))
            .with_headers(plan.headers)
            .with_timeout(EXPORT_TIMEOUT)
            .build()
            .context("building the metric exporter")?;
        let reader = PeriodicReader::builder(exporter)
            .with_interval(Duration::from_secs(config.metrics_secs))
            .build();
        let meters = SdkMeterProvider::builder()
            .with_resource(resource)
            .with_reader(reader)
            .build();
        let _ = METERS.set(Meters::new(&meters.meter(SCOPE)));
        super::signals::start(&meters.meter(SCOPE));
        Some(meters)
    } else {
        None
    };
    tracing::info!(endpoint = %config.endpoint, "telemetry goes out over OTLP");
    Ok(Guard {
        late: Arc::clone(late),
        meters,
    })
}

/// A blocking HTTP client for the exporters. They export from threads of
/// their own, with no Tokio runtime. A blocking client must not build on a
/// runtime thread, so it builds on a thread of its own.
fn blocking_client() -> Result<reqwest_13::blocking::Client> {
    std::thread::spawn(|| {
        reqwest_13::blocking::Client::builder()
            .timeout(EXPORT_TIMEOUT)
            .build()
    })
    .join()
    .map_err(|_| anyhow::anyhow!("the thread that builds the OTLP client panicked"))?
    .context("building the OTLP client")
}

/// The instruments of `lg serve`, made once the meter provider is set.
#[derive(Debug)]
struct Meters {
    model_duration: Histogram<f64>,
    model_tokens: Histogram<u64>,
    cache_tokens: Histogram<u64>,
    tool_duration: Histogram<f64>,
    tool_errors: Counter<u64>,
    job_duration: Histogram<f64>,
    job_active: Histogram<f64>,
    job_queued: Histogram<f64>,
    model_calls: Counter<u64>,
    model_priced: Counter<u64>,
    model_cost: Counter<f64>,
}

/// The bounds of each histogram of a time, in seconds. The default bounds
/// of OpenTelemetry count milliseconds, so every call under 5 s would land
/// in one bucket.
pub(super) const SECONDS: [f64; 14] = [
    0.01, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0, 60.0, 300.0, 900.0, 3600.0,
];

/// The bounds of each histogram of tokens. A long prompt has far more than
/// the 10,000 where the default bounds end.
const TOKENS: [f64; 11] = [
    1.0,
    16.0,
    64.0,
    256.0,
    1024.0,
    4096.0,
    16384.0,
    32768.0,
    65536.0,
    262_144.0,
    1_048_576.0,
];

impl Meters {
    fn new(meter: &Meter) -> Self {
        Self {
            model_duration: meter
                .f64_histogram("gen_ai.client.operation.duration")
                .with_unit("s")
                .with_boundaries(SECONDS.to_vec())
                .with_description("The time of one model call")
                .build(),
            model_tokens: meter
                .u64_histogram("gen_ai.client.token.usage")
                .with_unit("{token}")
                .with_boundaries(TOKENS.to_vec())
                .with_description("The tokens of one model call")
                .build(),
            // The input count of `gen_ai.client.token.usage` holds the
            // cached tokens already. So the cache reads and writes go to an
            // instrument of their own, and no token counts twice.
            cache_tokens: meter
                .u64_histogram("lg.model.cache.tokens")
                .with_unit("{token}")
                .with_boundaries(TOKENS.to_vec())
                .with_description(
                    "The prompt tokens of one model call read from or written to the cache",
                )
                .build(),
            tool_duration: meter
                .f64_histogram("lg.tool.duration")
                .with_unit("s")
                .with_boundaries(SECONDS.to_vec())
                .with_description("The time of one tool call")
                .build(),
            tool_errors: meter
                .u64_counter("lg.tool.errors")
                .with_description("The tool calls that failed")
                .build(),
            job_duration: meter
                .f64_histogram("lg.job.duration")
                .with_unit("s")
                .with_boundaries(SECONDS.to_vec())
                .with_description("The time of one job of the loop, with its pauses")
                .build(),
            job_active: meter
                .f64_histogram("lg.job.active")
                .with_unit("s")
                .with_boundaries(SECONDS.to_vec())
                .with_description(
                    "The time of one job of the loop without the pauses of the Sprite",
                )
                .build(),
            job_queued: meter
                .f64_histogram("lg.job.queued")
                .with_unit("s")
                .with_boundaries(SECONDS.to_vec())
                .with_description("The time that one job waited for the loop")
                .build(),
            model_calls: meter
                .u64_counter("lg.model.calls")
                .with_description("The model calls that answered, by what is known of their price")
                .build(),
            model_priced: meter
                .u64_counter("lg.model.tokens")
                .with_unit("{token}")
                .with_description("The tokens of the model calls, by what is known of their price")
                .build(),
            model_cost: meter
                .f64_counter("lg.model.cost")
                .with_unit("USD")
                .with_description(
                    "The known dollars of the model calls. Calls with no price add nothing",
                )
                .build(),
        }
    }
}

static METERS: OnceLock<Meters> = OnceLock::new();

/// Records one model call of `provider` and `model` that started at
/// `started`: its time, and its tokens when it answered. `error` names the
/// kind of a failure.
pub fn model_call(
    provider: &'static str,
    model: &str,
    started: Instant,
    usage: Option<&autumn_harvest_agent::TokenUsage>,
    error: Option<&str>,
) {
    if let Some(meters) = METERS.get() {
        meters.model_call(provider, model, started, usage, error);
    }
}

impl Meters {
    /// Records one model call on these instruments. See [`model_call`].
    fn model_call(
        &self,
        provider: &'static str,
        model: &str,
        started: Instant,
        usage: Option<&autumn_harvest_agent::TokenUsage>,
        error: Option<&str>,
    ) {
        let meters = self;
        let mut attributes = vec![
            KeyValue::new("gen_ai.operation.name", "chat"),
            KeyValue::new("gen_ai.provider.name", provider),
            KeyValue::new("gen_ai.request.model", model.to_owned()),
        ];
        if let Some(error) = error {
            attributes.push(KeyValue::new("error.type", error.to_owned()));
        }
        meters
            .model_duration
            .record(started.elapsed().as_secs_f64(), &attributes);
        if let Some(usage) = usage {
            for (kind, tokens) in [
                ("input", usage.input_tokens),
                ("output", usage.output_tokens),
            ] {
                let mut attributes = attributes.clone();
                attributes.push(KeyValue::new("gen_ai.token.type", kind));
                meters.model_tokens.record(u64::from(tokens), &attributes);
            }
            for (kind, tokens) in [
                ("read", usage.cache_read_tokens),
                ("write", usage.cache_write_tokens),
            ] {
                let mut attributes = attributes.clone();
                attributes.push(KeyValue::new("lg.cache.kind", kind));
                meters.cache_tokens.record(u64::from(tokens), &attributes);
            }
        }
    }
}

/// Records one call of the tool `name` that started at `started`. `error`
/// names the kind of a failure.
pub fn tool_call(name: &str, started: Instant, error: Option<&str>) {
    let Some(meters) = METERS.get() else {
        return;
    };
    let tool = KeyValue::new("gen_ai.tool.name", Cow::Owned(name.to_owned()));
    meters
        .tool_duration
        .record(started.elapsed().as_secs_f64(), std::slice::from_ref(&tool));
    if let Some(error) = error {
        meters
            .tool_errors
            .add(1, &[tool, KeyValue::new("error.type", error.to_owned())]);
    }
}

/// Records one job of the loop, of `kind`, that took `times`.
pub fn job(kind: &'static str, times: JobTimes) {
    if let Some(meters) = METERS.get() {
        let kind = [KeyValue::new("lg.job", kind)];
        for (histogram, time) in [
            (&meters.job_duration, times.elapsed),
            (&meters.job_active, times.active()),
            (&meters.job_queued, times.queued),
        ] {
            histogram.record(time.as_secs_f64(), &kind);
        }
    }
}

/// Records what is known of the `price` of one call to `model` of
/// `provider`, which used `usage`.
pub fn priced(
    provider: &'static str,
    model: &str,
    price: Price,
    usage: &autumn_harvest_agent::TokenUsage,
) {
    if let Some(meters) = METERS.get() {
        meters.priced(provider, model, price, usage);
    }
}

impl Meters {
    /// Records one price on these instruments. See [`priced`].
    fn priced(
        &self,
        provider: &'static str,
        model: &str,
        price: Price,
        usage: &autumn_harvest_agent::TokenUsage,
    ) {
        let labels = [
            KeyValue::new("gen_ai.provider.name", provider),
            KeyValue::new("gen_ai.request.model", model.to_owned()),
            KeyValue::new("lg.usage.price", price.word()),
        ];
        self.model_calls.add(1, &labels);
        self.model_priced.add(
            u64::from(usage.input_tokens).saturating_add(u64::from(usage.output_tokens)),
            &labels,
        );
        if let Some(dollars) = price.dollars() {
            self.model_cost.add(dollars, &labels);
        }
    }
}

#[cfg(test)]
pub(super) mod testing {
    //! A subscriber whose spans go to memory.

    use super::{Arc, Late, layers};
    use opentelemetry_sdk::trace::{InMemorySpanExporter, Sampler, SimpleSpanProcessor, SpanData};

    /// Runs `f` under a subscriber whose spans go to memory, sampled, and
    /// returns them.
    pub fn spans_of(f: impl FnOnce()) -> Vec<SpanData> {
        use tracing_subscriber::layer::SubscriberExt as _;
        let late = Arc::new(Late::default());
        let exporter = InMemorySpanExporter::default();
        let _ = late.sampler.set(Sampler::AlwaysOn);
        let _ = late
            .spans
            .set(Box::new(SimpleSpanProcessor::new(exporter.clone())));
        let subscriber = tracing_subscriber::registry().with(layers(&late));
        // A shut down exporter forgets its spans, so they are read while
        // the subscriber lives.
        tracing::subscriber::with_default(subscriber, || {
            f();
            exporter.get_finished_spans().unwrap_or_default()
        })
    }
}

#[cfg(test)]
mod tests {
    use opentelemetry_sdk::metrics::InMemoryMetricExporter;
    use opentelemetry_sdk::metrics::data::{AggregatedMetrics, MetricData, ResourceMetrics};

    use super::*;

    /// The upper bound of the bucket that holds the one value of `metric`.
    fn bucket_of(metrics: &[ResourceMetrics], metric: &str) -> Option<f64> {
        fn bound(
            counts: impl Iterator<Item = u64>,
            bounds: impl Iterator<Item = f64>,
        ) -> Option<f64> {
            counts
                .zip(bounds)
                .find(|(count, _)| *count > 0)
                .map(|(_, bound)| bound)
        }
        let found = metrics
            .iter()
            .flat_map(ResourceMetrics::scope_metrics)
            .flat_map(opentelemetry_sdk::metrics::data::ScopeMetrics::metrics)
            .find(|found| found.name() == metric)?;
        match found.data() {
            AggregatedMetrics::F64(MetricData::Histogram(all)) => {
                let point = all.data_points().next()?;
                bound(point.bucket_counts(), point.bounds())
            }
            AggregatedMetrics::U64(MetricData::Histogram(all)) => {
                let point = all.data_points().next()?;
                bound(point.bucket_counts(), point.bounds())
            }
            other => panic!("{metric} is no histogram: {other:?}"),
        }
    }

    #[test]
    fn a_short_time_and_a_long_prompt_keep_their_size() {
        let metrics = super::super::signals::testing::metrics_of(|meter| {
            let meters = Meters::new(meter);
            meters.tool_duration.record(0.3, &[]);
            meters.cache_tokens.record(29_000, &[]);
        });
        assert_eq!(bucket_of(&metrics, "lg.tool.duration"), Some(0.5));
        assert_eq!(bucket_of(&metrics, "lg.model.cache.tokens"), Some(32768.0));
    }

    #[test]
    fn only_a_whole_commit_id_is_a_revision() {
        let commit = "0c039b0e5a1f4b8f0d6a2c9e7b1d3f5a8c0e2d4b";
        assert_eq!(revision(Some(commit)).as_deref(), Some(commit));
        assert_eq!(
            revision(Some(&format!(" {commit}\n"))).as_deref(),
            Some(commit)
        );
        for bad in [
            "",
            "0c039b0",
            "0C039B0E5A1F4B8F0D6A2C9E7B1D3F5A8C0E2D4B",
            "unknown",
        ] {
            assert_eq!(revision(Some(bad)), None, "{bad}");
        }
        assert_eq!(revision(None), None);
    }

    #[test]
    fn each_span_names_its_file_and_line_for_the_index() {
        let spans = testing::spans_of(|| {
            let span = tracing::info_span!("execute_tool run_code");
            drop(span.enter());
        });
        let span = spans.first().expect("one span");
        let attribute = |key: &str| {
            span.attributes
                .iter()
                .find(|kv| kv.key.as_str() == key)
                .map(|kv| kv.value.to_string())
        };
        // The compiler writes the path as its system does.
        assert_eq!(
            attribute("code.file.path").map(|path| path.replace('\\', "/")),
            Some(String::from("crates/littleguy/src/telemetry/otel.rs"))
        );
        assert!(attribute("code.line.number").is_some());
    }

    /// The sum and the count of `metric` at each value of `key`.
    fn by_kind(metrics: &[ResourceMetrics], metric: &str, key: &str) -> Vec<(String, u64, u64)> {
        let mut points = Vec::new();
        for resource in metrics {
            for scope in resource.scope_metrics() {
                for found in scope.metrics().filter(|m| m.name() == metric) {
                    let AggregatedMetrics::U64(MetricData::Histogram(histogram)) = found.data()
                    else {
                        panic!("{metric} is not a u64 histogram");
                    };
                    for point in histogram.data_points() {
                        let kind = point
                            .attributes()
                            .find(|kv| kv.key.as_str() == key)
                            .map(|kv| kv.value.to_string())
                            .unwrap_or_default();
                        points.push((kind, point.sum(), point.count()));
                    }
                }
            }
        }
        points.sort();
        points
    }

    #[test]
    fn the_cache_tokens_go_to_an_instrument_of_their_own() {
        let exporter = InMemoryMetricExporter::default();
        let provider = SdkMeterProvider::builder()
            .with_periodic_exporter(exporter.clone())
            .build();
        let meters = Meters::new(&provider.meter(SCOPE));
        let usage = autumn_harvest_agent::TokenUsage {
            input_tokens: 1_000,
            output_tokens: 20,
            cache_read_tokens: 700,
            cache_write_tokens: 200,
        };
        meters.model_call(
            "anthropic",
            "claude-opus-5-5",
            Instant::now(),
            Some(&usage),
            None,
        );
        provider.force_flush().unwrap();
        let metrics = exporter.get_finished_metrics().unwrap();
        assert_eq!(
            by_kind(&metrics, "lg.model.cache.tokens", "lg.cache.kind"),
            [
                (String::from("read"), 700, 1),
                (String::from("write"), 200, 1)
            ]
        );
        // The token usage keeps its input and output only: the input holds
        // the cached tokens already.
        assert_eq!(
            by_kind(&metrics, "gen_ai.client.token.usage", "gen_ai.token.type"),
            [
                (String::from("input"), 1_000, 1),
                (String::from("output"), 20, 1)
            ]
        );
    }

    #[test]
    fn the_calls_with_no_price_stay_apart_from_the_known_dollars() {
        use super::super::signals::testing::{metrics_of, points};
        let usage = autumn_harvest_agent::TokenUsage {
            input_tokens: 80,
            output_tokens: 20,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
        };
        let metrics = metrics_of(|meter| {
            let meters = Meters::new(meter);
            meters.priced("openrouter", "a", Price::Known(500_000), &usage);
            meters.priced("openrouter", "a", Price::Known(250_000), &usage);
            meters.priced("openrouter", "b", Price::Missing, &usage);
        });
        let a = "gen_ai.provider.name:openrouter,gen_ai.request.model:a,lg.usage.price:known";
        let b = "gen_ai.provider.name:openrouter,gen_ai.request.model:b,lg.usage.price:missing";
        assert_eq!(
            points(&metrics, "lg.model.calls"),
            [format!("{a}=2"), format!("{b}=1")]
        );
        assert_eq!(
            points(&metrics, "lg.model.tokens"),
            [format!("{a}=200"), format!("{b}=100")]
        );
        assert_eq!(points(&metrics, "lg.model.cost"), [format!("{a}=0.75")]);
        // An empty window has no share to show.
        let none = metrics_of(|meter| drop(Meters::new(meter)));
        assert_eq!(points(&none, "lg.model.calls"), [""; 0]);
    }
}
