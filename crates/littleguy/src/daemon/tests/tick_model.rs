//! The tick model, end to end on the daemon (ADR
//! `a-tick-runs-on-a-cheaper-model`): a heartbeat tick runs on the tick
//! model, and a chat stays on the main model.

use std::sync::atomic::Ordering;

use super::*;

/// A daemon at noon with a heartbeat each hour, the main model `main` and
/// the tick model `tick`, when one is set. An idea waits, so the next tick
/// passes its precheck.
async fn noon(
    dir: &Path,
    main: &Arc<MemoryModel>,
    tick: Option<&Arc<MemoryModel>>,
) -> (Daemon, HandClock) {
    let config = heartbeat_config();
    let clock = HandClock::at("2026-11-14T12:00:00Z");
    let extras = Extras {
        tick: tick.map(|tick| Arc::clone(tick) as Arc<dyn AgentModel>),
        ..Extras::default()
    };
    let hand = clock.clone();
    let mut daemon = Daemon::open_with(
        &dir.join("lg.db"),
        &config,
        Arc::clone(main) as Arc<dyn AgentModel>,
        UID,
        false,
        extras,
    )
    .unwrap()
    .with_clock(move || hand.now());
    daemon.tick().await.unwrap();
    daemon
        .handle_request(
            UID,
            request(
                "p-1",
                r#"use plan {"action": "add_idea", "title": "Docs", "body": "Links rot."}"#,
            ),
        )
        .await;
    (daemon, clock)
}

/// Runs the tick due at 13:00, and returns once `model` took a call more
/// than `before`.
async fn one_tick(daemon: &mut Daemon, clock: &HandClock, model: &MemoryModel, before: u64) {
    clock.set("2026-11-14T13:00:01Z");
    for _ in 0..20 {
        daemon.tick().await.unwrap();
        if model.calls.load(Ordering::SeqCst) > before {
            return;
        }
    }
    panic!("the tick at 13:00 made no call of the model");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_heartbeat_tick_runs_on_the_tick_model_and_a_chat_stays_on_the_main_model() {
    let dir = tempfile::tempdir().unwrap();
    let main = Arc::new(MemoryModel::default());
    let tick = Arc::new(MemoryModel::default());
    let (mut daemon, clock) = Box::pin(noon(dir.path(), &main, Some(&tick))).await;
    let chatted = main.calls.load(Ordering::SeqCst);
    assert!(chatted > 0, "the chat at noon ran on the main model");
    assert_eq!(tick.calls.load(Ordering::SeqCst), 0, "no tick ran yet");
    Box::pin(one_tick(&mut daemon, &clock, &tick, 0)).await;
    assert_eq!(
        main.calls.load(Ordering::SeqCst),
        chatted,
        "the tick made no call of the main model"
    );
    // The tick ends before the chat, so the chat cannot drive it on.
    for _ in 0..3 {
        daemon.tick().await.unwrap();
    }
    let calls_of_tick = tick.calls.load(Ordering::SeqCst);
    daemon
        .handle_request(UID, request("p-2", "hello again"))
        .await;
    assert!(main.calls.load(Ordering::SeqCst) > chatted);
    assert_eq!(
        tick.calls.load(Ordering::SeqCst),
        calls_of_tick,
        "a chat after the tick stays on the main model"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn with_no_tick_model_a_tick_runs_on_the_main_model() {
    let dir = tempfile::tempdir().unwrap();
    let main = Arc::new(MemoryModel::default());
    let (mut daemon, clock) = Box::pin(noon(dir.path(), &main, None)).await;
    let chatted = main.calls.load(Ordering::SeqCst);
    Box::pin(one_tick(&mut daemon, &clock, &main, chatted)).await;
}
