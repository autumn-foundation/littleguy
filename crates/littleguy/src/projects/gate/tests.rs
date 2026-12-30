//! The mutant gate of the project tools, on the rig of the project tests.

use std::path::Path;
use std::sync::Arc;

use littleguy_stores::SqliteStores;
use littleguy_stores::mutant_runs::{MutantEnding, MutantRun, Opener, RunState};
use serde_json::{Value, json};
use tokio::sync::Notify;

use super::{Gate, PrGate, old_commit, pr_gate};
use crate::projects::sprite::tests::{Fake, TOKEN};
use crate::projects::tests::{Rig, rig_with, sh_git};
use crate::projects::zerg::Zerg;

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
        reason: verdict
            .filter(|verdict| *verdict == "unmeasured")
            .map_or_else(String::new, |_| {
                String::from("the host has no cargo-mutants")
            }),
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

/// What the PR body says of run 4, whose PR opens.
fn says(gate: PrGate) -> String {
    let PrGate::Open {
        run: Some(4),
        says: Some(line),
    } = gate
    else {
        panic!("{gate:?} does not open run 4");
    };
    line
}

#[test]
fn open_pr_follows_the_verdict_of_the_head() {
    let head = "0123456789abcdef";
    assert_eq!(pr_gate(None, head), PrGate::PLAIN);
    // A run of another head does not bind the branch.
    assert_eq!(
        pr_gate(Some(&run(RunState::Queued, None)), "other"),
        PrGate::PLAIN
    );
    assert_eq!(
        pr_gate(Some(&run(RunState::Superseded, None)), head),
        PrGate::PLAIN
    );
    // A run that still measures holds nothing up.
    for state in [RunState::Queued, RunState::Running] {
        let line = says(pr_gate(Some(&run(state, None)), head));
        assert!(line.contains("still measuring"), "{line}");
    }
    let line = says(pr_gate(Some(&run(RunState::Done, Some("gain"))), head));
    assert!(line.starts_with("Mutant gate: gain."), "{line}");
    assert!(line.contains("6 mutants counted"), "{line}");
    let PrGate::Refuse(why) = pr_gate(Some(&run(RunState::Done, Some("no_gain"))), head) else {
        panic!("no gain opens");
    };
    assert!(why.contains("no gain"), "{why}");
    assert!(why.contains("replace > with =="), "{why}");
    assert!(why.contains("anyway"), "{why}");
    let line = says(pr_gate(
        Some(&run(RunState::Done, Some("unmeasured"))),
        head,
    ));
    assert!(line.contains("unmeasured"), "{line}");
    assert!(line.contains("cargo-mutants"), "{line}");
}

/// A rig whose base holds `src/calc.rs` and its tests, on a project Sprite
/// of a fake zerg. `on` turns the gate on.
pub async fn gated(on: bool) -> (Rig, Arc<SqliteStores>, Arc<Notify>, Fake) {
    gated_with(
        on,
        true,
        &[
            ("Cargo.toml", "[package]\nname = \"app\"\n"),
            (
                "src/calc.rs",
                "pub fn add(a: i32, b: i32) -> i32 { a + b }\n",
            ),
            ("src/calc/tests.rs", BASE_TEST),
        ],
    )
    .await
}

/// [`gated`] with the files of `seed`. `sprite` says whether the project
/// has a project Sprite.
pub async fn gated_with(
    on: bool,
    sprite: bool,
    seed: &[(&str, &str)],
) -> (Rig, Arc<SqliteStores>, Arc<Notify>, Fake) {
    let stores = Arc::new(SqliteStores::open_in_memory().unwrap());
    let wake = Arc::new(Notify::new());
    let gate = Gate {
        stores: Arc::clone(&stores),
        wake: Arc::clone(&wake),
    };
    let fake = Fake::start(&tempfile::tempdir().unwrap().keep()).await;
    let zerg = Zerg::at(&fake.base, String::from(TOKEN)).unwrap();
    let rig = rig_with(
        false,
        seed,
        |mut config| {
            config.mutants.on = on;
            config.projects[0].sprite = sprite;
            config
        },
        |projects| projects.with_gate(gate).with_zerg(zerg),
    );
    (rig, stores, wake, fake)
}

pub async fn push(rig: &Rig, fake: &Fake, topic: &str, files: &[(&str, &str)]) -> Value {
    push_in(rig, &fake.tree(), topic, files).await
}

/// Pushes `files` of the work tree `tree`.
async fn push_in(rig: &Rig, tree: &Path, topic: &str, files: &[(&str, &str)]) -> Value {
    rig.ok("project_sync", json!({"project": "app"})).await;
    for (path, text) in files {
        let path = tree.join(path);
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
async fn a_push_that_changes_tests_queues_a_run_and_a_no_gain_holds_the_pr() {
    let (rig, stores, wake, fake) = gated(true).await;
    let pushed = push(
        &rig,
        &fake,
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
async fn open_pr_waits_for_no_run() {
    let (rig, stores, _wake, fake) = gated(true).await;
    let pushed = push(&rig, &fake, "calc", &[("src/calc/tests.rs", "// one\n")]).await;
    let id = pushed["mutant_gate"]["run"].as_i64().unwrap();
    let note = pushed["mutant_gate"]["note"].as_str().unwrap();
    assert!(note.contains("Do not wait"), "{note}");
    assert!(
        pushed["next"].as_str().unwrap().starts_with("open a PR"),
        "{pushed}"
    );
    let opened = open(&rig, "calc").await.unwrap();
    let calls = rig.api.calls.lock().unwrap().clone();
    let body: Value = serde_json::from_slice(&calls[0].body).unwrap();
    let text = body["body"].as_str().unwrap();
    assert!(text.contains("still measuring"), "{text}");
    // The run knows its PR, and it still ends with a verdict.
    let run = stores.mutant_run(id).unwrap().unwrap();
    assert_eq!(run.pr_url.as_deref(), opened["url"].as_str());
    finish(&stores, id, "no_gain");
}

/// GitHub holds the PR 7 with `body`, and takes a write to it.
fn pr_at_github(rig: &Rig, state: &str, draft: bool, body: &str) {
    let pull = json!({"number": 7, "state": state, "draft": draft, "body": body});
    rig.api
        .answer("/repos/acme/app/pulls/7", 200, pull.to_string());
    rig.api
        .answer("PATCH /repos/acme/app/pulls/7", 200, pull.to_string());
}

/// The body of each write to an open PR.
fn pr_edits(rig: &Rig) -> Vec<Value> {
    let calls = rig.api.calls.lock().unwrap().clone();
    calls
        .iter()
        .filter(|call| call.method == "PATCH")
        .map(|call| {
            assert_eq!(call.path, "/repos/acme/app/pulls/7");
            serde_json::from_slice(&call.body).unwrap()
        })
        .collect()
}

/// A run whose PR opened while it measured, and the body of that PR.
async fn opened_early() -> (Rig, Arc<SqliteStores>, i64, Fake, String) {
    let (rig, stores, _wake, fake) = gated(true).await;
    let pushed = push(&rig, &fake, "calc", &[("src/calc/tests.rs", "// one\n")]).await;
    let id = pushed["mutant_gate"]["run"].as_i64().unwrap();
    open(&rig, "calc").await.unwrap();
    let calls = rig.api.calls.lock().unwrap().clone();
    let sent: Value = serde_json::from_slice(&calls[0].body).unwrap();
    let body = sent["body"].as_str().unwrap().to_owned();
    (rig, stores, id, fake, body)
}

#[tokio::test]
async fn the_verdict_replaces_its_line_in_the_open_pr() {
    let (rig, stores, id, _fake, body) = opened_early().await;
    // A person wrote below the line on the web, with the line ends of a form.
    let edited = format!("{}\r\n\r\nA note of a person.", body.replace('\n', "\r\n"));
    pr_at_github(&rig, "open", true, &edited);
    finish(&stores, id, "no_gain");
    rig.projects.tell_pr(id).await;
    let edits = pr_edits(&rig);
    assert_eq!(edits.len(), 1);
    // The text alone changes.
    assert_eq!(edits[0].as_object().unwrap().len(), 1);
    let text = edits[0]["body"].as_str().unwrap();
    assert!(
        text.starts_with("Why.\r\n\r\nMutant gate: no gain. 3 mutants counted"),
        "{text}"
    );
    assert!(text.ends_with(".\r\n\r\nA note of a person."), "{text}");
    assert!(!text.contains("still measuring"), "{text}");
    // A PR that says the verdict already gets no second write.
    pr_at_github(&rig, "open", true, text);
    rig.projects.tell_pr(id).await;
    assert_eq!(pr_edits(&rig).len(), 1);
}

#[tokio::test]
async fn a_later_push_writes_its_verdict_into_the_same_pr() {
    let (rig, stores, first, fake, body) = opened_early().await;
    let pushed = push(&rig, &fake, "calc", &[("src/calc/tests.rs", "// two\n")]).await;
    let second = pushed["mutant_gate"]["run"].as_i64().unwrap();
    assert_ne!(first, second);
    pr_at_github(&rig, "open", true, &body);
    // The run that the push replaced has no verdict to tell.
    rig.projects.tell_pr(first).await;
    assert_eq!(pr_edits(&rig).len(), 0);
    finish(&stores, second, "gain");
    rig.projects.tell_pr(second).await;
    let edits = pr_edits(&rig);
    let text = edits[0]["body"].as_str().unwrap();
    assert!(text.contains("Mutant gate: gain."), "{text}");
    let head = stores.mutant_run(second).unwrap().unwrap().head;
    assert!(text.contains(&head[..12]), "{text}");
}

#[tokio::test]
async fn only_an_open_draft_that_still_has_the_line_changes() {
    let (rig, stores, id, _fake, body) = opened_early().await;
    finish(&stores, id, "gain");
    for (state, draft, text) in [
        ("closed", true, body.as_str()),
        ("open", false, body.as_str()),
        ("open", true, "A person wrote this text again."),
    ] {
        pr_at_github(&rig, state, draft, text);
        rig.projects.tell_pr(id).await;
    }
    // A read that fails writes nothing.
    rig.api.answer("/repos/acme/app/pulls/7", 502, "{}");
    rig.projects.tell_pr(id).await;
    assert_eq!(pr_edits(&rig).len(), 0);
}

#[tokio::test]
async fn a_run_with_no_pr_tells_nobody() {
    let (rig, stores, _wake, fake) = gated(true).await;
    let pushed = push(&rig, &fake, "calc", &[("src/calc/tests.rs", "// one\n")]).await;
    let id = pushed["mutant_gate"]["run"].as_i64().unwrap();
    finish(&stores, id, "gain");
    rig.projects.tell_pr(id).await;
    assert!(rig.api.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_project_with_no_sprite_runs_nothing_and_says_so() {
    let (rig, stores, _wake, _fake) =
        gated_with(true, false, &[("src/calc.rs", "pub fn a() {}\n")]).await;
    let tree = rig.checkout();
    let pushed = push_in(&rig, &tree, "calc", &[("tests/x.rs", "// one\n")]).await;
    let note = pushed["mutant_gate"]["note"].as_str().unwrap();
    assert!(note.contains("no Sprite of its own"), "{note}");
    assert_eq!(stores.mutant_runs(None, 10).unwrap(), Vec::new());
    open(&rig, "calc").await.unwrap();
    // A branch with no test change says nothing of the gate.
    push_in(&rig, &tree, "code", &[("src/calc.rs", "pub fn b() {}\n")]).await;
    std::fs::remove_file(tree.join("tests/x.rs")).ok();
    let calls = rig.api.calls.lock().unwrap().clone();
    let body: Value = serde_json::from_slice(&calls[0].body).unwrap();
    let text = body["body"].as_str().unwrap();
    assert!(text.contains("no Sprite of its own"), "{text}");
}

#[tokio::test]
async fn a_gain_opens_the_pr_and_states_the_verdict() {
    let (rig, stores, _wake, fake) = gated(true).await;
    let pushed = push(
        &rig,
        &fake,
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
    let (rig, stores, _wake, fake) = gated(true).await;
    let pushed = push(
        &rig,
        &fake,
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

    let (rig, stores, _wake, fake) = gated(false).await;
    let pushed = push(&rig, &fake, "calc", &[("src/calc/tests.rs", "// none\n")]).await;
    assert!(pushed.get("mutant_gate").is_none(), "{pushed}");
    open(&rig, "calc").await.unwrap();
    assert_eq!(stores.mutant_runs(None, 10).unwrap(), Vec::new());
}

#[tokio::test]
async fn the_old_arm_puts_back_the_tests_of_the_base() {
    let (rig, stores, _wake, fake) = gated(true).await;
    let changed = "use super::*;\n#[test]\nfn adds() { assert_eq!(add(2, 3), 5); }\n";
    let pushed = push(
        &rig,
        &fake,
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
    let (new, old) = arms(&rig, &run).await;
    let read = |commit: &str, path: &str| show(&rig, commit, path);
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
}

/// The commits of the new and the old arm of `run`.
async fn arms(rig: &Rig, run: &MutantRun) -> (String, String) {
    let project = rig.projects.config.project("app").unwrap();
    let git = rig.projects.shared_git(project);
    (run.head.clone(), old_commit(&git, run).await.unwrap())
}

/// The file `path` of `commit` in the git folder of the project.
fn show(rig: &Rig, commit: &str, path: &str) -> Option<String> {
    let git = |args: &[&str]| sh_git(&rig.dir, &[&["--git-dir", ".git/app"], args].concat());
    let listed = git(&["ls-tree", "--name-only", commit, path]);
    (!listed.is_empty()).then(|| git(&["show", &format!("{commit}:{path}")]))
}

#[tokio::test]
async fn the_owner_opens_a_no_gain_branch_anyway_once() {
    let (rig, stores, _wake, fake) = gated(true).await;
    let pushed = push(&rig, &fake, "calc", &[("src/calc/tests.rs", "// none\n")]).await;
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
    let (rig, stores, _wake, fake) = gated(true).await;
    let first = push(&rig, &fake, "calc", &[("src/calc/tests.rs", "// one\n")]).await;
    let old = first["mutant_gate"]["run"].as_i64().unwrap();
    finish(&stores, old, "no_gain");
    let second = push(&rig, &fake, "calc", &[("src/calc/tests.rs", "// two\n")]).await;
    let new = second["mutant_gate"]["run"].as_i64().unwrap();
    assert_ne!(old, new);
    let why = rig.projects.open_anyway(old).await.unwrap_err();
    assert!(why.contains("newer run"), "{why}");
    assert_eq!(rig.api.calls.lock().unwrap().len(), 0);
}

#[tokio::test]
async fn the_old_arm_brings_back_a_test_that_the_branch_deletes() {
    let (rig, stores, _wake, fake) = gated(true).await;
    rig.ok("project_sync", json!({"project": "app"})).await;
    std::fs::remove_file(fake.tree().join("src/calc/tests.rs")).unwrap();
    let pushed = rig
        .ok(
            "propose_branch",
            json!({"project": "app", "topic": "drop", "message": "Drop tests"}),
        )
        .await;
    let id = pushed["mutant_gate"]["run"].as_i64().unwrap();
    let run = stores.mutant_run(id).unwrap().unwrap();
    let (new, old) = arms(&rig, &run).await;
    assert_eq!(show(&rig, &new, "src/calc/tests.rs"), None);
    assert_eq!(
        show(&rig, &old, "src/calc/tests.rs").as_deref(),
        Some(BASE_TEST)
    );
}

#[tokio::test]
async fn open_pr_refuses_a_branch_that_moved_after_its_run() {
    let (rig, stores, _wake, fake) = gated(true).await;
    let pushed = push(&rig, &fake, "calc", &[("src/calc/tests.rs", "// one\n")]).await;
    let id = pushed["mutant_gate"]["run"].as_i64().unwrap();
    finish(&stores, id, "no_gain");
    // The branch moves with no push of the tools, as a fetch of a push
    // from elsewhere does.
    let git = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .env("GIT_DIR", rig.dir.join(".git/app"))
            .env("GIT_WORK_TREE", fake.tree())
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
    let (rig, _stores, _wake, fake) = gated(true).await;
    push(&rig, &fake, "a", &[("src/calc/tests.rs", "// one\n")]).await;
    let second = push(&rig, &fake, "a", &[("src/calc/tests.rs", "// two\n")]).await;
    push(&rig, &fake, "b", &[("src/calc/tests.rs", "// three\n")]).await;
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

#[test]
fn a_gain_of_a_small_build_says_what_it_left_out() {
    let mut small = run(RunState::Done, Some("gain"));
    small.reason = String::from("Built without\ndefault features.");
    let line = says(pr_gate(Some(&small), &small.head));
    assert!(line.starts_with("Mutant gate: gain."), "{line}");
    assert!(
        line.contains("Built without default features. Measured"),
        "{line}"
    );
}
