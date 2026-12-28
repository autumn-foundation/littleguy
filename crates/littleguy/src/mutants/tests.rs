//! The runner of the mutant gate, with a fake mutant tool on the rig of the
//! project tests.

use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use autumn_harvest_agent::BoxFuture;
use littleguy_core::mutant_gate::Outcome;
use littleguy_core::mutant_plan::ArmReport;
use littleguy_stores::SqliteStores;
use littleguy_stores::mutant_runs::RunState;
use tokio::sync::{Notify, watch};

use super::{ArmCall, COPY_WAIT, MutantTool, Pass, Settings, first_copy, pass, run_forever};
use crate::projects::gate::tests::{gated, push};
use crate::projects::tests::Rig;

/// One call of the fake tool: the mode, the files and the sampled names.
type Call = (String, Vec<String>, Vec<String>);

/// A mutant tool that answers from a script and records each call.
#[derive(Default)]
struct Fake {
    names: Vec<String>,
    new: Option<Result<ArmReport, String>>,
    old: Option<Result<ArmReport, String>>,
    calls: Mutex<Vec<Call>>,
    /// Runs on the call of the arm `during_arm`, to change the store
    /// mid-run.
    during: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    /// The arm of `during`: `new` when unset.
    during_arm: Option<&'static str>,
    /// The answer of the listing, when it fails.
    list_error: Option<String>,
}

fn report(baseline_ok: bool, rows: &[(&str, Outcome)]) -> ArmReport {
    ArmReport {
        baseline_ok,
        mutants: rows.iter().map(|(n, o)| ((*n).to_owned(), *o)).collect(),
        cut: false,
    }
}

/// A report that the clock cut, with a good baseline.
fn cut(rows: &[(&str, Outcome)]) -> ArmReport {
    ArmReport {
        cut: true,
        ..report(true, rows)
    }
}

fn arm_name(call: &ArmCall) -> String {
    call.dir.file_name().unwrap().to_string_lossy().into_owned()
}

impl MutantTool for Fake {
    fn list<'a>(&'a self, call: &'a ArmCall) -> BoxFuture<'a, Result<Vec<String>, String>> {
        self.calls.lock().unwrap().push((
            format!("list {}", arm_name(call)),
            call.files.clone(),
            Vec::new(),
        ));
        let answer = self
            .list_error
            .clone()
            .map_or_else(|| Ok(self.names.clone()), Err);
        Box::pin(async move { answer })
    }

    fn run<'a>(
        &'a self,
        call: &'a ArmCall,
        names: &'a [String],
    ) -> BoxFuture<'a, Result<ArmReport, String>> {
        let arm = arm_name(call);
        assert!(
            call.dir.join("src/calc.rs").is_file(),
            "the arm has no tree"
        );
        self.calls
            .lock()
            .unwrap()
            .push((format!("run {arm}"), call.files.clone(), names.to_vec()));
        // The old arm is built only after the run of the new arm.
        if arm == "new" {
            assert!(
                !call.dir.with_file_name("old").exists(),
                "old is built early"
            );
        }
        if arm == self.during_arm.unwrap_or("new")
            && let Some(during) = self.during.lock().unwrap().take()
        {
            during();
        }
        let answer = if arm == "new" { &self.new } else { &self.old };
        let answer = answer.clone().unwrap_or_else(|| Ok(ArmReport::default()));
        Box::pin(async move { answer })
    }
}

fn names(n: usize) -> Vec<String> {
    (0..n)
        .map(|i| format!("src/calc.rs:1:{i}: replace m{i}"))
        .collect()
}

const CHANGED: &str = "use super::*;\n#[test]\nfn adds() { assert_eq!(add(2, 3), 5); }\n";

async fn queued(on: bool) -> (Rig, Arc<SqliteStores>, i64) {
    let (rig, stores, _wake) = gated(on);
    let pushed = push(&rig, "calc", &[("src/calc/tests.rs", CHANGED)]).await;
    let id = pushed["mutant_gate"]["run"].as_i64().unwrap_or(0);
    (rig, stores, id)
}

fn setup(rig: &Rig, tool: Fake) -> (Settings, Arc<Fake>) {
    let tool = Arc::new(tool);
    let settings = Settings {
        projects: Arc::clone(&rig.projects),
        tool: Arc::clone(&tool) as Arc<dyn MutantTool>,
    };
    (settings, tool)
}

fn arms_root(rig: &Rig) -> PathBuf {
    rig.dir.join(".mutants")
}

#[tokio::test]
async fn a_run_with_a_new_kill_gains_and_cleans_up() {
    let (rig, stores, id) = queued(true).await;
    let (settings, tool) = setup(
        &rig,
        Fake {
            names: vec![String::from("a"), String::from("b")],
            new: Some(Ok(report(
                true,
                &[("a", Outcome::Caught), ("b", Outcome::Missed)],
            ))),
            old: Some(Ok(report(
                true,
                &[("a", Outcome::Missed), ("b", Outcome::Missed)],
            ))),
            ..Fake::default()
        },
    );
    assert_eq!(pass(&stores, &settings, 1_000).await.unwrap(), Pass::Ended);
    let run = stores.mutant_run(id).unwrap().unwrap();
    assert_eq!(run.state, RunState::Done);
    assert_eq!(run.verdict.as_deref(), Some("gain"));
    assert_eq!(
        (run.counted, run.lost, run.gained, run.missed),
        (2, 0, 1, 1)
    );
    assert_eq!(run.survivors, vec!["b"]);
    let calls = tool.calls.lock().unwrap().clone();
    let kinds: Vec<&str> = calls.iter().map(|(kind, _, _)| kind.as_str()).collect();
    assert_eq!(kinds, vec!["list new", "run new", "run old"]);
    // Both arms run the same mutants of the same files.
    assert_eq!(calls[1].1, vec!["src/calc.rs"]);
    assert_eq!(calls[1].2, calls[2].2);
    // The arms are gone, and no run waits.
    assert!(!arms_root(&rig).join(id.to_string()).exists());
    assert_eq!(pass(&stores, &settings, 2_000).await.unwrap(), Pass::Idle);
}

#[tokio::test]
async fn a_lost_kill_is_no_gain() {
    let (rig, stores, id) = queued(true).await;
    let (settings, _tool) = setup(
        &rig,
        Fake {
            names: vec![String::from("a"), String::from("b")],
            new: Some(Ok(report(
                true,
                &[("a", Outcome::Caught), ("b", Outcome::Missed)],
            ))),
            old: Some(Ok(report(
                true,
                &[("a", Outcome::Missed), ("b", Outcome::Caught)],
            ))),
            ..Fake::default()
        },
    );
    pass(&stores, &settings, 1_000).await.unwrap();
    let run = stores.mutant_run(id).unwrap().unwrap();
    assert_eq!(run.verdict.as_deref(), Some("no_gain"));
    assert_eq!(run.lost, 1);
    assert_eq!(stores.mutant_gate_fired(Some("app")).unwrap(), 1);
}

#[tokio::test]
async fn a_failed_baseline_or_a_missing_tool_is_unmeasured() {
    let (rig, stores, id) = queued(true).await;
    let (settings, _tool) = setup(
        &rig,
        Fake {
            names: vec![String::from("a")],
            new: Some(Ok(report(false, &[]))),
            ..Fake::default()
        },
    );
    pass(&stores, &settings, 1_000).await.unwrap();
    let run = stores.mutant_run(id).unwrap().unwrap();
    assert_eq!(run.verdict.as_deref(), Some("unmeasured"));
    assert!(run.reason.contains("fail with no mutant"), "{}", run.reason);

    let (rig, stores, id) = queued(true).await;
    let (settings, _tool) = setup(
        &rig,
        Fake {
            names: vec![String::from("a")],
            new: Some(Err(String::from("the host has no cargo-mutants"))),
            ..Fake::default()
        },
    );
    pass(&stores, &settings, 1_000).await.unwrap();
    let run = stores.mutant_run(id).unwrap().unwrap();
    assert_eq!(run.verdict.as_deref(), Some("unmeasured"));
    assert!(run.reason.contains("cargo-mutants"), "{}", run.reason);
}

#[tokio::test]
async fn a_failed_old_baseline_is_unmeasured() {
    let (rig, stores, id) = queued(true).await;
    let (settings, _tool) = setup(
        &rig,
        Fake {
            names: vec![String::from("a")],
            new: Some(Ok(report(true, &[("a", Outcome::Caught)]))),
            old: Some(Ok(report(false, &[]))),
            ..Fake::default()
        },
    );
    pass(&stores, &settings, 1_000).await.unwrap();
    let run = stores.mutant_run(id).unwrap().unwrap();
    assert_eq!(run.verdict.as_deref(), Some("unmeasured"));
    assert!(run.reason.contains("tests of the base"), "{}", run.reason);
    assert_eq!(run.gained, 0);
}

/// The end of a run whose arms answer `new` and `old`, of four mutants,
/// and the names that the old arm ran.
async fn end_of(
    new: ArmReport,
    old: ArmReport,
) -> (littleguy_stores::mutant_runs::MutantRun, Vec<String>) {
    let (rig, stores, id) = queued(true).await;
    let (settings, tool) = setup(
        &rig,
        Fake {
            names: ["a", "b", "c", "d"].map(String::from).to_vec(),
            new: Some(Ok(new)),
            old: Some(Ok(old)),
            ..Fake::default()
        },
    );
    pass(&stores, &settings, 1_000).await.unwrap();
    let ran = tool.calls.lock().unwrap()[2].2.clone();
    (stores.mutant_run(id).unwrap().unwrap(), ran)
}

#[tokio::test]
async fn a_cut_run_judges_what_ran_and_never_refuses_for_no_gain() {
    use Outcome::{Caught, Missed};
    // The old arm runs only what the new arm reached.
    let (run, ran) = end_of(
        cut(&[("a", Caught), ("b", Missed)]),
        report(true, &[("a", Missed), ("b", Missed)]),
    )
    .await;
    assert_eq!(ran, ["a", "b"]);
    assert_eq!(run.verdict.as_deref(), Some("gain"));
    assert_eq!((run.counted, run.gained), (2, 1));

    // A mutant that did not run could show the gain.
    for (new, old) in [
        (
            cut(&[("a", Caught), ("b", Missed)]),
            report(true, &[("a", Caught), ("b", Missed)]),
        ),
        (
            report(true, &[("a", Caught), ("b", Missed), ("c", Missed)]),
            cut(&[("a", Caught), ("b", Missed)]),
        ),
    ] {
        let (run, _) = end_of(new, old).await;
        assert_eq!(run.verdict.as_deref(), Some("unmeasured"));
        assert!(
            run.reason.contains("time ran out after 2 of 4 mutants"),
            "{}",
            run.reason
        );
        assert_eq!((run.counted, run.missed), (2, 1));
        assert_eq!(run.survivors, ["b"]);
    }

    // A lost kill is a loss, whatever the rest shows.
    let (run, _) = end_of(cut(&[("a", Missed)]), report(true, &[("a", Caught)])).await;
    assert_eq!(run.verdict.as_deref(), Some("no_gain"));
    assert_eq!(run.lost, 1);
}

/// The tool reads an empty list of names as every mutant.
#[tokio::test]
async fn a_cut_run_with_no_mutant_done_skips_the_old_arm() {
    let (rig, stores, id) = queued(true).await;
    let (settings, tool) = setup(
        &rig,
        Fake {
            names: ["a", "b"].map(String::from).to_vec(),
            new: Some(Ok(cut(&[]))),
            old: Some(Ok(report(true, &[]))),
            ..Fake::default()
        },
    );
    pass(&stores, &settings, 1_000).await.unwrap();
    assert_eq!(tool.calls.lock().unwrap().len(), 2, "a list and one run");
    let run = stores.mutant_run(id).unwrap().unwrap();
    assert_eq!(run.verdict.as_deref(), Some("unmeasured"));
    assert_eq!(run.reason, "the time ran out after 0 of 2 mutants");
}

#[test]
fn a_run_stops_before_its_wall_clock() {
    for (timeout, soft) in [(3_600, 3_540), (60, 54), (5, 4), (1, 1)] {
        let timeout = std::time::Duration::from_secs(timeout);
        assert_eq!(super::soft_limit(timeout), soft);
    }
}

#[tokio::test]
async fn no_mutant_in_the_code_is_unmeasured() {
    let (rig, stores, id) = queued(true).await;
    let (settings, tool) = setup(&rig, Fake::default());
    pass(&stores, &settings, 1_000).await.unwrap();
    let run = stores.mutant_run(id).unwrap().unwrap();
    assert_eq!(run.verdict.as_deref(), Some("unmeasured"));
    assert!(run.reason.contains("no mutant"), "{}", run.reason);
    assert_eq!(tool.calls.lock().unwrap().len(), 1, "only the list ran");
}

#[tokio::test]
async fn a_run_over_the_bound_runs_a_sample() {
    let (rig, stores, _id) = queued(true).await;
    let (settings, tool) = setup(
        &rig,
        Fake {
            names: names(50),
            ..Fake::default()
        },
    );
    pass(&stores, &settings, 1_000).await.unwrap();
    let calls = tool.calls.lock().unwrap().clone();
    // The default bound is 100, so all 50 run.
    assert_eq!(calls[1].2.len(), 50);
    drop(calls);

    let (rig, stores, _wake) = gated(true);
    let rig_projects = Arc::clone(&rig.projects);
    push(&rig, "calc", &[("src/calc/tests.rs", CHANGED)]).await;
    let mut config = rig_projects.config.clone();
    config.mutants.max_mutants = 10;
    let projects = Arc::new(crate::projects::Projects::clone(&rig_projects).with_config(config));
    let tool = Arc::new(Fake {
        names: names(50),
        new: Some(Ok(report(true, &[]))),
        ..Fake::default()
    });
    let settings = Settings {
        projects,
        tool: Arc::clone(&tool) as Arc<dyn MutantTool>,
    };
    pass(&stores, &settings, 1_000).await.unwrap();
    let calls = tool.calls.lock().unwrap().clone();
    assert_eq!(calls[1].2.len(), 10);
    assert_eq!(calls[1].2, calls[2].2);
}

#[tokio::test]
async fn the_daily_cap_and_the_off_switch_hold_runs_back() {
    let (rig, stores, _wake) = gated(false);
    let pushed = push(&rig, "calc", &[("src/calc/tests.rs", CHANGED)]).await;
    assert!(pushed.get("mutant_gate").is_none(), "{pushed}");
    assert_eq!(stores.mutant_runs(None, 10).unwrap(), Vec::new());
    // A run that waits from before the switch went off waits on.
    let (rig, stores, id) = queued(true).await;
    let mut config = rig.projects.config.clone();
    config.mutants.on = false;
    let off = Settings {
        projects: Arc::new(crate::projects::Projects::clone(&rig.projects).with_config(config)),
        tool: Arc::new(Fake::default()),
    };
    assert_eq!(pass(&stores, &off, 1_000).await.unwrap(), Pass::Idle);
    assert_eq!(
        stores.mutant_run(id).unwrap().unwrap().state,
        RunState::Queued
    );

    let (rig, stores, _wake) = gated(true);
    push(&rig, "one", &[("src/calc/tests.rs", CHANGED)]).await;
    push(&rig, "two", &[("tests/x.rs", "#[test]\nfn x() {}\n")]).await;
    let mut config = rig.projects.config.clone();
    config.mutants.daily_runs = 1;
    let projects = Arc::new(crate::projects::Projects::clone(&rig.projects).with_config(config));
    let settings = Settings {
        projects,
        tool: Arc::new(Fake::default()),
    };
    assert_eq!(pass(&stores, &settings, 1_000).await.unwrap(), Pass::Ended);
    assert_eq!(pass(&stores, &settings, 2_000).await.unwrap(), Pass::AtCap);
    let waiting = stores.next_mutant_run().unwrap().unwrap();
    assert_eq!(waiting.note, littleguy_stores::mutant_runs::AT_THE_CAP);
}

#[tokio::test]
async fn a_new_head_mid_run_supersedes_it() {
    let (rig, stores, id) = queued(true).await;
    let shared = Arc::clone(&stores);
    let (settings, _tool) = setup(
        &rig,
        Fake {
            names: vec![String::from("a")],
            new: Some(Ok(report(true, &[("a", Outcome::Caught)]))),
            during: Mutex::new(Some(Box::new(move || {
                let mut run = littleguy_stores::mutant_runs::NewMutantRun {
                    project: String::from("app"),
                    branch: String::from("lg/mark/calc"),
                    head: String::from("newer"),
                    fork: String::new(),
                    files: Vec::new(),
                    tests: Vec::new(),
                };
                run.tests.push(String::from("tests/x.rs"));
                shared.queue_mutant_run(&run, 5).unwrap();
            }))),
            ..Fake::default()
        },
    );
    assert_eq!(
        pass(&stores, &settings, 1_000).await.unwrap(),
        Pass::Superseded
    );
    assert_eq!(
        stores.mutant_run(id).unwrap().unwrap().state,
        RunState::Superseded
    );
    assert!(!arms_root(&rig).join(id.to_string()).exists());
}

#[tokio::test]
async fn survivors_hide_a_house_key() {
    let (rig, stores, id) = queued(true).await;
    let secret = "sk-live-0123456789";
    let name = format!("src/calc.rs:1:1: replace add with {secret}");
    let (settings, _tool) = setup(
        &rig,
        Fake {
            names: vec![name.clone()],
            new: Some(Ok(report(true, &[(&name, Outcome::Missed)]))),
            old: Some(Ok(report(true, &[(&name, Outcome::Missed)]))),
            ..Fake::default()
        },
    );
    pass(&stores, &settings, 1_000).await.unwrap();
    let run = stores.mutant_run(id).unwrap().unwrap();
    assert!(!run.survivors[0].contains(secret), "{:?}", run.survivors);
}

#[tokio::test]
async fn a_failed_listing_or_old_arm_is_unmeasured_with_a_short_clean_reason() {
    let secret = "sk-live-0123456789";
    let (rig, stores, id) = queued(true).await;
    let long = format!("the listing failed: {secret} {}", "x".repeat(5_000));
    let (settings, tool) = setup(
        &rig,
        Fake {
            list_error: Some(long),
            ..Fake::default()
        },
    );
    pass(&stores, &settings, 1_000).await.unwrap();
    let run = stores.mutant_run(id).unwrap().unwrap();
    assert_eq!(run.verdict.as_deref(), Some("unmeasured"));
    assert!(
        run.reason.starts_with("the listing failed"),
        "{}",
        run.reason
    );
    assert!(!run.reason.contains(secret), "{}", run.reason);
    assert!(run.reason.chars().count() <= super::MAX_REASON_CHARS + 10);
    assert_eq!(tool.calls.lock().unwrap().len(), 1, "only the list ran");

    let (rig, stores, id) = queued(true).await;
    let (settings, _tool) = setup(
        &rig,
        Fake {
            names: vec![String::from("a")],
            new: Some(Ok(report(true, &[("a", Outcome::Caught)]))),
            old: Some(Err(String::from("the old arm ran past its time"))),
            ..Fake::default()
        },
    );
    pass(&stores, &settings, 1_000).await.unwrap();
    let run = stores.mutant_run(id).unwrap().unwrap();
    assert_eq!(run.verdict.as_deref(), Some("unmeasured"));
    assert_eq!(run.reason, "the old arm ran past its time");
}

#[tokio::test]
async fn a_new_head_during_the_old_arm_supersedes_the_run() {
    let (rig, stores, id) = queued(true).await;
    let shared = Arc::clone(&stores);
    let (settings, _tool) = setup(
        &rig,
        Fake {
            names: vec![String::from("a")],
            new: Some(Ok(report(true, &[("a", Outcome::Caught)]))),
            old: Some(Ok(report(true, &[("a", Outcome::Missed)]))),
            during_arm: Some("old"),
            during: Mutex::new(Some(Box::new(move || {
                let run = littleguy_stores::mutant_runs::NewMutantRun {
                    project: String::from("app"),
                    branch: String::from("lg/mark/calc"),
                    head: String::from("newer"),
                    fork: String::new(),
                    files: Vec::new(),
                    tests: vec![String::from("tests/x.rs")],
                };
                shared.queue_mutant_run(&run, 5).unwrap();
            }))),
            ..Fake::default()
        },
    );
    assert_eq!(
        pass(&stores, &settings, 1_000).await.unwrap(),
        Pass::Superseded
    );
    let run = stores.mutant_run(id).unwrap().unwrap();
    assert_eq!(run.state, RunState::Superseded);
    assert_eq!(run.verdict, None);
}

#[tokio::test]
async fn a_run_with_no_file_for_the_tool_is_unmeasured() {
    let (rig, stores, _wake) = gated(true);
    // A changed test at the root names no source file of a folder.
    push(&rig, "root", &[("tests.rs", "// root\n")]).await;
    let (settings, tool) = setup(&rig, Fake::default());
    pass(&stores, &settings, 1_000).await.unwrap();
    let run = stores.mutant_runs(None, 1).unwrap().remove(0);
    assert_eq!(run.verdict.as_deref(), Some("unmeasured"));
    assert!(run.reason.contains("no source file"), "{}", run.reason);
    assert_eq!(tool.calls.lock().unwrap().len(), 0);
}

#[tokio::test]
async fn a_pass_clears_the_arms_that_a_crash_left() {
    let (rig, stores, _id) = queued(true).await;
    let left = arms_root(&rig).join("999/new");
    std::fs::create_dir_all(&left).unwrap();
    let (settings, _tool) = setup(&rig, Fake::default());
    pass(&stores, &settings, 1_000).await.unwrap();
    assert!(!arms_root(&rig).join("999").exists());
}

#[test]
fn only_the_end_codes_of_a_measure_read_the_outcomes() {
    for code in [0, 2, 3, 4] {
        assert!(super::wrote_outcomes(code), "{code}");
    }
    for code in [1, 5, 90, -1] {
        assert!(!super::wrote_outcomes(code), "{code}");
    }
}

#[test]
fn a_reason_reads_the_end_of_a_log_with_a_bound() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("run.log");
    // One huge line, then the lines that say why.
    let mut text = "y".repeat(200_000);
    text.push('\n');
    for n in 0..20 {
        writeln!(text, "line {n}").unwrap();
    }
    std::fs::write(&log, text).unwrap();
    let tail = super::tail_of(&log);
    assert!(tail.ends_with("line 19"), "{tail}");
    assert!(!tail.contains("line 11"), "{tail}");
    assert_eq!(super::tail_of(&dir.path().join("none.log")), "");
    // A huge last line is cut.
    std::fs::write(&log, "z".repeat(100_000)).unwrap();
    assert!(super::tail_of(&log).chars().count() <= super::MAX_REASON_CHARS + 10);
}

#[test]
fn an_output_past_the_bound_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let missing = super::read_output(&dir.path().join("list.json")).unwrap_err();
    assert!(missing.contains("wrote no"), "{missing}");
    let big = dir.path().join("big.json");
    let file = std::fs::File::create(&big).unwrap();
    file.set_len(super::MAX_OUTPUT_BYTES + 1).unwrap();
    let why = super::read_output(&big).unwrap_err();
    assert!(why.contains("past the bound"), "{why}");
}

#[test]
fn the_runner_starts_once() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let stores = Arc::new(SqliteStores::open_in_memory().unwrap());
        let mut link = super::Link::default();
        let first = link.start(Arc::clone(&stores)).expect("no runner");
        assert!(link.start(stores).is_none());
        link.update(None);
        first.abort();
    });
}

/// Whether this host has `cargo mutants`.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn host_has_cargo_mutants() -> bool {
    std::process::Command::new("cargo")
        .args(["mutants", "--version"])
        .output()
        .is_ok_and(|output| output.status.success())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
const CALC: &str = "pub fn add(a: i32, b: i32) -> i32 {\n    a + b\n}\n\n\
                    pub fn big(a: i32) -> bool {\n    a > 10\n}\n\n#[cfg(test)]\nmod tests;\n";

#[cfg(any(target_os = "linux", target_os = "macos"))]
const ADD_TEST: &str = "use super::*;\n\n#[test]\nfn adds() {\n    assert_eq!(add(2, 3), 5);\n}\n";

#[cfg(any(target_os = "linux", target_os = "macos"))]
const BIG_TEST: &str = "use super::*;\n\n#[test]\nfn adds() {\n    assert_eq!(add(2, 3), 5);\n}\n\n\
                        #[test]\nfn big_starts_past_ten() {\n    assert!(big(11));\n    \
                        assert!(!big(10));\n    assert!(!big(3));\n}\n";

/// The verdict of the real tool on a branch whose tests are `tests`.
#[cfg(any(target_os = "linux", target_os = "macos"))]
async fn real_run(tests: &str) -> littleguy_stores::mutant_runs::MutantRun {
    let stores = Arc::new(SqliteStores::open_in_memory().unwrap());
    let gate = crate::projects::gate::Gate {
        stores: Arc::clone(&stores),
        wake: Arc::new(tokio::sync::Notify::new()),
    };
    let rig = crate::projects::tests::rig_with(
        false,
        &[
            (
                "Cargo.toml",
                "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n",
            ),
            (
                "Cargo.lock",
                "version = 4\n\n[[package]]\nname = \"app\"\nversion = \"0.1.0\"\n",
            ),
            ("src/lib.rs", "pub mod calc;\n"),
            ("src/calc.rs", CALC),
            ("src/calc/tests.rs", ADD_TEST),
        ],
        |config| config,
        |projects| projects.with_gate(gate),
    );
    let pushed = push(&rig, "calc", &[("src/calc/tests.rs", tests)]).await;
    let id = pushed["mutant_gate"]["run"].as_i64().unwrap();
    let config = littleguy_core::Config::parse(&format!(
        "owner = \"m\"\n[sandbox]\nbackend = \"host\"\nnetwork = true\nwork_dir = \"{}\"\n",
        rig.dir.display()
    ))
    .unwrap();
    let settings = Settings {
        projects: Arc::clone(&rig.projects),
        tool: Arc::new(super::CargoMutants {
            sandbox: config.sandbox.unwrap(),
            secrets: Vec::new(),
        }),
    };
    assert_eq!(pass(&stores, &settings, 1_000).await.unwrap(), Pass::Ended);
    assert!(!rig.dir.join(super::ARMS_DIR).join(id.to_string()).exists());
    stores.mutant_run(id).unwrap().unwrap()
}

/// The real tool on a real branch: a test for `big` catches the mutants of
/// `big` that the old tests miss, so the branch gains.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test(flavor = "multi_thread")]
async fn cargo_mutants_finds_the_gain_of_a_real_test() {
    if !host_has_cargo_mutants() {
        eprintln!("this host has no cargo-mutants, so the real run is not measured here");
        return;
    }
    let run = real_run(BIG_TEST).await;
    assert_eq!(run.verdict.as_deref(), Some("gain"), "{run:?}");
    assert_eq!(run.lost, 0, "{run:?}");
    // The old tests catch each mutant of `add`, so only `big` gains.
    assert!(run.gained >= 2, "{run:?}");
    assert!(run.counted > run.gained, "{run:?}");
}

/// The real tool on a test that catches nothing new: no gain, and the
/// mutants of `big` survive.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test(flavor = "multi_thread")]
async fn cargo_mutants_finds_no_gain_in_a_test_that_adds_nothing() {
    if !host_has_cargo_mutants() {
        eprintln!("this host has no cargo-mutants, so the real run is not measured here");
        return;
    }
    let same =
        format!("{ADD_TEST}\n#[test]\nfn adds_again() {{\n    assert_eq!(add(1, 1), 2);\n}}\n");
    let run = real_run(&same).await;
    assert_eq!(run.verdict.as_deref(), Some("no_gain"), "{run:?}");
    assert_eq!(run.gained, 0, "{run:?}");
    assert!(
        run.survivors.iter().any(|name| name.contains("big")),
        "{run:?}"
    );
}

/// A crate in `dir` whose one test sleeps for `secs`.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn slow_crate(dir: &std::path::Path, secs: u64) {
    for (path, text) in [
        (
            "Cargo.toml",
            String::from(
                "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n",
            ),
        ),
        (
            "Cargo.lock",
            String::from("version = 4\n\n[[package]]\nname = \"app\"\nversion = \"0.1.0\"\n"),
        ),
        ("src/lib.rs", String::from("pub mod calc;\n")),
        ("src/calc.rs", String::from(CALC)),
        (
            "src/calc/tests.rs",
            format!(
                "#[test]\nfn slow() {{\n    std::thread::sleep(std::time::Duration::from_secs({secs}));\n    \
                 std::fs::write(\"ended\", \"x\").unwrap();\n}}\n"
            ),
        ),
    ] {
        let file = dir.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }
}

/// The time of a real run ends in a slow test. The run gives what it has,
/// and no process of the build lives on.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test(flavor = "multi_thread")]
async fn a_late_run_ends_its_build_and_keeps_the_outcomes() {
    if !host_has_cargo_mutants() {
        eprintln!("this host has no cargo-mutants, so the real run is not measured here");
        return;
    }
    let config = littleguy_core::Config::parse(
        "owner = \"m\"\n[sandbox]\nbackend = \"host\"\nnetwork = true\nwork_dir = \"/tmp\"\n",
    )
    .unwrap();
    let tool = super::CargoMutants {
        sandbox: config.sandbox.unwrap(),
        secrets: Vec::new(),
    };
    let run = |secs: u64, timeout: u64| {
        let tool = tool.clone();
        async move {
            let root = tempfile::tempdir().unwrap();
            let call = ArmCall {
                dir: root.path().join("new"),
                out: root.path().join("out"),
                target: root.path().join("target"),
                files: vec![String::from("src/calc.rs")],
                timeout: std::time::Duration::from_secs(timeout),
            };
            slow_crate(&call.dir, secs);
            std::fs::create_dir_all(&call.out).unwrap();
            let names = tool.list(&call).await.unwrap();
            tool.fetch(&call).await.unwrap();
            let report = tool.run(&call, &names).await;
            (root, call, names, report)
        }
    };
    // Each test run takes 4 s, so the baseline ends and not every mutant.
    let (_root, _call, names, report) = run(4, 20).await;
    let report = report.unwrap();
    assert!(report.cut && report.baseline_ok, "{report:?}");
    assert!(report.mutants.len() < names.len(), "{report:?}");
    // The baseline itself is late.
    let (_root, call, _names, report) = run(12, 8).await;
    let why = report.unwrap_err();
    assert!(why.contains("ran past 8 s"), "{why}");
    // The test that ran would end by now, and write its file.
    tokio::time::sleep(std::time::Duration::from_secs(8)).await;
    assert!(!call.dir.join("ended").exists(), "the build lives on");
}

#[tokio::test(start_paused = true)]
async fn the_first_copy_ends_the_wait() {
    let begun = tokio::time::Instant::now();
    // With no replica there is no copy to wait for.
    first_copy(None).await;
    let (tx, rx) = watch::channel(true);
    first_copy(Some(rx)).await;
    assert_eq!(begun.elapsed(), Duration::ZERO);

    tx.send_replace(false);
    let wait = tokio::spawn(first_copy(Some(tx.subscribe())));
    tokio::time::sleep(Duration::from_mins(10)).await;
    assert!(!wait.is_finished(), "the copy still runs");
    tx.send_replace(true);
    wait.await.unwrap();
    assert_eq!(begun.elapsed(), Duration::from_mins(10));
}

#[tokio::test(start_paused = true)]
async fn a_copy_that_never_comes_does_not_hold_the_gate_for_good() {
    let begun = tokio::time::Instant::now();
    let (tx, rx) = watch::channel(false);
    first_copy(Some(rx)).await;
    assert_eq!(begun.elapsed(), COPY_WAIT);
    // A shipper that stopped sends no copy.
    let rx = tx.subscribe();
    drop(tx);
    first_copy(Some(rx)).await;
    assert_eq!(begun.elapsed(), COPY_WAIT);
}

#[tokio::test]
async fn a_queued_run_starts_after_the_first_copy() {
    let (rig, stores, _) = queued(true).await;
    let (settings, tool) = setup(
        &rig,
        Fake {
            names: names(1),
            ..Fake::default()
        },
    );
    let (_settings, current) = watch::channel(Some(settings));
    let (copied, held) = watch::channel(false);
    let runner = tokio::spawn(run_forever(
        stores,
        current,
        Arc::new(Notify::new()),
        Some(held),
    ));
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(tool.calls.lock().unwrap().is_empty(), "it ran too early");
    copied.send_replace(true);
    tokio::time::timeout(Duration::from_secs(30), async {
        while tool.calls.lock().unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    runner.abort();
}
