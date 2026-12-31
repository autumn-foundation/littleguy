//! The owner stops an op that no message started, end to end on the daemon
//! (ADR `the-owner-stops-any-op`).

use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use autumn_harvest_agent::{
    AgentError, BoxFuture, ChatRequest, ChatResponse, ContentPart, StopReason, TokenUsage,
};

use super::sandboxed::{CountingBackend, sandbox_config};
use super::*;
use crate::protocol::RunningOp;

/// What the model does in the op under test.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Then {
    /// It calls `now` in each turn, until a call fails.
    Reads,
    /// It runs code in the turn of the stop, and the code waits for the
    /// owner.
    RunsCode,
    /// It runs code in its first turn, and reads once the owner approved.
    ReadsLater,
}

/// The memory model until [`Busy::starts`]. Then
/// its op goes on, and the owner stops it while the second call runs.
#[derive(Debug)]
struct Busy {
    then: Then,
    before: MemoryModel,
    live: OnceLock<Arc<live::Live>>,
    /// The model calls since the start, or `None` before it.
    calls: AtomicUsize,
    on: std::sync::atomic::AtomicBool,
    /// Whether the owner stops the op.
    stops: bool,
    /// What ran when the owner looked.
    saw: std::sync::Mutex<Vec<RunningOp>>,
}

impl Busy {
    fn new(then: Then, stops: bool) -> Arc<Self> {
        Arc::new(Self {
            then,
            before: MemoryModel::default(),
            live: OnceLock::new(),
            calls: AtomicUsize::new(0),
            on: std::sync::atomic::AtomicBool::new(false),
            stops,
            saw: std::sync::Mutex::default(),
        })
    }

    fn starts(&self, daemon: &Daemon) {
        self.live.set(daemon.live()).unwrap();
        self.on.store(true, Ordering::SeqCst);
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    /// The owner looks at what runs, and stops it.
    fn owner(&self) {
        let live = self.live.get().unwrap();
        let op = live.running().unwrap();
        assert!(
            !live.stop_run(&littleguy_core::OpRunId::new("another:s1").unwrap()),
            "another op is not this one"
        );
        if self.stops {
            assert!(live.stop_run(&op.run));
            assert!(live.running().unwrap().stopping);
        }
        self.saw.lock().unwrap().push(op);
    }

    fn part(&self, request: &ChatRequest, call: usize) -> ContentPart {
        // Only the results of this op count, not those of an op before it.
        let refused = littleguy_core::op_plan::before_tail(&request.messages)
            .last()
            .is_some_and(|message| format!("{message:?}").contains(live::STOPPED));
        let tool = |name: &str, arguments| ContentPart::ToolCall {
            id: format!("busy-{call}"),
            name: String::from(name),
            arguments,
        };
        // The bound ends a run whose stop does nothing.
        if refused || call > 8 {
            ContentPart::Text(String::from("Halted."))
        } else if matches!(
            (self.then, call),
            (Then::RunsCode, 1) | (Then::ReadsLater, 0)
        ) {
            tool(
                "run_code",
                serde_json::json!({"runtime": "sh", "code": "echo hi"}),
            )
        } else {
            tool("now", serde_json::json!({}))
        }
    }
}

impl AgentModel for Busy {
    fn chat<'a>(
        &'a self,
        request: &'a ChatRequest,
    ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        if !self.on.load(Ordering::SeqCst) {
            return self.before.chat(request);
        }
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        if call == 1 {
            self.owner();
        }
        let part = self.part(request, call);
        let stop_reason = if matches!(part, ContentPart::ToolCall { .. }) {
            StopReason::ToolUse
        } else {
            StopReason::EndTurn
        };
        Box::pin(async move {
            Ok(ChatResponse {
                content: vec![part],
                stop_reason,
                usage: TokenUsage::new(1, 1),
            })
        })
    }
}

/// A daemon at noon whose heartbeat is due at 13:00, on `model`.
async fn noon(
    dir: &Path,
    mut config: Config,
    backend: &Arc<CountingBackend>,
    model: &Arc<Busy>,
) -> (Daemon, HandClock) {
    config.heartbeat = heartbeat_config().heartbeat;
    config.tools.catalog = Some(false);
    config.tools.plans = true;
    let backend: Arc<dyn autumn_harvest::sandbox::SandboxBackend> = Arc::clone(backend) as _;
    let sandbox = crate::sandbox::runtime_on(backend, config.sandbox.as_ref().unwrap()).unwrap();
    let extras = Extras {
        sandbox: Some(sandbox),
        ..Extras::default()
    };
    let clock = HandClock::at("2026-11-14T12:00:00Z");
    let hand = clock.clone();
    let shared: Arc<dyn AgentModel> = Arc::clone(model) as _;
    let mut daemon = Daemon::open_with(&dir.join("lg.db"), &config, shared, UID, false, extras)
        .unwrap()
        .with_clock(move || hand.now());
    daemon.tick().await.unwrap();
    // The heartbeat runs only with work to do.
    let idea = r#"use plan {"action": "add_idea", "title": "Docs", "body": "Links rot."}"#;
    daemon.handle_request(UID, request("p-1", idea)).await;
    (daemon, clock)
}

/// Ticks at 13:00 until the model is in the op of the heartbeat, and until
/// that op ended or waits.
async fn beat(daemon: &mut Daemon, clock: &HandClock, model: &Busy) {
    clock.set("2026-11-14T13:00:01Z");
    for _ in 0..20 {
        daemon.tick().await.unwrap();
        if model.calls() > 0 {
            return;
        }
    }
    panic!("no heartbeat ran");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_owner_stops_a_heartbeat() {
    let dir = tempfile::tempdir().unwrap();
    let model = Busy::new(Then::Reads, true);
    let backend = Arc::new(CountingBackend::default());
    let config = sandbox_config(None, 3600);
    let (mut daemon, clock) = Box::pin(noon(dir.path(), config, &backend, &model)).await;
    model.starts(&daemon);
    Box::pin(beat(&mut daemon, &clock, &model)).await;
    // The call that the second turn asks for fails, and the third turn ends.
    assert_eq!(model.calls(), 3);
    let saw = model.saw.lock().unwrap().clone();
    assert_eq!(saw.len(), 1);
    assert_eq!(saw[0].message_id, None, "no message started it");
    assert!(!saw[0].stopping);
    let live = daemon.live();
    assert_eq!(live.running(), None, "a daemon at rest runs nothing");
    assert!(
        !live.stop_run(&saw[0].run),
        "an op that ended does not stop"
    );
}

/// A due heartbeat runs before a clear of the conversation too.
#[tokio::test(flavor = "multi_thread")]
async fn a_heartbeat_before_a_new_conversation_stops_and_ends() {
    let dir = tempfile::tempdir().unwrap();
    let model = Busy::new(Then::Reads, true);
    let backend = Arc::new(CountingBackend::default());
    let config = sandbox_config(None, 3600);
    let (mut daemon, clock) = Box::pin(noon(dir.path(), config, &backend, &model)).await;
    // This tick books the heartbeat, and it runs no op.
    daemon.tick().await.unwrap();
    model.starts(&daemon);
    clock.set("2026-11-14T13:00:01Z");
    let answer = daemon.handle_request(UID, Request::NewConversation).await;
    assert_eq!(answer, Response::Cleared);
    assert_eq!(model.calls(), 3, "the heartbeat ran and stopped");
    assert_eq!(daemon.live().running(), None, "nothing runs any more");
}

/// The stop reaches one op. The next message runs its tools again.
#[tokio::test(flavor = "multi_thread")]
async fn the_op_after_a_stop_runs_its_tools() {
    let dir = tempfile::tempdir().unwrap();
    let model = Busy::new(Then::Reads, true);
    let backend = Arc::new(CountingBackend::default());
    let config = sandbox_config(None, 3600);
    let (mut daemon, clock) = Box::pin(noon(dir.path(), config, &backend, &model)).await;
    model.starts(&daemon);
    Box::pin(beat(&mut daemon, &clock, &model)).await;
    let before = model.calls();
    daemon.handle_request(UID, request("p-2", "look")).await;
    assert_eq!(
        model.calls(),
        10,
        "the op ran on from {before} to its bound"
    );
}

/// The policy asks the owner before a call reaches the tool. So a stop of
/// a heartbeat that then waits ends the wait too.
#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_op_waits_for_no_decision() {
    for stops in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let model = Busy::new(Then::RunsCode, stops);
        let backend = Arc::new(CountingBackend::default());
        let config = sandbox_config(None, 3600);
        let (mut daemon, _clock) = Box::pin(noon(dir.path(), config, &backend, &model)).await;
        model.starts(&daemon);
        let answer = daemon.handle_request(UID, request("p-2", "work")).await;
        assert_eq!(
            matches!(answer, Response::Waiting { .. }),
            !stops,
            "{answer:?}"
        );
        assert_eq!(daemon.waiting.is_some(), !stops);
        if stops {
            // A second stop ends the wait of a second op too.
            model.calls.store(0, Ordering::SeqCst);
            let again = daemon.handle_request(UID, request("p-3", "work")).await;
            assert!(!matches!(again, Response::Waiting { .. }), "{again:?}");
        }
        assert_eq!(backend.runs.load(Ordering::SeqCst), 0);
    }
}

/// The work after a decision has no message id of its own.
#[tokio::test(flavor = "multi_thread")]
async fn the_owner_stops_the_work_after_an_approval() {
    let dir = tempfile::tempdir().unwrap();
    let model = Busy::new(Then::ReadsLater, true);
    let backend = Arc::new(CountingBackend::default());
    let config = sandbox_config(None, 3600);
    let (mut daemon, _clock) = Box::pin(noon(dir.path(), config, &backend, &model)).await;
    model.starts(&daemon);
    let asked = daemon.handle_request(UID, request("p-2", "work")).await;
    let Response::Waiting { approval, .. } = asked else {
        panic!("the code waits: {asked:?}");
    };
    assert_eq!(daemon.live().running(), None, "an op that waits is at rest");
    daemon
        .handle_request(UID, Request::Approve { id: approval })
        .await;
    assert_eq!(
        backend.runs.load(Ordering::SeqCst),
        1,
        "the approved call ran"
    );
    // The code, the turn of the stop, and the turn that ends.
    assert_eq!(model.calls(), 3);
    assert_eq!(model.saw.lock().unwrap()[0].message_id, None);
}

/// An approved call runs before the next model call, and it can take
/// minutes. The owner sees that work and stops it while the call runs.
#[tokio::test(flavor = "multi_thread")]
async fn the_owner_stops_the_work_while_the_approved_call_runs() {
    let dir = tempfile::tempdir().unwrap();
    let model = Busy::new(Then::ReadsLater, false);
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    let backend = Arc::new(CountingBackend {
        gate: Some(Arc::clone(&gate)),
        ..CountingBackend::default()
    });
    let config = sandbox_config(None, 3600);
    let (mut daemon, _clock) = Box::pin(noon(dir.path(), config, &backend, &model)).await;
    model.starts(&daemon);
    let asked = daemon.handle_request(UID, request("p-2", "work")).await;
    let Response::Waiting { approval, .. } = asked else {
        panic!("the code waits: {asked:?}");
    };
    let live = daemon.live();
    let owner = async {
        while backend.runs.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        let op = live.running();
        let stopped = op.as_ref().is_some_and(|op| live.stop_run(&op.run));
        gate.add_permits(1);
        (op, stopped)
    };
    let approve = daemon.handle_request(UID, Request::Approve { id: approval });
    let (_, (op, stopped)) = tokio::join!(approve, owner);
    assert!(op.is_some(), "the approved call is work of the op");
    assert!(stopped);
    // The code, a turn whose call fails, and the turn that ends.
    assert_eq!(model.calls(), 3);
}
