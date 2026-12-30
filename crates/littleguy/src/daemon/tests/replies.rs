//! Camel reply routes, end to end on the daemon (ADR 0054).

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
        to: Vec::new(),
        tool: None,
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
        Self::start_asking(db, config, daemon, Jobs::asker).await
    }

    /// A daemon whose camel routes send each ask through `asker`.
    async fn start_asking(
        db: &Path,
        config: &Config,
        daemon: Daemon,
        asker: impl FnOnce(&Jobs) -> crate::camel::Asker,
    ) -> Self {
        let (handle, jobs) = jobs(UID);
        let camel = Camel::start(daemon.camel_mapper(config), db, asker(&jobs))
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

/// An asker that holds the reply of each ask open until the daemon answers.
/// The daemon takes an ask only between its jobs and ticks. Under load a
/// tick can outlast the timeout of the caller, and the daemon then drops
/// the ask of a caller that left without its op (`Daemon::ask`). This asker
/// takes that race out: the op of each ask runs. Each answer of the daemon
/// also goes to `answered`, and then to the caller if it still waits.
fn holding_asker(
    jobs: &Jobs,
    answered: mpsc::UnboundedSender<Result<String, String>>,
) -> crate::camel::Asker {
    let queue = jobs.tx.downgrade();
    crate::camel::Asker::new(move |ask: crate::camel::Ask| {
        let queue = queue.clone();
        let answered = answered.clone();
        Box::pin(async move {
            let Some(tx) = queue.upgrade() else {
                return false;
            };
            let (reply, answer) = oneshot::channel();
            let caller = ask.reply;
            let held = crate::camel::Ask {
                inbound: ask.inbound,
                actions: ask.actions,
                reply,
            };
            if tx.send(Sent::from(Job::Ask(held))).await.is_err() {
                return false;
            }
            tokio::spawn(async move {
                let answer = answer
                    .await
                    .unwrap_or_else(|_| Err(String::from("the daemon dropped the ask")));
                let _ = answered.send(answer.clone());
                let _ = caller.send(answer);
            });
            true
        })
    })
}

/// The caller of a slow op gets the timeout of its route. The op runs on,
/// the store keeps its reply, and a redelivery gets that reply with no
/// second op. The caller of the redelivery has the same short timeout, so
/// the test reads the answer of the daemon, not the body of the exchange.
/// `a_redelivered_exchange_gets_the_same_reply_also_after_a_restart` reads
/// the body of a redelivery.
#[tokio::test(flavor = "multi_thread")]
async fn a_reply_route_fails_after_its_timeout_and_keeps_the_late_reply() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lg.db");
    let config = ask_config(None, read_only(1));
    let model = Arc::new(Slow {
        pause: Duration::from_millis(2_500),
        inner: OfflineModel::new(),
    });
    let daemon = Daemon::open(
        &db,
        &config,
        Arc::clone(&model) as Arc<dyn AgentModel>,
        UID,
        false,
    )
    .unwrap();
    let (answered, mut answers) = mpsc::unbounded_channel();
    let serving =
        Serving::start_asking(&db, &config, daemon, |jobs| holding_asker(jobs, answered)).await;
    let said = "littleguy (offline): you said 'slow'";
    let late = call(&serving.producer, "q-1", "slow").await;
    assert!(
        late.as_ref()
            .is_err_and(|error| error.contains("no answer within 1 s")),
        "{late:?}"
    );
    // The op runs on after the caller left, and the store keeps its reply.
    assert_eq!(answers.recv().await.unwrap().as_deref(), Ok(said));
    let stores = crate::memory::open(&db, None).unwrap();
    assert!(stores.camel_reply("camel:ask:q-1").unwrap().is_some());
    // A redelivery gets the kept reply, and the model runs no second op.
    let _ = call(&serving.producer, "q-1", "slow").await;
    assert_eq!(answers.recv().await.unwrap().as_deref(), Ok(said));
    assert_eq!(model.inner.calls(), 1, "a redelivery runs no op");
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
        .with_config_file(file.clone(), None);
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

/// A reload that stops a reply route fails its waiting exchange at once.
/// The job loop does not wait for it, and its op never runs.
#[tokio::test(flavor = "multi_thread")]
async fn a_reload_fails_a_waiting_exchange_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lg.db");
    let file = dir.path().join("lg.toml");
    let routed = |prompt: &str| {
        format!(
            "owner = \"mark\"\n[[camel.route]]\nid = \"{ROUTE}\"\nfrom = \"direct:{ROUTE}\"\n\
             prompt = \"{prompt}\"\nreply = {{ timeout_secs = 120 }}\n"
        )
    };
    std::fs::write(&file, routed("One.")).unwrap();
    let config = Config::load(&file).unwrap();
    let model = Arc::new(Slow {
        pause: Duration::from_millis(1_500),
        inner: OfflineModel::new(),
    });
    let daemon = Daemon::open(
        &db,
        &config,
        Arc::clone(&model) as Arc<dyn AgentModel>,
        UID,
        false,
    )
    .unwrap()
    .with_config_file(file.clone(), None);
    let serving = Serving::start_daemon(&db, &config, daemon).await;
    // An owner op keeps the job loop busy. The reload and then the ask
    // wait behind it.
    let busy = serving.handle.clone();
    let chat = tokio::spawn(async move { busy.ask(request("m-1", "busy")).await });
    tokio::time::sleep(Duration::from_millis(300)).await;
    std::fs::write(&file, routed("Two.")).unwrap();
    let reloads = serving.handle.clone();
    let reload = tokio::spawn(async move { reloads.ask(Request::Reload).await });
    tokio::time::sleep(Duration::from_millis(300)).await;
    let started = std::time::Instant::now();
    let waiting = call(&serving.producer, "q-1", "hi").await;
    assert!(
        waiting
            .as_ref()
            .is_err_and(|error| error.contains("the route stops")),
        "{waiting:?}"
    );
    let answer = reload.await.unwrap().unwrap();
    assert!(matches!(answer, Response::Reloaded { .. }), "{answer:?}");
    // Only a reload that waits for the exchange takes its 120 seconds. The
    // owner op and the disk of a slow CI runner take a few.
    assert!(
        started.elapsed() < Duration::from_secs(60),
        "the reload waited for the exchange: {:?}",
        started.elapsed()
    );
    chat.await.unwrap().unwrap();
    let two = call(&serving.producer, "q-2", "hi").await.unwrap();
    assert!(two.contains("Two.\n\nhi"), "{two}");
    assert_eq!(
        model.inner.calls(),
        2,
        "the op of the failed exchange never ran"
    );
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

/// The daemon runs no op for an ask whose caller left before the daemon
/// took it, and keeps no reply. A redelivery runs the op. A tick that
/// outlasts the timeout of the caller leads here.
#[tokio::test(flavor = "multi_thread")]
async fn an_ask_whose_caller_left_runs_no_op_and_a_redelivery_runs_it() {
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
    let ask = |reply| crate::camel::Ask {
        inbound: inbound("camel:ask", "camel:ask:1", "hi"),
        actions: false,
        reply,
    };
    let (reply, left) = oneshot::channel();
    drop(left);
    daemon.ask(ask(reply)).await;
    assert_eq!(model.calls(), 0, "the ask of a caller that left runs no op");
    let stores = daemon.kit.stores().unwrap();
    assert_eq!(stores.camel_reply("camel:ask:1").unwrap(), None);
    let (reply, answer) = oneshot::channel();
    daemon.ask(ask(reply)).await;
    assert_eq!(
        answer.await.unwrap().as_deref(),
        Ok("littleguy (offline): you said 'hi'")
    );
    assert_eq!(model.calls(), 1, "a redelivery runs the op");
}

#[cfg(feature = "followups")]
#[tokio::test(flavor = "multi_thread")]
async fn a_reply_route_is_no_person() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lg.db");
    let config = ask_config(None, read_only(30));
    let mut daemon = Daemon::open(&db, &config, Arc::new(OfflineModel::new()), UID, false).unwrap();
    let stores = daemon.kit.stores().unwrap();
    let said = daemon
        .camel_reply(&inbound("camel:ask", "camel:ask:1", "hi"), false)
        .await
        .unwrap();
    assert!(said.is_ok(), "{said:?}");
    assert_eq!(
        stores.person_mark().unwrap(),
        None,
        "a route does not start a new chain of wakes"
    );
    daemon.handle_request(UID, request("m-1", "hello")).await;
    assert!(stores.person_mark().unwrap().is_some(), "the owner does");
}

/// A failure after the op loses the reply. A redelivery finds the answer
/// of its own run, while that run is the last run.
#[tokio::test(flavor = "multi_thread")]
async fn a_redelivery_after_a_lost_reply_gets_its_own_answer_or_none() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lg.db");
    let config = ask_config(None, read_only(30));
    let model = Arc::new(Counting::default());
    let mut daemon = Daemon::open(
        &db,
        &config,
        Arc::clone(&model) as Arc<dyn AgentModel>,
        UID,
        false,
    )
    .unwrap();
    daemon.handle_request(UID, request("m-0", "start")).await;
    // The op runs, and its reply is not kept.
    let lost = inbound("camel:ask", "camel:ask:1", "same");
    daemon.handle(&lost, "").await.unwrap();
    assert!(daemon.kit.untrusted.seen(), "camel text is outside text");
    let again = daemon.camel_reply(&lost, false).await.unwrap();
    assert_eq!(again.as_deref(), Ok("answer 2"));
    assert_eq!(model.calls.load(std::sync::atomic::Ordering::SeqCst), 2);
    // A later op with the same text hides the answer of an earlier one.
    let hidden = inbound("camel:ask", "camel:ask:2", "same");
    daemon.handle(&hidden, "").await.unwrap();
    daemon.handle_request(UID, request("m-3", "same")).await;
    let gone = daemon.camel_reply(&hidden, false).await.unwrap();
    assert!(
        gone.as_ref()
            .is_err_and(|why| why.contains("answer is gone")),
        "{gone:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_paused_assistant_runs_no_reply_op_and_keeps_nothing() {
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
    daemon.handle_request(UID, request("m-0", "start")).await;
    let id = daemon.routing.assistant().clone();
    let pause = AgentOp::Control(Control::Pause { reason: None });
    sqlite::send(&mut daemon.rt, &id, &pause, Some("pause-1")).unwrap();
    sqlite::drive(&mut daemon.rt, &id).await.unwrap();
    let said = daemon
        .camel_reply(&inbound("camel:ask", "camel:ask:1", "hi"), false)
        .await
        .unwrap();
    assert!(
        said.as_ref().is_err_and(|why| why.contains("again later")),
        "{said:?}"
    );
    assert_eq!(model.calls(), 1, "only the owner op ran");
    let stores = daemon.kit.stores().unwrap();
    assert_eq!(stores.camel_reply("camel:ask:1").unwrap(), None);
    assert_eq!(stores.held_camel_runs(10).unwrap(), Vec::<String>::new());
}

/// A start holds the stored runs again, also with no reply route in the
/// config: an op may still run in a held run.
#[tokio::test(flavor = "multi_thread")]
async fn a_start_holds_the_runs_of_a_crash_again() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lg.db");
    let daemon = Daemon::open(&db, &config(), Arc::new(OfflineModel::new()), UID, false).unwrap();
    daemon
        .kit
        .stores
        .as_ref()
        .map_or_else(|| crate::memory::open(&db, None).unwrap(), Arc::clone)
        .record_camel_run("camel:ask:9", "life:s7", true, 1)
        .unwrap();
    drop(daemon);
    let daemon = Daemon::open(&db, &config(), Arc::new(OfflineModel::new()), UID, false).unwrap();
    assert!(daemon.kit.presence.held.holds("life:s7"));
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

    /// A redelivery whose op ran already runs no op, so it holds no run.
    /// The next op of the owner may act.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_redelivery_with_no_op_holds_no_run() {
        let dir = tempfile::tempdir().unwrap();
        let (mut daemon, web) = open_acting(&dir.path().join("lg.db"), false).await;
        daemon.handle_request(UID, request("m-0", "start")).await;
        let lost = inbound("camel:ask", "camel:ask:1", "hi");
        daemon.handle(&lost, "").await.unwrap();
        let again = daemon.camel_reply(&lost, false).await.unwrap();
        assert!(again.is_ok(), "{again:?}");
        let stores = daemon.kit.stores().unwrap();
        assert_eq!(stores.held_camel_runs(10).unwrap(), Vec::<String>::new());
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
}
