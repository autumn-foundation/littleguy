//! The catalog end to end on the daemon (ADR `tools-behind-a-catalog`).
//!
//! The model sees the core and the meta tools. A call of `execute_tool`
//! reaches the engine as the inner call, so the rules of the inner tool
//! apply.

use std::sync::atomic::{AtomicUsize, Ordering};

use autumn_harvest_agent::{FnTool, Tool, ToolEffect};

use super::*;

/// The `send` tool of a server, as MCP gives it. It acts outside and
/// counts its calls.
fn send_tool(count: &Arc<AtomicUsize>) -> Arc<dyn Tool> {
    let count = Arc::clone(count);
    Arc::new(
        FnTool::new(
            "send",
            "Sends a message to a person. It acts outside.",
            serde_json::json!({"type": "object"}),
            move |_| {
                count.fetch_add(1, Ordering::SeqCst);
                async { Ok(serde_json::Value::String(String::from("done"))) }
            },
        )
        .effect(ToolEffect::External),
    )
}

fn open_with_send(dir: &Path, config: &Config, count: &Arc<AtomicUsize>) -> Daemon {
    let extras = Extras {
        mcp: vec![send_tool(count)],
        ..Extras::default()
    };
    Daemon::open_with(
        &dir.join("lg.db"),
        config,
        Arc::new(MemoryModel::default()),
        UID,
        false,
        extras,
    )
    .unwrap()
}

const EXECUTE_SEND: &str = r#"use execute_tool {"name": "send", "arguments": {}}"#;

#[tokio::test(flavor = "multi_thread")]
async fn a_person_calls_a_catalog_tool_through_execute_tool() {
    let dir = tempfile::tempdir().unwrap();
    let sends = Arc::new(AtomicUsize::new(0));
    let mut daemon = open_with_send(dir.path(), &config(), &sends);
    let reply = daemon
        .handle_request(UID, request("c-1", EXECUTE_SEND))
        .await;
    assert_eq!(reply_text(&reply), "got: done");
    assert_eq!(sends.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn discover_tools_finds_a_server_tool() {
    let dir = tempfile::tempdir().unwrap();
    let sends = Arc::new(AtomicUsize::new(0));
    let mut daemon = open_with_send(dir.path(), &config(), &sends);
    let reply = daemon
        .handle_request(
            UID,
            request("c-1", r#"use discover_tools {"query": "send"}"#),
        )
        .await;
    let text = reply_text(&reply);
    assert!(text.contains("\"send\""), "{text}");
    assert!(text.contains("external"), "{text}");
    assert_eq!(sends.load(Ordering::SeqCst), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn describe_tool_shows_the_schema_of_a_server_tool() {
    let dir = tempfile::tempdir().unwrap();
    let sends = Arc::new(AtomicUsize::new(0));
    let mut daemon = open_with_send(dir.path(), &config(), &sends);
    let reply = daemon
        .handle_request(UID, request("c-1", r#"use describe_tool {"name": "send"}"#))
        .await;
    let text = reply_text(&reply);
    assert!(text.contains("input_schema"), "{text}");
    assert!(text.contains("external"), "{text}");
}

#[tokio::test(flavor = "multi_thread")]
async fn with_the_catalog_off_there_is_no_execute_tool() {
    let dir = tempfile::tempdir().unwrap();
    let sends = Arc::new(AtomicUsize::new(0));
    let mut config = config();
    config.tools.catalog = Some(false);
    let mut daemon = open_with_send(dir.path(), &config, &sends);
    daemon
        .handle_request(UID, request("c-1", EXECUTE_SEND))
        .await;
    assert_eq!(sends.load(Ordering::SeqCst), 0);
    // The tool still answers by its own name.
    let direct = daemon
        .handle_request(UID, request("c-2", "use send {}"))
        .await;
    assert_eq!(reply_text(&direct), "got: done");
}

/// A tick may not act outside. A call through `execute_tool` meets the
/// same rule as a call by name.
#[cfg(all(feature = "heartbeat", any(feature = "discord", feature = "sandbox")))]
#[tokio::test(flavor = "multi_thread")]
async fn a_tick_cannot_act_outside_through_execute_tool() {
    let dir = tempfile::tempdir().unwrap();
    let sends = Arc::new(AtomicUsize::new(0));
    let mut config = heartbeat_config();
    if let Some(beat) = config.heartbeat.as_mut() {
        beat.prompt = String::from(EXECUTE_SEND);
    }
    let clock = HandClock::at("2026-11-14T12:00:00Z");
    let hand = clock.clone();
    let mut daemon = open_with_send(dir.path(), &config, &sends).with_clock(move || hand.now());
    daemon.tick().await.unwrap();
    // An idea gives the heartbeat work.
    daemon
        .handle_request(
            UID,
            request(
                "p-1",
                r#"use plan {"action": "add_idea", "title": "Docs", "body": "Links rot."}"#,
            ),
        )
        .await;
    let stores = Arc::clone(daemon.kit.stores.as_ref().unwrap());
    clock.set("2026-11-14T13:00:01Z");
    for _ in 0..20 {
        daemon.tick().await.unwrap();
        if !stores.recent_ticks(8).unwrap().is_empty() {
            break;
        }
    }
    assert!(!stores.recent_ticks(8).unwrap().is_empty(), "the tick ran");
    assert_eq!(sends.load(Ordering::SeqCst), 0, "the tick sent");
    // A person still sends through the catalog.
    let reply = daemon
        .handle_request(UID, request("p-2", EXECUTE_SEND))
        .await;
    assert_eq!(reply_text(&reply), "got: done");
}
