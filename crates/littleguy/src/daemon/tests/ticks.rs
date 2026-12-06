//! A tick that writes its workspace, end to end on the daemon (ADR
//! `a-tick-writes-its-workspace`).

use std::sync::atomic::{AtomicUsize, Ordering};

use autumn_harvest_agent::{FnTool, Tool, ToolEffect};
use littleguy_core::TickWrites;

use super::*;

/// Two tools of a server, as MCP gives them: `send` acts outside, and
/// `draft` writes outside the workspace. Each counts its calls.
#[derive(Debug, Default)]
struct Outside {
    sends: Arc<AtomicUsize>,
    drafts: Arc<AtomicUsize>,
}

impl Outside {
    fn tools(&self) -> Vec<Arc<dyn Tool>> {
        let counted = |name: &str, effect: ToolEffect, count: &Arc<AtomicUsize>| {
            let count = Arc::clone(count);
            let tool = FnTool::new(name, "A test tool.", serde_json::json!({}), move |_| {
                count.fetch_add(1, Ordering::SeqCst);
                async { Ok(serde_json::Value::String(String::from("done"))) }
            })
            .effect(effect);
            Arc::new(tool) as Arc<dyn Tool>
        };
        vec![
            counted("send", ToolEffect::External, &self.sends),
            counted("draft", ToolEffect::Write, &self.drafts),
        ]
    }

    fn calls(&self) -> usize {
        self.sends.load(Ordering::SeqCst) + self.drafts.load(Ordering::SeqCst)
    }
}

/// A heartbeat each hour with `prompt`, and the file tools. With `writes`,
/// a tick may change its workspace.
fn tick_config(writes: TickWrites, prompt: &str) -> Config {
    let mut config = heartbeat_config();
    config.tools.files = true;
    config.tools.tick_writes = writes;
    if let Some(beat) = config.heartbeat.as_mut() {
        beat.prompt = String::from(prompt);
    }
    config
}

fn open_at(dir: &Path, config: &Config, outside: &Outside, clock: &HandClock) -> Daemon {
    let extras = Extras {
        mcp: outside.tools(),
        ..Extras::default()
    };
    let hand = clock.clone();
    Daemon::open_with(
        &dir.join("lg.db"),
        config,
        Arc::new(MemoryModel::default()),
        UID,
        false,
        extras,
    )
    .unwrap()
    .with_clock(move || hand.now())
}

/// A daemon at noon whose heartbeat is armed for 13:00, with an idea that
/// gives the heartbeat work.
async fn noon(dir: &Path, config: &Config, outside: &Outside) -> (Daemon, HandClock) {
    let clock = HandClock::at("2026-11-14T12:00:00Z");
    let mut daemon = open_at(dir, config, outside, &clock);
    daemon.tick().await.unwrap();
    daemon
        .handle_request(
            UID,
            request(
                "p-1",
                r#"use add_idea {"title": "Docs", "body": "Links rot."}"#,
            ),
        )
        .await;
    (daemon, clock)
}

/// Runs the heartbeat that falls due at 13:00.
async fn run_the_tick(daemon: &mut Daemon, clock: &HandClock) {
    let stores = Arc::clone(daemon.kit.stores.as_ref().unwrap());
    let before = stores.recent_ticks(8).unwrap().len();
    clock.set("2026-11-14T13:00:01Z");
    for _ in 0..20 {
        daemon.tick().await.unwrap();
        if stores.recent_ticks(8).unwrap().len() > before {
            break;
        }
    }
}

async fn files(daemon: &mut Daemon) -> Vec<String> {
    let Response::Workspace { files } = daemon.handle_request(UID, Request::Workspace).await else {
        panic!("no workspace");
    };
    files.into_iter().map(|file| file.path).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tick_that_may_write_keeps_its_file() {
    let dir = tempfile::tempdir().unwrap();
    let outside = Outside::default();
    let config = tick_config(
        TickWrites::Workspace,
        "save notes/probe.md written on a tick",
    );
    let (mut daemon, clock) = noon(dir.path(), &config, &outside).await;
    run_the_tick(&mut daemon, &clock).await;
    assert!(
        files(&mut daemon)
            .await
            .contains(&String::from("notes/probe.md")),
        "the tick kept its file"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tick_that_may_not_write_keeps_no_file() {
    let dir = tempfile::tempdir().unwrap();
    let outside = Outside::default();
    let config = tick_config(TickWrites::None, "save notes/probe.md written on a tick");
    let (mut daemon, clock) = noon(dir.path(), &config, &outside).await;
    run_the_tick(&mut daemon, &clock).await;
    assert!(
        !files(&mut daemon)
            .await
            .contains(&String::from("notes/probe.md"))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tick_that_may_write_still_sends_nothing() {
    for prompt in ["use send {}", "use draft {}"] {
        let dir = tempfile::tempdir().unwrap();
        let outside = Outside::default();
        let config = tick_config(TickWrites::Workspace, prompt);
        let (mut daemon, clock) = noon(dir.path(), &config, &outside).await;
        run_the_tick(&mut daemon, &clock).await;
        assert_eq!(outside.calls(), 0, "the tick ran {prompt}");
        #[cfg(feature = "self-debug")]
        {
            let stores = Arc::clone(daemon.kit.stores.as_ref().unwrap());
            let outcome = stores.recent_ticks(1).unwrap()[0].outcome.clone();
            assert!(
                outcome.contains("no one is present on this tick"),
                "{outcome}"
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_person_keeps_every_tool_while_ticks_may_write() {
    let dir = tempfile::tempdir().unwrap();
    let outside = Outside::default();
    let config = tick_config(TickWrites::Workspace, "check in");
    let clock = HandClock::at("2026-11-14T12:00:00Z");
    let mut daemon = open_at(dir.path(), &config, &outside, &clock);
    // The first op has no run yet. It still gets every tool.
    let first = daemon
        .handle_request(UID, request("p-1", "use send {}"))
        .await;
    assert_eq!(reply_text(&first), "got: done");
    daemon.tick().await.unwrap();
    // A later op takes the next run, which the daemon names first.
    let second = daemon
        .handle_request(UID, request("p-2", "use draft {}"))
        .await;
    assert_eq!(reply_text(&second), "got: done");
    assert_eq!(outside.calls(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_op_just_before_a_tick_gets_the_tick_rule() {
    let dir = tempfile::tempdir().unwrap();
    let outside = Outside::default();
    let config = tick_config(TickWrites::Workspace, "check in");
    let (mut daemon, clock) = noon(dir.path(), &config, &outside).await;
    // The heartbeat is due in two seconds. The tick may take the run that
    // the op expects, so the daemon names no run, and the op gets the
    // rule of a tick.
    clock.set("2026-11-14T12:59:58Z");
    daemon
        .handle_request(UID, request("p-2", "use send {}"))
        .await;
    assert_eq!(outside.calls(), 0, "the op sent");
    // Past the tick, a person gets every tool again.
    run_the_tick(&mut daemon, &clock).await;
    let later = daemon
        .handle_request(UID, request("p-3", "use send {}"))
        .await;
    assert_eq!(reply_text(&later), "got: done");
}

#[tokio::test(flavor = "multi_thread")]
async fn ticks_stay_read_only_by_default() {
    let dir = tempfile::tempdir().unwrap();
    let outside = Outside::default();
    let config = tick_config(TickWrites::None, "use send {}");
    let (mut daemon, clock) = noon(dir.path(), &config, &outside).await;
    run_the_tick(&mut daemon, &clock).await;
    assert_eq!(outside.calls(), 0);
    // With the key off, a person near a tick still gets every tool.
    clock.set("2026-11-14T13:59:58Z");
    let answer = daemon
        .handle_request(UID, request("p-2", "use send {}"))
        .await;
    assert_eq!(reply_text(&answer), "got: done");
}

/// A message that the engine took before runs no op. So it names no run,
/// or the tick that takes that run would get every tool.
#[tokio::test(flavor = "multi_thread")]
async fn a_duplicate_message_names_no_run() {
    let dir = tempfile::tempdir().unwrap();
    let outside = Outside::default();
    let config = tick_config(TickWrites::Workspace, "use send {}");
    let (mut daemon, clock) = noon(dir.path(), &config, &outside).await;
    clock.set("2026-11-14T12:30:00Z");
    let again = daemon
        .handle_request(
            UID,
            request(
                "p-1",
                r#"use add_idea {"title": "Docs", "body": "Links rot."}"#,
            ),
        )
        .await;
    assert!(
        matches!(again, Response::Duplicate { .. }),
        "not a duplicate"
    );
    run_the_tick(&mut daemon, &clock).await;
    assert_eq!(outside.calls(), 0, "the tick took the run of the duplicate");
}
