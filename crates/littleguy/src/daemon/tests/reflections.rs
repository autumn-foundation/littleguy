//! A pass keeps its reflection until the reflection ran (ADR
//! `a-reflection-is-not-lost`).

use std::sync::atomic::Ordering;

#[cfg(feature = "self-debug")]
use autumn_harvest_agent::ErrorKind;
#[cfg(any(feature = "self-debug", feature = "refine"))]
use autumn_harvest_agent::{AgentError, BoxFuture, ChatRequest, ChatResponse};

use super::*;

/// A daemon on the database in `dir`, at `now`, with a clock to move.
fn daemon_at(dir: &Path, model: &Arc<MemoryModel>, now: &str) -> (Daemon, HandClock) {
    let clock = HandClock::at(now);
    let hand = clock.clone();
    let model = Arc::clone(model) as Arc<dyn AgentModel>;
    let daemon = Daemon::open(&dir.join("lg.db"), &config(), model, UID, false)
        .unwrap()
        .with_clock(move || hand.now());
    (daemon, clock)
}

/// The prompt of the reflection that waits for its arm.
fn planned(daemon: &Daemon) -> Option<String> {
    daemon
        .wake
        .as_ref()
        .and_then(Wake::pending_reflection)
        .map(|(_, prompt)| prompt)
}

/// Runs `sql` on the store of `dir`, as a fault from outside.
#[cfg(feature = "memory-cleanup")]
fn fault(dir: &Path, sql: &str) {
    rusqlite::Connection::open(crate::memory::path_for(&dir.join("lg.db")))
        .unwrap()
        .execute_batch(sql)
        .unwrap();
}

#[cfg(feature = "memory-cleanup")]
#[tokio::test(flavor = "multi_thread")]
async fn a_memory_error_does_not_lose_the_reflection() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(MemoryModel::default());
    let (mut daemon, _clock) = daemon_at(dir.path(), &model, "2026-11-14T03:00:00Z");
    daemon
        .handle_request(UID, request("r-1", "I like tea"))
        .await;
    run_one_pass(&mut daemon).await;

    // The look finds the pass, and then the memory does not load.
    fault(
        dir.path(),
        "ALTER TABLE memory_scopes RENAME TO memory_scopes_gone",
    );
    daemon.passes_seen = None;
    daemon.notice_passes().await.unwrap_err();
    assert_eq!(planned(&daemon), None);

    // The memory is back, so the next look plans the reflection.
    fault(
        dir.path(),
        "ALTER TABLE memory_scopes_gone RENAME TO memory_scopes",
    );
    daemon.passes_seen = None;
    daemon.notice_passes().await.unwrap();
    let prompt = planned(&daemon).expect("a reflection");
    assert!(prompt.contains(TEA), "it lists the fact");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_plans_the_reflection_until_it_ran() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(MemoryModel::default());
    {
        let (mut daemon, _clock) = daemon_at(dir.path(), &model, "2026-11-14T03:00:00Z");
        daemon
            .handle_request(UID, request("r-1", "I like tea"))
            .await;
        run_one_pass(&mut daemon).await;
        daemon.tick().await.unwrap();
        assert_eq!(armed(&daemon), Some(utc("2026-11-14T03:01:00Z")));
    }

    // An upgrade stops the daemon before the reflection ran.
    let before = model.calls.load(Ordering::SeqCst);
    {
        let (mut daemon, clock) = daemon_at(dir.path(), &model, "2026-11-14T03:00:30Z");
        daemon.tick().await.unwrap();
        clock.set("2026-11-14T03:01:31Z");
        tick_until(&mut daemon, || model.calls.load(Ordering::SeqCst) > before).await;
        assert_eq!(model.calls.load(Ordering::SeqCst), before + 1);
    }

    // After it ran, a restart plans no second one.
    let (mut daemon, clock) = daemon_at(dir.path(), &model, "2026-11-14T03:02:00Z");
    for minute in 3..7 {
        clock.set(&format!("2026-11-14T03:0{minute}:30Z"));
        daemon.tick().await.unwrap();
    }
    assert_eq!(model.calls.load(Ordering::SeqCst), before + 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_pass_joins_the_reflection_that_waits() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(MemoryModel::default());
    let (mut daemon, _clock) = daemon_at(dir.path(), &model, "2026-11-14T03:00:00Z");
    daemon
        .handle_request(UID, request("r-1", "I like tea"))
        .await;
    let first = run_one_pass(&mut daemon).await;
    daemon.notice_passes().await.unwrap();
    assert!(planned(&daemon).unwrap().contains(&first.exec));

    daemon.handle_request(UID, request("r-2", "more tea")).await;
    let second = run_one_pass(&mut daemon).await;
    daemon.passes_seen = None;
    daemon.notice_passes().await.unwrap();
    let prompt = planned(&daemon).unwrap();
    assert!(prompt.contains(&first.exec), "the first pass stays");
    assert!(prompt.contains(&second.exec));
}

/// A model that refuses each consolidation pass.
#[cfg(feature = "self-debug")]
#[derive(Debug, Default)]
struct RefusedPass(MemoryModel);

#[cfg(feature = "self-debug")]
impl AgentModel for RefusedPass {
    fn chat<'a>(
        &'a self,
        request: &'a ChatRequest,
    ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        let pass = request.messages.first().is_some_and(|first| {
            MemoryModel::text(first) == autumn_harvest_agent::consolidate::PASS_SYSTEM
        });
        if !pass {
            return self.0.chat(request);
        }
        Box::pin(async { Err(AgentError::new(ErrorKind::Refused, "no key for the pass")) })
    }
}

#[cfg(feature = "self-debug")]
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_pass_says_so_once() {
    let dir = tempfile::tempdir().unwrap();
    let mut daemon = Daemon::open(
        &dir.path().join("lg.db"),
        &config(),
        Arc::new(RefusedPass::default()),
        UID,
        false,
    )
    .unwrap();
    daemon
        .handle_request(UID, request("r-1", "I like tea"))
        .await;
    let pass = run_one_pass(&mut daemon).await;
    assert_eq!(pass.stop, "not completed");
    let why = crate::reflection::failure_of(&daemon.rt, &pass.exec);
    assert!(why.contains("no key for the pass"), "{why}");
    let stores = Arc::clone(daemon.kit.stores.as_ref().unwrap());
    for _ in 0..2 {
        daemon.passes_seen = None;
        daemon.notice_passes().await.unwrap();
    }
    let rows = stores.recent_ticks(5).unwrap();
    assert_eq!(rows.len(), 1, "one row: {rows:?}");
    assert_eq!(rows[0].outcome, crate::reflection::FAILED);
    assert_eq!(planned(&daemon), None);
}

/// A model that lists the plans six times before it answers a message
/// about a chore.
#[cfg(feature = "refine")]
#[derive(Debug, Default)]
struct Chore(MemoryModel);

#[cfg(feature = "refine")]
impl AgentModel for Chore {
    fn chat<'a>(
        &'a self,
        request: &'a ChatRequest,
    ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        use autumn_harvest_agent::{ChatRole, ContentPart, StopReason, TokenUsage};
        let asked = request.messages.iter().rposition(|message| {
            message.role == ChatRole::User && MemoryModel::text(message).contains("a chore")
        });
        let done = asked.map(|at| {
            request.messages[at..]
                .iter()
                .filter(|message| message.role == ChatRole::Assistant)
                .count()
        });
        let Some(done) = done.filter(|done| *done <= 6 && !request.tools.is_empty()) else {
            return self.0.chat(request);
        };
        if done == 6 {
            return Box::pin(async {
                Ok(ChatResponse {
                    content: vec![ContentPart::Text(String::from("The chore is tea."))],
                    stop_reason: StopReason::EndTurn,
                    usage: TokenUsage::new(1, 1),
                })
            });
        }
        Box::pin(async move {
            Ok(ChatResponse {
                content: vec![ContentPart::ToolCall {
                    id: format!("c-{done}"),
                    name: String::from("list_plans"),
                    arguments: serde_json::json!({ "limit": done + 1 }),
                }],
                stop_reason: StopReason::ToolUse,
                usage: TokenUsage::new(1, 1),
            })
        })
    }
}

#[cfg(feature = "refine")]
#[tokio::test(flavor = "multi_thread")]
async fn a_reflection_lists_the_long_run_behind_its_pass() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = config();
    config.refine = Some(littleguy_core::RefineConfig::default());
    let model = Arc::new(Chore::default());
    let mut daemon = Daemon::open(&dir.path().join("lg.db"), &config, model, UID, false).unwrap();
    daemon
        .handle_request(UID, request("r-1", "I like tea, and here is a chore"))
        .await;
    run_one_pass(&mut daemon).await;
    daemon.notice_passes().await.unwrap();
    let prompt = planned(&daemon).expect("a reflection");
    assert!(
        prompt.contains("- 6 tool calls (list_plans 6). It ended: \"The chore is tea.\""),
        "{prompt}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pass_that_does_not_read_keeps_its_place_and_moves_no_plan() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(MemoryModel::default());
    let (mut daemon, _clock) = daemon_at(dir.path(), &model, "2026-11-14T03:00:00Z");
    daemon
        .handle_request(UID, request("r-1", "I like tea"))
        .await;
    let first = run_one_pass(&mut daemon).await;
    daemon.notice_passes().await.unwrap();
    let before = planned(&daemon).unwrap();

    daemon.handle_request(UID, request("r-2", "more tea")).await;
    let second = run_one_pass(&mut daemon).await;
    let runtime = rusqlite::Connection::open(dir.path().join("lg.db")).unwrap();
    let output: String = runtime
        .query_row(
            "SELECT output_json FROM harvest_executions WHERE exec_id = ?1",
            [&second.exec],
            |row| row.get(0),
        )
        .unwrap();
    let set = |output: &str| {
        runtime
            .execute(
                "UPDATE harvest_executions SET output_json = ?2 WHERE exec_id = ?1",
                [second.exec.as_str(), output],
            )
            .unwrap();
    };
    set("{");
    daemon.passes_seen = None;
    daemon.notice_passes().await.unwrap();
    assert_eq!(planned(&daemon).as_ref(), Some(&before), "the plan stays");

    set(&output);
    daemon.passes_seen = None;
    daemon.notice_passes().await.unwrap();
    let prompt = planned(&daemon).unwrap();
    assert!(prompt.contains(&first.exec) && prompt.contains(&second.exec));
}
