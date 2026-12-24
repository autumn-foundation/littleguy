//! Camel routes that call a provider through San Mateo, end to end on the
//! daemon (ADR 0055).

use littleguy_core::{CamelRoute, CamelTool};
use san_mateo::MemoryTransport;
use san_mateo::transport::HttpResponse;

use super::*;
use crate::oauth::tests::{import, section, start};

/// The base URL of the `acme` provider of the test catalog.
const ACME: &str = "https://api.acme.example.com";

fn tool_route(id: &str, step: &str, read_only: bool) -> CamelRoute {
    CamelRoute {
        id: id.to_owned(),
        from: format!("direct:{id}"),
        to: vec![step.to_owned()],
        prompt: None,
        reply: None,
        tool: Some(CamelTool {
            description: format!("The {id} route."),
            timeout_secs: 10,
            read_only,
        }),
    }
}

fn routes_config(routes: Vec<CamelRoute>) -> Config {
    let mut config = config();
    config.tools = littleguy_core::ToolsConfig {
        web_fetch: false,
        web_search: false,
        files: false,
        runs: false,
        plans: false,
        ..littleguy_core::ToolsConfig::default()
    };
    config.san_mateo = Some(section("acme", None));
    config.camel = routes;
    config
}

/// A daemon on San Mateo with the connection of the owner, and its camel
/// routes.
async fn open_with_routes(
    dir: &Path,
    config: &Config,
    fake: &MemoryTransport,
    model: Arc<dyn AgentModel>,
) -> (Daemon, Camel, Jobs) {
    let db = dir.join("lg.db");
    let connections = start(&db, config.san_mateo.as_ref().unwrap(), fake)
        .await
        .unwrap();
    import(&connections, "acme", "at-acme", "mark").await;
    let extras = Extras {
        camel: crate::camel::Links {
            san_mateo: Some(connections.camel_steps()),
            ..crate::camel::Links::default()
        },
        ..Extras::default()
    };
    let daemon = Daemon::open_with(&db, config, model, UID, false, extras)
        .unwrap()
        .with_connections(connections);
    let jobs = jobs(UID).1;
    let camel = Camel::start(daemon.camel_mapper(config), &db, jobs.asker())
        .await
        .unwrap();
    (daemon, camel, jobs)
}

async fn close(mut daemon: Daemon, camel: Camel) {
    camel.stop().await;
    if let Some(connections) = daemon.connections.take() {
        connections.stop().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_read_route_runs_at_once_and_a_send_route_waits_then_goes_out_once() {
    let dir = tempfile::tempdir().unwrap();
    let fake = MemoryTransport::new();
    let items = format!("{ACME}/v1/items");
    fake.reply(
        "GET",
        &items,
        HttpResponse::json(200, &serde_json::json!({"items": ["tea"]})),
    );
    fake.reply(
        "POST",
        &items,
        HttpResponse::json(201, &serde_json::json!({"id": "i1"})),
    );
    let config = routes_config(vec![
        tool_route("items", "san-mateo:acme?path=/v1/items", true),
        tool_route("add", "san-mateo:acme?path=/v1/items&method=POST", false),
    ]);
    let model = Arc::new(MemoryModel::default());
    let (mut daemon, camel, _jobs) = open_with_routes(dir.path(), &config, &fake, model).await;

    let read = daemon
        .handle_request(UID, request("r-1", r#"use call_route {"route":"items"}"#))
        .await;
    let text = reply_text(&read);
    assert!(
        text.contains(r#""items":["tea"]"#),
        "the read reaches the model"
    );
    assert!(
        text.contains(r#""status":200"#),
        "the status reaches the model"
    );
    let gets = fake.requests_to(&items);
    assert_eq!(gets.len(), 1);
    assert_eq!(
        gets[0].header_value("authorization"),
        Some("Bearer at-acme")
    );

    let send = r#"use send_route {"route":"add","body":{"name":"tea"}}"#;
    let waiting = daemon.handle_request(UID, request("r-2", send)).await;
    let Response::Waiting { approval: id, .. } = waiting else {
        panic!("the send does not wait");
    };
    let posts = || {
        fake.requests_to(&items)
            .into_iter()
            .filter(|r| r.method == "POST")
            .collect::<Vec<_>>()
    };
    assert!(posts().is_empty(), "the call went out before approval");
    let answer = daemon.handle_request(UID, Request::Approve { id }).await;
    assert!(
        reply_text(&answer).contains(r#""id":"i1""#),
        "the approved send answers"
    );
    let posted = posts();
    assert_eq!(posted.len(), 1, "one approval sends one call");
    assert_eq!(posted[0].body, br#"{"name":"tea"}"#);
    assert!(
        posted[0]
            .header_value("idempotency-key")
            .is_some_and(|key| key.starts_with("ah1f-")),
        "the send carries the call key of the engine"
    );
    close(daemon, camel).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_route_call_fails_with_a_reason_for_the_model() {
    let dir = tempfile::tempdir().unwrap();
    let fake = MemoryTransport::new();
    // No reply is scripted, so the fake answers 404.
    let config = routes_config(vec![tool_route(
        "items",
        "san-mateo:acme?path=/v1/missing",
        true,
    )]);
    let model = Arc::new(MemoryModel::default());
    let (mut daemon, camel, _jobs) = open_with_routes(dir.path(), &config, &fake, model).await;
    let failed = daemon
        .handle_request(UID, request("f-1", r#"use call_route {"route":"items"}"#))
        .await;
    let text = reply_text(&failed);
    assert!(
        text.starts_with("error:") && text.contains("404"),
        "the model reads the status of the failure"
    );
    close(daemon, camel).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_route_without_a_connection_names_the_connect_command() {
    let dir = tempfile::tempdir().unwrap();
    let fake = MemoryTransport::new();
    let config = routes_config(vec![tool_route(
        "items",
        "san-mateo:acme?path=/v1/items",
        true,
    )]);
    let db = dir.path().join("lg.db");
    let connections = start(&db, config.san_mateo.as_ref().unwrap(), &fake)
        .await
        .unwrap();
    let extras = Extras {
        camel: crate::camel::Links {
            san_mateo: Some(connections.camel_steps()),
            ..crate::camel::Links::default()
        },
        ..Extras::default()
    };
    let mut daemon = Daemon::open_with(
        &db,
        &config,
        Arc::new(MemoryModel::default()),
        UID,
        false,
        extras,
    )
    .unwrap()
    .with_connections(connections);
    let jobs = jobs(UID).1;
    let camel = Camel::start(daemon.camel_mapper(&config), &db, jobs.asker())
        .await
        .unwrap();
    let failed = daemon
        .handle_request(UID, request("n-1", r#"use call_route {"route":"items"}"#))
        .await;
    assert!(
        reply_text(&failed).contains("lg connect acme"),
        "the model reads how to connect"
    );
    // A connection made after the start works at once.
    let items = format!("{ACME}/v1/items");
    fake.reply(
        "GET",
        &items,
        HttpResponse::json(200, &serde_json::json!([])),
    );
    import(
        daemon.connections.as_ref().unwrap(),
        "acme",
        "at-acme",
        "mark",
    )
    .await;
    let read = daemon
        .handle_request(UID, request("n-2", r#"use call_route {"route":"items"}"#))
        .await;
    assert!(
        reply_text(&read).contains(r#""status":200"#),
        "a new connection works at once"
    );
    close(daemon, camel).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_step_outside_san_mateo_fails_the_start() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lg.db");
    let mut config = routes_config(vec![tool_route(
        "items",
        "san-mateo:acme?path=/v1/items",
        true,
    )]);
    config.san_mateo = None;
    let daemon = Daemon::open(&db, &config, Arc::new(OfflineModel::new()), UID, false).unwrap();
    let jobs = jobs(UID).1;
    let error = Camel::start(daemon.camel_mapper(&config), &db, jobs.asker())
        .await
        .unwrap_err();
    assert!(format!("{error:#}").contains("[san_mateo]"), "{error:#}");
    // A step on an integration that San Mateo does not have fails too.
    let fake = MemoryTransport::new();
    let other = routes_config(vec![tool_route("x", "san-mateo:other?path=/x", true)]);
    let connections = start(&db, other.san_mateo.as_ref().unwrap(), &fake)
        .await
        .unwrap();
    let extras = Extras {
        camel: crate::camel::Links {
            san_mateo: Some(connections.camel_steps()),
            ..crate::camel::Links::default()
        },
        ..Extras::default()
    };
    drop(daemon);
    let daemon = Daemon::open_with(
        &db,
        &other,
        Arc::new(OfflineModel::new()),
        UID,
        false,
        extras,
    )
    .unwrap();
    let error = Camel::start(daemon.camel_mapper(&other), &db, jobs.asker())
        .await
        .unwrap_err();
    assert!(
        format!("{error:#}").contains("not an integration of [san_mateo]"),
        "{error:#}"
    );
    connections.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_timer_route_feeds_each_new_answer_once() {
    let dir = tempfile::tempdir().unwrap();
    let fake = MemoryTransport::new();
    let news = format!("{ACME}/v1/news");
    fake.reply(
        "GET",
        &news,
        HttpResponse::json(200, &serde_json::json!({"news": "tea"})),
    );
    let config = routes_config(vec![CamelRoute {
        id: String::from("news"),
        from: String::from("timer:news?period=100"),
        to: vec![String::from("san-mateo:acme?path=/v1/news")],
        prompt: Some(String::from("News arrived.")),
        reply: None,
        tool: None,
    }]);
    let model = Arc::new(OfflineModel::new());
    let (daemon, camel, jobs) = open_with_routes(
        dir.path(),
        &config,
        &fake,
        Arc::clone(&model) as Arc<dyn AgentModel>,
    )
    .await;
    let listener = bind(&dir.path().join("lg.sock")).await.unwrap();
    let (stop_tx, stop_rx) = oneshot::channel::<()>();
    let fake_watch = &fake;
    let watch = async {
        // Many polls see the same answer. Then the answer changes.
        for _ in 0..150 {
            if fake_watch.requests_to(&news).len() >= 5 && model.calls() >= 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let first = model.calls();
        fake_watch.reply(
            "GET",
            &news,
            HttpResponse::json(200, &serde_json::json!({"news": "milk"})),
        );
        for _ in 0..150 {
            if model.calls() > first {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let seen = fake_watch.requests_to(&news).len();
        for _ in 0..50 {
            if fake_watch.requests_to(&news).len() >= seen + 5 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        stop_tx.send(()).unwrap();
        first
    };
    let mut daemon = daemon;
    let connections = daemon.connections.take();
    let (served, first) = tokio::join!(
        run(
            daemon,
            listener,
            Links::default(),
            Some(camel),
            jobs,
            async {
                let _ = stop_rx.await;
            }
        ),
        watch
    );
    served.unwrap();
    if let Some(connections) = connections {
        connections.stop().await;
    }
    assert_eq!(first, 1, "the same answer runs one op");
    assert_eq!(model.calls(), 2, "a new answer runs one more op");
    let daemon = open(&dir.path().join("lg.db"), Arc::new(OfflineModel::new()));
    let state = daemon.state().await.unwrap().unwrap();
    assert_eq!(
        state.last_answer.as_deref(),
        Some(
            r#"littleguy (offline): you said 'News arrived.

{"news":"milk"}'"#
        )
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reload_adds_and_removes_tool_routes() {
    let dir = tempfile::tempdir().unwrap();
    let fake = MemoryTransport::new();
    let items = tool_route("items", "san-mateo:acme?path=/v1/items", true);
    let config = routes_config(vec![items.clone()]);
    let model = Arc::new(MemoryModel::default());
    let (daemon, mut camel, _jobs) = open_with_routes(dir.path(), &config, &fake, model).await;
    let calls = daemon.kit.camel.calls.clone();
    assert_eq!(calls.ids(), ["items"]);
    let add = tool_route("add", "san-mateo:acme?path=/v1/items&method=POST", false);
    let next = routes_config(vec![add]);
    camel.reload(daemon.camel_mapper(&next)).await.unwrap();
    assert_eq!(
        calls.ids(),
        ["add"],
        "the gone route stops, the new one runs"
    );
    camel.reload(daemon.camel_mapper(&config)).await.unwrap();
    assert_eq!(calls.ids(), ["items"]);
    let mut bare = config.clone();
    bare.san_mateo = None;
    let mut mapper = daemon.camel_mapper(&bare);
    mapper.links.san_mateo = None;
    let refused = camel.reload(mapper).await.unwrap_err();
    assert!(
        format!("{refused:#}").contains("[san_mateo]"),
        "{refused:#}"
    );
    assert_eq!(calls.ids(), ["items"], "a refused reload changes nothing");
    close(daemon, camel).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_post_step_of_a_timer_route_sends_an_idempotency_key() {
    // San Mateo 0.2 sends a POST again only with a key. Each fire of the
    // timer is one message, so each POST gets its own key. Each step of a
    // route makes its own key too.
    let dir = tempfile::tempdir().unwrap();
    let fake = MemoryTransport::new();
    let ping = format!("{ACME}/v1/ping");
    let second_url = format!("{ACME}/v1/pong");
    for url in [&ping, &second_url] {
        fake.reply(
            "POST",
            url,
            HttpResponse::json(200, &serde_json::json!({"ok": true})),
        );
    }
    let config = routes_config(vec![CamelRoute {
        id: String::from("ping"),
        from: String::from("timer:ping?period=100"),
        to: vec![
            String::from("san-mateo:acme?path=/v1/ping&method=POST"),
            String::from("san-mateo:acme?path=/v1/pong&method=POST"),
        ],
        prompt: None,
        reply: None,
        tool: None,
    }]);
    let model = Arc::new(OfflineModel::new());
    let (daemon, camel, jobs) = open_with_routes(
        dir.path(),
        &config,
        &fake,
        Arc::clone(&model) as Arc<dyn AgentModel>,
    )
    .await;
    let listener = bind(&dir.path().join("lg.sock")).await.unwrap();
    let (stop_tx, stop_rx) = oneshot::channel::<()>();
    let fake_watch = &fake;
    let watch = async {
        for _ in 0..150 {
            if fake_watch.requests_to(&ping).len() >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        stop_tx.send(()).unwrap();
    };
    let mut daemon = daemon;
    let connections = daemon.connections.take();
    let (served, ()) = tokio::join!(
        run(
            daemon,
            listener,
            Links::default(),
            Some(camel),
            jobs,
            async {
                let _ = stop_rx.await;
            }
        ),
        watch
    );
    served.unwrap();
    if let Some(connections) = connections {
        connections.stop().await;
    }
    let keys_of = |url: &str| -> Vec<String> {
        fake.requests_to(url)
            .into_iter()
            .map(|request| {
                request
                    .headers
                    .into_iter()
                    .find(|(name, _)| name == "idempotency-key")
                    .map(|(_, value)| value)
                    .expect("each POST has a key")
            })
            .collect()
    };
    let keys = keys_of(&ping);
    assert!(keys.len() >= 2, "{keys:?}");
    assert!(keys.iter().all(|key| key.starts_with("lg:ping:timer:")));
    assert_ne!(keys[0], keys[1], "each fire has its own key");
    let second = keys_of(&second_url);
    assert_ne!(second.len(), 0, "the second step ran");
    assert!(
        second.iter().all(|key| !keys.contains(key)),
        "the second step makes its own key: {keys:?} {second:?}"
    );
}
