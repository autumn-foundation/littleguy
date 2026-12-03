//! Camel reply routes, end to end on the daemon (ADR 0052).

use camel_api::{BoxProcessor, Exchange, Message, Value};
use littleguy_core::{CamelReply, CamelRoute, ChannelId, Inbound, MessageId};
use tower::ServiceExt;

use super::*;

const ROUTE: &str = "ask";

fn reply_route(prompt: Option<&str>, reply: CamelReply) -> CamelRoute {
    CamelRoute {
        id: String::from(ROUTE),
        from: format!("direct:{ROUTE}"),
        prompt: prompt.map(ToOwned::to_owned),
        reply: Some(reply),
    }
}

fn read_only(timeout_secs: u64) -> CamelReply {
    CamelReply {
        timeout_secs,
        actions: false,
    }
}

fn ask_config(prompt: Option<&str>, reply: CamelReply) -> Config {
    let mut config = config();
    config.camel.push(reply_route(prompt, reply));
    config
}

/// The body of the exchange of `id`, or the error of the route.
async fn call(producer: &BoxProcessor, id: &str, body: &str) -> Result<String, String> {
    let mut message = Message::new(body);
    message.set_header(crate::camel::ID_HEADER, Value::from(id));
    let exchange = producer
        .clone()
        .oneshot(Exchange::new(message))
        .await
        .map_err(|error| error.to_string())?;
    Ok(exchange.input.body.as_text().unwrap_or_default().to_owned())
}

/// A daemon that serves its job loop and its camel routes.
struct Serving {
    producer: BoxProcessor,
    handle: Handle,
    stop: oneshot::Sender<()>,
    served: tokio::task::JoinHandle<Result<()>>,
}

impl Serving {
    async fn start(db: &Path, config: &Config, model: Arc<dyn AgentModel>) -> Self {
        let daemon = Daemon::open(db, config, model, UID, false).unwrap();
        Self::start_daemon(db, config, daemon).await
    }

    async fn start_daemon(db: &Path, config: &Config, daemon: Daemon) -> Self {
        let (handle, jobs) = jobs(UID);
        let camel = Camel::start(daemon.camel_mapper(config), db, jobs.asker())
            .await
            .unwrap();
        let producer = camel.producer(&format!("direct:{ROUTE}")).unwrap();
        let listener = bind(&db.parent().unwrap().join("lg.sock")).await.unwrap();
        let (stop, stopped) = oneshot::channel::<()>();
        let served = tokio::spawn(run(
            daemon,
            listener,
            Links::default(),
            Some(camel),
            jobs,
            async {
                let _ = stopped.await;
            },
        ));
        Self {
            producer,
            handle,
            stop,
            served,
        }
    }

    async fn stop(self) {
        self.stop.send(()).unwrap();
        self.served.await.unwrap().unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reply_route_returns_the_answer_as_the_body() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lg.db");
    let config = ask_config(Some("Answer the caller."), read_only(30));
    let model = Arc::new(OfflineModel::new());
    let serving = Serving::start(&db, &config, Arc::clone(&model) as Arc<dyn AgentModel>).await;
    let said = call(&serving.producer, "q-1", "what time is it").await;
    assert_eq!(
        said.as_deref(),
        Ok("littleguy (offline): you said 'Answer the caller.\n\nwhat time is it'")
    );
    assert_eq!(model.calls(), 1);
    serving.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_redelivered_exchange_gets_the_same_reply_also_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lg.db");
    let config = ask_config(None, read_only(30));
    let model = Arc::new(OfflineModel::new());
    let serving = Serving::start(&db, &config, Arc::clone(&model) as Arc<dyn AgentModel>).await;
    let first = call(&serving.producer, "q-1", "one").await.unwrap();
    let again = call(&serving.producer, "q-1", "one").await.unwrap();
    assert_eq!(first, again);
    assert_eq!(model.calls(), 1, "a redelivery runs no op");
    let other = call(&serving.producer, "q-2", "one").await.unwrap();
    assert_eq!(model.calls(), 2, "another id is another op");
    assert_eq!(other, first, "the same text gets the same answer");
    serving.stop().await;

    let later = Arc::new(OfflineModel::new());
    let serving = Serving::start(&db, &config, Arc::clone(&later) as Arc<dyn AgentModel>).await;
    let kept = call(&serving.producer, "q-1", "one").await.unwrap();
    assert_eq!(kept, first);
    assert_eq!(later.calls(), 0, "the kept reply survives a restart");
    serving.stop().await;
}

/// A model that numbers its answers, so two ops with one text get two
/// answers.
#[derive(Debug, Default)]
struct Counting {
    calls: std::sync::atomic::AtomicU64,
}

impl AgentModel for Counting {
    fn chat<'a>(
        &'a self,
        _request: &'a autumn_harvest_agent::ChatRequest,
    ) -> autumn_harvest_agent::BoxFuture<
        'a,
        Result<autumn_harvest_agent::ChatResponse, autumn_harvest_agent::AgentError>,
    > {
        let n = self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        Box::pin(std::future::ready(Ok(autumn_harvest_agent::ChatResponse {
            content: vec![autumn_harvest_agent::ContentPart::Text(format!(
                "answer {n}"
            ))],
            stop_reason: autumn_harvest_agent::StopReason::EndTurn,
            usage: autumn_harvest_agent::TokenUsage::new(1, 1),
        })))
    }
}

/// The transcript holds the newest answer to a text. A redelivery gets the
/// answer of its own op, which the store keeps.
#[tokio::test(flavor = "multi_thread")]
async fn a_redelivery_gets_its_own_answer_and_not_the_newest_one() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lg.db");
    let config = ask_config(None, read_only(30));
    let serving = Serving::start(&db, &config, Arc::new(Counting::default())).await;
    let first = call(&serving.producer, "q-1", "same").await;
    let second = call(&serving.producer, "q-2", "same").await;
    assert_eq!(first.as_deref(), Ok("answer 1"));
    assert_eq!(second.as_deref(), Ok("answer 2"));
    let again = call(&serving.producer, "q-1", "same").await;
    assert_eq!(again.as_deref(), Ok("answer 1"));
    serving.stop().await;
}

/// A model that answers after a pause.
#[derive(Debug)]
struct Slow {
    pause: Duration,
    inner: OfflineModel,
}

impl AgentModel for Slow {
    fn chat<'a>(
        &'a self,
        request: &'a autumn_harvest_agent::ChatRequest,
    ) -> autumn_harvest_agent::BoxFuture<
        'a,
        Result<autumn_harvest_agent::ChatResponse, autumn_harvest_agent::AgentError>,
    > {
        Box::pin(async move {
            tokio::time::sleep(self.pause).await;
            self.inner.chat(request).await
        })
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reply_route_fails_after_its_timeout_and_keeps_the_late_reply() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lg.db");
    let config = ask_config(None, read_only(1));
    let model = Arc::new(Slow {
        pause: Duration::from_millis(2_500),
        inner: OfflineModel::new(),
    });
    let serving = Serving::start(&db, &config, model).await;
    let late = call(&serving.producer, "q-1", "slow").await;
    assert!(
        late.as_ref()
            .is_err_and(|error| error.contains("no answer within 1 s")),
        "{late:?}"
    );
    // The op runs on. Its reply is kept, and a redelivery gets it.
    tokio::time::sleep(Duration::from_millis(2_500)).await;
    let kept = call(&serving.producer, "q-1", "slow").await;
    assert_eq!(kept.as_deref(), Ok("littleguy (offline): you said 'slow'"));
    serving.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_body_that_is_not_text_fails_the_exchange() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lg.db");
    let config = ask_config(None, read_only(30));
    let model = Arc::new(OfflineModel::new());
    let serving = Serving::start(&db, &config, Arc::clone(&model) as Arc<dyn AgentModel>).await;
    let mut message = Message::new(camel_api::Body::Bytes(vec![0xff_u8, 0xfe].into()));
    message.set_header(crate::camel::ID_HEADER, Value::from("q-1"));
    let failed = serving
        .producer
        .clone()
        .oneshot(Exchange::new(message))
        .await;
    assert!(
        failed
            .as_ref()
            .is_err_and(|error| error.to_string().contains("not UTF-8")),
        "{failed:?}"
    );
    assert_eq!(model.calls(), 0);
    serving.stop().await;
}

/// A reload changes a reply route in place, and takes one out.
#[tokio::test(flavor = "multi_thread")]
async fn a_reload_changes_a_reply_route_in_place() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lg.db");
    let file = dir.path().join("lg.toml");
    let routed = |prompt: &str| {
        format!(
            "owner = \"mark\"\n[[camel.route]]\nid = \"{ROUTE}\"\nfrom = \"direct:{ROUTE}\"\n\
             prompt = \"{prompt}\"\nreply = {{ timeout_secs = 30 }}\n"
        )
    };
    std::fs::write(&file, routed("One.")).unwrap();
    let config = Config::load(&file).unwrap();
    let daemon = Daemon::open(&db, &config, Arc::new(OfflineModel::new()), UID, false)
        .unwrap()
        .with_config_file(file.clone());
    let serving = Serving::start_daemon(&db, &config, daemon).await;
    let one = call(&serving.producer, "q-1", "hi").await.unwrap();
    assert!(one.contains("One.\n\nhi"), "{one}");

    std::fs::write(&file, routed("Two.")).unwrap();
    let answer = serving.handle.ask(Request::Reload).await.unwrap();
    assert!(matches!(answer, Response::Reloaded { .. }), "{answer:?}");
    let two = call(&serving.producer, "q-2", "hi").await.unwrap();
    assert!(two.contains("Two.\n\nhi"), "{two}");

    std::fs::write(&file, "owner = \"mark\"\n").unwrap();
    let answer = serving.handle.ask(Request::Reload).await.unwrap();
    assert!(matches!(answer, Response::Reloaded { .. }), "{answer:?}");
    let gone = call(&serving.producer, "q-3", "hi").await;
    assert!(gone.is_err(), "a removed route answered: {gone:?}");
    serving.stop().await;
}

fn inbound(sender: &str, id: &str, text: &str) -> Inbound {
    Inbound {
        channel: ChannelId::new(crate::camel::CAMEL_CHANNEL).unwrap(),
        sender: SenderId::new(sender).unwrap(),
        message_id: MessageId::new(id).unwrap(),
        text: text.to_owned(),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sender_that_no_route_names_is_dropped_and_not_kept() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lg.db");
    let config = ask_config(None, read_only(30));
    let model = Arc::new(OfflineModel::new());
    let mut daemon = Daemon::open(
        &db,
        &config,
        Arc::clone(&model) as Arc<dyn AgentModel>,
        UID,
        false,
    )
    .unwrap();
    let dropped = daemon
        .camel_reply(&inbound("camel:other", "camel:other:1", "hi"), false)
        .await
        .unwrap();
    assert!(
        dropped
            .as_ref()
            .is_err_and(|why| why.contains("camel:other")),
        "{dropped:?}"
    );
    assert_eq!(model.calls(), 0);
    let stores = daemon.kit.stores().unwrap();
    assert_eq!(stores.camel_reply("camel:other:1").unwrap(), None);
}

#[cfg(feature = "followups")]
#[tokio::test(flavor = "multi_thread")]
async fn a_reply_route_is_no_person() {
    use std::sync::atomic::Ordering;
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lg.db");
    let config = ask_config(None, read_only(30));
    let mut daemon = Daemon::open(&db, &config, Arc::new(OfflineModel::new()), UID, false).unwrap();
    let before = daemon.kit.wake_links.last_person_ms.load(Ordering::SeqCst);
    let said = daemon
        .camel_reply(&inbound("camel:ask", "camel:ask:1", "hi"), false)
        .await
        .unwrap();
    assert!(said.is_ok(), "{said:?}");
    assert_eq!(
        daemon.kit.wake_links.last_person_ms.load(Ordering::SeqCst),
        before,
        "a route does not start a new chain of wakes"
    );
    daemon.handle_request(UID, request("m-1", "hello")).await;
    assert_ne!(
        daemon.kit.wake_links.last_person_ms.load(Ordering::SeqCst),
        before,
        "the owner does"
    );
}

#[cfg(feature = "mcp")]
mod read_only {
    use std::sync::atomic::Ordering;

    use autumn_harvest_agent::ToolEffect;
    use littleguy_core::{McpServer, McpTransport};
    use littleguy_tools::mcp::Vars;
    use littleguy_tools::testing::{self, HttpServer};

    use super::*;

    /// A daemon with the MCP tool `act__count`, which writes.
    async fn open_acting(db: &Path, actions: bool) -> (Daemon, HttpServer) {
        let web = testing::serve_http(None).await.unwrap();
        let server = McpServer {
            id: String::from("act"),
            transport: McpTransport::Http {
                url: web.url.clone(),
                bearer_env: None,
            },
            labels: Vec::new(),
            effect: ToolEffect::Write,
            tools: None,
            timeout_secs: 10,
        };
        let vars: Vars = Arc::new(|_: &str| None);
        let found = littleguy_tools::mcp::connect(&[server], &vars).await;
        assert!(found.failed.is_empty(), "{:?}", found.failed);
        let extras = Extras {
            mcp: found.tools,
            ..Extras::default()
        };
        let mut config = ask_config(
            None,
            CamelReply {
                timeout_secs: 30,
                actions,
            },
        );
        config.tools = littleguy_core::ToolsConfig {
            web_fetch: false,
            web_search: false,
            files: false,
            runs: false,
            plans: false,
            ..littleguy_core::ToolsConfig::default()
        };
        let daemon = Daemon::open_with(
            db,
            &config,
            Arc::new(MemoryModel::default()),
            UID,
            false,
            extras,
        )
        .unwrap();
        (daemon, web)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_run_of_a_reply_route_may_only_read() {
        let dir = tempfile::tempdir().unwrap();
        let (mut daemon, web) = open_acting(&dir.path().join("lg.db"), false).await;
        // The first op has no run id yet: the daemon learns it.
        let first = daemon
            .camel_reply(
                &inbound("camel:ask", "camel:ask:1", "use act__count"),
                false,
            )
            .await
            .unwrap();
        assert!(first.is_ok(), "{first:?}");
        assert_eq!(web.count.load(Ordering::SeqCst), 0, "a held run wrote");
        // The next op has its run id before it starts.
        let second = daemon
            .camel_reply(
                &inbound("camel:ask", "camel:ask:2", "use act__count"),
                false,
            )
            .await
            .unwrap();
        assert!(second.is_ok(), "{second:?}");
        assert_eq!(web.count.load(Ordering::SeqCst), 0, "a held run wrote");
        let stores = daemon.kit.stores().unwrap();
        assert_eq!(
            stores.held_camel_runs(10).unwrap().len(),
            2,
            "each held run is kept for a restart"
        );
        // The owner is no route: the same call runs.
        let owner = daemon
            .handle_request(UID, request("m-1", "use act__count"))
            .await;
        assert_eq!(reply_text(&owner), "got: 1");
        assert_eq!(web.count.load(Ordering::SeqCst), 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_route_with_actions_may_act() {
        let dir = tempfile::tempdir().unwrap();
        let (mut daemon, web) = open_acting(&dir.path().join("lg.db"), true).await;
        let said = daemon
            .camel_reply(&inbound("camel:ask", "camel:ask:1", "use act__count"), true)
            .await
            .unwrap();
        assert_eq!(said.as_deref(), Ok("got: 1"));
        assert_eq!(web.count.load(Ordering::SeqCst), 1);
        let stores = daemon.kit.stores().unwrap();
        assert_eq!(stores.held_camel_runs(10).unwrap(), Vec::<String>::new());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_start_holds_the_runs_of_a_crash_again() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lg.db");
        let (daemon, _web) = open_acting(&db, false).await;
        daemon
            .kit
            .stores
            .as_ref()
            .map_or_else(|| crate::memory::open(&db, None).unwrap(), Arc::clone)
            .hold_camel_run("camel:ask:9", "life:s7", 1)
            .unwrap();
        drop(daemon);
        let (daemon, _web) = open_acting(&db, false).await;
        assert!(daemon.kit.held.holds("life:s7"));
    }
}
