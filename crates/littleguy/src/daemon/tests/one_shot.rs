//! A daemon that finishes each op before it answers, as `lg run` needs
//! (ADR `one-task-from-the-command-line`). The engine retries a failed
//! model call on a durable timer. `lg serve` leaves that timer to its
//! ticker. A one-shot daemon has no ticker, so it waits for the timer
//! itself.

use std::sync::atomic::{AtomicU64, Ordering};

use autumn_harvest_agent::{AgentError, ChatResponse, ContentPart, ErrorKind, StopReason};

use super::*;
use crate::daemon::one_shot::{NAP_FLOOR, nap};

/// A model that fails its first `failures` calls with `kind`, then
/// answers `done`.
#[derive(Debug)]
struct Flaky {
    failures: u64,
    kind: ErrorKind,
    calls: AtomicU64,
}

impl Flaky {
    fn new(failures: u64, kind: ErrorKind) -> Arc<Self> {
        Arc::new(Self {
            failures,
            kind,
            calls: AtomicU64::new(0),
        })
    }

    fn calls(&self) -> u64 {
        self.calls.load(Ordering::SeqCst)
    }
}

impl AgentModel for Flaky {
    fn chat<'a>(
        &'a self,
        _request: &'a autumn_harvest_agent::ChatRequest,
    ) -> autumn_harvest_agent::BoxFuture<'a, Result<ChatResponse, AgentError>> {
        Box::pin(async move {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            if n < self.failures {
                return Err(AgentError::new(self.kind, "the provider is down"));
            }
            Ok(ChatResponse {
                content: vec![ContentPart::Text(String::from("done"))],
                stop_reason: StopReason::EndTurn,
                usage: autumn_harvest_agent::TokenUsage::new(3, 1),
            })
        })
    }
}

fn open_with_model(db: &Path, model: &Arc<Flaky>) -> Daemon {
    let model: Arc<dyn AgentModel> = Arc::clone(model) as Arc<dyn AgentModel>;
    Daemon::open(db, &config(), model, UID, false).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_one_shot_daemon_waits_out_a_model_retry() {
    let dir = tempfile::tempdir().unwrap();
    let model = Flaky::new(1, ErrorKind::Unavailable);
    let mut daemon = open_with_model(&dir.path().join("lg.db"), &model).finishing_ops();
    let started = std::time::Instant::now();
    let response = daemon.handle_request(UID, request("f-1", "go")).await;
    assert_eq!(
        reply_text(&response),
        "done",
        "the op answers after the retry"
    );
    assert_eq!(model.calls(), 2, "the retry ran");
    // The engine backs off two seconds. The daemon naps at most one second
    // at a time, so it never sleeps far past the retry.
    assert!(started.elapsed() < Duration::from_secs(20));
    let state = daemon.state().await.unwrap().unwrap();
    assert_eq!(
        state.last_stop,
        Some(autumn_harvest_agent::AgentStop::Completed)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_serving_daemon_leaves_the_retry_to_its_ticker() {
    let dir = tempfile::tempdir().unwrap();
    let model = Flaky::new(1, ErrorKind::Unavailable);
    let mut daemon = open_with_model(&dir.path().join("lg.db"), &model);
    let started = std::time::Instant::now();
    let response = daemon.handle_request(UID, request("f-2", "go")).await;
    // `lg serve` answers at once. Its ticker runs the retry later.
    assert!(
        matches!(response, Response::NoAnswer { .. }),
        "lg serve answers at once"
    );
    assert_eq!(model.calls(), 1);
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_one_shot_daemon_does_not_wait_on_a_call_that_cannot_retry() {
    let dir = tempfile::tempdir().unwrap();
    let model = Flaky::new(u64::MAX, ErrorKind::Provider);
    let mut daemon = open_with_model(&dir.path().join("lg.db"), &model).finishing_ops();
    let started = std::time::Instant::now();
    let response = daemon.handle_request(UID, request("f-3", "go")).await;
    let Response::NoAnswer { reason } = response else {
        panic!("a failed op answered");
    };
    assert!(
        reason.contains("the provider is down"),
        "the reason names the provider"
    );
    assert_eq!(model.calls(), 1);
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_one_shot_daemon_answers_as_a_serving_one_when_nothing_retries() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(OfflineModel::new());
    let mut daemon = open(&dir.path().join("lg.db"), Arc::clone(&model)).finishing_ops();
    let response = daemon.handle_request(UID, request("f-4", "hello")).await;
    assert_eq!(
        reply_text(&response),
        "littleguy (offline): you said 'hello'"
    );
    assert_eq!(model.calls(), 1);
}

#[test]
fn a_nap_never_passes_a_second() {
    let now = 1_000_000;
    // No wake known, or a wake far off such as a nightly cron: one second.
    assert_eq!(nap(now, None), Duration::from_secs(1));
    assert_eq!(nap(now, Some(now + 86_400_000)), Duration::from_secs(1));
    // A wake soon: until it.
    assert_eq!(nap(now, Some(now + 300)), Duration::from_millis(300));
    // A wake that is due already: a short pause, never a spin.
    assert_eq!(nap(now, Some(now - 5)), NAP_FLOOR);
    assert_eq!(nap(now, Some(now)), NAP_FLOOR);
}

/// `lg run` never ticks, and the skills reach the overlay only in a tick
/// or after a skill request. So a one-shot daemon syncs them once before
/// its op, and the op lists the skill.
#[cfg(feature = "skills")]
#[tokio::test(flavor = "multi_thread")]
async fn a_one_shot_daemon_lists_the_skills_of_its_folder_in_its_op() {
    let dir = tempfile::tempdir().unwrap();
    let shelf = dir.path().join("skills");
    crate::skills::write(
        &shelf,
        "triage-inbox",
        "How the owner sorts mail.",
        "1. Subjects first.",
        "mark",
    )
    .unwrap();
    let mut with_refine = config();
    with_refine.refine = Some(littleguy_core::RefineConfig::default());
    // A core skill stays in the listing (ADR `skills-behind-a-catalog`).
    with_refine.skills.catalog_keep = vec![String::from("triage-inbox")];
    let model = Arc::new(MemoryModel::default());
    let mut daemon = Daemon::open(
        &dir.path().join("lg.db"),
        &with_refine,
        Arc::clone(&model) as Arc<dyn AgentModel>,
        UID,
        false,
    )
    .unwrap()
    .with_skills_dir(shelf.clone())
    .finishing_ops();
    daemon.ready_one_shot().await.unwrap();
    // The skill tools read the folder too.
    assert_eq!(daemon.kit.skills_dir.get(), Some(shelf));
    daemon.handle_request(UID, request("k-1", "hello")).await;
    let seen = model.seen.lock().unwrap().clone();
    assert!(
        seen.contains("triage-inbox"),
        "the system prompt lists no skill"
    );
}

/// A restart builds the colleague mark clear. `lg serve` reads it from
/// the transcript before each job, so a one-shot daemon reads it before
/// its op too, and a drive before the op on a shared `--db` keeps it.
#[tokio::test(flavor = "multi_thread")]
async fn a_one_shot_daemon_reads_the_marks_before_its_op() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lg.db");
    {
        let mut daemon =
            Daemon::open(&db, &config(), Arc::new(MemoryModel::default()), UID, false).unwrap();
        let from = Request::ChatFrom {
            message_id: String::from("k-2"),
            from: String::from("guest:vesper"),
            text: String::from("hello"),
        };
        daemon.handle_request(UID, from).await;
    }
    let mut daemon = Daemon::open(&db, &config(), Arc::new(MemoryModel::default()), UID, false)
        .unwrap()
        .finishing_ops();
    assert!(!daemon.kit.untrusted.colleague().known());
    daemon.ready_one_shot().await.unwrap();
    assert!(
        daemon.kit.untrusted.colleague().seen(),
        "the one-shot daemon read the mark"
    );
}
