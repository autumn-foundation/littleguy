use std::sync::Arc;

use autumn_harvest_agent::{
    AgentError, AgentModel, BoxFuture, ChatRequest, ChatResponse, ErrorKind, RunId, StopReason,
    TokenUsage, Tool, ToolContext,
};

use super::*;

/// A model that answers with fixed tokens.
#[derive(Debug)]
struct Fixed;

impl AgentModel for Fixed {
    fn chat<'a>(&'a self, _: &'a ChatRequest) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        Box::pin(async {
            Ok(ChatResponse {
                content: Vec::new(),
                stop_reason: StopReason::ToolUse,
                usage: TokenUsage {
                    input_tokens: 120,
                    output_tokens: 7,
                    cache_read_tokens: 0,
                    cache_write_tokens: 0,
                },
            })
        })
    }

    fn model_id(&self) -> Option<&str> {
        Some("fixed-1")
    }
}

/// A tool that always fails.
#[derive(Debug)]
struct Broken;

impl Tool for Broken {
    fn name(&self) -> &'static str {
        "broken"
    }

    fn description(&self) -> &'static str {
        "It fails."
    }

    fn input_schema(&self) -> serde_json::Value {
        serde_json::json!({"type": "object"})
    }

    fn execute<'a>(
        &'a self,
        _: serde_json::Value,
        _: &'a ToolContext,
    ) -> BoxFuture<'a, Result<serde_json::Value, AgentError>> {
        Box::pin(async { Err(AgentError::new(ErrorKind::Provider, "no")) })
    }
}

fn request() -> ChatRequest {
    ChatRequest {
        messages: Vec::new(),
        tools: Vec::new(),
        max_tokens: None,
        temperature: None,
        draw: None,
    }
}

fn block_on<T>(future: impl Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(future)
}

#[test]
fn a_spanned_model_names_its_call_and_keeps_its_answer() {
    let model = SpannedModel::wrap(Arc::new(Fixed), "anthropic");
    assert_eq!(model.model_id(), Some("fixed-1"));
    assert_eq!(format!("{model:?}"), "Fixed");
    let answer = block_on(model.chat(&request())).unwrap();
    assert_eq!(answer.usage.input_tokens, 120);
}

#[test]
fn finish_reasons_have_names() {
    assert_eq!(finish_reason(StopReason::EndTurn), "end_turn");
    assert_eq!(finish_reason(StopReason::ToolUse), "tool_use");
    assert_eq!(finish_reason(StopReason::MaxTokens), "max_tokens");
    assert_eq!(finish_reason(StopReason::Unknown), "unknown");
}

#[test]
fn a_spanned_tool_keeps_its_name_and_its_error() {
    let tool = SpannedTool::wrap(Arc::new(Broken));
    assert_eq!(tool.name(), "broken");
    let ctx = ToolContext {
        run_id: RunId::new("r-1"),
        call_id: String::from("c-1"),
        session_id: None,
        step: 0,
        workspace: None,
    };
    let error = block_on(tool.execute(serde_json::json!({}), &ctx)).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Provider);
}

#[cfg(feature = "otel")]
mod otel {
    use opentelemetry::Value;
    use opentelemetry::trace::{SpanId, Status};
    use opentelemetry_sdk::trace::SpanData;

    use super::super::otel::testing::spans_of;
    use super::super::otel::{plan, quiet};
    use super::*;

    fn named<'a>(spans: &'a [SpanData], name: &str) -> &'a SpanData {
        spans
            .iter()
            .find(|span| span.name == name)
            .unwrap_or_else(|| panic!("no span {name} in {spans:?}"))
    }

    fn attribute(span: &SpanData, key: &str) -> Option<Value> {
        span.attributes
            .iter()
            .find(|kv| kv.key.as_str() == key)
            .map(|kv| kv.value.clone())
    }

    #[test]
    fn a_job_is_a_child_of_the_span_that_sent_it() {
        let spans = spans_of(|| {
            let hook = tracing::info_span!("hook");
            // The sender keeps its span, as `Sent::from` does.
            let from = hook.in_scope(tracing::Span::current);
            drop(hook);
            let job = job_span(&from, "fleet_wake");
            job.in_scope(|| tracing::info_span!("drive").in_scope(|| {}));
        });
        let hook = named(&spans, "hook");
        let job = named(&spans, "fleet_wake");
        let drive = named(&spans, "drive");
        assert_eq!(job.parent_span_id, hook.span_context.span_id());
        assert_eq!(job.span_context.trace_id(), hook.span_context.trace_id());
        assert_eq!(drive.parent_span_id, job.span_context.span_id());
        assert_eq!(attribute(job, "lg.job"), Some(Value::from("fleet_wake")));
    }

    #[test]
    fn a_job_with_no_sender_starts_a_trace() {
        let spans = spans_of(|| {
            job_span(&tracing::Span::none(), "tick").in_scope(|| {});
        });
        assert_eq!(named(&spans, "tick").parent_span_id, SpanId::INVALID);
    }

    #[test]
    fn a_model_call_records_its_tokens() {
        let spans = spans_of(|| {
            let model = SpannedModel::wrap(Arc::new(Fixed), "anthropic");
            block_on(model.chat(&request())).unwrap();
        });
        let call = named(&spans, "chat fixed-1");
        assert_eq!(
            attribute(call, "gen_ai.provider.name"),
            Some(Value::from("anthropic"))
        );
        assert_eq!(
            attribute(call, "gen_ai.usage.input_tokens"),
            Some(Value::I64(120))
        );
        assert_eq!(
            attribute(call, "gen_ai.usage.output_tokens"),
            Some(Value::I64(7))
        );
        assert_eq!(
            attribute(call, "gen_ai.response.finish_reasons"),
            Some(Value::from("tool_use"))
        );
    }

    #[test]
    fn a_failed_tool_call_is_an_error_span() {
        let spans = spans_of(|| {
            let tool = SpannedTool::wrap(Arc::new(Broken));
            let ctx = ToolContext {
                run_id: RunId::new("r-1"),
                call_id: String::from("c-1"),
                session_id: None,
                step: 0,
                workspace: None,
            };
            let _ = block_on(tool.execute(serde_json::json!({}), &ctx));
        });
        let call = named(&spans, "execute_tool broken");
        assert!(
            matches!(call.status, Status::Error { .. }),
            "{:?}",
            call.status
        );
        assert_eq!(attribute(call, "error.type"), Some(Value::from("Provider")));
        assert_eq!(attribute(call, "lg.run"), Some(Value::from("r-1")));
    }

    #[test]
    fn the_context_of_the_current_span_goes_out_as_a_traceparent() {
        let mut fields = Vec::new();
        let spans = spans_of(|| {
            tracing::info_span!("call").in_scope(|| {
                fields = super::super::otel::read_context();
            });
        });
        let call = named(&spans, "call");
        let (name, value) = &fields[0];
        assert_eq!(name, "traceparent");
        assert!(
            value.contains(&call.span_context.trace_id().to_string()),
            "{value}"
        );
        assert!(
            value.contains(&call.span_context.span_id().to_string()),
            "{value}"
        );
    }

    #[test]
    fn the_plan_sends_the_bearer_and_names_the_agent() {
        let config = littleguy_core::Config::parse(
            "owner = \"mark\"\n[telemetry]\nendpoint = \"https://zerg.example/otlp\"\nbearer_env = \"ZERG_MCP_TOKEN\"",
        )
        .unwrap()
        .telemetry
        .unwrap();
        let plan = plan(&config, "mark", |name| {
            (name == "ZERG_MCP_TOKEN").then(|| String::from("zmcp.mark.abc"))
        })
        .unwrap();
        assert_eq!(
            plan.headers.get("authorization").map(String::as_str),
            Some("Bearer zmcp.mark.abc")
        );
        assert!(plan.resource.contains(&("lg.owner", String::from("mark"))));
        assert!(
            plan.resource
                .contains(&("service.name", String::from("littleguy")))
        );
        let error = super::super::otel::plan(&config, "mark", |_| None)
            .unwrap_err()
            .to_string();
        assert!(error.contains("ZERG_MCP_TOKEN"), "{error}");
    }

    #[test]
    fn the_exporters_never_send_their_own_lines() {
        assert!(quiet("opentelemetry_sdk"));
        assert!(quiet("reqwest::connect"));
        assert!(quiet("hyper"));
        assert!(!quiet("littleguy::daemon"));
        assert!(!quiet("hyperlocal_agent"));
    }

    #[cfg(feature = "batch")]
    #[test]
    fn a_batch_model_call_has_its_span_too() {
        use littleguy_models::{OpenAiModel, Pace, Provider};
        let plan = crate::batch::Plan {
            // Nothing listens there, so the call fails at once.
            live: OpenAiModel::new(Provider::OpenRouter, "sk-test", "vendor/small:batch")
                .base_url("http://127.0.0.1:1"),
            council: None,
            minutes: 1,
        };
        let book: Arc<dyn littleguy_core::batch_wait::BatchBook> =
            Arc::new(littleguy_stores::SqliteStores::open_in_memory().unwrap());
        let models = [
            plan.model(Arc::clone(&book), Pace::shared()).unwrap(),
            plan.council_model(book, Pace::shared()).unwrap(),
        ];
        for model in models {
            let spans = spans_of(|| {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap();
                let _ = runtime.block_on(model.chat(&request()));
            });
            let span = spans
                .iter()
                .find(|span| span.name.starts_with("chat "))
                .unwrap_or_else(|| panic!("no chat span in {spans:?}"));
            assert_eq!(
                attribute(span, "gen_ai.provider.name"),
                Some(Value::from("openrouter"))
            );
        }
    }
}
