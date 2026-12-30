//! A call of a side thread that waits for an account goes on once the owner
//! connects it (ADR `a-side-thread-goes-on-after-a-connect`).

use littleguy_core::ApiConfig;
use san_mateo::transport::HttpResponse;
use san_mateo::{MemoryTransport, SanMateo};

use super::*;
use crate::oauth::tests::{import_with, section, service, start};

const ITEMS: &str = "https://api.acme.example.com/v1/items";
const GET: &str = r#"use api_get {"integration":"acme","path":"/v1/items"}"#;

/// A home of lg whose owner did not connect `acme` yet.
struct Home {
    dir: tempfile::TempDir,
    fake: MemoryTransport,
    config: Config,
}

impl Home {
    fn new() -> Self {
        let fake = MemoryTransport::new();
        let items = serde_json::json!({"items": ["tea"]});
        fake.reply("GET", ITEMS, HttpResponse::json(200, &items));
        let mut config = open_tools();
        config.san_mateo = Some(section("acme", None));
        config.api = Some(ApiConfig {
            integrations: vec![String::from("acme")],
            max_chars: None,
        });
        Self {
            dir: tempfile::tempdir().unwrap(),
            fake,
            config,
        }
    }

    /// The daemon of the main chat, and the service that keeps its
    /// connections.
    async fn open(&self, model: &Arc<Gated>) -> (Daemon, SanMateo) {
        let db = self.dir.path().join("lg.db");
        let section = self.config.san_mateo.as_ref().unwrap();
        let connections = start(&db, section, &self.fake).await.unwrap();
        let (proxy, integrations) = connections.api(&[String::from("acme")]);
        let extras = Extras {
            api: Some((
                Arc::new(proxy) as Arc<dyn littleguy_tools::api::ProviderApi>,
                integrations,
            )),
            hosts_threads: true,
            ..Extras::default()
        };
        let san = service(&connections);
        let model: Arc<dyn AgentModel> = Arc::clone(model) as _;
        let daemon = Daemon::open_with(&db, &self.config, model, UID, false, extras)
            .unwrap()
            .with_connections(connections);
        (daemon, san)
    }
}

/// The calls that reached the provider of `fake`.
fn sent(fake: &MemoryTransport) -> usize {
    fake.requests_to(ITEMS).len()
}

/// Sends `thread` a message that needs `acme`, and gives the number of the
/// request that waits.
async fn ask_for_items(handle: &Handle, thread: SubthreadId, id: &str) -> i64 {
    let answer = ask(handle, beside(thread, request(id, GET))).await;
    let Response::Waiting { approval, connect } = answer else {
        panic!("the call waits: {answer:?}");
    };
    assert!(connect.is_some(), "it waits for a connect");
    approval
}

/// The last turn of `thread`.
async fn last_turn(handle: &Handle, thread: SubthreadId) -> String {
    let answer = ask(handle, beside(thread, Request::Thread)).await;
    let Response::Thread { mut turns, .. } = answer else {
        panic!("a thread reads as the chat does: {answer:?}");
    };
    turns.pop().unwrap().text
}

/// The main chat is in a long turn the whole time, and nobody decides.
/// Each thread that waits for the account goes on.
#[tokio::test(flavor = "multi_thread")]
async fn each_thread_goes_on_once_the_owner_connects() {
    let home = Home::new();
    let model = Arc::new(Gated::default());
    let (daemon, san) = home.open(&model).await;
    let fake = home.fake.clone();
    serving(home.dir.path(), daemon, |handle| async move {
        let main = tokio::spawn({
            let handle = handle.clone();
            async move { ask(&handle, request("c-main", "hold the main chat")).await }
        });
        let one = new_thread(&handle, "k-1").await;
        let two = new_thread(&handle, "k-2").await;
        ask_for_items(&handle, one, "c-1").await;
        let second = ask_for_items(&handle, two, "c-2").await;
        // A look with no account changes nothing.
        tokio::time::sleep(Duration::from_millis(1500)).await;
        until(&handle, one, SubthreadPhase::Waiting).await;
        until(&handle, two, SubthreadPhase::Waiting).await;
        assert_eq!(sent(&fake), 0);

        import_with(&san, "acme", "at-acme", "mark", None).await;
        until(&handle, one, SubthreadPhase::Idle).await;
        until(&handle, two, SubthreadPhase::Idle).await;
        assert_eq!(sent(&fake), 2, "each call went out once");
        assert_eq!(last_turn(&handle, one).await, "noted");

        // The request is over, and a late decision runs nothing.
        let late = ask(&handle, Request::Approve { id: second }).await;
        assert!(matches!(late, Response::Error { .. }), "{late:?}");
        assert_eq!(sent(&fake), 2);
        assert!(!main.is_finished(), "the main chat worked all the time");
        model.gate.add_permits(1);
        reply(main.await.unwrap());
    })
    .await;
}

/// The owner connects while no `lg serve` runs.
#[tokio::test(flavor = "multi_thread")]
async fn a_connect_while_the_daemon_is_down_counts_at_the_next_start() {
    let home = Home::new();
    let (daemon, san) = home.open(&Arc::default()).await;
    serving(home.dir.path(), daemon, |handle| async move {
        let one = new_thread(&handle, "k-1").await;
        ask_for_items(&handle, one, "c-1").await;
    })
    .await;
    import_with(&san, "acme", "at-acme", "mark", None).await;
    drop(san);
    let (daemon, _san) = home.open(&Arc::default()).await;
    let fake = home.fake.clone();
    serving(home.dir.path(), daemon, |handle| async move {
        let one = listed(&handle).await[0].id;
        until(&handle, one, SubthreadPhase::Idle).await;
        assert_eq!(sent(&fake), 1);
    })
    .await;
}

/// The main chat gave the job, so it gets the report at the end.
#[cfg(feature = "followups")]
#[tokio::test(flavor = "multi_thread")]
async fn a_job_of_the_main_chat_reports_after_the_connect() {
    let home = Home::new();
    let (daemon, san) = home.open(&Arc::default()).await;
    let stores = stores_of(home.dir.path());
    let fake = home.fake.clone();
    serving(home.dir.path(), daemon, |handle| async move {
        let open = json!({"action": "open", "message": GET});
        call(&handle, "c-1", "threads", &open).await;
        let thread = own_thread(&stores).id;
        until(&handle, thread, SubthreadPhase::Waiting).await;
        assert!(stores.turn_of(thread).unwrap().unwrap().owes);
        import_with(&san, "acme", "at-acme", "mark", None).await;
        reported(&stores, 1).await;
        assert_eq!(sent(&fake), 1);
        until(&handle, thread, SubthreadPhase::Idle).await;
    })
    .await;
}

/// The approver hears of the request with the name of the thread, and gets
/// the answer the same way.
#[cfg(all(feature = "thread-notices", feature = "discord"))]
#[tokio::test(flavor = "multi_thread")]
async fn the_approver_gets_the_answer_with_the_name_of_the_thread() {
    use littleguy_channels::DiscordRest;
    use littleguy_channels::testing::FakeDiscord;

    let chat = FakeDiscord::start().await.unwrap();
    let mut home = Home::new();
    home.config.approvals.approver = Some(littleguy_core::discord_sender("42").unwrap());
    let (daemon, san) = home.open(&Arc::default()).await;
    let links = Links {
        discord: Some(crate::daemon::DiscordLink {
            rest: DiscordRest::new(chat.api_base.clone(), "token"),
            token: String::from("token"),
            gateway_url: chat.gateway_url.clone(),
        }),
        ..Links::default()
    };
    serving_with(home.dir.path(), daemon, links, |handle| async move {
        assert!(chat.wait_for(60, |f| !f.identifies().is_empty()).await);
        let one = new_thread(&handle, "k-1").await;
        ask_for_items(&handle, one, "c-1").await;
        assert!(chat.wait_for(60, |f| f.sent().len() == 1).await);
        let notice = chat.sent()[0].content.clone();
        assert!(notice.starts_with("Side thread #1"), "{notice}");
        assert!(notice.contains("lg connect acme"), "{notice}");
        import_with(&san, "acme", "at-acme", "mark", None).await;
        assert!(chat.wait_for(60, |f| f.sent().len() == 2).await);
        let answer = chat.sent()[1].clone();
        assert_eq!(answer.channel_id, "dm42");
        assert!(
            answer.content.starts_with("Side thread #1"),
            "{}",
            answer.content
        );
        assert!(answer.content.ends_with(":\nnoted"), "{}", answer.content);
        until(&handle, one, SubthreadPhase::Idle).await;
    })
    .await;
}
