//! Calls to a provider API that wait for a person, end to end on the
//! daemon and San Mateo (ADR 0031).

use littleguy_core::ApiConfig;
use san_mateo::MemoryTransport;
use san_mateo::transport::HttpResponse;

use super::*;
use crate::oauth::tests::{import, section, start};

/// The base URL of the `acme` provider of the test catalog.
const ACME: &str = "https://api.acme.example.com";

fn api_config() -> Config {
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
    config.api = Some(ApiConfig {
        integrations: vec![String::from("acme")],
        max_chars: Some(1_000),
    });
    config
}

async fn open_with_api(dir: &Path, fake: &MemoryTransport) -> Daemon {
    open_api(dir, fake, true).await
}

/// A daemon with the API tools on `acme`. The owner has a connection when
/// `connected` is set.
async fn open_api(dir: &Path, fake: &MemoryTransport, connected: bool) -> Daemon {
    open_api_with(dir, fake, connected, api_config()).await
}

/// [`open_api`] on `config`.
async fn open_api_with(
    dir: &Path,
    fake: &MemoryTransport,
    connected: bool,
    config: Config,
) -> Daemon {
    let db = dir.join("lg.db");
    let connections = start(&db, config.san_mateo.as_ref().unwrap(), fake)
        .await
        .unwrap();
    if connected {
        import(&connections, "acme", "at-acme", "mark").await;
    }
    let (proxy, integrations) = connections.api(&[String::from("acme")]);
    let extras = Extras {
        api: Some((
            Arc::new(proxy) as Arc<dyn littleguy_tools::api::ProviderApi>,
            integrations,
        )),
        ..Extras::default()
    };
    Daemon::open_with(
        &db,
        &config,
        Arc::new(MemoryModel::default()),
        UID,
        false,
        extras,
    )
    .unwrap()
    .with_connections(connections)
}

const SEND: &str = r#"use api_send {"integration":"acme","method":"POST","path":"/v1/items","body":{"name":"tea"}}"#;

#[tokio::test(flavor = "multi_thread")]
async fn a_get_runs_at_once_and_a_send_waits_then_goes_out_once() {
    let dir = tempfile::tempdir().unwrap();
    let fake = MemoryTransport::new();
    let items = format!("{ACME}/v1/items");
    fake.reply(
        "GET",
        &items,
        HttpResponse::json(200, &serde_json::json!({"items": []})),
    );
    fake.reply(
        "POST",
        &items,
        HttpResponse::json(201, &serde_json::json!({"id": "i1"})),
    );
    let mut daemon = open_with_api(dir.path(), &fake).await;

    let read = daemon
        .handle_request(
            UID,
            request(
                "a-1",
                r#"use api_get {"integration":"acme","path":"/v1/items"}"#,
            ),
        )
        .await;
    assert!(
        matches!(read, Response::Reply { .. }),
        "a read does not wait"
    );
    assert_eq!(fake.requests_to(&items).len(), 1);

    let waiting = daemon.handle_request(UID, request("a-2", SEND)).await;
    let Response::Waiting { approval: id, .. } = waiting else {
        panic!("the send does not wait");
    };
    let posts = || {
        fake.requests_to(&items)
            .into_iter()
            .filter(|r| r.method == "POST")
            .count()
    };
    assert_eq!(posts(), 0, "the call went out before approval");
    let listed = daemon.handle_request(UID, Request::Approvals).await;
    let Response::Approvals { entries } = listed else {
        panic!("the response is not a list of approvals");
    };
    assert_eq!(entries[0].tool, "api_send");
    assert!(
        entries[0]
            .text
            .starts_with("Call: POST /v1/items\nIntegration: acme"),
        "the approver sees the call first"
    );
    let answer = daemon.handle_request(UID, Request::Approve { id }).await;
    assert!(matches!(answer, Response::Reply { .. }));
    assert_eq!(posts(), 1, "one approval sends one call");
    let sent = fake
        .requests_to(&items)
        .into_iter()
        .find(|r| r.method == "POST")
        .unwrap();
    assert_eq!(sent.header_value("authorization"), Some("Bearer at-acme"));
    assert_eq!(sent.body, br#"{"name":"tea"}"#);
    if let Some(connections) = daemon.connections.take() {
        connections.stop().await;
    }
}

const GET: &str = r#"use api_get {"integration":"acme","path":"/v1/items"}"#;

/// The approval entries that wait.
async fn waiting_entries(daemon: &mut Daemon) -> Vec<crate::protocol::ApprovalEntry> {
    let Response::Approvals { entries } = daemon.handle_request(UID, Request::Approvals).await
    else {
        panic!("the response is not a list of approvals");
    };
    entries
}

async fn stop(daemon: &mut Daemon) {
    if let Some(connections) = daemon.connections.take() {
        connections.stop().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_get_with_no_connection_waits_and_goes_on_after_the_connect() {
    let dir = tempfile::tempdir().unwrap();
    let fake = MemoryTransport::new();
    let items = format!("{ACME}/v1/items");
    fake.reply(
        "GET",
        &items,
        HttpResponse::json(200, &serde_json::json!({"items": []})),
    );
    let mut daemon = open_api(dir.path(), &fake, false).await;

    let waiting = daemon.handle_request(UID, request("c-1", GET)).await;
    let Response::Waiting {
        approval: id,
        connect: asked,
    } = waiting
    else {
        panic!("a read with no connection does not wait");
    };
    assert_eq!(
        fake.requests_to(&items).len(),
        0,
        "a call went out with no connection"
    );
    let entries = waiting_entries(&mut daemon).await;
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].id, id);
    assert_eq!(entries[0].tool, "api_get");
    assert!(entries[0].text.contains("Connect `acme`"));
    assert!(entries[0].text.contains("lg connect acme"));
    let need = Some(crate::protocol::ConnectNeed {
        integration: Some(String::from("acme")),
    });
    assert_eq!(entries[0].connect, need, "the entry says what it needs");
    assert_eq!(asked, need, "the requester reads what the call needs");
    assert!(
        !entries[0].text.contains("connect_session_token"),
        "the record holds no connect link"
    );

    // A message waits for the request, as it does for an approval.
    let busy = daemon.handle_request(UID, request("c-2", "hello")).await;
    assert!(
        matches!(&busy, Response::Busy { approval, connect } if *approval == id && *connect == need),
        "a message waits for the request"
    );

    // A tick before the connect leaves the call waiting.
    daemon.tick().await.unwrap();
    assert_eq!(fake.requests_to(&items).len(), 0);
    assert_eq!(waiting_entries(&mut daemon).await.len(), 1);

    import(
        daemon.connections.as_ref().unwrap(),
        "acme",
        "at-acme",
        "mark",
    )
    .await;
    daemon.tick().await.unwrap();
    let sent = fake.requests_to(&items);
    assert_eq!(sent.len(), 1, "the call goes on after the connect");
    assert_eq!(
        sent[0].header_value("authorization"),
        Some("Bearer at-acme")
    );
    assert_eq!(waiting_entries(&mut daemon).await.len(), 0);
    let after = daemon.handle_request(UID, request("c-3", "hello")).await;
    assert!(matches!(after, Response::Reply { .. }));
    stop(&mut daemon).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_denied_connect_ends_the_wait_and_no_call_goes_out() {
    let dir = tempfile::tempdir().unwrap();
    let fake = MemoryTransport::new();
    let items = format!("{ACME}/v1/items");
    let mut daemon = open_api(dir.path(), &fake, false).await;
    let Response::Waiting { approval: id, .. } =
        daemon.handle_request(UID, request("d-1", GET)).await
    else {
        panic!("a read with no connection does not wait");
    };
    let denied = daemon
        .handle_request(
            UID,
            Request::Deny {
                id,
                reason: Some(String::from("not now")),
            },
        )
        .await;
    assert!(matches!(denied, Response::Reply { .. }));
    assert_eq!(fake.requests_to(&items).len(), 0);
    assert_eq!(waiting_entries(&mut daemon).await.len(), 0);
    let state = sqlite::state(&daemon.rt, daemon.assistant())
        .await
        .unwrap()
        .unwrap();
    let read = serde_json::to_string(&state.transcript).unwrap();
    assert!(read.contains("not now"), "the model reads the reason");
    stop(&mut daemon).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_approve_with_no_connection_asks_again() {
    let dir = tempfile::tempdir().unwrap();
    let fake = MemoryTransport::new();
    let items = format!("{ACME}/v1/items");
    let mut daemon = open_api(dir.path(), &fake, false).await;
    let Response::Waiting {
        approval: first, ..
    } = daemon.handle_request(UID, request("e-1", GET)).await
    else {
        panic!("a read with no connection does not wait");
    };
    let again = daemon
        .handle_request(UID, Request::Approve { id: first })
        .await;
    let Response::Waiting {
        approval: second, ..
    } = again
    else {
        panic!("a false connect does not ask again");
    };
    assert_ne!(first, second, "the second wait is a new request");
    assert_eq!(
        fake.requests_to(&items).len(),
        0,
        "no call goes out with no credential"
    );
    stop(&mut daemon).await;
}

/// A press on a connect notice answers for a connect, not for an approval.
#[tokio::test(flavor = "multi_thread")]
async fn a_press_on_a_connect_notice_names_the_connect() {
    let dir = tempfile::tempdir().unwrap();
    let fake = MemoryTransport::new();
    let approver = littleguy_core::slack_sender("U9").unwrap();
    let mut config = api_config();
    config.approvals.approver = Some(approver.clone());
    let mut daemon = open_api_with(dir.path(), &fake, false, config).await;
    for (key, choice, said) in [("p-1", "approve", "goes on"), ("p-2", "deny", "Skipped")] {
        // The false "connected" of the first round asks again, so its new
        // request is the one that the second round skips.
        if daemon.waiting.is_none() {
            daemon.handle_request(UID, request(key, GET)).await;
        }
        let id = daemon.waiting.unwrap();
        let (answer, record) = daemon.press(&approver, &format!("lg:{choice}:{id}"));
        let gate::PressAnswer::Update(text) = answer else {
            panic!("the press does not decide");
        };
        assert!(text.contains(said) && !text.contains("Approved"), "{text}");
        daemon.resume(&record.unwrap()).await.unwrap();
    }
    assert_eq!(daemon.waiting, None);
    stop(&mut daemon).await;
}

/// The approver of a CLI request gets the notice with a fresh link, and the
/// answer once a tick sees the connect, because no `lg approve` waits for
/// it.
#[cfg(feature = "slack")]
#[tokio::test(flavor = "multi_thread")]
async fn the_approver_gets_the_link_and_the_answer_after_the_connect() {
    use littleguy_channels::testing::slack::{APP_TOKEN, BOT_TOKEN, FakeSlack};

    let slack = FakeSlack::start().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let fake = MemoryTransport::new();
    let items = format!("{ACME}/v1/items");
    fake.reply(
        "GET",
        &items,
        HttpResponse::json(200, &serde_json::json!({"items": []})),
    );
    let mut config = api_config();
    config.approvals.approver = Some(littleguy_core::slack_sender("U9").unwrap());
    let mut daemon = open_api_with(dir.path(), &fake, false, config).await;
    daemon
        .chats
        .set_slack(SlackApi::new(slack.api_base.clone(), BOT_TOKEN, APP_TOKEN));

    let waiting = daemon.handle_request(UID, request("s-1", GET)).await;
    assert!(matches!(waiting, Response::Waiting { .. }));
    let posted = slack.posted();
    assert_eq!(posted.len(), 1, "the approver gets one notice");
    assert_eq!(posted[0].channel, "DU9");
    assert!(posted[0].text.contains("connect_session_token="));
    assert!(posted[0].text.contains("lg deny"));
    let records = waiting_entries(&mut daemon).await;
    assert!(
        !records[0].text.contains("connect_session_token"),
        "only the notice holds the link"
    );

    // The first send of the answer fails. The store keeps the answer, and a
    // later tick sends it.
    slack.fail_posts(1);
    import(
        daemon.connections.as_ref().unwrap(),
        "acme",
        "at-acme",
        "mark",
    )
    .await;
    daemon.tick().await.unwrap();
    assert_eq!(fake.requests_to(&items).len(), 1);
    assert_eq!(
        slack.posted().len(),
        1,
        "the first send of the answer fails"
    );
    let sent = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            daemon.tick().await.unwrap();
            if slack.posted().len() == 2 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    })
    .await;
    assert!(sent.is_ok(), "the kept answer goes out again");
    assert_eq!(fake.requests_to(&items).len(), 1, "the call goes out once");
    let posted = slack.posted();
    assert_eq!(posted.len(), 2, "the approver gets the answer");
    assert_eq!(posted[1].channel, "DU9");
    assert!(
        !posted[1].text.contains("connect_session_token"),
        "the second message is the answer, not a notice"
    );
    stop(&mut daemon).await;
}
