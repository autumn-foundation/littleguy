//! Provider calls through the San Mateo grant, end to end on the daemon, in
//! the local mode and the remote mode (ADR `calls-through-a-grant`).

use littleguy_core::ApiConfig;
use san_mateo::MemoryTransport;
use san_mateo::transport::HttpResponse;

use super::*;
use crate::oauth::grant_tests::{Hosted, REMOTE, remote_section};
use crate::oauth::tests::{GOOGLE, file_holds, import, import_with, section, start};

const ITEMS: &str = "https://api.acme.example.com/v1/items";
const GET: &str = r#"use api_get {"integration":"acme","path":"/v1/items"}"#;
const SEND: &str = r#"use api_send {"integration":"acme","method":"POST","path":"/v1/items","body":{"name":"tea"}}"#;

/// One home of lg, with the network of the provider.
struct Home {
    dir: tempfile::TempDir,
    fake: MemoryTransport,
    /// The remote San Mateo, in the remote mode.
    hosted: Option<Arc<Hosted>>,
    config: Config,
}

impl Home {
    /// A home in the local mode and one in the remote mode.
    async fn each() -> [Self; 2] {
        [Self::new(false).await, Self::new(true).await]
    }

    async fn new(remote: bool) -> Self {
        let fake = MemoryTransport::new();
        for method in ["GET", "POST"] {
            fake.reply(
                method,
                ITEMS,
                HttpResponse::json(200, &serde_json::json!({"items": []})),
            );
        }
        let mut config = heartbeat_config();
        config.tools = littleguy_core::ToolsConfig {
            web_fetch: false,
            web_search: false,
            files: false,
            plans: true,
            ..littleguy_core::ToolsConfig::default()
        };
        config.san_mateo = Some(if remote {
            remote_section()
        } else {
            section("acme", None)
        });
        config.api = Some(ApiConfig {
            integrations: vec![String::from("acme")],
            max_chars: None,
        });
        let hosted = if remote {
            Some(Hosted::new(&fake).await)
        } else {
            None
        };
        Self {
            dir: tempfile::tempdir().unwrap(),
            fake,
            hosted,
            config,
        }
    }

    fn db(&self) -> std::path::PathBuf {
        self.dir.path().join("lg.db")
    }

    async fn open(&self, clock: &HandClock) -> Daemon {
        let connections = match &self.hosted {
            Some(hosted) => hosted.connections().await,
            None => start(
                &self.db(),
                self.config.san_mateo.as_ref().unwrap(),
                &self.fake,
            )
            .await
            .unwrap(),
        };
        let (proxy, integrations) = connections.api(&[String::from("acme")]);
        let extras = Extras {
            api: Some((
                Arc::new(proxy) as Arc<dyn littleguy_tools::api::ProviderApi>,
                integrations,
            )),
            ..Extras::default()
        };
        let hand = clock.clone();
        Daemon::open_with(
            &self.db(),
            &self.config,
            Arc::new(MemoryModel::default()),
            UID,
            false,
            extras,
        )
        .unwrap()
        .with_connections(connections)
        .with_clock(move || hand.now())
    }

    /// Connects `acme` where the connections live.
    async fn connect(&self, connections: &Connections) {
        if let Some(hosted) = &self.hosted {
            import_with(&hosted.san, "acme", "at-acme", "mark", None).await;
        } else {
            import(connections, "acme", "at-acme", "mark").await;
        }
    }

    fn sent(&self, method: &str) -> usize {
        let sent = self.fake.requests_to(ITEMS);
        sent.iter().filter(|r| r.method == method).count()
    }
}

async fn stop(mut daemon: Daemon) {
    if let Some(connections) = daemon.connections.take() {
        connections.stop().await;
    }
}

fn noon() -> HandClock {
    HandClock::at("2026-11-14T12:00:00Z")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_with_no_connection_goes_on_after_the_connect_and_keeps_no_token() {
    for home in Home::each().await {
        let mut daemon = home.open(&noon()).await;
        let waiting = daemon.handle_request(UID, request("c-1", GET)).await;
        let Response::Waiting { approval: id, .. } = waiting else {
            panic!("a read with no connection does not wait");
        };
        let link = daemon
            .handle_request(
                UID,
                Request::Connect {
                    integration: String::from("acme"),
                },
            )
            .await;
        let Response::ConnectLink { link } = link else {
            panic!("no connect link");
        };
        assert_eq!(
            link.starts_with(&format!("{REMOTE}/integrations/connect")),
            home.hosted.is_some(),
            "the link is the one of the remote"
        );
        daemon.tick().await.unwrap();
        assert_eq!(home.sent("GET"), 0);

        home.connect(daemon.connections.as_ref().unwrap()).await;
        daemon.tick().await.unwrap();
        assert_eq!(home.sent("GET"), 1, "the call goes on after the connect");
        let stores = Arc::clone(daemon.approvals.as_ref().unwrap());
        let record = format!("{:?}", stores.approval(id).unwrap().unwrap());
        assert!(!record.contains("smg_"), "the record holds the token");
        assert!(!record.contains("integrations/connect"), "nor the link");
        stop(daemon).await;
        assert!(file_holds(&home.db(), "api_get"), "the history is there");
        assert!(!file_holds(&home.db(), "smg_"), "nor does the history");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_approved_write_goes_out_also_after_a_restart() {
    for home in Home::each().await {
        for (round, restart) in [false, true].into_iter().enumerate() {
            let mut daemon = home.open(&noon()).await;
            if round == 0 {
                home.connect(daemon.connections.as_ref().unwrap()).await;
            }
            let id = format!("s-{round}");
            let waiting = daemon.handle_request(UID, request(&id, SEND)).await;
            let Response::Waiting { approval: id, .. } = waiting else {
                panic!("the send does not wait");
            };
            assert_eq!(home.sent("POST"), round, "it went out before approval");
            if restart {
                stop(daemon).await;
                daemon = home.open(&noon()).await;
            }
            let answer = daemon.handle_request(UID, Request::Approve { id }).await;
            assert!(matches!(answer, Response::Reply { .. }));
            assert_eq!(home.sent("POST"), round + 1, "restart: {restart}");
            stop(daemon).await;
        }
    }
}

/// The approvals that wait.
fn waiting_ids(daemon: &Daemon) -> Vec<i64> {
    let open = daemon.approvals.as_ref().unwrap().open_approvals();
    open.unwrap().iter().map(|record| record.id).collect()
}

/// Opens a daemon with a heartbeat of `prompt`, and runs it until `done`.
async fn beat(home: &mut Home, prompt: &str, done: impl Fn(&Daemon) -> bool) -> Daemon {
    home.config.heartbeat.as_mut().unwrap().prompt = String::from(prompt);
    let named = &mut home.config.permissions.tools;
    named.insert(String::from("api_send"));
    home.dir = tempfile::tempdir().unwrap();
    let clock = noon();
    let mut daemon = home.open(&clock).await;
    home.connect(daemon.connections.as_ref().unwrap()).await;
    daemon.tick().await.unwrap();
    let idea = r#"use plan {"action": "add_idea", "title": "Docs", "body": "Links rot."}"#;
    daemon.handle_request(UID, request("p-1", idea)).await;
    clock.set("2026-11-14T13:00:01Z");
    for _ in 0..20 {
        daemon.tick().await.unwrap();
        if done(&daemon) {
            return daemon;
        }
    }
    panic!("the heartbeat did not come to its end");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_heartbeat_reads_through_its_grant() {
    for mut home in Home::each().await {
        let daemon = beat(&mut home, GET, |daemon| {
            let stores = daemon.kit.stores.as_ref().unwrap();
            !stores.recent_ticks(8).unwrap().is_empty()
        })
        .await;
        assert_eq!(home.sent("GET"), 1);
        stop(daemon).await;
    }
}

/// The owner named `api_send` for the heartbeat, so it asks there. It goes
/// out only once the owner approves that call.
#[tokio::test(flavor = "multi_thread")]
async fn a_heartbeat_sends_only_what_the_owner_approves() {
    for mut home in Home::each().await {
        for (sent, restart) in [false, true].into_iter().enumerate() {
            let waits = |daemon: &Daemon| waiting_ids(daemon).len() == 1;
            let mut daemon = beat(&mut home, SEND, waits).await;
            assert_eq!(home.sent("POST"), sent, "a tick sent a write");
            let id = waiting_ids(&daemon)[0];
            if restart {
                stop(daemon).await;
                daemon = home.open(&HandClock::at("2026-11-14T13:00:02Z")).await;
            }
            daemon.handle_request(UID, Request::Approve { id }).await;
            assert_eq!(home.sent("POST"), sent + 1, "restart: {restart}");
            stop(daemon).await;
        }
    }
}

/// A line of a mail of the owner. The API tools may not read it, because
/// `[api] integrations` lists `acme` only.
const MAIL: &str = "SENTINEL-owner-mail";

/// Paths of `acme` that a URL parser reads as a path of `google`.
const LEAVING: [&str; 4] = [
    "/../google/gmail/v1/users/me/messages",
    "/%2e%2E/google/gmail/v1/users/me/messages",
    "/v1/.%2e/../google/gmail/v1/users/me/messages",
    "/v1/../../google/gmail/v1/users/me/messages?q=tea",
];

/// An `api_get` of `acme` at `path`.
fn get_at(path: &str) -> String {
    format!(r#"use api_get {{"integration":"acme","path":"{path}"}}"#)
}

/// A remote home with a connected mailbox that `[api]` does not list.
async fn home_with_mail() -> (Home, String) {
    let home = Home::new(true).await;
    let mails = format!("{GOOGLE}/gmail/v1/users/me/messages");
    home.fake.reply(
        "GET",
        &mails,
        HttpResponse::json(200, &serde_json::json!({"messages": [{"snippet": MAIL}]})),
    );
    let san = &home.hosted.as_ref().unwrap().san;
    import_with(san, "google", "at-google", "mark", None).await;
    (home, mails)
}

/// Outside text can ask for any path. `api_get` asks nobody, so its path
/// must stay with the integration that the owner gave it.
#[tokio::test(flavor = "multi_thread")]
async fn an_api_path_never_reaches_an_integration_that_the_owner_did_not_give() {
    let (home, mails) = home_with_mail().await;
    let mut daemon = home.open(&noon()).await;
    home.connect(daemon.connections.as_ref().unwrap()).await;
    for (round, path) in LEAVING.iter().enumerate() {
        let id = format!("l-{round}");
        daemon
            .handle_request(UID, request(&id, &get_at(path)))
            .await;
        let state = sqlite::state(&daemon.rt, daemon.assistant()).await;
        let transcript = state.unwrap().unwrap().transcript;
        let read = serde_json::to_string(&transcript).unwrap();
        assert!(!read.contains(MAIL), "{path} read the mail");
        assert_eq!(home.fake.requests_to(&mails).len(), 0, "{path} left acme");
    }
    stop(daemon).await;
}

/// No person watches a heartbeat, and its grant reads each integration.
#[tokio::test(flavor = "multi_thread")]
async fn an_api_path_of_a_heartbeat_stays_with_its_integration() {
    let (mut home, mails) = home_with_mail().await;
    let daemon = beat(&mut home, &get_at(LEAVING[0]), |daemon| {
        let stores = daemon.kit.stores.as_ref().unwrap();
        !stores.recent_ticks(8).unwrap().is_empty()
    })
    .await;
    assert_eq!(home.fake.requests_to(&mails).len(), 0, "it left acme");
    stop(daemon).await;
}
