# ADR: OpenTelemetry

## Status

Accepted, 2026-12-06. Mark noted that the fleet had no OpenTelemetry at
all. This ADR is the littleguy side. zerg ADR `opentelemetry` is the other
side: zerg collects what each agent sends and relays it to the backend.

## Context

When a chat or a wake goes wrong on a Sprite, the only record is the
service log and the run log of lg. Nothing ties one chat in zerg to the
model calls, the tool calls and the MCP calls that it caused.

What the published crates give:

- autumn-web 0.11, feature `telemetry-otlp`: OTLP export of traces, and
  `TraceContextLayer`, which makes the `traceparent` of each request the
  parent of its server span. lg sets up its own subscriber (`LG_LOG`), so
  it uses the layer and not the exporter.
- autumn-harvest 0.11: spans around each workflow cycle, and
  `agent_model_turn` around each model turn. The Postgres worker carries a
  `TraceContextCarrier` with each task. The SQLite runtime carries none:
  its span fields are inert.
- Nothing exports metrics or logs over OTLP.

`lg serve` reads its config after `main` installs the subscriber. A
Sprite pauses about 30 s after its last request (ADR 0051), so an
exporter must send each batch soon, and never hold the Sprite awake.

## Decision

1. **A `[telemetry]` section, behind the `otel` feature.** It takes
   `endpoint`, the base URL of an OTLP collector, and `bearer_env`, the
   variable of its bearer token. Traces go to `<endpoint>/v1/traces`,
   metrics to `/v1/metrics` and logs to `/v1/logs`, as OTLP over HTTP with
   protobuf. `service_name`, `sample_percent`, `traces`, `metrics`,
   `logs` and `metrics_secs` tune it. It is a restart section. Without
   it, nothing goes out. Under zerg, the endpoint is the relay of zerg and
   the bearer is the MCP token of the agent (zerg ADR `opentelemetry`).
2. **The layers go in at once, the exporters later.** `main` installs the
   `tracing-opentelemetry` layer and the log bridge with a late span
   processor, a late log processor and a late sampler. Each drops
   everything until `lg serve` starts the exporters of `[telemetry]`. The
   exporters use a blocking HTTP client on threads of their own, so a
   batch never waits for the Tokio runtime.
3. **One hook, one trace.** autumn-web makes the `traceparent` of a hook
   the parent of the request span. Each job carries the span that sent it
   through the queue of the daemon, and the loop runs the job in a child
   span, `lg.job`. The engine drives each run inside the job, so the
   workflow spans, the model calls and the tool calls are all children.
   A tick of the loop with no job sends no span.
4. **Model and tool calls.** Each model call is a `chat <model>` span with
   the `gen_ai` attributes of the semantic conventions: provider, model,
   input and output tokens, finish reason and error type. Each tool call
   is an `execute_tool <name>` span with the tool name, the call id and
   the run id.
5. **MCP calls send the context on.** Each MCP tool call puts
   `traceparent` and `tracestate` in its `_meta`, as MCP SEP-414 names
   them. The gateway of zerg reads them. The tool crates hold no
   OpenTelemetry crate: `littleguy_core::trace_context` holds one reader
   that the binary installs.
6. **Metrics.** `gen_ai.client.operation.duration` and
   `gen_ai.client.token.usage` for each model call, `lg.tool.duration` and
   `lg.tool.errors` for each tool call, and `lg.job.duration` for each job
   of the loop. `lg.model.cache.tokens` holds the cache reads and writes
   of each model call (ADR `the-cache-is-measured-and-priced`). A label is a provider, a model, a tool name or a job kind,
   never a message or an id. ADR `the-four-golden-signals` adds the skills,
   the prices, the replicas and the saturation, and the name of a kept
   skill as a label.
7. **Logs.** Each `tracing` event at the `LG_LOG` level goes out as an OTLP
   log record, with the trace and span ids of its span. The lines of the
   exporter crates stay home, so an export never feeds itself.
8. **Code and commit.** Each span keeps its file and line
   (`code.file.path`, `code.line.number`), so the index of an owner can
   resolve it to a symbol (zerg ADR `runtime-in-the-index`). The release
   build stamps its commit: `cargo xtask dist` sets `LG_GIT_REVISION`, and
   the resource carries it as `vcs.ref.head.revision`. A build with no
   whole 40-hex commit id sends none.
9. **Eval trials.** The resource of an `lg run --trial` carries
   `lg.trial` = `true`. A query on the health of a daemon leaves them out.

## Consequences

- A chat from zerg is one trace: the zerg request, the lg hook, the job,
  the engine cycles, each model call, each tool call, and each MCP call
  that reaches the gateway of zerg.
- A wake that the clock of lg fires has no parent: the engine span is its
  root.
- The SQL timing of ADR `sql-profiling` reaches the backend as log lines
  for slow statements. A `db.client.operation.duration` metric follows
  when that work merges.
- When the engine carries a trace context on its SQLite backend, the
  child span of each job can become a span link instead.
