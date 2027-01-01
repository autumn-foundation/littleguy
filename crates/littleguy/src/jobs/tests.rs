use std::sync::Mutex;
use std::time::Duration;

use autumn_harvest::sandbox::runtime::BoxFuture;
use autumn_harvest::sandbox::{
    IsolationLevel, RunStatus, SandboxBackend, SandboxError, SandboxJob, SandboxOutcome,
    SandboxPolicy,
};
use autumn_harvest_agent::ErrorKind;
use tokio::sync::Semaphore;

use super::*;

/// A backend that holds each run until the test adds a permit, or the run
/// is cancelled. A run prints its code, and exits with the code `exit`.
#[derive(Debug)]
struct GateBackend {
    gate: Arc<Semaphore>,
    exit: i32,
    stdout: Option<String>,
}

impl GateBackend {
    fn new(exit: i32) -> Self {
        Self {
            gate: Arc::new(Semaphore::new(0)),
            exit,
            stdout: None,
        }
    }
}

impl SandboxBackend for GateBackend {
    fn isolation(&self) -> IsolationLevel {
        IsolationLevel::Process
    }

    fn supports_network(&self) -> bool {
        true
    }

    fn execute(
        &self,
        job: SandboxJob,
        cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<SandboxOutcome, SandboxError>> {
        let gate = Arc::clone(&self.gate);
        let exit = self.exit;
        let stdout = self.stdout.clone().unwrap_or_else(|| {
            job.plan
                .files
                .iter()
                .map(|file| String::from_utf8_lossy(&file.content).into_owned())
                .collect::<Vec<_>>()
                .join("\n")
        });
        Box::pin(async move {
            tokio::select! {
                permit = gate.acquire() => {
                    permit.map_err(|_| SandboxError::Cancelled)?.forget();
                }
                () = cancel.cancelled() => return Err(SandboxError::Cancelled),
            }
            Ok(SandboxOutcome {
                status: RunStatus::Exited { code: exit },
                stdout_bytes: stdout.len() as u64,
                stdout,
                stderr: String::from("warning: one"),
                stderr_bytes: 12,
                stdout_truncated: false,
                stderr_truncated: false,
                outputs: Vec::new(),
                skipped_outputs: Vec::new(),
                duration_ms: 1,
                isolation: IsolationLevel::Process,
                image: None,
            })
        })
    }
}

/// A waker that records what it booked and cancelled.
#[derive(Debug, Default)]
struct FakeWaker {
    thread: Option<littleguy_core::SubthreadId>,
    booked: Mutex<Vec<(String, String)>>,
    cancelled: Mutex<Vec<i64>>,
}

impl Waker for FakeWaker {
    fn thread(&self) -> Option<littleguy_core::SubthreadId> {
        self.thread
    }

    fn book(&self, key: &str, _: &JobId, about: &str) -> Option<i64> {
        let mut booked = self.booked.lock().unwrap();
        booked.push((key.to_owned(), about.to_owned()));
        Some(i64::try_from(booked.len()).unwrap())
    }

    fn cancel(&self, wake: i64) {
        self.cancelled.lock().unwrap().push(wake);
    }
}

struct Fixture {
    jobs: Arc<Jobs>,
    gate: Arc<Semaphore>,
    waker: Arc<FakeWaker>,
}

fn fixture_with(backend: GateBackend, running: u32) -> Fixture {
    let gate = Arc::clone(&backend.gate);
    let limits = crate::sandbox::JOB_LIMITS;
    let policy = SandboxPolicy::for_development().with_limits(limits, limits);
    let runtime = Arc::new(SandboxRuntime::new(Arc::new(backend), policy).unwrap());
    let waker = Arc::new(FakeWaker::default());
    let jobs = Arc::new(Jobs::new(
        Some(runtime),
        running,
        Some(Arc::clone(&waker) as Arc<dyn Waker>),
        false,
    ));
    Fixture { jobs, gate, waker }
}

fn fixture(running: u32) -> Fixture {
    fixture_with(GateBackend::new(0), running)
}

/// The places of a config with `[jobs]` and no project Sprite.
const fn in_sandbox() -> Places {
    Places {
        sandbox: true,
        alerts: false,
        #[cfg(feature = "project-sprite")]
        projects: None,
        waker: None,
    }
}

fn job(code: &str) -> StartJob {
    StartJob {
        project: None,
        runtime: String::from("sh"),
        code: code.to_owned(),
        args: Vec::new(),
        stdin: None,
        files: Vec::new(),
        env: BTreeMap::new(),
        workspace: None,
        timeout_secs: None,
    }
}

/// Waits until the job `id` ended, with no status call that sees it.
async fn ended(jobs: &Jobs, id: &JobId) {
    let mut end = lock(&jobs.registry).jobs[id].end.clone();
    end.wait_for(Option::is_some).await.unwrap();
    // The task books the wake right after it sends the end.
    for _ in 0..100 {
        if lock(&jobs.registry).jobs[id].wake.is_some() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

#[tokio::test]
async fn a_job_runs_in_the_background_and_ends() {
    let f = fixture(2);
    let id = f
        .jobs
        .start("call-1", job("cargo build"), &[], None)
        .unwrap();
    let running = f.jobs.status(id.as_str()).unwrap();
    assert_eq!(running["state"], "running");
    f.gate.add_permits(1);
    let done = f
        .jobs
        .wait(id.as_str(), Duration::from_secs(5))
        .await
        .unwrap();
    assert_eq!(done["state"], "ended");
    assert_eq!(done["outcome"], "exited 0");
    assert_eq!(done["exit_code"], 0);
    assert_eq!(done["stdout"], "cargo build");
    assert_eq!(done["stderr"], "warning: one");
}

#[tokio::test]
async fn a_wait_that_ends_first_returns_a_running_job() {
    let f = fixture(2);
    let id = f.jobs.start("call-1", job("sleep"), &[], None).unwrap();
    let view = f
        .jobs
        .wait(id.as_str(), Duration::from_millis(20))
        .await
        .unwrap();
    assert_eq!(view["state"], "running");
}

#[tokio::test]
async fn a_retried_call_starts_no_second_job() {
    let f = fixture(2);
    let first = f.jobs.start("call-1", job("a"), &[], None).unwrap();
    let again = f.jobs.start("call-1", job("a"), &[], None).unwrap();
    assert_eq!(first, again);
    assert_eq!(f.jobs.list(None)["jobs"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn the_cap_refuses_a_job_past_it() {
    let f = fixture(1);
    let first = f.jobs.start("call-1", job("a"), &[], None).unwrap();
    let error = f.jobs.start("call-2", job("b"), &[], None).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Refused);
    assert!(
        error.message().contains(first.as_str()),
        "{}",
        error.message()
    );
    f.gate.add_permits(1);
    f.jobs
        .wait(first.as_str(), Duration::from_secs(5))
        .await
        .unwrap();
    assert!(f.jobs.start("call-2", job("b"), &[], None).is_ok());
}

#[tokio::test]
async fn a_cancel_stops_a_running_job() {
    let f = fixture(2);
    let id = f.jobs.start("call-1", job("a"), &[], None).unwrap();
    assert!(f.jobs.cancel(id.as_str()).unwrap());
    let view = f
        .jobs
        .wait(id.as_str(), Duration::from_secs(5))
        .await
        .unwrap();
    assert_eq!(view["outcome"], "cancelled");
    assert!(!f.jobs.cancel(id.as_str()).unwrap(), "it ended already");
}

#[tokio::test]
async fn an_unknown_id_is_refused() {
    let f = fixture(2);
    let error = f.jobs.status("nope").unwrap_err();
    assert!(
        error.message().contains("A restart of lg"),
        "{}",
        error.message()
    );
    assert!(f.jobs.wait("nope", Duration::from_millis(1)).await.is_err());
    let error = f.jobs.cancel("nope").unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Refused);
}

/// ADR `a-refused-call-holds-nothing`: a call that starts or stops no job
/// changed nothing.
#[tokio::test]
async fn a_bad_call_of_a_job_tool_is_a_refusal() {
    let f = fixture(2);
    let tools = tools(&f.jobs, &in_sandbox());
    let ctx = ToolContext::new(
        autumn_harvest_agent::RunId::new("run-1"),
        String::from("call-1"),
    );
    for (tool, input) in [
        (0, json!({})),
        (0, json!({"runtime": "cobol", "code": "x"})),
        (0, json!({"runtime": "sh", "code": "x", "timeout_secs": 0})),
        (3, json!({})),
        (3, json!({"job": "nope"})),
    ] {
        let error = tools[tool].execute(input.clone(), &ctx).await.unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Refused, "{input}: {error}");
    }
}

#[tokio::test]
async fn an_unseen_end_books_a_wake_and_a_status_cancels_it() {
    let f = fixture(2);
    let id = f.jobs.start("call-1", job("a"), &[], None).unwrap();
    f.gate.add_permits(1);
    ended(&f.jobs, &id).await;
    let booked = f.waker.booked.lock().unwrap().clone();
    assert_eq!(booked.len(), 1);
    assert_eq!(booked[0].0, "job-end:call-1");
    assert!(booked[0].1.contains(id.as_str()), "{}", booked[0].1);
    assert!(booked[0].1.contains("exited 0"), "{}", booked[0].1);
    f.jobs.status(id.as_str()).unwrap();
    assert_eq!(*f.waker.cancelled.lock().unwrap(), vec![1]);
    f.jobs.status(id.as_str()).unwrap();
    assert_eq!(f.waker.cancelled.lock().unwrap().len(), 1, "one cancel");
}

#[tokio::test]
async fn a_waker_set_by_a_reload_books_the_next_end() {
    // The daemon starts with `[tools] plans` off, so the registry has no
    // waker. A reload turns plans on while a job runs.
    let f = fixture(2);
    f.jobs.set_waker(None);
    let id = f.jobs.start("call-1", job("a"), &[], None).unwrap();
    f.jobs
        .set_waker(Some(Arc::clone(&f.waker) as Arc<dyn Waker>));
    f.gate.add_permits(1);
    ended(&f.jobs, &id).await;
    assert_eq!(f.waker.booked.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_booked_wake_cancels_through_the_waker_that_booked_it() {
    let f = fixture(2);
    let id = f.jobs.start("call-1", job("a"), &[], None).unwrap();
    f.gate.add_permits(1);
    ended(&f.jobs, &id).await;
    // A reload turns plans off after the wake was booked.
    f.jobs.set_waker(None);
    f.jobs.status(id.as_str()).unwrap();
    assert_eq!(*f.waker.cancelled.lock().unwrap(), vec![1]);
}

#[tokio::test]
async fn a_wait_that_sees_the_end_books_no_wake() {
    let f = fixture(2);
    let id = f.jobs.start("call-1", job("a"), &[], None).unwrap();
    let waiting = {
        let jobs = Arc::clone(&f.jobs);
        let id = id.clone();
        tokio::spawn(async move { jobs.wait(id.as_str(), Duration::from_secs(5)).await })
    };
    tokio::time::sleep(Duration::from_millis(20)).await;
    f.gate.add_permits(1);
    waiting.await.unwrap().unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    let booked = f.waker.booked.lock().unwrap().len();
    let cancelled = f.waker.cancelled.lock().unwrap().len();
    // The wait may see the end before or after the task books. Either
    // way, no wake stays.
    assert_eq!(booked, cancelled, "booked {booked}, cancelled {cancelled}");
}

#[tokio::test]
async fn the_workspace_is_copied_in_and_a_given_file_wins() {
    let backend = GateBackend::new(0);
    let f = fixture_with(backend, 2);
    let mut start = job("main");
    start.files.push(SandboxFile {
        path: String::from("a.txt"),
        text: Some(String::from("given")),
        base64: None,
        executable: false,
    });
    let workspace = [
        SandboxFile {
            path: String::from("a.txt"),
            text: Some(String::from("workspace")),
            base64: None,
            executable: false,
        },
        SandboxFile {
            path: String::from("b.txt"),
            text: Some(String::from("kept")),
            base64: None,
            executable: false,
        },
    ];
    let id = f.jobs.start("call-1", start, &workspace, None).unwrap();
    f.gate.add_permits(1);
    let view = f
        .jobs
        .wait(id.as_str(), Duration::from_secs(5))
        .await
        .unwrap();
    let stdout = view["stdout"].as_str().unwrap();
    assert!(stdout.contains("given"), "{stdout}");
    assert!(stdout.contains("kept"), "{stdout}");
    assert!(!stdout.contains("workspace"), "{stdout}");
}

#[tokio::test]
async fn a_status_shows_the_tail_of_a_long_stream() {
    let mut backend = GateBackend::new(1);
    let long = format!("{}END", "x".repeat(TAIL_CHARS * 2));
    backend.stdout = Some(long);
    let f = fixture_with(backend, 2);
    let id = f.jobs.start("call-1", job("a"), &[], None).unwrap();
    f.gate.add_permits(1);
    let view = f
        .jobs
        .wait(id.as_str(), Duration::from_secs(5))
        .await
        .unwrap();
    let stdout = view["stdout"].as_str().unwrap();
    assert_eq!(stdout.chars().count(), TAIL_CHARS);
    assert!(stdout.ends_with("END"));
    assert_eq!(view["stdout_cut"], true);
    assert_eq!(view["outcome"], "exited 1");
}

#[tokio::test]
async fn a_timeout_past_the_limit_is_refused() {
    let f = fixture(2);
    let mut start = job("a");
    start.timeout_secs = Some(f.jobs.timeout_secs() + 1);
    let error = f.jobs.start("call-1", start, &[], None).unwrap_err();
    assert!(
        error.message().contains("timeout_secs"),
        "{}",
        error.message()
    );
    let mut zero = job("a");
    zero.timeout_secs = Some(0);
    assert!(f.jobs.start("call-2", zero, &[], None).is_err());
}

#[tokio::test]
async fn an_unknown_runtime_is_refused() {
    let f = fixture(2);
    let mut start = job("a");
    start.runtime = String::from("cobol");
    let error = f.jobs.start("call-1", start, &[], None).unwrap_err();
    assert!(error.message().contains("Runtimes"), "{}", error.message());
}

#[tokio::test]
async fn the_registry_keeps_the_newest_ended_jobs() {
    let f = fixture(1);
    let mut ids = Vec::new();
    // Three ended jobs past the bound. Ids sort as text, so `-10` comes
    // before `-2`. The prune must follow the start order instead.
    for n in 0..KEPT_ENDED + 3 {
        let id = f
            .jobs
            .start(&format!("call-{n}"), job("a"), &[], None)
            .unwrap();
        f.gate.add_permits(1);
        f.jobs
            .wait(id.as_str(), Duration::from_secs(5))
            .await
            .unwrap();
        ids.push(id);
    }
    // The next start prunes.
    let last = f.jobs.start("call-last", job("a"), &[], None).unwrap();
    for gone in &ids[..3] {
        assert!(f.jobs.status(gone.as_str()).is_err(), "{gone} left");
    }
    for kept in &ids[3..] {
        assert!(f.jobs.status(kept.as_str()).is_ok(), "{kept} stays");
    }
    assert!(f.jobs.status(last.as_str()).is_ok());
    // The list puts the newest job first, in the start order.
    let shown = f.jobs.list(None);
    let listed: Vec<&str> = shown["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|job| job["job"].as_str().unwrap())
        .collect();
    let mut newest: Vec<&str> = ids[3..].iter().map(JobId::as_str).collect();
    newest.push(last.as_str());
    newest.reverse();
    assert_eq!(listed, newest);
    // The call of a pruned job starts a new job, once a slot is free.
    f.gate.add_permits(1);
    f.jobs
        .wait(last.as_str(), Duration::from_secs(5))
        .await
        .unwrap();
    let again = f.jobs.start("call-0", job("a"), &[], None).unwrap();
    assert_ne!(again, ids[0]);
}

#[test]
fn a_wait_ends_before_the_tool_timeout() {
    let timeout = autumn_harvest_agent::harness::DEFAULT_TOOL_TIMEOUT;
    assert!(Duration::from_secs(MAX_WAIT_SECS) < timeout);
    assert_eq!(
        wait_for(None, MAX_WAIT_SECS),
        Duration::from_secs(MAX_WAIT_SECS)
    );
    assert_eq!(wait_for(Some(30), MAX_WAIT_SECS), Duration::from_secs(30));
    assert_eq!(wait_for(Some(0), MAX_WAIT_SECS), Duration::from_secs(1));
    assert_eq!(
        wait_for(Some(u64::MAX), MAX_WAIT_SECS),
        Duration::from_secs(MAX_WAIT_SECS)
    );
}

#[test]
fn ids_carry_the_prefix_in_base_36() {
    assert_eq!(base36(0), "0");
    assert_eq!(base36(35), "z");
    assert_eq!(base36(36), "10");
}

#[tokio::test]
async fn the_tools_offer_the_runtimes_and_the_effect_of_run_code() {
    let f = fixture(2);
    let tools = tools(&f.jobs, &in_sandbox());
    let names: Vec<&str> = tools.iter().map(|tool| tool.name()).collect();
    assert_eq!(names, ["start_job", "job_status", "job_wait", "job_cancel"]);
    let start = &tools[0];
    assert!(crate::sandbox::is_code(start.name()));
    // The process backend with no network may change host files.
    assert_eq!(start.effect(), ToolEffect::Write);
    assert!(start.uses_workspace());
    assert_eq!(tools[1].effect(), ToolEffect::ReadOnly);
    assert!(
        tools[1]
            .labels()
            .iter()
            .any(|l| l == labels::UNTRUSTED_INPUT)
    );
}

#[tokio::test]
async fn the_start_tool_runs_a_job_and_the_status_tool_lists_it() {
    let f = fixture(2);
    let tools = tools(&f.jobs, &in_sandbox());
    let ctx = ToolContext::new(
        autumn_harvest_agent::RunId::new("run-1"),
        String::from("call-1"),
    );
    let started = tools[0]
        .execute(json!({"runtime": "sh", "code": "true"}), &ctx)
        .await
        .unwrap();
    let id = started["job"].as_str().unwrap().to_owned();
    let listed = tools[1].execute(json!({}), &ctx).await.unwrap();
    assert_eq!(listed["jobs"][0]["job"], id);
    assert_eq!(listed["jobs"][0]["state"], "running");
    f.gate.add_permits(1);
    let done = tools[2]
        .execute(json!({"job": id, "wait_secs": 5}), &ctx)
        .await
        .unwrap();
    assert_eq!(done["state"], "ended");
    let unknown = tools[0]
        .execute(json!({"runtime": "sh", "code": "true", "nope": 1}), &ctx)
        .await
        .unwrap_err();
    assert!(
        unknown.message().contains("not valid"),
        "{}",
        unknown.message()
    );
}

#[test]
fn a_status_acknowledges_only_the_end_that_it_shows() {
    // The job ends after the status took its snapshot. The view says
    // running, so the wake must still come.
    let waker = Arc::new(FakeWaker::default());
    let (sender, end) = watch::channel(None);
    let mut job = Job {
        thread: None,
        seq: 0,
        runtime: "sh".to_owned(),
        project: None,
        started_ms: 0,
        cancel: CancellationToken::new(),
        live: watch::channel(String::new()).1,
        end,
        wake: Some(Booked {
            id: 7,
            by: Arc::clone(&waker) as Arc<dyn Waker>,
        }),
        seen: false,
    };
    let snapshot = job.end.borrow().clone();
    sender.send_replace(Some(Ended::without_output("ok".to_owned(), 1)));
    let shown = view("j-0", &job, snapshot.as_ref(), 0);
    assert_eq!(shown["state"], "running");
    assert!(acknowledge(&mut job, snapshot.as_ref()).is_none());
    assert!(!job.seen);
    assert_eq!(job.wake.as_ref().map(|wake| wake.id), Some(7));
    // A snapshot that shows the end acknowledges it once.
    let snapshot = job.end.borrow().clone();
    assert_eq!(view("j-0", &job, snapshot.as_ref(), 0)["state"], "ended");
    assert_eq!(
        acknowledge(&mut job, snapshot.as_ref()).map(|wake| wake.id),
        Some(7)
    );
    assert!(job.seen);
    assert!(acknowledge(&mut job, snapshot.as_ref()).is_none());
}

// Mark: a long build "should never hold up the agent".
#[tokio::test]
async fn with_an_alert_no_tool_tells_the_assistant_to_wait() {
    let f = fixture(1);
    let places = Places {
        alerts: true,
        ..in_sandbox()
    };
    let tools = tools(&f.jobs, &places);
    assert!(tools[0].description().contains(ALERT));
    let wait = &tools[2];
    let schema = wait.input_schema();
    assert_eq!(
        schema["properties"]["wait_secs"]["maximum"],
        ALERTED_WAIT_SECS
    );
    let id = f.jobs.start("c1", job("one"), &[], None).unwrap();
    let view = f.jobs.status(id.as_str()).unwrap();
    assert_eq!(told(view.clone(), true)["note"], ALERT);
    assert_ne!(told(view, false)["note"], ALERT);
}

#[tokio::test]
async fn listing_acknowledges_only_ends_of_this_conversation() {
    let f = fixture(2);
    let bell = Arc::new(FakeWaker {
        thread: Some(littleguy_core::SubthreadId::new(1).unwrap()),
        ..FakeWaker::default()
    });
    let places = Places {
        waker: Some(bell.clone()),
        ..in_sandbox()
    };
    let status = job_status(&f.jobs, &places);
    let ctx = ToolContext::new(
        autumn_harvest_agent::RunId::new("run-1"),
        String::from("list"),
    );
    let id = f
        .jobs
        .start("call-1", job("a"), &[], places.waker.clone())
        .unwrap();
    let running = status.execute(json!({}), &ctx).await.unwrap();
    assert_eq!(running["jobs"][0]["state"], "running");
    f.gate.add_permits(1);
    ended(&f.jobs, &id).await;
    assert_eq!(f.jobs.list(None)["jobs"][0]["state"], "ended");
    let other = littleguy_core::SubthreadId::new(2).unwrap();
    assert_eq!(f.jobs.list(Some(other))["jobs"][0]["state"], "ended");
    let main = f.jobs.start("call-2", job("b"), &[], None).unwrap();
    f.gate.add_permits(1);
    ended(&f.jobs, &main).await;
    let last = f.jobs.start("call-3", job("c"), &[], places.waker).unwrap();
    f.gate.add_permits(1);
    ended(&f.jobs, &last).await;
    assert!(bell.cancelled.lock().unwrap().is_empty());
    assert!(
        status
            .execute(json!({"id": id.as_str()}), &ctx)
            .await
            .is_err()
    );
    assert!(bell.cancelled.lock().unwrap().is_empty());
    for _ in 0..2 {
        let listed = status.execute(json!({}), &ctx).await.unwrap();
        assert_eq!(listed["jobs"][0]["state"], "ended");
        assert!(f.waker.cancelled.lock().unwrap().is_empty());
        let mut cancelled = bell.cancelled.lock().unwrap().clone();
        cancelled.sort_unstable();
        assert_eq!(cancelled, vec![1, 2]);
    }
}

#[tokio::test]
async fn only_the_owner_listing_an_end_before_tell_prevents_the_wake() {
    for owner in [true, false] {
        let f = fixture(1);
        let id = f.jobs.start("call-1", job("a"), &[], None).unwrap();
        tokio::task::yield_now().await;
        // Keep the worker at the gate and publish an end before calling tell.
        let end = Ended::without_output("ok".to_owned(), 1);
        lock(&f.jobs.registry).jobs.get_mut(&id).unwrap().end = watch::channel(Some(end)).1;
        let caller = (!owner).then(|| littleguy_core::SubthreadId::new(2).unwrap());
        assert_eq!(f.jobs.list(caller)["jobs"][0]["state"], "ended");
        f.jobs.tell(&id, "call-1", None, "done");
        assert_eq!(f.waker.booked.lock().unwrap().is_empty(), owner);
    }
}

#[cfg(feature = "project-sprite")]
#[tokio::test]
async fn sandbox_output_stays_out_of_the_sprite_result_cache() {
    let f = fixture(1);
    let stores = Arc::new(SqliteStores::open_in_memory().unwrap());
    f.jobs.keep_in(Arc::clone(&stores));
    let id = f.jobs.start("sandbox", job("a"), &[], None).unwrap();
    f.gate.add_permits(1);
    ended(&f.jobs, &id).await;
    assert_eq!(stores.job_result(&id).unwrap(), None);
    let next = fixture(1);
    next.jobs.keep_in(stores);
    assert!(next.jobs.status(id.as_str()).is_err());
}

/// Regression: a workspace over the file limit of the sandbox made each job
/// fail after its start, in the background.
#[tokio::test]
async fn a_job_starts_when_the_workspace_outgrew_the_sandbox() {
    use autumn_harvest_agent::{RunId, Workspace, WorkspaceHandle};
    let f = fixture(4);
    f.gate.add_permits(8);
    let mut workspace = Workspace::default();
    for n in 0..835 {
        workspace
            .write(&format!("notes/{n}.md"), format!("note-{n};"))
            .unwrap();
    }
    let start = Arc::clone(&tools(&f.jobs, &in_sandbox())[0]);
    let call = async |id: &str, input: Value| {
        let mut ctx = ToolContext::new(RunId::new("r"), id);
        ctx.workspace = Some(WorkspaceHandle::new(workspace.clone()));
        start.execute(input, &ctx).await
    };

    let started = call("c-1", json!({"runtime": "sh", "code": "main"}))
        .await
        .unwrap();
    let note = started["note"].as_str().unwrap();
    assert!(note.contains("no workspace file"), "{note}");
    let view = f
        .jobs
        .wait(started["job"].as_str().unwrap(), Duration::from_secs(5))
        .await
        .unwrap();
    assert!(view["stdout"].as_str().unwrap().contains("main"), "{view}");

    let named = json!({"runtime": "sh", "code": "main", "workspace": ["notes/7.md"]});
    let started = call("c-2", named).await.unwrap();
    assert!(started["note"].is_null(), "{started}");
    let view = f
        .jobs
        .wait(started["job"].as_str().unwrap(), Duration::from_secs(5))
        .await
        .unwrap();
    let stdout = view["stdout"].as_str().unwrap();
    assert!(stdout.contains("note-7;"), "{stdout}");
    assert!(!stdout.contains("note-8;"), "{stdout}");

    let folder = json!({"runtime": "sh", "code": "main", "workspace": ["notes"]});
    let refused = call("c-3", folder).await.unwrap_err();
    assert!(refused.message().contains("do not fit"), "{refused}");
}
