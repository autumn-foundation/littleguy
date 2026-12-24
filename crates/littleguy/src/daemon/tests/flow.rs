//! MCP tools under the Rule of Two, end to end on the daemon.

use std::sync::atomic::Ordering;

use autumn_harvest_agent::ToolEffect;
use autumn_harvest_agent::flow::labels::{PRIVATE_DATA, UNTRUSTED_INPUT};
use littleguy_core::{McpServer, McpTransport};
use littleguy_tools::mcp::Vars;
use littleguy_tools::testing::{self, HttpServer};

use super::*;

fn server(id: &str, url: &str, labels: &[&str], effect: ToolEffect) -> McpServer {
    McpServer {
        id: id.to_owned(),
        transport: McpTransport::Http {
            url: url.to_owned(),
            bearer_env: None,
        },
        labels: labels.iter().map(|l| (*l).to_owned()).collect(),
        effect,
        tools: None,
        timeout_secs: 10,
    }
}

async fn open_with_mcp(db: &Path, config: &Config, servers: &[McpServer]) -> Daemon {
    let vars: Vars = Arc::new(|_: &str| None);
    let found = littleguy_tools::mcp::connect(servers, &vars).await;
    assert!(found.failed.is_empty(), "{:?}", found.failed);
    let extras = Extras {
        mcp: found.tools,
        ..Extras::default()
    };
    Daemon::open_with(
        db,
        config,
        Arc::new(MemoryModel::default()),
        UID,
        false,
        extras,
    )
    .unwrap()
}

fn mcp_config() -> Config {
    let mut config = config();
    config.tools = littleguy_core::ToolsConfig {
        web_fetch: false,
        web_search: false,
        files: false,
        runs: false,
        plans: false,
        ..littleguy_core::ToolsConfig::default()
    };
    config
}

async fn http() -> HttpServer {
    testing::serve_http(None).await.unwrap()
}

fn waiting_id(response: &Response) -> i64 {
    match response {
        Response::Waiting { approval, .. } => *approval,
        _ => panic!("the call does not wait"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_that_completes_the_rule_of_two_waits_then_runs_once_approved() {
    let dir = tempfile::tempdir().unwrap();
    let web = http().await;
    let mail = server(
        "mail",
        &web.url,
        &[UNTRUSTED_INPUT, PRIVATE_DATA],
        ToolEffect::External,
    );
    let mut daemon = open_with_mcp(&dir.path().join("lg.db"), &mcp_config(), &[mail]).await;

    let waiting = daemon
        .handle_request(UID, request("f-1", "use mail__count"))
        .await;
    let id = waiting_id(&waiting);
    assert_eq!(
        web.count.load(Ordering::SeqCst),
        0,
        "the call ran before approval"
    );

    let busy = daemon.handle_request(UID, request("f-2", "hello")).await;
    assert_eq!(
        busy,
        Response::Busy {
            approval: id,
            connect: None
        }
    );

    let listed = daemon.handle_request(UID, Request::Approvals).await;
    let Response::Approvals { entries } = listed else {
        panic!("the response is not a list of approvals");
    };
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].tool, "mail__count");
    let stores = daemon.approvals.clone().unwrap();
    let record = stores.approval(id).unwrap().unwrap();
    // The engine notice names the labels that the call completes.
    assert!(
        record
            .reason
            .starts_with("this call completes the flow labels"),
        "{}",
        record.reason
    );

    let answer = daemon.handle_request(UID, Request::Approve { id }).await;
    assert_eq!(reply_text(&answer), "got: 1");
    assert_eq!(web.count.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_denied_flow_call_never_reaches_the_server() {
    let dir = tempfile::tempdir().unwrap();
    let web = http().await;
    let mail = server(
        "mail",
        &web.url,
        &[UNTRUSTED_INPUT, PRIVATE_DATA],
        ToolEffect::Write,
    );
    let mut daemon = open_with_mcp(&dir.path().join("lg.db"), &mcp_config(), &[mail]).await;
    let waiting = daemon
        .handle_request(UID, request("d-1", "use mail__count"))
        .await;
    let id = waiting_id(&waiting);
    let denied = daemon
        .handle_request(
            UID,
            Request::Deny {
                id,
                reason: Some(String::from("no")),
            },
        )
        .await;
    assert!(
        matches!(denied, Response::Reply { .. }),
        "a denial gets a reply"
    );
    assert_eq!(web.count.load(Ordering::SeqCst), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn labels_from_an_earlier_read_hold_a_later_send() {
    let dir = tempfile::tempdir().unwrap();
    let web = http().await;
    let inbox = server(
        "inbox",
        &web.url,
        &[UNTRUSTED_INPUT, PRIVATE_DATA],
        ToolEffect::ReadOnly,
    );
    let out = server("out", &web.url, &[], ToolEffect::External);
    let mut daemon = open_with_mcp(&dir.path().join("lg.db"), &mcp_config(), &[inbox, out]).await;

    // A read alone never waits.
    let read = daemon
        .handle_request(UID, request("l-1", "use inbox__echo {\"text\":\"mail\"}"))
        .await;
    assert_eq!(reply_text(&read), "got: mail");

    // A send after it completes the three labels, so it waits.
    let send = daemon
        .handle_request(UID, request("l-2", "use out__count"))
        .await;
    let id = waiting_id(&send);
    assert_eq!(web.count.load(Ordering::SeqCst), 0);
    let answer = daemon.handle_request(UID, Request::Approve { id }).await;
    assert_eq!(reply_text(&answer), "got: 1");
}

#[tokio::test(flavor = "multi_thread")]
async fn with_the_rule_off_every_mcp_call_runs() {
    let dir = tempfile::tempdir().unwrap();
    let web = http().await;
    let mail = server(
        "mail",
        &web.url,
        &[UNTRUSTED_INPUT, PRIVATE_DATA],
        ToolEffect::External,
    );
    let mut config = mcp_config();
    config.flow.rule_of_two = false;
    let mut daemon = open_with_mcp(&dir.path().join("lg.db"), &config, &[mail]).await;
    let ran = daemon
        .handle_request(UID, request("o-1", "use mail__count"))
        .await;
    assert_eq!(reply_text(&ran), "got: 1");
    let listing = daemon.handle_request(UID, Request::Approvals).await;
    assert!(
        matches!(listing, Response::Off { .. }),
        "no call can wait, so the listing is off"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failing_mcp_tool_answers_the_model() {
    let dir = tempfile::tempdir().unwrap();
    let web = http().await;
    let tools = server("tools", &web.url, &[], ToolEffect::ReadOnly);
    let mut daemon = open_with_mcp(&dir.path().join("lg.db"), &mcp_config(), &[tools]).await;
    let failed = daemon
        .handle_request(UID, request("e-1", "use tools__fail"))
        .await;
    assert!(
        matches!(failed, Response::Reply { .. }),
        "the op still ends with an answer"
    );
}

/// An op that waits for a decision still counts in the load log, once the
/// decision lets it end (ADR `a-gate-picks-the-context`).
#[cfg(feature = "gate")]
#[tokio::test(flavor = "multi_thread")]
async fn an_op_that_waits_records_its_loads_after_the_decision() {
    let dir = tempfile::tempdir().unwrap();
    let web = http().await;
    let mail = server(
        "mail",
        &web.url,
        &[UNTRUSTED_INPUT, PRIVATE_DATA],
        ToolEffect::External,
    );
    let mut gated = mcp_config();
    gated.gate = Config::parse("owner = \"mark\"\n[gate]\nbackend = \"words\"")
        .unwrap()
        .gate;
    let mut daemon = open_with_mcp(&dir.path().join("lg.db"), &gated, &[mail]).await;

    let waiting = daemon
        .handle_request(UID, request("w-1", "use mail__count"))
        .await;
    let id = waiting_id(&waiting);
    let stores = daemon.kit.stores.clone().unwrap();
    assert_eq!(stores.load_stats(0, 10).unwrap(), Vec::new());

    let answer = daemon.handle_request(UID, Request::Approve { id }).await;
    assert_eq!(reply_text(&answer), "got: 1");
    let counts = stores.load_stats(0, 10).unwrap();
    assert_eq!(counts.len(), 1, "{counts:?}");
    assert_eq!(counts[0].name, "mail__count");
    assert_eq!(
        (
            counts[0].routed,
            counts[0].loaded,
            counts[0].routed_and_loaded
        ),
        (1, 1, 1)
    );
}
