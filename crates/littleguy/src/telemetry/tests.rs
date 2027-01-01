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
    let ctx = ToolContext::new(RunId::new("r-1"), String::from("c-1"));
    let error = block_on(tool.execute(serde_json::json!({}), &ctx)).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Provider);
}

/// A model that answers with `content`, and costs `rate` micros for each
/// million tokens when it knows its price.
#[derive(Debug)]
struct Priced {
    rate: Option<u64>,
    content: Vec<ContentPart>,
}

impl AgentModel for Priced {
    fn chat<'a>(&'a self, _: &'a ChatRequest) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        Box::pin(async {
            Ok(ChatResponse {
                content: self.content.clone(),
                stop_reason: StopReason::ToolUse,
                usage: SMALL,
            })
        })
    }

    fn model_id(&self) -> Option<&str> {
        Some("priced-1")
    }

    fn cost_usd_micros(&self, usage: &TokenUsage) -> Option<u64> {
        let tokens = u64::from(usage.input_tokens) + u64::from(usage.output_tokens);
        self.rate.map(|rate| tokens * rate / 1_000_000)
    }
}

const SMALL: TokenUsage = TokenUsage {
    input_tokens: 90,
    output_tokens: 10,
    cache_read_tokens: 0,
    cache_write_tokens: 0,
};

fn priced(rate: Option<u64>) -> Priced {
    Priced {
        rate,
        content: Vec::new(),
    }
}

#[test]
fn a_price_is_a_plan_known_zero_or_missing() {
    let of = |provider, rate| Price::of(provider, &priced(rate), &SMALL);
    assert_eq!(of("openrouter", Some(2_000_000)), Price::Known(200));
    // A cheap call rounds to zero, and still has a price.
    assert_eq!(of("openrouter", Some(50)), Price::Known(0));
    assert_eq!(of("openrouter", Some(0)), Price::Zero);
    assert_eq!(of("openrouter", None), Price::Missing);
    // A plan pays, whatever the model says.
    assert_eq!(of("chatgpt-plan", Some(9)), Price::Plan);
    assert_eq!(of("offline", None), Price::Zero);
}

#[test]
fn only_a_known_price_adds_dollars() {
    assert_eq!(Price::Known(1_500_000).dollars(), Some(1.5));
    assert_eq!(Price::Zero.dollars(), Some(0.0));
    assert_eq!(Price::Missing.dollars(), None);
    assert_eq!(Price::Plan.dollars(), None);
}

#[test]
fn the_active_time_is_never_below_zero() {
    let times = |elapsed, paused| JobTimes {
        queued: Duration::ZERO,
        elapsed: Duration::from_secs(elapsed),
        paused: Duration::from_secs(paused),
    };
    // A Sprite that slept in the middle of a job.
    assert_eq!(times(600, 590).active(), Duration::from_secs(10));
    // A slow job that ran throughout.
    assert_eq!(times(600, 0).active(), Duration::from_secs(600));
    assert_eq!(times(5, 6).active(), Duration::ZERO);
}

#[cfg(feature = "otel")]
fn load_call(arguments: serde_json::Value) -> ContentPart {
    ContentPart::ToolCall {
        id: String::from("c-1"),
        name: String::from(LOAD_SKILL_TOOL),
        arguments,
    }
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

    #[cfg(feature = "council")]
    #[test]
    fn a_council_and_a_refine_run_hold_their_model_calls() {
        let spans = spans_of(|| {
            let model = SpannedModel::wrap(Arc::new(Fixed), "anthropic");
            let council = council_span("skill", 3);
            block_on(async { model.chat(&request()).await }.instrument(council.clone())).unwrap();
            council_decided(&council, "skill", "escalated", 1);
            let refine = refine_span();
            block_on(async { model.chat(&request()).await }.instrument(refine.clone())).unwrap();
            refine_ended(&refine, "kept");
        });
        for (name, outcome) in [("council", "escalated"), ("refine propose", "kept")] {
            let span = named(&spans, name);
            assert_eq!(attribute(span, "lg.outcome"), Some(Value::from(outcome)));
            let calls = spans
                .iter()
                .filter(|call| call.parent_span_id == span.span_context.span_id());
            assert_eq!(calls.count(), 1, "one model call in {name}");
        }
        let council = named(&spans, "council");
        assert_eq!(
            attribute(council, "lg.proposal"),
            Some(Value::from("skill"))
        );
        assert_eq!(attribute(council, "lg.accepts"), Some(Value::I64(1)));
    }

    #[cfg(feature = "reflection")]
    #[test]
    fn the_plan_of_a_reflection_counts_what_it_reads() {
        let spans = spans_of(|| reflection_planned(2, 7, 3));
        let plan = named(&spans, "reflection");
        for (key, n) in [("lg.passes", 2), ("lg.facts", 7), ("lg.long_runs", 3)] {
            assert_eq!(attribute(plan, key), Some(Value::I64(n)), "{key}");
        }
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
    fn each_span_of_a_coding_session_names_it() {
        let session = CodingSession {
            name: String::from("session-3"),
            repository: Some(String::from("acme/app")),
        };
        let turns = |session| async {
            in_session(session, async {
                let job = job_span(&tracing::Span::none(), "chat");
                async {
                    let model = SpannedModel::wrap(Arc::new(Fixed), "anthropic");
                    model.chat(&request()).await.unwrap();
                    let tool = SpannedTool::wrap(Arc::new(Broken));
                    let ctx = ToolContext::new(RunId::new("r-1"), String::from("c-1"));
                    tool.execute(serde_json::json!({}), &ctx).await.unwrap_err();
                }
                .instrument(job)
                .await;
            })
            .await;
        };
        let spans = spans_of(|| block_on(turns(Some(session))));
        for name in ["chat", "chat fixed-1", "execute_tool broken"] {
            let span = named(&spans, name);
            let named = Some(Value::from("session-3"));
            assert_eq!(attribute(span, "lg.session"), named, "{name}");
            let repository = Some(Value::from("acme/app"));
            assert_eq!(attribute(span, "lg.repository"), repository, "{name}");
        }
        // Another conversation has no name.
        let spans = spans_of(|| block_on(turns(None)));
        assert_eq!(attribute(named(&spans, "chat"), "lg.session"), None);
    }

    #[test]
    fn a_call_of_a_coding_session_names_it_in_the_baggage() {
        let session = CodingSession {
            name: String::from("session-3"),
            repository: None,
        };
        let baggage = |session| {
            let fields = block_on(in_session(session, async {
                super::super::otel::read_context()
            }));
            fields
                .into_iter()
                .find(|(name, _)| name == "baggage")
                .map(|(_, value)| value)
        };
        assert_eq!(
            baggage(Some(session)).as_deref(),
            Some("lg.session=session-3")
        );
        assert_eq!(baggage(None), None);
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
    fn a_model_call_records_its_price_and_the_skills_it_asks_for() {
        let spans = spans_of(|| {
            let model = SpannedModel::wrap(
                Arc::new(Priced {
                    rate: Some(2_000_000),
                    content: vec![
                        load_call(serde_json::json!({"name": "release"})),
                        load_call(serde_json::json!({"wrong": 1})),
                        load_call(serde_json::json!({"name": "triage"})),
                    ],
                }),
                "openrouter",
            );
            block_on(model.chat(&request())).unwrap();
            let model = SpannedModel::wrap(Arc::new(Fixed), "openrouter");
            block_on(model.chat(&request())).unwrap();
        });
        let call = named(&spans, "chat priced-1");
        assert_eq!(
            attribute(call, "lg.usage.price"),
            Some(Value::from("known"))
        );
        assert_eq!(
            attribute(call, "lg.usage.cost_usd"),
            Some(Value::F64(0.0002))
        );
        assert_eq!(
            attribute(call, "lg.skills.asked"),
            Some(Value::from("release,triage"))
        );
        // A missing price is a word, never a zero.
        let call = named(&spans, "chat fixed-1");
        assert_eq!(
            attribute(call, "lg.usage.price"),
            Some(Value::from("missing"))
        );
        assert_eq!(attribute(call, "lg.usage.cost_usd"), None);
        assert_eq!(attribute(call, "lg.skills.asked"), None);
    }

    #[test]
    fn a_job_shows_its_elapsed_paused_and_active_time_side_by_side() {
        let spans = spans_of(|| {
            let span = job_span(&tracing::Span::none(), "tick");
            record_times(
                &span,
                JobTimes {
                    queued: Duration::from_millis(40),
                    elapsed: Duration::from_secs(600),
                    paused: Duration::from_secs(590),
                },
            );
        });
        let job = named(&spans, "tick");
        for (key, ms) in [
            ("lg.queued_ms", 40),
            ("lg.elapsed_ms", 600_000),
            ("lg.paused_ms", 590_000),
            ("lg.active_ms", 10_000),
        ] {
            assert_eq!(attribute(job, key), Some(Value::I64(ms)), "{key}");
        }
    }

    #[test]
    fn the_end_of_a_job_records_its_times() {
        let spans = spans_of(|| {
            let sent = Instant::now();
            let span = job_span(&tracing::Span::none(), "chat");
            end_job(&span, "chat", sent, Instant::now());
        });
        let job = named(&spans, "chat");
        assert_eq!(attribute(job, "lg.paused_ms"), Some(Value::I64(0)));
        assert!(attribute(job, "lg.active_ms").is_some());
    }

    /// A model that read and wrote the cache, and says why it missed, as
    /// the Claude adapter does.
    #[derive(Debug)]
    struct Cached;

    impl AgentModel for Cached {
        fn chat<'a>(
            &'a self,
            _: &'a ChatRequest,
        ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
            Box::pin(async {
                tracing::Span::current().record("lg.cache.miss_reason", "messages_changed");
                Ok(ChatResponse {
                    content: Vec::new(),
                    stop_reason: StopReason::EndTurn,
                    usage: TokenUsage {
                        input_tokens: 900,
                        output_tokens: 7,
                        cache_read_tokens: 600,
                        cache_write_tokens: 250,
                    },
                })
            })
        }

        fn model_id(&self) -> Option<&str> {
            Some("cached-1")
        }
    }

    #[test]
    fn a_model_call_records_its_cache_tokens_and_why_the_cache_missed() {
        let spans = spans_of(|| {
            let model = SpannedModel::wrap(Arc::new(Cached), "anthropic");
            block_on(model.chat(&request())).unwrap();
        });
        let call = named(&spans, "chat cached-1");
        assert_eq!(
            attribute(call, "gen_ai.usage.cache_read.input_tokens"),
            Some(Value::I64(600))
        );
        assert_eq!(
            attribute(call, "gen_ai.usage.cache_creation.input_tokens"),
            Some(Value::I64(250))
        );
        assert_eq!(
            attribute(call, "lg.cache.miss_reason"),
            Some(Value::from("messages_changed"))
        );
        // A call that says nothing of the cache records no reason.
        let spans = spans_of(|| {
            let model = SpannedModel::wrap(Arc::new(Fixed), "anthropic");
            block_on(model.chat(&request())).unwrap();
        });
        assert_eq!(
            attribute(named(&spans, "chat fixed-1"), "lg.cache.miss_reason"),
            None
        );
    }

    /// Serves `body` once as the answer of a Messages API call, from a
    /// thread of its own. Returns the endpoint.
    #[cfg(feature = "claude")]
    fn serve_once(body: &serde_json::Value) -> String {
        use std::io::{Read as _, Write as _};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}/v1/messages", listener.local_addr().unwrap());
        let text = body.to_string();
        std::thread::spawn(move || {
            let Ok((mut socket, _)) = listener.accept() else {
                return;
            };
            let mut bytes = Vec::new();
            let mut chunk = [0_u8; 8192];
            // Read the head, then the body of its length.
            loop {
                let Ok(n) = socket.read(&mut chunk) else {
                    return;
                };
                if n == 0 {
                    return;
                }
                bytes.extend_from_slice(&chunk[..n]);
                let Some(at) = bytes.windows(4).position(|w| w == b"\r\n\r\n") else {
                    continue;
                };
                let head = String::from_utf8_lossy(&bytes[..at]).to_ascii_lowercase();
                let length: usize = head
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length:"))
                    .and_then(|v| v.trim().parse().ok())
                    .unwrap_or(0);
                if bytes.len() >= at + 4 + length {
                    break;
                }
            }
            let reply = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}",
                text.len()
            );
            let _ = socket.write_all(reply.as_bytes());
        });
        endpoint
    }

    #[cfg(feature = "claude")]
    #[test]
    fn a_claude_call_records_why_the_cache_missed_on_its_span() {
        let endpoint = serve_once(&serde_json::json!({
            "type": "message",
            "id": "msg_1",
            "model": "claude-opus-5-5",
            "role": "assistant",
            "content": [{"type": "text", "text": "hi"}],
            "stop_reason": "end_turn",
            "usage": {"input_tokens": 10, "output_tokens": 2,
                      "cache_read_input_tokens": 300, "cache_creation_input_tokens": 40},
            "diagnostics": {"cache_miss_reason":
                {"type": "system_changed", "cache_missed_input_tokens": 340}},
        }));
        let spans = spans_of(|| {
            let claude = littleguy_models::ClaudeModel::new("sk-test").endpoint(endpoint);
            let model = SpannedModel::wrap(Arc::new(claude), "anthropic");
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(model.chat(&request())).unwrap();
        });
        let call = spans
            .iter()
            .find(|span| span.name.starts_with("chat claude-opus-5-5"))
            .unwrap_or_else(|| panic!("no chat span in {spans:?}"));
        assert_eq!(
            attribute(call, "lg.cache.miss_reason"),
            Some(Value::from("system_changed"))
        );
        assert_eq!(
            attribute(call, "gen_ai.usage.cache_read.input_tokens"),
            Some(Value::I64(300))
        );
    }

    #[test]
    fn a_failed_tool_call_is_an_error_span() {
        let spans = spans_of(|| {
            let tool = SpannedTool::wrap(Arc::new(Broken));
            let ctx = ToolContext::new(RunId::new("r-1"), String::from("c-1"));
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

    #[cfg(feature = "mcp")]
    #[test]
    fn a_failed_mcp_call_says_whose_fault_it_is() {
        use littleguy_core::{McpServer, McpTransport};
        use littleguy_tools::testing;

        let kinds = std::sync::Mutex::new(Vec::new());
        let spans = spans_of(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    let server = testing::serve_http(None).await.unwrap();
                    let config = McpServer {
                        id: String::from("web"),
                        transport: McpTransport::Http {
                            url: server.url.clone(),
                            bearer_env: None,
                        },
                        labels: Vec::new(),
                        effect: autumn_harvest_agent::ToolEffect::Write,
                        tools: None,
                        timeout_secs: 5,
                    };
                    let vars: littleguy_tools::mcp::Vars = Arc::new(|_: &str| None);
                    let found = littleguy_tools::mcp::connect(&[config], &vars).await;
                    let ctx = ToolContext::new(RunId::new("r-1"), String::from("c-1"));
                    for name in ["web__wrong", "web__echo", "web__fail"] {
                        let tool = found.tools.iter().find(|t| t.name() == name).unwrap();
                        let tool = SpannedTool::wrap(Arc::clone(tool));
                        let error = tool.execute(serde_json::json!({}), &ctx).await.unwrap_err();
                        kinds.lock().unwrap().push(error.kind());
                    }
                });
        });
        for (name, fault) in [
            // The server marks its answer.
            ("web__wrong", Some("agent")),
            // The call leaves out an argument.
            ("web__echo", Some("agent")),
            ("web__fail", None),
        ] {
            let call = named(&spans, &format!("execute_tool {name}"));
            let fault = fault.map(Value::from);
            assert_eq!(attribute(call, "lg.tool.fault"), fault, "{name}");
        }
        // The mark of a server changes no kind, so the engine still holds a
        // write whose outcome is unknown.
        assert_eq!(*kinds.lock().unwrap(), [ErrorKind::Tool; 3]);
    }

    #[cfg(feature = "web")]
    #[test]
    fn a_page_that_does_not_answer_is_no_fault_of_the_agent() {
        let spans = spans_of(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    let local = std::net::IpAddr::from([127, 0, 0, 1]);
                    let tool = SpannedTool::wrap(Arc::new(
                        littleguy_tools::FetchTool::new(1_000).allow(local),
                    ));
                    // Nothing listens there once the listener is gone.
                    let port = std::net::TcpListener::bind((local, 0))
                        .unwrap()
                        .local_addr()
                        .unwrap()
                        .port();
                    for (id, url) in [
                        ("down", format!("http://127.0.0.1:{port}/")),
                        ("bad", String::from("no url")),
                    ] {
                        let ctx = ToolContext::new(RunId::new("r-1"), id.to_owned());
                        tool.execute(serde_json::json!({"url": url}), &ctx)
                            .await
                            .unwrap_err();
                    }
                });
        });
        let fault = |id: &str| {
            let call = spans
                .iter()
                .find(|s| attribute(s, "gen_ai.tool.call.id") == Some(Value::from(id.to_owned())))
                .unwrap();
            attribute(call, "lg.tool.fault")
        };
        assert_eq!(fault("down"), Some(Value::from("service")));
        assert_eq!(fault("bad"), None);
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
        let var = |name: &str| (name == "ZERG_MCP_TOKEN").then(|| String::from("zmcp.mark.abc"));
        let plan = plan(&config, "mark", false, var).unwrap();
        assert_eq!(
            plan.headers.get("authorization").map(String::as_str),
            Some("Bearer zmcp.mark.abc")
        );
        assert!(plan.resource.contains(&("lg.owner", String::from("mark"))));
        assert!(
            plan.resource
                .contains(&("service.name", String::from("littleguy")))
        );
        // A trial says so, and the daemon never does.
        let trial = ("lg.trial", String::from("true"));
        assert!(!plan.resource.contains(&trial));
        let of_trial = super::super::otel::plan(&config, "mark", true, var).unwrap();
        assert!(of_trial.resource.contains(&trial));
        let error = super::super::otel::plan(&config, "mark", false, |_| None)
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
