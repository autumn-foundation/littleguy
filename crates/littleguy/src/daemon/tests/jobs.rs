//! Background jobs end to end on the daemon (ADR `background-jobs`): the
//! assistant starts a job, the job ends after the turn, a wake is booked,
//! and a status that sees the end cancels the wake.

use std::time::Duration;

use autumn_harvest::sandbox::SandboxBackend;
use littleguy_core::{JobsConfig, RunLimits, SandboxApprove, SandboxBackend as BackendKind};

use super::*;
use crate::scripts::testing::EchoBackend;

const START: &str =
    r#"use start_job {"runtime": "sh", "code": "cargo build", "args": ["--release"]}"#;

fn jobs_config() -> Config {
    let mut config = config();
    // `approve = "local"` with no network runs each call unasked.
    config.sandbox = Some(littleguy_core::SandboxConfig {
        backend: BackendKind::Process,
        network: false,
        approve: SandboxApprove::Local,
        files: littleguy_core::SandboxFiles::Shared,
        limits: littleguy_core::SandboxLimits::default(),
        env: littleguy_core::RunEnv::default(),
    });
    config.jobs = Some(JobsConfig {
        running: 2,
        limits: RunLimits::default(),
    });
    config
}

fn open_jobs(dir: &Path, config: &Config, backend: &Arc<EchoBackend>) -> Daemon {
    let runtime = crate::sandbox::job_runtime_on(
        Arc::clone(backend) as Arc<dyn SandboxBackend>,
        config.sandbox.as_ref().unwrap(),
        &RunLimits::default(),
        2,
    )
    .unwrap();
    let extras = Extras {
        jobs: Some(runtime),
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

/// The text of a reply. A failure prints no reply, so it logs no
/// conversation.
fn text(response: &Response) -> String {
    let Response::Reply { text, .. } = response else {
        panic!("not a reply");
    };
    text.clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_job_ends_after_the_turn_and_books_a_wake() {
    let dir = tempfile::tempdir().unwrap();
    let backend = Arc::new(EchoBackend::default());
    let config = jobs_config();
    let mut daemon = open_jobs(dir.path(), &config, &backend);
    let started = text(&daemon.handle_request(UID, request("j-1", START)).await);
    assert!(started.contains("\"state\":\"running\""));
    let id = started
        .split("\"job\":\"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .unwrap()
        .to_owned();
    let stores = daemon.kit.stores().unwrap();
    let mut wakes = Vec::new();
    for _ in 0..200 {
        wakes = stores.pending_wakes().unwrap();
        if !wakes.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(backend.runs(), 1);
    assert_eq!(wakes.len(), 1, "the end booked a wake");
    assert!(wakes[0].about.contains(&id), "{}", wakes[0].about);
    assert!(wakes[0].about.contains("exited 0"), "{}", wakes[0].about);
    let status = format!(r#"use job_status {{"job": "{id}"}}"#);
    let seen = text(&daemon.handle_request(UID, request("j-2", &status)).await);
    assert!(seen.contains("--release"), "the argv reached the run");
    assert!(
        stores.pending_wakes().unwrap().is_empty(),
        "a status that sees the end cancels the wake"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_build_without_jobs_has_no_job_tools() {
    let dir = tempfile::tempdir().unwrap();
    let backend = Arc::new(EchoBackend::default());
    let mut config = jobs_config();
    config.jobs = None;
    let mut daemon = open_jobs(dir.path(), &config, &backend);
    daemon.handle_request(UID, request("j-1", START)).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(backend.runs(), 0, "no [jobs], no job");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reload_that_turns_plans_on_gives_jobs_a_wake() {
    let dir = tempfile::tempdir().unwrap();
    let backend = Arc::new(EchoBackend::default());
    let mut config = jobs_config();
    config.tools.plans = false;
    let mut daemon = open_jobs(dir.path(), &config, &backend);
    // Without plans, an end books no wake.
    let first = text(&daemon.handle_request(UID, request("j-1", START)).await);
    assert!(first.contains("\"state\":\"running\""));
    for _ in 0..50 {
        if backend.runs() == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tokio::time::sleep(Duration::from_millis(50)).await;
    let stores = daemon.kit.stores().unwrap();
    assert!(
        stores.pending_wakes().unwrap().is_empty(),
        "no plans, no wake"
    );
    // The kept registry takes the waker of the reload.
    config.tools.plans = true;
    daemon.reload(config).unwrap();
    daemon.handle_request(UID, request("j-2", START)).await;
    let mut wakes = Vec::new();
    for _ in 0..200 {
        wakes = stores.pending_wakes().unwrap();
        if !wakes.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(backend.runs(), 2);
    assert_eq!(wakes.len(), 1, "the reload gave the jobs a waker");
}

/// zerg writes no `[jobs]` section. An agent with a project Sprite still
/// needs the job tools, and the wake at the end of a job.
#[cfg(feature = "project-sprite")]
#[tokio::test(flavor = "multi_thread")]
async fn a_project_sprite_gives_jobs_and_a_wake_with_no_jobs_section() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = config();
    config.tools.plans = true;
    assert!(config.jobs.is_none() && config.sandbox.is_none());
    let mut daemon = Daemon::open_with(
        &dir.path().join("lg.db"),
        &config,
        Arc::new(MemoryModel::default()),
        UID,
        false,
        Extras::default(),
    )
    .unwrap();
    assert!(daemon.kit.jobs_of(&config, None).is_none());
    #[cfg(feature = "followups")]
    assert!(daemon.kit.job_waker(&config).unwrap().is_none());
    let rig = crate::projects::tests::rig(false);
    daemon.kit.sprite_projects = Some(Arc::clone(&rig.projects));
    let jobs = daemon.kit.jobs_of(&config, None).unwrap();
    assert!(!jobs.has_sandbox());
    // Regression: a job had a row in the store only where a wake came. A
    // config with no plans has no waker, as here.
    assert!(jobs.is_kept(), "a restart keeps the job with no waker too");
    #[cfg(feature = "followups")]
    assert!(daemon.kit.job_waker(&config).unwrap().is_some());
}

#[cfg(feature = "project-sprite")]
#[tokio::test]
async fn saved_results_need_no_configured_sprite_or_sandbox() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("lg.db");
    let mut config = config();
    config.tools.plans = true;
    let open = || {
        Daemon::open_with(
            &path,
            &config,
            Arc::new(MemoryModel::default()),
            UID,
            false,
            Extras::default(),
        )
        .unwrap()
    };
    let id = crate::jobs::JobId::new("older-1");
    let result = serde_json::json!({"state":"ended", "stdout":"ok"});
    open()
        .kit
        .stores()
        .unwrap()
        .save_job_result(&id, "call", &result)
        .unwrap();
    let mut daemon = open();
    #[cfg(feature = "followups")]
    assert!(daemon.kit.job_waker(&config).unwrap().is_some());
    let jobs = daemon.kit.jobs_of(&config, None).unwrap();
    assert_eq!(jobs.status(id.as_str()).unwrap(), result);
}

/// The daemon gives `run_code` the index of the owner (ADR
/// `a-code-search-asks-the-index`): the search runs on the project Sprite,
/// its result stays, and the answer comes beside it.
///
/// The fake Sprite runs the code in the shell of this machine, so it needs
/// Unix. The tests in `reflexes` cover the reflex on each system.
#[cfg(all(unix, feature = "index-reflex"))]
#[tokio::test(flavor = "multi_thread")]
async fn a_code_search_on_a_project_sprite_gets_the_answer_of_the_index() {
    use autumn_harvest_agent::{FnTool, RunId, ToolContext, ToolEffect};

    let dir = tempfile::tempdir().unwrap();
    let config = config();
    let mut daemon = Daemon::open_with(
        &dir.path().join("lg.db"),
        &config,
        Arc::new(MemoryModel::default()),
        UID,
        false,
        Extras::default(),
    )
    .unwrap();
    let (rig, _fake) = crate::projects::sprite::tests::sprite_rig(false).await;
    rig.ok("project_sync", serde_json::json!({"project": "app"}))
        .await;
    daemon.kit.sprite_projects = Some(Arc::clone(&rig.projects));
    let index = FnTool::new(
        crate::reflexes::index::TOOL,
        "The index.",
        serde_json::json!({}),
        |_| async {
            Ok(serde_json::json!({"ok": true, "anchors": [
                {"name": "a", "repo_relative_path": "src/lib.rs", "span": {"start_line": 1}}
            ]}))
        },
    )
    .effect(ToolEffect::ReadOnly)
    .shared();
    let guard = daemon.kit.guard(
        &config,
        config.flow.rules(),
        None,
        crate::guard::Always::default(),
        &[index],
    );
    let code = guard.run_code().unwrap();
    // The first op that is not held back.
    let run = crate::reflexes::measure::tests::runs("index", 1, 0)
        .0
        .remove(0);
    let run = &run;
    let search = |script: &'static str, call: &'static str| {
        let code = &code;
        async move {
            let input = serde_json::json!({"project": "app", "runtime": "bash", "code": script});
            let ctx = ToolContext::new(RunId::new(run.as_str()), call);
            code.execute(input, &ctx).await.unwrap()
        }
    };
    // `a` is too short for a name, so this search stays as it is.
    let plain = search("grep -rn 'fn a' src", "c1").await;
    assert!(
        plain["stdout"].as_str().unwrap().contains("fn a()"),
        "{plain}"
    );
    assert!(plain.get(crate::guard::REFLEX_KEY).is_none());
    assert!(!daemon.kit.untrusted.seen());
    let named = search("grep -rn route_gate src; echo done", "c2").await;
    assert_eq!(named["stdout"], "done\n");
    let text = named[crate::guard::REFLEX_KEY][0]["text"].as_str().unwrap();
    assert!(text.contains("`a` is at src/lib.rs:1."), "{text}");
    assert!(daemon.kit.untrusted.seen());
}

/// With `[projects]` and `[sandbox]`, and nothing else, `run_code` runs in the
/// checkout on this machine.
#[cfg(all(
    feature = "host-code",
    feature = "projects",
    any(target_os = "linux", target_os = "macos")
))]
#[tokio::test(flavor = "multi_thread")]
async fn a_laptop_runs_code_in_its_own_checkout() {
    use autumn_harvest_agent::{RunId, ToolContext};

    let dir = tempfile::tempdir().unwrap();
    let text = "owner = \"mark\"\n[sandbox]\nbackend = \"host\"\nnetwork = true\n";
    let config = Config::parse(text).unwrap();
    let mut daemon = Daemon::open(
        &dir.path().join("lg.db"),
        &config,
        Arc::new(MemoryModel::default()),
        UID,
        false,
    )
    .unwrap();
    let rig = crate::projects::tests::rig(false);
    rig.ok("project_sync", serde_json::json!({"project": "app"}))
        .await;
    daemon.kit.local_projects = Some(Arc::clone(&rig.projects));
    let run_code = |sandbox: Option<crate::sandbox::Runtime>| {
        let always = crate::guard::Always::default();
        let guard = daemon
            .kit
            .guard(&config, config.flow.rules(), sandbox, always, &[]);
        guard.run_code()
    };
    let code = run_code(daemon.kit.sandbox.clone()).unwrap();
    let call = |input: serde_json::Value| {
        let code = Arc::clone(&code);
        async move {
            let ctx = ToolContext::new(RunId::new("r"), "c");
            code.execute(input, &ctx).await.unwrap()
        }
    };
    let input = serde_json::json!({"project": "app", "runtime": "sh", "code": "cat src/lib.rs"});
    assert_eq!(call(input).await["stdout"], "fn a() {}\nfn b() {}\n");
    // A call with no project still runs in the work folder.
    let input = serde_json::json!({"runtime": "sh", "code": "pwd"});
    let here = std::env::current_dir().unwrap();
    assert_eq!(call(input).await["stdout"], format!("{}\n", here.display()));
    // A sandbox that did not start runs nothing.
    assert!(run_code(None).is_none());
}
