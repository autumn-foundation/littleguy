use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use autumn_harvest_agent::{ErrorKind, RunId};
use rmcp::model::ContentBlock;
use rmcp::service::ServiceExt;
use serde_json::json;

use super::*;
use crate::testing::{self, TestServer};

fn ctx() -> ToolContext {
    ToolContext::new(RunId::new("run-1"), String::from("call-1"))
}

fn http(url: &str, bearer_env: Option<&str>) -> McpServer {
    McpServer {
        id: String::from("web"),
        transport: McpTransport::Http {
            url: url.to_owned(),
            bearer_env: bearer_env.map(str::to_owned),
        },
        labels: vec![String::from("untrusted_input")],
        effect: ToolEffect::Write,
        tools: None,
        timeout_secs: 5,
    }
}

fn vars(pairs: &[(&str, &str)]) -> Vars {
    let map: std::collections::BTreeMap<String, String> = pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    Arc::new(move |name: &str| map.get(name).cloned())
}

fn find<'a>(tools: &'a McpTools, name: &str) -> &'a Arc<dyn Tool> {
    tools
        .tools
        .iter()
        .find(|t| t.name() == name)
        .unwrap_or_else(|| panic!("no tool {name}"))
}

/// A connection to an in-memory [`TestServer`]. Each open starts a new
/// server and counts itself in `opens`. `servers` holds the server tasks,
/// so a test can stop them.
fn piped(
    server: McpServer,
    opens: Arc<AtomicUsize>,
    servers: Arc<std::sync::Mutex<Vec<tokio::task::JoinHandle<()>>>>,
    calls: Arc<AtomicU64>,
) -> Arc<Connection> {
    let connector: Connector = Box::new(move || {
        let opens = Arc::clone(&opens);
        let servers = Arc::clone(&servers);
        let calls = Arc::clone(&calls);
        Box::pin(async move {
            opens.fetch_add(1, Ordering::SeqCst);
            let (client_side, server_side) = tokio::io::duplex(64 * 1024);
            let task = tokio::spawn(async move {
                if let Ok(running) = TestServer::counting(calls).serve(server_side).await {
                    let _ = running.waiting().await;
                }
            });
            servers
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(task);
            ().serve(client_side)
                .await
                .map_err(|e| McpError::Handshake(e.to_string()))
        })
    });
    Connection::new(server, connector)
}

#[test]
fn tool_names_are_plain_and_bounded() {
    assert_eq!(
        tool_name("gh", "list_issues").as_deref(),
        Some("gh__list_issues")
    );
    assert_eq!(
        tool_name("gh", "issues.list v2").as_deref(),
        Some("gh__issues_list_v2")
    );
    assert_eq!(tool_name("gh", "héllo").as_deref(), Some("gh__h_llo"));
    assert_eq!(tool_name("gh", ""), None);
    let long = "x".repeat(MAX_TOOL_NAME);
    assert_eq!(tool_name("gh", &long), None);
    let fits = "x".repeat(MAX_TOOL_NAME - 4);
    assert_eq!(tool_name("gh", &fits).map(|n| n.len()), Some(MAX_TOOL_NAME));
}

#[test]
fn results_become_text() {
    let text = CallToolResult::success(vec![ContentBlock::text("a"), ContentBlock::text("b")]);
    assert_eq!(result_text(&text), "a\nb");
    let structured = CallToolResult::structured(json!({"n": 1}));
    assert_eq!(result_text(&structured), "{\"n\":1}");
    let image = CallToolResult::success(vec![ContentBlock::image("AAAA", "image/png")]);
    assert_eq!(result_text(&image), "[a image block is not shown]");
    let long = CallToolResult::success(vec![ContentBlock::text("y".repeat(100_000))]);
    assert_eq!(result_text(&long).chars().count(), 100_000);
}

#[tokio::test]
async fn an_http_server_gives_tools_with_the_config_labels() {
    let server = testing::serve_http(None).await.unwrap();
    let tools = connect(&[http(&server.url, None)], &vars(&[])).await;
    assert!(tools.failed.is_empty(), "{:?}", tools.failed);
    assert_eq!(tools.tools.len(), testing::TOOLS.len());
    let echo = find(&tools, "web__echo");
    assert_eq!(echo.effect(), ToolEffect::Write);
    assert_eq!(echo.labels(), ["untrusted_input"]);
    assert!(echo.description().starts_with("[web] "));
    assert_eq!(echo.input_schema()["required"], json!(["text"]));
    let out = echo
        .execute(json!({"text": "hello"}), &ctx())
        .await
        .unwrap();
    assert_eq!(out, json!("hello"));
    let picture = find(&tools, "web__picture")
        .execute(json!({}), &ctx())
        .await
        .unwrap();
    assert_eq!(picture, json!("a picture:\n[a image block is not shown]"));
    let structured = find(&tools, "web__structured")
        .execute(Value::Null, &ctx())
        .await
        .unwrap();
    assert_eq!(structured, json!("{\"n\":1}"));
}

#[tokio::test]
async fn a_failed_call_is_a_tool_error() {
    let server = testing::serve_http(None).await.unwrap();
    let tools = connect(&[http(&server.url, None)], &vars(&[])).await;
    let failed = find(&tools, "web__fail")
        .execute(json!({}), &ctx())
        .await
        .unwrap_err();
    assert_eq!(failed.kind(), ErrorKind::Tool);
    assert!(failed.to_string().contains("the test tool failed"));
    let refused = find(&tools, "web__echo")
        .execute(json!({}), &ctx())
        .await
        .unwrap_err();
    assert!(refused.to_string().contains("refused the call"));
    let bad = find(&tools, "web__echo")
        .execute(json!([1]), &ctx())
        .await
        .unwrap_err();
    assert!(bad.to_string().contains("JSON object"));
    assert_eq!(bad.kind(), autumn_harvest_agent::ErrorKind::Refused);
}

#[tokio::test]
async fn the_bearer_token_comes_from_its_variable() {
    let server = testing::serve_http(Some(String::from("s3cret")))
        .await
        .unwrap();
    let good = connect(
        &[http(&server.url, Some("LG_T"))],
        &vars(&[("LG_T", "s3cret")]),
    )
    .await;
    assert!(good.failed.is_empty(), "{:?}", good.failed);
    let wrong = connect(
        &[http(&server.url, Some("LG_T"))],
        &vars(&[("LG_T", "nope")]),
    )
    .await;
    assert!(matches!(
        wrong.failed.as_slice(),
        [(_, McpError::Handshake(_))]
    ));
    let none = connect(&[http(&server.url, None)], &vars(&[])).await;
    assert!(matches!(
        none.failed.as_slice(),
        [(_, McpError::Handshake(_))]
    ));
    let unset = connect(&[http(&server.url, Some("LG_T"))], &vars(&[])).await;
    match unset.failed.as_slice() {
        [(_, McpError::Bearer(name))] => assert_eq!(name, "LG_T"),
        other => panic!("{other:?}"),
    }
    // The token never shows in an error.
    assert!(!format!("{:?}", wrong.failed).contains("s3cret"));
}

/// The test server lists its tools out of name order. The tools come back
/// in name order, so a server that reorders its list keeps the prompt
/// cache of the tools at a restart.
#[tokio::test]
async fn the_tools_of_a_server_come_back_in_name_order() {
    let server = testing::serve_http(None).await.unwrap();
    let tools = connect(&[http(&server.url, None)], &vars(&[])).await;
    let names: Vec<&str> = tools.tools.iter().map(|tool| tool.name()).collect();
    let mut sorted = names.clone();
    sorted.sort_unstable();
    let mut listed = testing::TOOLS;
    listed.sort_unstable();
    assert_ne!(
        listed,
        testing::TOOLS,
        "the server lists its tools in order"
    );
    assert_eq!(names, sorted);
}

#[tokio::test]
async fn two_servers_never_share_a_tool_name() {
    let server = testing::serve_http(None).await.unwrap();
    let mut second = http(&server.url, None);
    second.tools = Some(vec![String::from("echo")]);
    let tools = connect(&[http(&server.url, None), second], &vars(&[])).await;
    assert_eq!(tools.tools.len(), testing::TOOLS.len());
    assert_eq!(tools.skipped.len(), 1);
    assert!(tools.skipped[0].contains("repeats the name web__echo"));
}

#[tokio::test]
async fn a_closed_connection_is_not_sent_again_and_the_next_call_reopens() {
    let opens = Arc::new(AtomicUsize::new(0));
    let servers = Arc::new(std::sync::Mutex::new(Vec::new()));
    let calls = Arc::new(AtomicU64::new(0));
    let mut config = http("http://127.0.0.1:1/mcp", None);
    config.id = String::from("pipe");
    let connection = piped(
        config,
        Arc::clone(&opens),
        Arc::clone(&servers),
        Arc::clone(&calls),
    );
    let (tools, _) = connection.tools(&mut BTreeSet::new()).await.unwrap();
    let count = tools.iter().find(|t| t.name() == "pipe__count").unwrap();
    assert_eq!(count.execute(json!({}), &ctx()).await.unwrap(), json!("1"));
    for task in servers.lock().unwrap().drain(..) {
        task.abort();
    }
    // The abort ends the server side. A call either sees the closed
    // connection and fails, or finds it closed first and opens a new one.
    // Each failed call must reach no server, so no call runs twice.
    let mut answered = 1;
    for _ in 0..50 {
        match count.execute(json!({}), &ctx()).await {
            Ok(out) => {
                answered += 1;
                assert_eq!(out, json!(calls.load(Ordering::SeqCst).to_string()));
                if opens.load(Ordering::SeqCst) >= 2 {
                    break;
                }
            }
            Err(error) => {
                let text = error.to_string();
                assert!(
                    text.contains("closed") || text.contains("not open"),
                    "{text}"
                );
            }
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        opens.load(Ordering::SeqCst) >= 2,
        "the connection never reopened"
    );
    assert_eq!(calls.load(Ordering::SeqCst), answered);
}

#[tokio::test(start_paused = true)]
async fn a_slow_server_times_out() {
    let connector: Connector = Box::new(|| {
        Box::pin(async {
            std::future::pending::<()>().await;
            Err(McpError::Spawn(String::from("never")))
        })
    });
    let mut config = http("http://127.0.0.1:1/mcp", None);
    config.timeout_secs = 1;
    let connection = Connection::new(config, connector);
    let listed = connection.tools(&mut BTreeSet::new()).await;
    assert!(matches!(listed, Err(McpError::Timeout(_))));
    assert!(format!("{connection:?}").contains("web"));
}

/// The raw JSON token after `"key":` in `body`, up to the next `,` or
/// `}`. The fake reads only two plain fields, so it parses no JSON.
fn raw_field<'a>(body: &'a str, key: &str) -> Option<&'a str> {
    let start = body.find(&format!("\"{key}\":"))? + key.len() + 3;
    let rest = body[start..].trim_start();
    let end = rest.find([',', '}'])?;
    Some(rest[..end].trim())
}

/// The answer of a legacy-only server, as zerg's board was before
/// 2026-12-06: it answers `server/discover` with `200` and "no method".
async fn legacy_answer(body: String) -> axum::response::Response {
    use axum::response::IntoResponse;
    let (Some(id), Some(method)) = (raw_field(&body, "id"), raw_field(&body, "method")) else {
        // A notification has no id.
        return axum::http::StatusCode::ACCEPTED.into_response();
    };
    let result = match method.trim_matches('"') {
        "initialize" => json!({
            "protocolVersion": "2025-03-26",
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "old", "version": "1"}
        }),
        "tools/list" => json!({"tools": [{
            "name": "old_echo",
            "description": "An old tool.",
            "inputSchema": {"type": "object", "properties": {}}
        }]}),
        _ => json!(null),
    };
    let tail = if result.is_null() {
        String::from(r#""error":{"code":-32601,"message":"no method"}"#)
    } else {
        format!(r#""result":{result}"#)
    };
    let answer = format!(r#"{{"jsonrpc":"2.0","id":{id},{tail}}}"#);
    ([("content-type", "application/json")], answer).into_response()
}

#[test]
fn the_fake_reads_plain_fields() {
    let body = r#"{"jsonrpc":"2.0","id":3,"method":"tools/list","params":{}}"#;
    assert_eq!(raw_field(body, "id"), Some("3"));
    assert_eq!(raw_field(body, "method"), Some("\"tools/list\""));
    assert_eq!(raw_field(body, "nope"), None);
}

#[tokio::test]
async fn a_modern_server_is_opened_at_the_newest_revision() {
    let server = testing::serve_http(None).await.unwrap();
    let transport = McpTransport::Http {
        url: server.url.clone(),
        bearer_env: None,
    };
    let client = open(&transport, &vars(&[])).await.unwrap();
    let version = client.peer_info().map(|info| info.protocol_version.clone());
    assert_eq!(version, Some(ProtocolVersion::LATEST));
    let tools = connect(&[http(&server.url, None)], &vars(&[])).await;
    assert!(tools.failed.is_empty(), "{:?}", tools.failed);
    assert_eq!(tools.tools.len(), testing::TOOLS.len());
}

#[tokio::test]
async fn a_legacy_server_that_refuses_the_probe_falls_back_to_initialize() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let app = axum::Router::new().route("/mcp", axum::routing::post(legacy_answer));
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let transport = McpTransport::Http {
        url: url.clone(),
        bearer_env: None,
    };
    let client = open(&transport, &vars(&[])).await.unwrap();
    let version = client.peer_info().map(|info| info.protocol_version.clone());
    assert_eq!(
        version.as_ref().map(ProtocolVersion::as_str),
        Some("2025-03-26")
    );
    let tools = connect(&[http(&url, None)], &vars(&[])).await;
    assert!(tools.failed.is_empty(), "{:?}", tools.failed);
    assert_eq!(tools.tools[0].name(), "web__old_echo");
}

#[test]
fn the_client_prefers_the_newest_revision_and_keeps_a_fallback() {
    let ClientLifecycleMode::Auto {
        preferred_versions,
        legacy_version,
    } = lifecycle()
    else {
        panic!("the client must probe and fall back");
    };
    assert_eq!(preferred_versions, [ProtocolVersion::LATEST]);
    assert_eq!(
        legacy_version,
        Some(ProtocolVersion::LATEST_WITH_INITIALIZE)
    );
}

#[test]
fn a_call_carries_the_trace_context_in_its_meta() {
    const PARENT: &str = "00-0af7651916cd43dd8448eb211c80319c-b7ad6b7169203331-01";
    let none = McpMeta::default();
    let plain = with_trace(CallToolRequestParams::new("echo"), &none, Vec::new());
    assert!(plain.meta.is_none());
    let traced = with_trace(
        CallToolRequestParams::new("echo"),
        &none,
        vec![
            (String::from("traceparent"), String::from(PARENT)),
            (String::from("tracestate"), String::from("lg=1")),
        ],
    );
    let meta = traced.meta.unwrap();
    assert_eq!(meta.get_traceparent(), Some(PARENT));
    assert_eq!(meta.get_tracestate(), Some("lg=1"));
    let wire = serde_json::to_value(
        CallToolRequestParams::new("echo").with_arguments(serde_json::Map::new()),
    )
    .unwrap();
    assert!(wire.get("_meta").is_none(), "{wire}");
}

/// ADR `lessons-prove-their-gain`: the fields of `--mcp-meta` ride beside
/// the trace context, and a trace name is refused before any call.
#[test]
fn a_call_carries_the_extra_meta_beside_the_trace() {
    const PARENT: &str = "00-0af7651916cd43dd8448eb211c80319c-b7ad6b7169203331-01";
    let extra = McpMeta::from_pairs(["zerg.dev/arm=signed.with"]).unwrap();
    let alone = with_trace(CallToolRequestParams::new("echo"), &extra, Vec::new());
    let meta = alone.meta.unwrap();
    assert_eq!(meta.get("zerg.dev/arm"), Some(&json!("signed.with")));
    let both = with_trace(
        CallToolRequestParams::new("echo"),
        &extra,
        vec![(String::from("traceparent"), String::from(PARENT))],
    );
    let meta = both.meta.unwrap();
    assert_eq!(meta.get_traceparent(), Some(PARENT));
    assert_eq!(meta.get("zerg.dev/arm"), Some(&json!("signed.with")));
    assert_eq!(
        McpMeta::from_pairs(["traceparent=00-x"]),
        Err(littleguy_core::mcp_meta::MetaError::Trace(String::from(
            "traceparent"
        )))
    );
}

/// ADR `lessons-prove-their-gain`: each call of a connection with meta
/// reaches the server with it.
#[tokio::test]
async fn the_server_sees_the_meta_of_each_call() {
    let server = testing::serve_http(None).await.unwrap();
    let extra = McpMeta::from_pairs(["zerg.dev/arm=signed.without"]).unwrap();
    let tools = connect_with_meta(&[http(&server.url, None)], &vars(&[]), &extra).await;
    assert!(tools.failed.is_empty(), "{:?}", tools.failed);
    let seen = find(&tools, "web__meta")
        .execute(json!({}), &ctx())
        .await
        .unwrap();
    let seen: Value = serde_json::from_str(seen.as_str().unwrap()).unwrap();
    assert_eq!(seen["zerg.dev/arm"], json!("signed.without"));
    let plain = connect(&[http(&server.url, None)], &vars(&[])).await;
    let seen = find(&plain, "web__meta")
        .execute(json!({}), &ctx())
        .await
        .unwrap();
    let seen: Value = serde_json::from_str(seen.as_str().unwrap()).unwrap();
    assert!(seen.get("zerg.dev/arm").is_none(), "{seen}");
}

/// A URL whose server takes a connection and never answers.
async fn silent() -> (String, tokio::net::TcpListener) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    (url, listener)
}

/// `known` with the list of the server at `from` as the list of `to`.
fn moved(known: &Listings, from: &McpServer, to: &McpServer) -> Listings {
    let mut other = Listings::default();
    other.put(to, known.get(from).unwrap().to_vec());
    other
}

/// ADR `a-late-mcp-server-keeps-its-tools`: ten agents of a fleet lost
/// their index tools for hours, because the index slept at their start.
#[tokio::test]
async fn a_server_that_does_not_answer_keeps_its_known_tools() {
    let none = McpMeta::default();
    let server = testing::serve_http(None).await.unwrap();
    let up = http(&server.url, None);
    let mut known = Listings::default();
    let first = connect_known(std::slice::from_ref(&up), &vars(&[]), &none, &mut known).await;
    assert!(first.failed.is_empty() && first.remembered.is_empty());

    // Port 1 refuses each connection.
    let mut down = http("http://127.0.0.1:1/mcp", None);
    down.effect = ToolEffect::ReadOnly;
    down.tools = Some(vec![String::from("echo")]);
    let mut known = moved(&known, &up, &down);
    let before = known.clone();
    let again = connect_known(std::slice::from_ref(&down), &vars(&[]), &none, &mut known).await;
    assert!(again.failed.is_empty(), "{:?}", again.failed);
    assert_eq!(again.remembered.len(), 1);
    assert_eq!(again.remembered[0].0, "web");
    assert_eq!(known, before, "a failed ask keeps the known list");
    // The config of today decides the kept tools and the effect.
    assert_eq!(again.tools.len(), 1);
    let echo = find(&again, "web__echo");
    assert_eq!(echo.effect(), ToolEffect::ReadOnly);
    assert_eq!(
        echo.input_schema(),
        find(&first, "web__echo").input_schema()
    );
    let error = echo
        .execute(json!({"text": "a"}), &ctx())
        .await
        .unwrap_err();
    assert!(error.to_string().contains("is not open"), "{error}");
    assert_eq!(error.kind(), autumn_harvest_agent::ErrorKind::Refused);
}

/// A server that initializes but never answers tools/list must not get
/// the first call of a remembered tool.
#[tokio::test(start_paused = true)]
async fn a_list_timeout_leaves_the_next_call_to_open_a_new_connection() {
    use rmcp::model::{ListToolsResult, PaginatedRequestParams};
    use rmcp::service::{RequestContext, RoleServer};

    struct Stuck;
    impl rmcp::ServerHandler for Stuck {
        fn list_tools(
            &self,
            _: Option<PaginatedRequestParams>,
            _: RequestContext<RoleServer>,
        ) -> impl Future<Output = Result<ListToolsResult, rmcp::ErrorData>> + Send + '_ {
            std::future::pending()
        }
    }

    let connection = piped(
        http("http://unused", None),
        Arc::default(),
        Arc::default(),
        Arc::default(),
    );
    let listed = connection.list().await.unwrap();
    let (client, server) = tokio::io::duplex(64 * 1024);
    let (client, server) = tokio::join!(().serve(client), Stuck.serve(server));
    let _server = server.unwrap();
    // Spend part of the refresh budget connecting to the stuck server.
    // Subsequent opens reach the healthy server instead.
    let first = std::sync::Mutex::new(Some(client.unwrap()));
    let connector: Connector = Box::new(move || {
        let next = first.lock().unwrap().take();
        if let Some(client) = next {
            return Box::pin(async move {
                tokio::time::sleep(Duration::from_millis(1500)).await;
                Ok(client)
            });
        }
        (connection.connector)()
    });
    let connection = Connection::new(http("http://unused", None), connector);
    let start = tokio::time::Instant::now();
    assert!(matches!(
        connection.list_patiently(true).await,
        Err(McpError::Timeout(REFRESH_TIMEOUT))
    ));
    assert_eq!(start.elapsed().as_secs(), 2);

    let (tools, _) = connection.named(listed, &mut BTreeSet::new());
    let echo = tools.iter().find(|t| t.name() == "web__echo").unwrap();
    assert_eq!(
        echo.execute(json!({"text": "hi"}), &ctx()).await.unwrap(),
        json!("hi")
    );
}

#[tokio::test]
async fn a_prompt_server_replaces_its_saved_list() {
    let server = testing::serve_http(None).await.unwrap();
    let up = http(&server.url, None);
    let mut known = Listings::default();
    known.put(&up, Vec::new());
    let found = connect_known(
        std::slice::from_ref(&up),
        &vars(&[]),
        &McpMeta::default(),
        &mut known,
    )
    .await;
    assert!(found.failed.is_empty() && found.remembered.is_empty());
    assert_eq!(found.tools.len(), testing::TOOLS.len());
    assert_eq!(known.get(&up).unwrap().len(), testing::TOOLS.len());
}

/// The call of a remembered tool opens the connection by itself.
#[tokio::test]
async fn a_remembered_tool_works_once_its_server_answers() {
    let none = McpMeta::default();
    let server = testing::serve_http(None).await.unwrap();
    let up = http(&server.url, None);
    let mut known = Listings::default();
    connect_known(std::slice::from_ref(&up), &vars(&[]), &none, &mut known).await;
    let connection = Connection::new(up.clone(), connector(&up, &vars(&[])));
    let (tools, _) = connection.named(known.get(&up).unwrap().to_vec(), &mut BTreeSet::new());
    let echo = tools.iter().find(|t| t.name() == "web__echo").unwrap();
    let out = echo.execute(json!({"text": "hi"}), &ctx()).await.unwrap();
    assert_eq!(out, json!("hi"));
}

#[tokio::test]
async fn a_known_list_is_not_used_at_another_address_or_without_its_token() {
    let none = McpMeta::default();
    let server = testing::serve_http(None).await.unwrap();
    let up = http(&server.url, None);
    let mut known = Listings::default();
    connect_known(std::slice::from_ref(&up), &vars(&[]), &none, &mut known).await;
    assert!(known.get(&up).is_some());

    let unset = http(&server.url, Some("LG_T"));
    let found = connect_known(&[unset], &vars(&[]), &none, &mut known).await;
    assert!(found.tools.is_empty());
    assert!(matches!(
        found.failed.as_slice(),
        [(_, McpError::Bearer(_))]
    ));

    let elsewhere = http("http://127.0.0.1:1/mcp", None);
    assert!(known.get(&elsewhere).is_none());
    let found = connect_known(&[elsewhere], &vars(&[]), &none, &mut known).await;
    assert_eq!((found.tools.len(), found.failed.len()), (0, 1));
    assert_eq!(known, Listings::default(), "a moved server leaves no list");
}

#[test]
fn a_known_list_survives_its_file_and_hides_the_address() {
    let server = http("http://127.0.0.1:1/mcp?key=s3cret", None);
    let mut known = Listings::default();
    let tool: ListedTool =
        serde_json::from_value(json!({"name": "a", "inputSchema": {"type": "object"}})).unwrap();
    known.put(&server, vec![tool]);
    let text = serde_json::to_string(&known).unwrap();
    assert!(!text.contains("s3cret"), "{text}");
    assert_eq!(serde_json::from_str::<Listings>(&text).unwrap(), known);
    let stdio = |args: &[&str]| McpServer {
        transport: McpTransport::Stdio {
            command: String::from("npx"),
            args: args.iter().map(|a| (*a).to_owned()).collect(),
            env: Vec::new(),
        },
        ..server.clone()
    };
    known.put(&stdio(&["a", "b"]), Vec::new());
    assert!(known.get(&stdio(&["a", "b"])).is_some());
    assert!(known.get(&stdio(&["ab"])).is_none());
}

/// A server with no known list gets more tries, and one with a known list
/// gets one, so it does not hold the start.
#[tokio::test(start_paused = true)]
async fn only_a_server_with_no_known_list_gets_more_tries() {
    let none = McpMeta::default();
    let (url, _listener) = silent().await;
    let server = http(&url, None);
    let attempts =
        |start: tokio::time::Instant| start.elapsed().as_secs() / CONNECT_TIMEOUT.as_secs();
    let mut known = Listings::default();
    let start = tokio::time::Instant::now();
    let found = connect_known(std::slice::from_ref(&server), &vars(&[]), &none, &mut known).await;
    assert!(matches!(
        found.failed.as_slice(),
        [(_, McpError::Timeout(_))]
    ));
    assert_eq!(attempts(start), u64::from(LIST_TRIES));

    let tool: ListedTool =
        serde_json::from_value(json!({"name": "echo", "inputSchema": {"type": "object"}})).unwrap();
    for saved in [Vec::new(), vec![tool]] {
        let count = saved.len();
        known.put(&server, saved);
        let before = known.clone();
        let start = tokio::time::Instant::now();
        let found =
            connect_known(std::slice::from_ref(&server), &vars(&[]), &none, &mut known).await;
        assert_eq!(found.remembered.len(), 1);
        assert_eq!(known, before);
        assert_eq!(found.tools.len(), count);
        for tool in &found.tools {
            assert_eq!(tool.name(), "web__echo");
        }
        assert!(start.elapsed() >= REFRESH_TIMEOUT);
        assert!(start.elapsed() < Duration::from_secs(3));
    }
}

/// The servers open at once, so two that sleep cost the time of one.
#[tokio::test(start_paused = true)]
async fn the_servers_open_at_once() {
    let none = McpMeta::default();
    let (url, _listener) = silent().await;
    let mut second = http(&url, None);
    second.id = String::from("other");
    let mut known = Listings::default();
    let start = tokio::time::Instant::now();
    let found = connect_known(&[http(&url, None), second], &vars(&[]), &none, &mut known).await;
    assert_eq!(found.failed.len(), 2);
    assert!(start.elapsed() < CONNECT_TIMEOUT * (LIST_TRIES + 1));
}
