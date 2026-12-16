//! The mutant gate of the project tools, on the rig of the project tests.

use std::sync::Arc;

use littleguy_stores::SqliteStores;
use littleguy_stores::mutant_runs::{MutantEnding, MutantRun, Opener, RunState};
use serde_json::{Value, json};
use tokio::sync::Notify;

use super::{Gate, PrGate, pr_gate};
use crate::projects::tests::{Rig, rig_with};

pub const BASE_TEST: &str = "use super::*;\n#[test]\nfn adds() { assert_eq!(add(1, 1), 2); }\n";

fn run(state: RunState, verdict: Option<&str>) -> MutantRun {
    MutantRun {
        id: 4,
        project: String::from("app"),
        branch: String::from("lg/mark/x"),
        head: String::from("0123456789abcdef"),
        fork: String::from("f"),
        state,
        verdict: verdict.map(str::to_owned),
        reason: String::from("the host has no cargo-mutants"),
        counted: 6,
        lost: 0,
        gained: 2,
        missed: 1,
        survivors: vec![String::from("src/calc.rs:2:32: replace > with == in big")],
        files: Vec::new(),
        tests: Vec::new(),
        note: String::new(),
        queued_ms: 0,
        started_ms: None,
        ended_ms: None,
        pr_url: None,
        opened_by: None,
    }
}

#[test]
fn open_pr_follows_the_verdict_of_the_head() {
    let head = "0123456789abcdef";
    assert_eq!(pr_gate(None, head), PrGate::Open(None));
    // A run of another head does not bind the branch.
    assert_eq!(
        pr_gate(Some(&run(RunState::Queued, None)), "other"),
        PrGate::Open(None)
    );
    assert_eq!(
        pr_gate(Some(&run(RunState::Superseded, None)), head),
        PrGate::Open(None)
    );
    for state in [RunState::Queued, RunState::Running] {
        let PrGate::Refuse(why) = pr_gate(Some(&run(state, None)), head) else {
            panic!("{state:?} opens");
        };
        assert!(why.contains("the mutant gate is measuring"), "{why}");
    }
    let mut capped = run(RunState::Queued, None);
    capped.note = String::from("waits for the daily cap of mutant runs");
    let PrGate::Refuse(why) = pr_gate(Some(&capped), head) else {
        panic!("a capped run opens");
    };
    assert!(why.contains("daily cap"), "{why}");
    let PrGate::Open(Some((4, line))) = pr_gate(Some(&run(RunState::Done, Some("gain"))), head)
    else {
        panic!("a gain does not open");
    };
    assert!(line.starts_with("Mutant gate: gain."), "{line}");
    assert!(line.contains("6 mutants counted"), "{line}");
    let PrGate::Refuse(why) = pr_gate(Some(&run(RunState::Done, Some("no_gain"))), head) else {
        panic!("no gain opens");
    };
    assert!(why.contains("no gain"), "{why}");
    assert!(why.contains("replace > with =="), "{why}");
    assert!(why.contains("anyway"), "{why}");
    let PrGate::Open(Some((_, line))) =
        pr_gate(Some(&run(RunState::Done, Some("unmeasured"))), head)
    else {
        panic!("unmeasured does not open");
    };
    assert!(line.contains("unmeasured"), "{line}");
    assert!(line.contains("cargo-mutants"), "{line}");
}

/// A rig whose base holds `src/calc.rs` and its tests, with the gate on.
pub fn gated(on: bool) -> (Rig, Arc<SqliteStores>, Arc<Notify>) {
    let stores = Arc::new(SqliteStores::open_in_memory().unwrap());
    let wake = Arc::new(Notify::new());
    let gate = Gate {
        stores: Arc::clone(&stores),
        wake: Arc::clone(&wake),
    };
    let rig = rig_with(
        false,
        &[
            ("Cargo.toml", "[package]\nname = \"app\"\n"),
            (
                "src/calc.rs",
                "pub fn add(a: i32, b: i32) -> i32 { a + b }\n",
            ),
            ("src/calc/tests.rs", BASE_TEST),
        ],
        |mut config| {
            config.mutants.on = on;
            config
        },
        |projects| projects.with_gate(gate),
    );
    (rig, stores, wake)
}

pub async fn push(rig: &Rig, topic: &str, files: &[(&str, &str)]) -> Value {
    rig.ok("project_sync", json!({"project": "app"})).await;
    for (path, text) in files {
        let path = rig.checkout().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    rig.ok(
        "propose_branch",
        json!({"project": "app", "topic": topic, "message": "Change calc"}),
    )
    .await
}

async fn open(rig: &Rig, topic: &str) -> Result<Value, autumn_harvest_agent::AgentError> {
    rig.call(
        "open_pr",
        json!({"project": "app", "topic": topic, "title": "Calc", "body": "Why."}),
    )
    .await
}

fn finish(stores: &SqliteStores, id: i64, verdict: &str) {
    stores.start_mutant_run(id, 1, 10).unwrap();
    let ending = MutantEnding {
        verdict: verdict.to_owned(),
        reason: String::new(),
        counted: 3,
        lost: 0,
        gained: 1,
        missed: 1,
        survivors: vec![String::from("src/calc.rs:1:37: replace + with - in add")],
    };
    assert!(stores.finish_mutant_run(id, &ending, 2).unwrap());
}

#[tokio::test]
async fn a_push_that_changes_tests_queues_a_run_and_open_pr_waits() {
    let (rig, stores, wake) = gated(true);
    let pushed = push(
        &rig,
        "calc",
        &[(
            "src/calc/tests.rs",
            "use super::*;\n#[test]\nfn adds() { assert_eq!(add(2, 3), 5); }\n",
        )],
    )
    .await;
    let id = pushed["mutant_gate"]["run"]
        .as_i64()
        .expect("no run queued");
    // The runner hears of the new run at once.
    tokio::time::timeout(std::time::Duration::from_secs(1), wake.notified())
        .await
        .unwrap();
    let queued = stores.mutant_run(id).unwrap().unwrap();
    assert_eq!(queued.branch, "lg/mark/calc");
    assert_eq!(queued.head, pushed["commit"].as_str().unwrap());
    assert_eq!(queued.files, vec!["src/calc.rs"]);
    assert_eq!(queued.tests, vec!["src/calc/tests.rs"]);
    let why = open(&rig, "calc").await.unwrap_err().to_string();
    assert!(why.contains("the mutant gate is measuring"), "{why}");
    assert_eq!(rig.api.calls.lock().unwrap().len(), 0);
    // The status shows the run to the agent.
    let status = rig.ok("project_status", json!({"project": "app"})).await;
    assert_eq!(status["mutant_gate"][0]["state"], "queued", "{status}");
    finish(&stores, id, "no_gain");
    let why = open(&rig, "calc").await.unwrap_err().to_string();
    assert!(why.contains("no gain"), "{why}");
    assert!(why.contains("replace + with - in add"), "{why}");
    let status = rig.ok("project_status", json!({"project": "app"})).await;
    assert_eq!(status["mutant_gate"][0]["verdict"], "no_gain", "{status}");
    assert_eq!(
        status["mutant_gate"][0]["survivors"][0],
        "src/calc.rs:1:37: replace + with - in add"
    );
}

#[tokio::test]
async fn a_gain_opens_the_pr_and_states_the_verdict() {
    let (rig, stores, _wake) = gated(true);
    let pushed = push(
        &rig,
        "calc",
        &[("tests/more.rs", "#[test]\nfn more() {}\n")],
    )
    .await;
    let id = pushed["mutant_gate"]["run"].as_i64().unwrap();
    // An integration test of the root crate mutates its `src/`.
    assert_eq!(
        stores.mutant_run(id).unwrap().unwrap().files,
        vec!["src/calc.rs", "src/lib.rs"]
    );
    finish(&stores, id, "gain");
    let opened = open(&rig, "calc").await.unwrap();
    assert_eq!(opened["url"], "https://github.com/acme/app/pull/7");
    let calls = rig.api.calls.lock().unwrap().clone();
    let body: Value = serde_json::from_slice(&calls[0].body).unwrap();
    let text = body["body"].as_str().unwrap();
    assert!(text.starts_with("Why.\n\nMutant gate: gain."), "{text}");
    let run = stores.mutant_run(id).unwrap().unwrap();
    assert_eq!(
        run.pr_url.as_deref(),
        Some("https://github.com/acme/app/pull/7")
    );
    assert_eq!(run.opened_by, Some(Opener::Agent));
}

#[tokio::test]
async fn a_push_with_no_test_change_or_with_the_gate_off_runs_no_gate() {
    let (rig, stores, _wake) = gated(true);
    let pushed = push(
        &rig,
        "code",
        &[(
            "src/calc.rs",
            "pub fn add(a: i32, b: i32) -> i32 { b + a }\n",
        )],
    )
    .await;
    assert!(pushed.get("mutant_gate").is_none(), "{pushed}");
    open(&rig, "code").await.unwrap();
    assert_eq!(stores.mutant_runs(None, 10).unwrap(), Vec::new());

    let (rig, stores, _wake) = gated(false);
    let pushed = push(&rig, "calc", &[("src/calc/tests.rs", "// none\n")]).await;
    assert!(pushed.get("mutant_gate").is_none(), "{pushed}");
    open(&rig, "calc").await.unwrap();
    assert_eq!(stores.mutant_runs(None, 10).unwrap(), Vec::new());
}

#[tokio::test]
async fn the_old_arm_puts_back_the_tests_of_the_base() {
    let (rig, stores, _wake) = gated(true);
    let changed = "use super::*;\n#[test]\nfn adds() { assert_eq!(add(2, 3), 5); }\n";
    let pushed = push(
        &rig,
        "calc",
        &[
            ("src/calc/tests.rs", changed),
            ("tests/new.rs", "#[test]\nfn new() {}\n"),
            ("benches/speed.rs", "fn main() {}\n"),
            (
                "src/calc.rs",
                "pub fn add(a: i32, b: i32) -> i32 { a + b + 0 }\n",
            ),
        ],
    )
    .await;
    let id = pushed["mutant_gate"]["run"].as_i64().unwrap();
    let run = stores.mutant_run(id).unwrap().unwrap();
    let root = rig.dir.join(".mutants-test");
    let project = rig.projects.config.project("app").unwrap().clone();
    let (new, old) = rig
        .projects
        .build_arms(&project, &run, &root)
        .await
        .unwrap();
    let read = |dir: &std::path::Path, path: &str| std::fs::read_to_string(dir.join(path)).ok();
    // The source is the head in both arms.
    assert_eq!(read(&new, "src/calc.rs"), read(&old, "src/calc.rs"));
    assert!(read(&new, "src/calc.rs").unwrap().contains("a + b + 0"));
    // The tests differ: new has the branch, old has the base.
    assert_eq!(read(&new, "src/calc/tests.rs").as_deref(), Some(changed));
    assert_eq!(read(&old, "src/calc/tests.rs").as_deref(), Some(BASE_TEST));
    // A test file that the branch adds is empty in old, so a `mod` line
    // of the branch still builds there.
    assert!(read(&new, "tests/new.rs").unwrap().contains("fn new"));
    assert_eq!(read(&old, "tests/new.rs").as_deref(), Some(""));
    // A bench that the branch adds is not in old.
    assert!(read(&new, "benches/speed.rs").is_some());
    assert!(read(&old, "benches/speed.rs").is_none());
    // The checkout and its index stay as they were.
    let status = rig.ok("project_status", json!({"project": "app"})).await;
    assert_eq!(status["changed"], json!([]), "{status}");
}

#[tokio::test]
async fn the_owner_opens_a_no_gain_branch_anyway_once() {
    let (rig, stores, _wake) = gated(true);
    let pushed = push(&rig, "calc", &[("src/calc/tests.rs", "// none\n")]).await;
    let id = pushed["mutant_gate"]["run"].as_i64().unwrap();
    // A run that still measures does not open.
    let why = rig.projects.open_anyway(id).await.unwrap_err();
    assert!(why.contains("not a no-gain run"), "{why}");
    finish(&stores, id, "no_gain");
    let url = rig.projects.open_anyway(id).await.unwrap();
    assert_eq!(url, "https://github.com/acme/app/pull/7");
    let calls = rig.api.calls.lock().unwrap().clone();
    let body: Value = serde_json::from_slice(&calls[0].body).unwrap();
    // The title is the subject of the head commit.
    assert_eq!(body["title"], "Change calc");
    let text = body["body"].as_str().unwrap();
    assert!(text.contains("Mutant gate: no gain."), "{text}");
    assert!(text.contains("The owner opened it anyway."), "{text}");
    assert!(text.contains("replace + with - in add"), "{text}");
    let run = stores.mutant_run(id).unwrap().unwrap();
    assert_eq!(run.opened_by, Some(Opener::Owner));
    // A second open does not post again.
    let why = rig.projects.open_anyway(id).await.unwrap_err();
    assert!(why.contains("opened"), "{why}");
    assert_eq!(rig.api.calls.lock().unwrap().len(), 1);
    // An unknown run does not open.
    let why = rig.projects.open_anyway(999).await.unwrap_err();
    assert!(why.contains("no mutant run 999"), "{why}");
}

#[tokio::test]
async fn the_owner_cannot_open_a_run_that_a_newer_push_replaces() {
    let (rig, stores, _wake) = gated(true);
    let first = push(&rig, "calc", &[("src/calc/tests.rs", "// one\n")]).await;
    let old = first["mutant_gate"]["run"].as_i64().unwrap();
    finish(&stores, old, "no_gain");
    let second = push(&rig, "calc", &[("src/calc/tests.rs", "// two\n")]).await;
    let new = second["mutant_gate"]["run"].as_i64().unwrap();
    assert_ne!(old, new);
    let why = rig.projects.open_anyway(old).await.unwrap_err();
    assert!(why.contains("newer run"), "{why}");
    assert_eq!(rig.api.calls.lock().unwrap().len(), 0);
}

#[tokio::test]
async fn the_old_arm_brings_back_a_test_that_the_branch_deletes() {
    let (rig, stores, _wake) = gated(true);
    rig.ok("project_sync", json!({"project": "app"})).await;
    std::fs::remove_file(rig.checkout().join("src/calc/tests.rs")).unwrap();
    let pushed = rig
        .ok(
            "propose_branch",
            json!({"project": "app", "topic": "drop", "message": "Drop tests"}),
        )
        .await;
    let id = pushed["mutant_gate"]["run"].as_i64().unwrap();
    let run = stores.mutant_run(id).unwrap().unwrap();
    let root = rig.dir.join(".mutants-drop");
    let project = rig.projects.config.project("app").unwrap().clone();
    let (new, old) = rig
        .projects
        .build_arms(&project, &run, &root)
        .await
        .unwrap();
    assert!(!new.join("src/calc/tests.rs").exists());
    assert_eq!(
        std::fs::read_to_string(old.join("src/calc/tests.rs")).unwrap(),
        BASE_TEST
    );
}

#[tokio::test]
async fn an_arm_needs_a_checkout() {
    let (rig, stores, _wake) = gated(true);
    let pushed = push(&rig, "calc", &[("src/calc/tests.rs", "// none\n")]).await;
    let id = pushed["mutant_gate"]["run"].as_i64().unwrap();
    let run = stores.mutant_run(id).unwrap().unwrap();
    std::fs::remove_dir_all(rig.dir.join(".git/app")).unwrap();
    let project = rig.projects.config.project("app").unwrap().clone();
    let why = rig
        .projects
        .build_arm(&project, &run, &rig.dir.join(".m"), super::Arm::New)
        .await
        .unwrap_err();
    assert!(why.contains("is not checked out"), "{why}");
}

#[tokio::test]
async fn open_pr_refuses_a_branch_that_moved_after_its_run() {
    let (rig, stores, _wake) = gated(true);
    let pushed = push(&rig, "calc", &[("src/calc/tests.rs", "// one\n")]).await;
    let id = pushed["mutant_gate"]["run"].as_i64().unwrap();
    finish(&stores, id, "no_gain");
    // The branch moves with no push of the tools, as a fetch of a push
    // from elsewhere does.
    let git = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .env("GIT_DIR", rig.dir.join(".git/app"))
            .env("GIT_WORK_TREE", rig.checkout())
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
    };
    git(&["commit", "--allow-empty", "-q", "-m", "Elsewhere"]);
    git(&["update-ref", "refs/remotes/origin/lg/mark/calc", "HEAD"]);
    let why = open(&rig, "calc").await.unwrap_err().to_string();
    assert!(why.contains("moved after the mutant gate"), "{why}");
    // The owner cannot open the run of the old head either.
    let why = rig.projects.open_anyway(id).await.unwrap_err();
    assert!(why.contains("moved after run"), "{why}");
    assert_eq!(rig.api.calls.lock().unwrap().len(), 0);
}

#[tokio::test]
async fn the_status_shows_the_newest_run_of_each_branch() {
    let (rig, _stores, _wake) = gated(true);
    push(&rig, "a", &[("src/calc/tests.rs", "// one\n")]).await;
    let second = push(&rig, "a", &[("src/calc/tests.rs", "// two\n")]).await;
    push(&rig, "b", &[("src/calc/tests.rs", "// three\n")]).await;
    let status = rig.ok("project_status", json!({"project": "app"})).await;
    let runs = status["mutant_gate"].as_array().unwrap();
    assert_eq!(runs.len(), 2, "{status}");
    let a = runs
        .iter()
        .find(|run| run["branch"] == "lg/mark/a")
        .unwrap();
    assert_eq!(a["head"], second["commit"]);
}

#[tokio::test]
async fn open_anyway_needs_a_gate() {
    let rig = crate::projects::tests::rig(false);
    let why = rig.projects.open_anyway(1).await.unwrap_err();
    assert!(why.contains("the mutant gate is off"), "{why}");
}
