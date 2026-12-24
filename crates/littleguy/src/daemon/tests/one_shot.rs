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

/// A message over the cap of the engine names its size and the way out,
/// on each channel, and the next message still runs (issue #578).
#[tokio::test(flavor = "multi_thread")]
async fn a_message_too_long_for_the_engine_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(OfflineModel::new());
    let mut daemon = open(&dir.path().join("lg.db"), Arc::clone(&model));
    let long = "a".repeat(300_000);
    let response = daemon.handle_request(UID, request("l-1", &long)).await;
    let Response::Error { message } = response else {
        panic!("a message over the cap was sent");
    };
    assert!(message.contains("too long"), "it says what is wrong");
    assert!(message.contains("262144"), "it names the cap");
    assert!(!message.contains("signal_payload"), "no word of the engine");
    assert_eq!(model.calls(), 0);
    let response = daemon.handle_request(UID, request("l-2", "hello")).await;
    assert_eq!(
        reply_text(&response),
        "littleguy (offline): you said 'hello'"
    );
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

/// The hashing embedder. A call that embeds the moved fact waits `delay`,
/// and `fills` counts such calls in flight. The op embeds its own episode,
/// so no other call waits.
#[cfg(feature = "aletheia")]
#[derive(Debug)]
struct SlowHash {
    inner: littleguy_core::embed::HashingEmbedder,
    delay: Duration,
    fills: Arc<AtomicU64>,
}

/// One call in flight. A call that stops counts down too.
#[cfg(feature = "aletheia")]
struct InFlight(Arc<AtomicU64>);

#[cfg(feature = "aletheia")]
impl Drop for InFlight {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

#[cfg(feature = "aletheia")]
impl littleguy_core::embed::Embedder for SlowHash {
    fn name(&self) -> &str {
        self.inner.name()
    }

    fn dimensions(&self) -> u32 {
        self.inner.dimensions()
    }

    fn embed<'a>(
        &'a self,
        texts: &'a [String],
    ) -> autumn_harvest_agent::BoxFuture<'a, Result<Vec<Vec<f32>>, AgentError>> {
        Box::pin(async move {
            if texts.iter().any(|text| text.contains("carol")) {
                self.fills.fetch_add(1, Ordering::SeqCst);
                let _call = InFlight(Arc::clone(&self.fills));
                tokio::time::sleep(self.delay).await;
            }
            self.inner.embed(texts).await
        })
    }
}

/// A store that holds the one fact `bob | knows | carol`, moved from
/// `memory.db`, so it waits for its vector and its entities.
#[cfg(feature = "aletheia")]
async fn moved_memory(
    delay: Duration,
    fills: &Arc<AtomicU64>,
) -> Arc<littleguy_stores::aletheia::AletheiaStores> {
    use autumn_harvest_agent::memory::{EditKey, MemoryOp, MemoryStore};
    let stores = littleguy_stores::aletheia::AletheiaStores::open_in_memory(
        Arc::new(SlowHash {
            inner: littleguy_core::embed::HashingEmbedder::default(),
            delay,
            fills: Arc::clone(fills),
        }),
        0,
    )
    .await
    .unwrap();
    let old = littleguy_stores::SqliteStores::open_in_memory().unwrap();
    let op = MemoryOp::Add {
        block: String::from("memory"),
        text: String::from("bob | knows | carol"),
    };
    old.apply(&crate::recall::scope_of("mark"), op, &EditKey::new("k1"))
        .await
        .unwrap();
    assert!(stores.import(old.memory_rows().unwrap()).await.unwrap());
    Arc::new(stores)
}

#[cfg(feature = "aletheia")]
fn open_on(
    dir: &tempfile::TempDir,
    stores: &Arc<littleguy_stores::aletheia::AletheiaStores>,
) -> Daemon {
    Daemon::open_with(
        &dir.path().join("lg.db"),
        &config(),
        Arc::new(MemoryModel::default()),
        UID,
        false,
        Extras {
            aletheia: Some(Arc::clone(stores)),
            ..Extras::default()
        },
    )
    .unwrap()
    .finishing_ops()
}

/// Issue 507: only `lg serve` filled the vectors and linked the entities,
/// so a memory that moved from `memory.db` stayed empty under `lg run`.
#[cfg(feature = "aletheia")]
#[tokio::test(flavor = "multi_thread")]
async fn a_one_shot_daemon_makes_a_moved_memory_searchable_before_its_op() {
    let dir = tempfile::tempdir().unwrap();
    let stores = moved_memory(Duration::ZERO, &Arc::default()).await;
    let mut daemon = open_on(&dir, &stores);
    let scope = crate::recall::scope_of("mark");
    let ask = serde_json::json!({"query": "who does bob know", "kind": "facts"});
    let recall = crate::recall::parse(&ask, &scope).unwrap();
    assert_eq!(stores.recall(&recall).await.unwrap().len(), 0);
    daemon.catch_up_memory().await;
    let hits = stores.recall(&recall).await.unwrap();
    assert_eq!(hits.len(), 1, "{hits:?}");
    #[cfg(all(feature = "explore", feature = "entity-graph"))]
    {
        let ask = serde_json::json!({"view": "about", "entity": "bob"});
        let view = crate::explore::parse(&ask, &scope, 0).unwrap();
        let reply = crate::explore::run(&stores, &view).await.unwrap();
        assert_eq!(reply["rows"].as_array().map(Vec::len), Some(1), "{reply}");
    }
}

/// A slow embedder never holds the task, and the pass stops with the
/// daemon.
#[cfg(feature = "aletheia")]
#[tokio::test(flavor = "multi_thread")]
async fn a_slow_catch_up_goes_on_beside_the_op_and_stops_with_the_daemon() {
    let dir = tempfile::tempdir().unwrap();
    let fills = Arc::new(AtomicU64::new(0));
    let stores = moved_memory(Duration::from_secs(600), &fills).await;
    let mut daemon = open_on(&dir, &stores);
    daemon.catch_up_within(Duration::from_millis(200)).await;
    let reply = daemon.handle_request(UID, request("k-1", "hello")).await;
    assert!(
        matches!(reply, Response::Reply { .. }),
        "the op has a reply"
    );
    assert_eq!(fills.load(Ordering::SeqCst), 1, "the pass goes on");
    drop(daemon);
    for _ in 0..200 {
        if fills.load(Ordering::SeqCst) == 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("the pass outlived its daemon");
}
