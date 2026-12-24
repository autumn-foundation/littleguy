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
    assert!(text.contains("\"send\""));
    assert!(text.contains("external"));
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
    assert!(text.contains("input_schema"));
    assert!(text.contains("external"));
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

/// A catalog tool answers by its own name too, for example when a tool
/// result names it.
#[tokio::test(flavor = "multi_thread")]
async fn a_catalog_tool_still_answers_by_its_own_name() {
    let dir = tempfile::tempdir().unwrap();
    let sends = Arc::new(AtomicUsize::new(0));
    let mut daemon = open_with_send(dir.path(), &config(), &sends);
    let reply = daemon
        .handle_request(UID, request("c-1", "use send {}"))
        .await;
    assert_eq!(reply_text(&reply), "got: done");
    assert_eq!(sends.load(Ordering::SeqCst), 1);
}

/// A call that is not in the exact form runs no tool. The model reads why.
#[tokio::test(flavor = "multi_thread")]
async fn an_inexact_execute_tool_call_runs_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let sends = Arc::new(AtomicUsize::new(0));
    let mut daemon = open_with_send(dir.path(), &config(), &sends);
    let reply = daemon
        .handle_request(UID, request("c-1", r#"use execute_tool {"name": "send"}"#))
        .await;
    let text = reply_text(&reply);
    assert!(text.contains("Give {} for no arguments"));
    assert_eq!(sends.load(Ordering::SeqCst), 0);
}

/// An overlay that guides a catalog tool shows it in the tool list. The
/// meta tools then name the call that works (issue #273).
#[cfg(feature = "refine")]
#[tokio::test(flavor = "multi_thread")]
async fn the_meta_tools_send_the_model_to_a_guided_tool_by_its_own_name() {
    let dir = tempfile::tempdir().unwrap();
    let sends = Arc::new(AtomicUsize::new(0));
    let mut config = config();
    config.refine = Some(littleguy_core::RefineConfig::default());
    let mut daemon = open_with_send(dir.path(), &config, &sends);
    let overlay = String::from(r#"{"tool_guidance": {"send": "Ask first."}}"#);
    let stored = daemon
        .handle_request(UID, Request::OverlayPut { overlay })
        .await;
    assert!(matches!(stored, Response::OverlayStored { version: 1 }));
    daemon
        .handle_request(
            UID,
            Request::OverlayActivate {
                version: 1,
                expected: None,
            },
        )
        .await;
    let described = daemon
        .handle_request(UID, request("c-1", r#"use describe_tool {"name": "send"}"#))
        .await;
    let text = reply_text(&described);
    assert!(text.contains("`send` is in your tool list"));
    let found = daemon
        .handle_request(
            UID,
            request("c-2", r#"use discover_tools {"query": "send"}"#),
        )
        .await;
    let text = reply_text(&found);
    assert!(text.contains("own name"));
    assert!(!text.contains("Sends a message"));
    let direct = daemon
        .handle_request(UID, request("c-3", "use send {}"))
        .await;
    assert_eq!(reply_text(&direct), "got: done");
}

/// The tools that the mirror of `stores` holds for the owner of `config`,
/// once the load of the config has mirrored `want` of them, or after a
/// second.
#[cfg(feature = "aletheia")]
async fn mirrored_tools(
    stores: &littleguy_stores::aletheia::AletheiaStores,
    config: &Config,
    want: usize,
) -> anyhow::Result<Vec<String>> {
    let scope = crate::mirror::tools_scope(config.owner.as_str());
    let mut names = Vec::new();
    for _ in 0..200 {
        names = stores
            .mirrored_docs(littleguy_stores::aletheia::Mirrored::Tool, &scope)
            .await?
            .into_keys()
            .collect();
        if names.len() >= want {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    Ok(names)
}

#[cfg(feature = "aletheia")]
async fn open_with_memory(
    dir: &Path,
    config: &Config,
) -> anyhow::Result<Arc<littleguy_stores::aletheia::AletheiaStores>> {
    let stores = Arc::new(
        littleguy_stores::aletheia::AletheiaStores::open_in_memory(
            Arc::new(littleguy_core::embed::HashingEmbedder::default()),
            0,
        )
        .await?,
    );
    let sends = Arc::new(AtomicUsize::new(0));
    Daemon::open_with(
        &dir.join("lg.db"),
        config,
        Arc::new(MemoryModel::default()),
        UID,
        false,
        Extras {
            mcp: vec![send_tool(&sends)],
            aletheia: Some(Arc::clone(&stores)),
            ..Extras::default()
        },
    )?;
    Ok(stores)
}

#[cfg(feature = "aletheia")]
#[tokio::test(flavor = "multi_thread")]
async fn a_load_with_memory_on_mirrors_each_catalog_tool() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = config();
    cfg.memory.enabled = true;
    let stores = open_with_memory(dir.path(), &cfg).await.unwrap();
    let names = mirrored_tools(&stores, &cfg, 1).await.unwrap();
    assert!(names.contains(&String::from("send")), "{names:?}");
    // A core tool stays in each call, so it is not in the catalog.
    assert!(!names.contains(&String::from("read_file")), "{names:?}");
}

#[cfg(feature = "aletheia")]
#[tokio::test(flavor = "multi_thread")]
async fn a_load_with_memory_off_mirrors_no_tool() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = config();
    cfg.memory.enabled = false;
    let stores = open_with_memory(dir.path(), &cfg).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert_eq!(
        mirrored_tools(&stores, &cfg, 0).await.unwrap(),
        Vec::<String>::new()
    );
}

/// A log writer that keeps the text.
#[cfg(feature = "self-debug")]
#[derive(Clone, Default)]
struct Kept(Arc<std::sync::Mutex<Vec<u8>>>);

#[cfg(feature = "self-debug")]
impl std::io::Write for Kept {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Issue #274: the start line lists each tool that the catalog line lists.
#[cfg(feature = "self-debug")]
#[test]
fn the_start_line_of_the_tools_names_config_summary() {
    let dir = tempfile::tempdir().unwrap();
    let kept = Kept::default();
    let dispatch = || {
        let writer = kept.clone();
        tracing::Dispatch::new(
            tracing_subscriber::fmt()
                .with_ansi(false)
                .with_writer(move || writer.clone())
                .finish(),
        )
    };
    // With one subscriber alive, `tracing` asks only the thread that first
    // reaches a log line. A test on another thread has no subscriber, so it
    // would turn the line off for this one. A second subscriber makes
    // `tracing` ask each of them.
    let (reader, _second) = (dispatch(), dispatch());
    tracing::dispatcher::with_default(&reader, || {
        drop(open_with_send(
            dir.path(),
            &config(),
            &Arc::new(AtomicUsize::new(0)),
        ));
    });
    let log = String::from_utf8(kept.0.lock().unwrap().clone()).unwrap();
    let lines: Vec<&str> = log
        .lines()
        .filter(|line| line.contains("the assistant tools"))
        .collect();
    assert_eq!(lines.len(), 1, "{log}");
    assert!(lines[0].contains("config_summary"), "{}", lines[0]);
    assert!(lines[0].contains("\"send\""), "{}", lines[0]);
}
