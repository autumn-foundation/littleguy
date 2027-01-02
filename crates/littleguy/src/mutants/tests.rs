//! The runner of the mutant gate, with fake steps on the rig of the project
//! tests.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use autumn_harvest_agent::BoxFuture;
use littleguy_core::mutant_gate::Outcome;
use littleguy_core::mutant_plan::{ArmReport, ChangedLines};
use littleguy_core::mutant_tests::{Target, TestName, Written};
use littleguy_stores::SqliteStores;
use littleguy_stores::mutant_runs::{MAX_TRIES, MutantRun, NewMutantRun, RunState, Start};
use serde_json::json;

use super::{
    ArmStep, Clock, MAX_STEP_SECS, MIN_STEP_SECS, Pass, Prepared, SHARD, Settings, Shards,
    StepError, Steps, pass,
};
use crate::projects::gate::Arm;
use crate::projects::gate::tests::{gated, push};
use crate::projects::sprite::tests::Fake as Zerg;
use crate::projects::tests::Rig;

/// What a fake arm does with a shard.
type Act = Box<dyn Fn(Arm, &[String]) -> Result<ArmReport, StepError> + Send + Sync>;

/// Steps that answer from a script and record each call.
struct Fake {
    names: Vec<String>,
    written: Written,
    act: Act,
    /// The answers of the prepares, before the names.
    prepares: Mutex<VecDeque<StepError>>,
    /// Each step: its key and what it is.
    calls: Mutex<Vec<(String, String)>>,
    limits: Mutex<Vec<u64>>,
    /// Whether each arm step ran one compiler.
    frugal: Mutex<Vec<bool>>,
    /// Whether each arm step built without default features.
    small: Mutex<Vec<bool>>,
    /// The tests of each arm step, and whether it ends at the first kill.
    tests: Mutex<Vec<(Vec<String>, bool)>>,
}

impl std::fmt::Debug for Fake {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Fake")
    }
}

/// A test of the name `name`.
fn test(name: &str) -> TestName {
    TestName {
        module: None,
        root: false,
        name: name.to_owned(),
    }
}

/// What a fake arm builds.
fn target(arg: &str) -> Target {
    Target {
        packages: vec![String::from("app")],
        args: vec![arg.to_owned()],
    }
}

/// A branch that adds one test and edits another one.
fn both() -> Written {
    Written {
        added: vec![test("fresh")],
        edited: vec![test("adds")],
        ..Written::default()
    }
}

impl Fake {
    fn new(
        names: Vec<String>,
        act: impl Fn(Arm, &[String]) -> Result<ArmReport, StepError> + Send + Sync + 'static,
    ) -> Arc<Self> {
        Self::with(both(), names, act)
    }

    /// The fake of a branch that writes the tests `written`.
    fn with(
        written: Written,
        names: Vec<String>,
        act: impl Fn(Arm, &[String]) -> Result<ArmReport, StepError> + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            names,
            written,
            act: Box::new(act),
            prepares: Mutex::default(),
            calls: Mutex::default(),
            limits: Mutex::default(),
            frugal: Mutex::default(),
            small: Mutex::default(),
            tests: Mutex::default(),
        })
    }

    fn kinds(&self) -> Vec<String> {
        let calls = self.calls.lock().unwrap();
        calls.iter().map(|(_, kind)| kind.clone()).collect()
    }

    fn keys(&self) -> Vec<String> {
        let calls = self.calls.lock().unwrap();
        calls.iter().map(|(key, _)| key.clone()).collect()
    }
}

impl Shards for Fake {
    fn prepare<'a>(
        &'a self,
        _run: &'a MutantRun,
        key: &'a str,
        _alive: &'a (dyn Fn() -> bool + Sync),
    ) -> BoxFuture<'a, Result<Prepared, StepError>> {
        let kind = String::from("prepare");
        self.calls.lock().unwrap().push((key.to_owned(), kind));
        let failed = self.prepares.lock().unwrap().pop_front();
        let names = self.names.clone();
        let written = self.written.clone();
        Box::pin(async move {
            failed.map_or_else(
                || {
                    Ok(Prepared {
                        names,
                        changed: ChangedLines::of_diff("+++ b/src/calc.rs\n@@ -0,0 +1 @@\n+x\n"),
                        written,
                        target: target("--lib"),
                        old_target: target("--test=old"),
                        old: String::from("0ld"),
                    })
                },
                Err,
            )
        })
    }

    fn arm<'a>(
        &'a self,
        run: &'a MutantRun,
        key: &'a str,
        step: ArmStep<'a>,
        alive: &'a (dyn Fn() -> bool + Sync),
    ) -> BoxFuture<'a, Result<ArmReport, StepError>> {
        let tree = if step.arm == Arm::New {
            run.head.as_str()
        } else {
            "0ld"
        };
        assert_eq!(step.tree, tree);
        // The old arm does not have the files of the added tests.
        let builds = if step.arm == Arm::New {
            "--lib"
        } else {
            "--test=old"
        };
        assert_eq!(*step.target, target(builds));
        assert!((1..=SHARD).contains(&step.names.len()));
        let kind = format!("{} {}", step.arm.name(), step.names.len());
        self.calls.lock().unwrap().push((key.to_owned(), kind));
        self.limits.lock().unwrap().push(step.limit_secs);
        self.frugal.lock().unwrap().push(step.frugal);
        self.small.lock().unwrap().push(step.small);
        let tests = step.tests.iter().map(|test| test.name.clone()).collect();
        let tests = (tests, step.until_kill);
        self.tests.lock().unwrap().push(tests);
        let answer = (self.act)(step.arm, step.names);
        let answer = if alive() {
            answer
        } else {
            Err(StepError::Superseded)
        };
        Box::pin(std::future::ready(answer))
    }
}

/// A report that gives each name of `names` the outcome of `of`.
fn all(names: &[String], of: impl Fn(&str) -> Outcome) -> ArmReport {
    ArmReport {
        baseline_ok: true,
        mutants: names.iter().map(|n| (n.clone(), of(n))).collect(),
        cut: false,
        absent: false,
    }
}

/// Both arms: the new tests catch every mutant, the old ones none.
fn gains(arm: Arm, names: &[String]) -> ArmReport {
    all(names, |_| match arm {
        Arm::New => Outcome::Caught,
        Arm::Old => Outcome::Missed,
    })
}

/// Both arms miss every mutant.
fn misses(_arm: Arm, names: &[String]) -> ArmReport {
    all(names, |_| Outcome::Missed)
}

/// An arm that always gives the report of `report`.
fn ok(
    report: fn(Arm, &[String]) -> ArmReport,
) -> impl Fn(Arm, &[String]) -> Result<ArmReport, StepError> + Send + Sync {
    move |arm, names| Ok(report(arm, names))
}

fn names(n: usize) -> Vec<String> {
    (0..n)
        .map(|i| format!("src/calc.rs:1:{i}: replace m{i}"))
        .collect()
}

const CHANGED: &str = "use super::*;\n#[test]\nfn adds() { assert_eq!(add(2, 3), 5); }\n";

async fn queued() -> (Rig, Arc<SqliteStores>, i64, Zerg) {
    let (rig, stores, _wake, zerg) = gated(true).await;
    let pushed = push(&rig, &zerg, "calc", &[("src/calc/tests.rs", CHANGED)]).await;
    let id = pushed["mutant_gate"]["run"].as_i64().unwrap();
    (rig, stores, id, zerg)
}

fn setup(rig: &Rig, steps: &Arc<Fake>) -> Settings {
    Settings {
        projects: Arc::clone(&rig.projects),
        steps: Arc::clone(steps) as Steps,
        alert: None,
    }
}

/// The end of a run with `steps`.
async fn end_of(steps: &Arc<Fake>) -> MutantRun {
    let (rig, stores, id, _zerg) = queued().await;
    let settings = setup(&rig, steps);
    assert_eq!(pass(&stores, &settings, 1_000).await.unwrap(), Pass::Ended);
    stores.mutant_run(id).unwrap().unwrap()
}

/// The wakes that a run books: the key and the text of each.
type Told = Arc<Mutex<Vec<(String, String)>>>;

/// The settings of [`setup`], which also keep each wake.
fn listening(rig: &Rig, steps: &Arc<Fake>) -> (Settings, Told) {
    let told = Told::default();
    let heard = Arc::clone(&told);
    let settings = Settings {
        alert: Some(Arc::new(move |key: &str, text: &str| {
            heard
                .lock()
                .unwrap()
                .push((key.to_owned(), text.to_owned()));
        })),
        ..setup(rig, steps)
    };
    (settings, told)
}

#[tokio::test]
async fn a_run_with_no_gain_wakes_the_agent() {
    let (rig, stores, id, _zerg) = queued().await;
    let steps = Fake::new(names(9), ok(misses));
    let (settings, told) = listening(&rig, &steps);
    assert_eq!(pass(&stores, &settings, 1_000).await.unwrap(), Pass::Ended);
    let told = told.lock().unwrap().clone();
    assert_eq!(told.len(), 1);
    assert_eq!(told[0].0, format!("mutants:{id}"));
    assert!(told[0].1.contains("found no gain: 9 mutants"), "{told:?}");
    // No name of the repository goes in the wake.
    assert!(!told[0].1.contains("replace"), "{told:?}");
}

/// Opens the PR of the branch while its run waits. GitHub then holds it.
async fn open_early(rig: &Rig) {
    let title = json!({"project": "app", "topic": "calc", "title": "Calc", "body": "Why."});
    rig.call("open_pr", title).await.unwrap();
    let sent: serde_json::Value =
        serde_json::from_slice(&rig.api.calls.lock().unwrap()[0].body).unwrap();
    let pull = json!({"state": "open", "draft": true, "body": sent["body"]});
    rig.api
        .answer("/repos/acme/app/pulls/7", 200, pull.to_string());
}

/// The text of the last call to GitHub, a write to the PR.
fn pr_text(rig: &Rig) -> String {
    let last = rig.api.calls.lock().unwrap().last().unwrap().clone();
    assert_eq!(last.method, "PATCH");
    String::from_utf8(last.body).unwrap()
}

/// The PR that opened while the run measured gets the verdict from code.
#[tokio::test]
async fn the_end_of_a_run_writes_the_verdict_into_the_open_pr() {
    let (rig, stores, _id, _zerg) = queued().await;
    open_early(&rig).await;
    let steps = Fake::new(names(3), ok(gains));
    let (settings, told) = listening(&rig, &steps);
    assert_eq!(pass(&stores, &settings, 1_000).await.unwrap(), Pass::Ended);
    let text = pr_text(&rig);
    assert!(text.contains("Mutant gate: gain. 3 mutants"), "{text}");
    assert!(told.lock().unwrap().is_empty());
}

/// The store ends a run that stopped too often, with no measure.
#[tokio::test]
async fn a_run_that_stopped_too_often_also_tells_its_pr() {
    let (rig, stores, id, _zerg) = queued().await;
    open_early(&rig).await;
    for at in 0..i64::from(MAX_TRIES) {
        assert_eq!(
            stores.start_mutant_run(id, at, 100).unwrap(),
            Start::Started
        );
        stores.requeue_running_mutant_runs().unwrap();
    }
    let steps = Fake::new(names(3), ok(gains));
    let settings = setup(&rig, &steps);
    assert_eq!(pass(&stores, &settings, 1_000).await.unwrap(), Pass::Ended);
    assert_eq!(steps.kinds().len(), 0);
    let text = pr_text(&rig);
    assert!(text.contains("Mutant gate: unmeasured."), "{text}");
}

#[tokio::test]
async fn a_run_with_no_verdict_wakes_nobody() {
    let (rig, stores, id, _zerg) = queued().await;
    let steps = Fake::new(names(3), |_, _| {
        Err(StepError::Refused(String::from("zerg refuses")))
    });
    let (settings, told) = listening(&rig, &steps);
    assert_eq!(pass(&stores, &settings, 1_000).await.unwrap(), Pass::Ended);
    let run = stores.mutant_run(id).unwrap().unwrap();
    assert_eq!(run.verdict.as_deref(), Some("unmeasured"));
    assert!(told.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_run_measures_each_mutant_in_shards_and_a_gain_wakes_nobody() {
    let (rig, stores, id, _zerg) = queued().await;
    let steps = Fake::new(names(12), ok(gains));
    let (settings, told) = listening(&rig, &steps);
    assert_eq!(pass(&stores, &settings, 1_000).await.unwrap(), Pass::Ended);
    assert_eq!(steps.kinds(), ["prepare", "new 8", "old 8", "new 4"]);
    // Each step has a key of its own.
    let mut keys = steps.keys();
    keys.dedup();
    assert_eq!(keys.len(), 4);
    let run = stores.mutant_run(id).unwrap().unwrap();
    assert_eq!(run.verdict.as_deref(), Some("gain"));
    assert_eq!((run.counted, run.gained, run.lost), (8, 8, 0));
    assert!(told.lock().unwrap().is_empty());
    assert_eq!(pass(&stores, &settings, 2_000).await.unwrap(), Pass::Idle);
}

#[tokio::test]
async fn a_lost_kill_or_no_new_kill_is_no_gain() {
    let run = end_of(&Fake::new(names(3), |arm, names| {
        Ok(all(names, |name| {
            // The new tests lose `m0` and catch `m1`.
            let caught = match arm {
                Arm::New => name.ends_with("m1"),
                Arm::Old => name.ends_with("m0"),
            };
            if caught {
                Outcome::Caught
            } else {
                Outcome::Missed
            }
        }))
    }))
    .await;
    assert_eq!(run.verdict.as_deref(), Some("no_gain"));
    assert_eq!((run.lost, run.gained, run.missed), (1, 1, 2));
    let run = end_of(&Fake::new(names(9), ok(misses))).await;
    assert_eq!(run.verdict.as_deref(), Some("no_gain"));
    assert_eq!(run.survivors.len(), 9);
}

/// The old suite does not have an added test, so nothing of it must run, and
/// one kill is the whole answer.
#[tokio::test]
async fn a_branch_that_adds_a_test_runs_one_arm_and_ends_at_a_kill() {
    let adds = || Written {
        added: vec![test("fresh")],
        ..Written::default()
    };
    let steps = Fake::with(adds(), names(12), ok(gains));
    let run = end_of(&steps).await;
    assert_eq!(steps.kinds(), ["prepare", "new 8"]);
    assert_eq!((run.verdict.as_deref(), run.gained), (Some("gain"), 8));
    assert_eq!(run.reason, "");
    let fresh = (vec![String::from("fresh")], true);
    assert_eq!(*steps.tests.lock().unwrap(), [fresh]);

    let steps = Fake::with(adds(), names(12), ok(misses));
    let run = end_of(&steps).await;
    assert_eq!(steps.kinds(), ["prepare", "new 8", "new 4"]);
    assert_eq!((run.verdict.as_deref(), run.missed), (Some("no_gain"), 12));
}

/// Most edits follow a change of the code. They must lose no kill, and they
/// do not have to catch more.
#[tokio::test]
async fn a_branch_that_only_edits_a_test_must_lose_no_kill() {
    let edits = || Written {
        edited: vec![test("adds")],
        ..Written::default()
    };
    // Only a missed mutant can show a lost kill.
    let half = |_, names: &[String]| {
        all(names, |name| {
            if name.ends_with("m0") {
                Outcome::Missed
            } else {
                Outcome::Caught
            }
        })
    };
    let steps = Fake::with(edits(), names(3), move |arm, names| Ok(half(arm, names)));
    let run = end_of(&steps).await;
    assert_eq!(steps.kinds(), ["prepare", "new 3", "old 1"]);
    assert_eq!(run.verdict.as_deref(), Some("unmeasured"), "{run:?}");
    assert!(
        run.reason.contains("lost no kill: they catch 2 of 3"),
        "{run:?}"
    );

    let steps = Fake::with(edits(), names(3), |arm, names| {
        Ok(all(names, |_| match arm {
            Arm::Old => Outcome::Caught,
            Arm::New => Outcome::Missed,
        }))
    });
    let run = end_of(&steps).await;
    assert_eq!((run.verdict.as_deref(), run.lost), (Some("no_gain"), 3));
}

/// The test that the build leaves out could catch what the other ones miss.
#[tokio::test]
async fn a_build_without_one_of_the_tests_says_no_no_gain() {
    let partial = |good: fn(Arm, &[String]) -> ArmReport| {
        Fake::new(names(3), move |arm, names| {
            let absent = arm == Arm::New;
            Ok(ArmReport {
                absent,
                ..good(arm, names)
            })
        })
    };
    let run = end_of(&partial(misses)).await;
    assert_eq!(run.verdict.as_deref(), Some("unmeasured"), "{run:?}");
    assert!(run.reason.contains("not in this build"), "{run:?}");
    let run = end_of(&partial(gains)).await;
    assert_eq!(run.verdict.as_deref(), Some("gain"), "{run:?}");
    let loses = |arm, names: &[String]| {
        all(names, |_| match arm {
            Arm::Old => Outcome::Caught,
            Arm::New => Outcome::Missed,
        })
    };
    let run = end_of(&partial(loses)).await;
    assert_eq!(run.verdict.as_deref(), Some("no_gain"), "{run:?}");
}

/// An upgrade can come in the middle of a run that measured all the tests.
#[tokio::test]
async fn a_run_of_an_older_version_starts_again() {
    let (rig, stores, id, _proxy) = queued().await;
    assert_eq!(stores.start_mutant_run(id, 1, 100).unwrap(), Start::Started);
    let old = json!({"step": 5, "prepared": true, "picked": 100, "left": ["m1"]});
    stores
        .save_mutant_progress(id, &old.to_string(), "", true)
        .unwrap();
    stores.requeue_running_mutant_runs().unwrap();
    let steps = Fake::new(names(3), ok(gains));
    pass(&stores, &setup(&rig, &steps), 1_000).await.unwrap();
    assert_eq!(steps.kinds()[0], "prepare");
    let run = stores.mutant_run(id).unwrap().unwrap();
    assert_eq!((run.verdict.as_deref(), run.counted), (Some("gain"), 3));
}

#[tokio::test]
async fn a_restart_goes_on_from_the_step_that_ran() {
    let (rig, stores, id, _zerg) = queued().await;
    // zerg goes away in the old arm of the first shard.
    let steps = Fake::new(names(12), |arm, names| match arm {
        Arm::New => Ok(gains(arm, names)),
        Arm::Old => Err(StepError::Away(String::from("zerg restarts"))),
    });
    let settings = setup(&rig, &steps);
    let error = pass(&stores, &settings, 1_000).await.unwrap_err();
    assert!(error.to_string().contains("zerg restarts"), "{error}");
    let run = stores.mutant_run(id).unwrap().unwrap();
    assert_eq!(run.note, "measured 8 of 12 mutants");
    let before = steps.keys();

    // The next daemon puts the run back, and finds the step by its key.
    stores.requeue_running_mutant_runs().unwrap();
    let steps = Fake::new(names(12), ok(gains));
    let settings = setup(&rig, &steps);
    assert_eq!(pass(&stores, &settings, 2_000).await.unwrap(), Pass::Ended);
    assert_eq!(steps.kinds(), ["old 8", "new 4"]);
    assert_eq!(steps.keys().first(), before.last());
    let run = stores.mutant_run(id).unwrap().unwrap();
    assert_eq!((run.verdict.as_deref(), run.counted), (Some("gain"), 8));
    assert_eq!(stores.mutant_progress(id).unwrap(), None);
}

#[tokio::test]
async fn a_prepare_that_a_restart_cut_runs_under_a_new_key() {
    let (rig, stores, _id, _zerg) = queued().await;
    let steps = Fake::new(names(1), ok(gains));
    steps
        .prepares
        .lock()
        .unwrap()
        .push_back(StepError::Away(String::from("no answer")));
    let settings = setup(&rig, &steps);
    pass(&stores, &settings, 1_000).await.unwrap_err();
    stores.requeue_running_mutant_runs().unwrap();
    pass(&stores, &settings, 2_000).await.unwrap();
    // It builds a new commit, so the parts of the first try do not fit.
    let keys = steps.keys();
    assert_ne!(keys[0], keys[1]);
}

#[tokio::test]
async fn a_lost_folder_is_prepared_again_and_keeps_the_shards() {
    let lost = Arc::new(Mutex::new(true));
    let steps = Fake::new(names(12), move |arm, names| {
        if arm == Arm::Old && std::mem::take(&mut *lost.lock().unwrap()) {
            return Err(StepError::Unprepared);
        }
        Ok(gains(arm, names))
    });
    let run = end_of(&steps).await;
    assert_eq!(
        steps.kinds(),
        ["prepare", "new 8", "old 8", "prepare", "old 8", "new 4"]
    );
    assert_eq!((run.verdict.as_deref(), run.counted), (Some("gain"), 8));
}

#[tokio::test]
async fn failing_tests_with_no_mutant_are_unmeasured_after_a_second_try() {
    for (bad, says) in [
        (Arm::New, "tests of the branch fail"),
        (Arm::Old, "tests of the base fail"),
    ] {
        let steps = Fake::new(names(3), move |arm, names| {
            if arm == bad {
                return Err(StepError::Baseline(String::from("adds: FAILED")));
            }
            Ok(gains(arm, names))
        });
        let run = end_of(&steps).await;
        assert_eq!(run.verdict.as_deref(), Some("unmeasured"));
        assert!(run.reason.contains(says), "{}", run.reason);
        // The reason names the test.
        assert!(run.reason.contains("adds: FAILED"), "{}", run.reason);
        let tries = steps.kinds();
        let tries = tries.iter().filter(|k| k.starts_with(bad.name())).count();
        assert_eq!(tries, 2);
    }
}

#[tokio::test]
async fn one_flaky_failure_does_not_end_a_run() {
    let flaky = Arc::new(Mutex::new(true));
    let run = end_of(&Fake::new(names(3), move |arm, names| {
        if std::mem::take(&mut *flaky.lock().unwrap()) {
            return Err(StepError::Baseline(String::new()));
        }
        Ok(gains(arm, names))
    }))
    .await;
    assert_eq!(run.verdict.as_deref(), Some("gain"));
}

/// Steps that fail with `error` for the first `bad` arms, then gain.
fn fails_first(bad: u32, error: StepError) -> Arc<Fake> {
    let done = AtomicU32::new(0);
    Fake::new(names(2), move |arm, names| {
        if done.fetch_add(1, Ordering::SeqCst) < bad {
            return Err(error.clone());
        }
        Ok(gains(arm, names))
    })
}

/// Steps that need more memory than there is, but for the small build,
/// which answers with `act`.
fn fits_when_small(act: impl Fn(Arm, &[String]) -> ArmReport + Send + Sync + 'static) -> Arc<Fake> {
    let done = AtomicU32::new(0);
    Fake::new(names(2), move |arm, names| {
        if done.fetch_add(1, Ordering::SeqCst) < 2 {
            return Err(StepError::Memory(String::from("90 of 8000 MB were free")));
        }
        Ok(act(arm, names))
    })
}

#[tokio::test]
async fn a_step_that_took_the_memory_goes_on_with_less() {
    // One compiler first, and then no default features. Neither try counts
    // as a failure, so three more end the run.
    let full = || StepError::Memory(String::from("90 of 8000 MB were free"));
    let steps = fails_first(1, full());
    let run = end_of(&steps).await;
    assert_eq!(run.verdict.as_deref(), Some("gain"), "{run:?}");
    assert_eq!(run.reason, "");
    assert_eq!(*steps.frugal.lock().unwrap(), [false, true, true]);
    assert_eq!(*steps.small.lock().unwrap(), [false; 3]);

    let steps = fails_first(4, full());
    let run = end_of(&steps).await;
    assert_eq!(run.verdict.as_deref(), Some("gain"), "{run:?}");
    let small = steps.small.lock().unwrap().clone();
    assert_eq!(small, [false, false, true, true, true, true]);

    let steps = fails_first(u32::MAX, full());
    let run = end_of(&steps).await;
    assert_eq!(run.verdict.as_deref(), Some("unmeasured"));
    assert!(run.reason.contains("needs more memory"), "{}", run.reason);
    assert_eq!(steps.frugal.lock().unwrap().len(), 5);
}

#[tokio::test]
async fn a_small_build_shows_a_gain_and_says_what_it_left_out() {
    let run = end_of(&fits_when_small(gains)).await;
    assert_eq!(run.verdict.as_deref(), Some("gain"), "{run:?}");
    for part in [
        "without default features",
        "database code, was not measured",
    ] {
        assert!(run.reason.contains(part), "{}", run.reason);
    }
}

/// A mutant in code that the small build leaves out ends as missed in both
/// arms. So a small run never holds back a branch.
#[tokio::test]
async fn a_small_build_never_says_no_gain() {
    let loses = |arm, names: &[String]| {
        all(names, |_| match arm {
            Arm::Old => Outcome::Caught,
            Arm::New => Outcome::Missed,
        })
    };
    for steps in [fits_when_small(misses), fits_when_small(loses)] {
        let run = end_of(&steps).await;
        assert_eq!(run.verdict.as_deref(), Some("unmeasured"), "{run:?}");
        assert!(run.reason.contains("without default features"), "{run:?}");
        assert!(run.reason.contains("shows a gain"), "{run:?}");
    }
    // Nobody built these mutants for sure, so none of them is a survivor.
    let run = end_of(&fits_when_small(misses)).await;
    assert_eq!((run.counted, run.missed), (0, 0));
    assert_eq!(run.survivors, Vec::<String>::new());
}

#[tokio::test]
async fn a_run_never_mixes_two_builds() {
    // The new arm fits, so the memory that the old arm lacks later is no
    // reason to build another set of features.
    let done = AtomicU32::new(0);
    let steps = Fake::new(names(2), move |arm, names| {
        match done.fetch_add(1, Ordering::SeqCst) {
            1..=3 => Err(StepError::Memory(String::from("full"))),
            _ => Ok(gains(arm, names)),
        }
    });
    let run = end_of(&steps).await;
    assert_eq!(run.verdict.as_deref(), Some("gain"), "{run:?}");
    assert_eq!(*steps.small.lock().unwrap(), [false; 5]);
}

/// A push restarts the measure, and the next run has the same memory. It
/// must not take the memory of the machine twice again to learn that.
#[tokio::test]
async fn a_later_run_starts_with_the_build_that_fitted() {
    let (rig, stores, _, _proxy) = queued().await;
    let steps = fits_when_small(gains);
    let settings = setup(&rig, &steps);
    assert_eq!(pass(&stores, &settings, 1_000).await.unwrap(), Pass::Ended);
    assert_eq!(
        *steps.small.lock().unwrap(),
        [false, false, true, true],
        "the first run learns it"
    );
    let next = |project: &str, head: &str| NewMutantRun {
        project: String::from(project),
        branch: String::from("lg/mark/calc"),
        head: String::from(head),
        fork: String::new(),
        files: vec![String::from("src/calc.rs")],
        tests: vec![String::from("src/calc/tests.rs")],
    };
    let id = stores.queue_mutant_run(&next("app", "newer"), 5).unwrap();
    let steps = Fake::new(names(2), ok(gains));
    let settings = setup(&rig, &steps);
    assert_eq!(pass(&stores, &settings, 2_000).await.unwrap(), Pass::Ended);
    assert_eq!(*steps.small.lock().unwrap(), [true; 2]);
    assert_eq!(*steps.frugal.lock().unwrap(), [true; 2]);
    // The verdict still says what the small build left out.
    let run = stores.mutant_run(id).unwrap().unwrap();
    assert!(run.reason.contains("without default features"), "{run:?}");
}

/// The build fitted before, so its size is not the cause.
#[tokio::test]
async fn a_build_that_fitted_before_blames_what_runs_beside_it() {
    let done = AtomicU32::new(0);
    let steps = Fake::new(names(SHARD + 1), move |arm, names| {
        if done.fetch_add(1, Ordering::SeqCst) < 2 {
            return Ok(misses(arm, names));
        }
        Err(StepError::Memory(String::from("90 of 8000 MB were free")))
    });
    let run = end_of(&steps).await;
    assert_eq!(run.verdict.as_deref(), Some("unmeasured"), "{run:?}");
    assert!(run.reason.contains("beside it"), "{}", run.reason);
    assert!(!run.reason.contains("needs more"), "{}", run.reason);
}

#[tokio::test]
async fn a_step_that_nobody_polled_is_no_failure() {
    let paused = || StepError::Unwatched(String::from("unwatched"));
    let steps = fails_first(5, paused());
    let run = end_of(&steps).await;
    assert_eq!(run.verdict.as_deref(), Some("gain"), "{run:?}");
    // Each try is a step of its own, since a key starts once.
    let mut keys = steps.keys();
    keys.dedup();
    assert_eq!(keys.len(), 8);
    // A run that nobody can watch still ends.
    let run = end_of(&fails_first(u32::MAX, paused())).await;
    assert_eq!(run.verdict.as_deref(), Some("unmeasured"));
}

#[test]
fn the_progress_of_an_older_version_still_reads() {
    let mut old = serde_json::to_value(super::Progress {
        step: 4,
        ..Default::default()
    })
    .unwrap();
    let fields = old.as_object_mut().unwrap();
    fields.remove("frugal").unwrap();
    fields.remove("small").unwrap();
    fields.remove("unwatched").unwrap();
    let read: super::Progress = serde_json::from_value(old).unwrap();
    assert_eq!(read.step, 4);
}

#[tokio::test]
async fn a_run_that_cannot_go_on_judges_the_shards_that_ended() {
    // The second shard never runs.
    let shards = |good: fn(Arm, &[String]) -> ArmReport| {
        let done = AtomicU32::new(0);
        Fake::new(names(12), move |arm, names| {
            if done.fetch_add(1, Ordering::SeqCst) >= 2 {
                return Err(StepError::Failed(String::from("the disk is full")));
            }
            Ok(good(arm, names))
        })
    };
    let run = end_of(&shards(gains)).await;
    assert_eq!((run.verdict.as_deref(), run.counted), (Some("gain"), 8));
    // A mutant that did not run could show the gain, so it is no `no_gain`.
    let run = end_of(&shards(misses)).await;
    assert_eq!(run.verdict.as_deref(), Some("unmeasured"));
    assert!(run.reason.contains("8 of 12"), "{}", run.reason);
    assert!(run.reason.contains("the disk is full"), "{}", run.reason);
    assert_eq!(run.survivors.len(), 8);
    // With no shard at all, the reason is the failure.
    let run = end_of(&Fake::new(names(2), |_, _| {
        Err(StepError::Refused(String::from("no project Sprite")))
    }))
    .await;
    assert_eq!(run.reason, "no project Sprite");
}

#[tokio::test]
async fn a_shard_that_the_clock_cut_leaves_its_mutants_for_the_next_one() {
    let first = Mutex::new(true);
    let steps = Fake::new(names(8), move |arm, names| {
        let mut report = gains(arm, names);
        if arm == Arm::New && std::mem::take(&mut *first.lock().unwrap()) {
            report.cut = true;
            report.mutants = report.mutants.into_iter().take(3).collect();
        }
        Ok(report)
    });
    let run = end_of(&steps).await;
    assert_eq!(steps.kinds(), ["prepare", "new 8", "old 3", "new 5"]);
    assert_eq!((run.verdict.as_deref(), run.counted), (Some("gain"), 3));
}

#[tokio::test]
async fn an_old_arm_that_the_clock_cut_refuses_no_branch() {
    // The old arm has no outcome for five mutants. One could show a gain.
    let run = end_of(&Fake::new(names(8), |arm, names| {
        let mut report = misses(arm, names);
        if arm == Arm::Old {
            report.cut = true;
            report.mutants = report.mutants.into_iter().take(3).collect();
        }
        Ok(report)
    }))
    .await;
    assert_eq!(run.verdict.as_deref(), Some("unmeasured"));
    assert!(run.reason.contains("3 of 8"), "{}", run.reason);
}

#[tokio::test]
async fn a_first_step_that_only_builds_loses_no_mutant() {
    let calls = AtomicU32::new(0);
    let steps = Fake::new(names(8), move |arm, names| {
        // The build takes the first step, and one mutant hangs the second.
        if calls.fetch_add(1, Ordering::SeqCst) < 2 {
            return Ok(ArmReport {
                baseline_ok: true,
                cut: true,
                ..ArmReport::default()
            });
        }
        Ok(gains(arm, names))
    });
    let run = end_of(&steps).await;
    // No old arm runs with no name, which the tool reads as every mutant.
    assert_eq!(steps.kinds(), ["prepare", "new 8", "new 8"]);
    assert_eq!(run.verdict.as_deref(), Some("unmeasured"));
}

#[tokio::test]
async fn a_build_past_its_time_is_unmeasured() {
    let run = end_of(&Fake::new(names(3), |_, _| {
        Ok(ArmReport {
            cut: true,
            ..ArmReport::default()
        })
    }))
    .await;
    assert_eq!(run.verdict.as_deref(), Some("unmeasured"));
    assert!(run.reason.contains("ran past 3600 s"), "{}", run.reason);
}

#[test]
fn the_time_of_a_step_has_bounds() {
    let clock = Clock { arm_secs: 3_600 };
    assert_eq!(clock.limit(true, 9_000), 3_600);
    assert_eq!(clock.limit(false, 0), 3_600);
    assert_eq!(clock.limit(false, 5_000), 2_200);
    assert_eq!(clock.limit(false, 7_100), MIN_STEP_SECS);
    // zerg ends a job after four hours.
    let long = Clock { arm_secs: 21_600 };
    assert_eq!(long.limit(true, 0), MAX_STEP_SECS);
}

#[tokio::test]
async fn no_mutant_in_the_code_is_unmeasured() {
    let run = end_of(&Fake::new(Vec::new(), ok(gains))).await;
    assert_eq!(run.verdict.as_deref(), Some("unmeasured"));
    assert!(run.reason.contains("no mutant"), "{}", run.reason);
}

#[tokio::test]
async fn a_run_over_the_bound_runs_a_sample() {
    let run = end_of(&Fake::new(names(300), ok(misses))).await;
    assert_eq!(run.counted, 12);
}

#[tokio::test]
async fn the_daily_cap_and_the_off_switch_hold_runs_back() {
    // A run that waits from before the switch went off waits on.
    let (rig, stores, id, zerg) = queued().await;
    let steps = Fake::new(names(1), ok(gains));
    let with = |change: fn(&mut littleguy_core::MutantsConfig)| {
        let mut config = rig.projects.config.clone();
        change(&mut config.mutants);
        Settings {
            projects: Arc::new(crate::projects::Projects::clone(&rig.projects).with_config(config)),
            ..setup(&rig, &steps)
        }
    };
    let off = with(|mutants| mutants.on = false);
    assert_eq!(pass(&stores, &off, 1_000).await.unwrap(), Pass::Idle);
    let run = stores.mutant_run(id).unwrap().unwrap();
    assert_eq!(run.state, RunState::Queued);

    push(&rig, &zerg, "two", &[("tests/x.rs", "// x\n")]).await;
    let one = with(|mutants| mutants.daily_runs = 1);
    assert_eq!(pass(&stores, &one, 1_000).await.unwrap(), Pass::Ended);
    assert_eq!(pass(&stores, &one, 2_000).await.unwrap(), Pass::AtCap);
    let waiting = stores.next_mutant_run().unwrap().unwrap();
    assert_eq!(waiting.note, littleguy_stores::mutant_runs::AT_THE_CAP);
}

#[tokio::test]
async fn a_new_head_mid_run_supersedes_it() {
    for at in [Arm::New, Arm::Old] {
        let (rig, stores, id, _zerg) = queued().await;
        let shared = Arc::clone(&stores);
        let steps = Fake::new(names(1), move |arm, names| {
            if arm == at {
                let run = NewMutantRun {
                    project: String::from("app"),
                    branch: String::from("lg/mark/calc"),
                    head: String::from("newer"),
                    fork: String::new(),
                    files: Vec::new(),
                    tests: vec![String::from("tests/x.rs")],
                };
                shared.queue_mutant_run(&run, 5).unwrap();
            }
            Ok(gains(arm, names))
        });
        let settings = setup(&rig, &steps);
        assert_eq!(
            pass(&stores, &settings, 1_000).await.unwrap(),
            Pass::Superseded
        );
        let run = stores.mutant_run(id).unwrap().unwrap();
        assert_eq!(run.state, RunState::Superseded);
    }
}

#[tokio::test]
async fn a_reason_and_a_survivor_hide_a_house_key_and_stay_short() {
    let secret = "sk-live-0123456789";
    let name = format!("src/calc.rs:1:1: replace add with {secret}");
    let run = end_of(&Fake::new(vec![name], ok(misses))).await;
    assert!(!run.survivors[0].contains(secret), "{:?}", run.survivors);
    let long = format!("it failed: {secret} {}", "x".repeat(5_000));
    let run = end_of(&Fake::new(names(1), move |_, _| {
        Err(StepError::Refused(long.clone()))
    }))
    .await;
    assert!(!run.reason.contains(secret), "{}", run.reason);
    assert!(run.reason.chars().count() <= super::MAX_REASON_CHARS + 6);
}

#[test]
fn the_runner_starts_once_and_clears_the_arms_of_an_older_version() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let (rig, stores, _wake, _zerg) = gated(true).await;
        let old = rig.dir.join(".mutants/7/target-new");
        std::fs::create_dir_all(&old).unwrap();
        let mut link = super::Link::default();
        link.update(Some(setup(&rig, &Fake::new(names(1), ok(gains)))));
        let first = link.start(Arc::clone(&stores)).expect("no runner");
        assert!(link.start(stores).is_none());
        for _ in 0..500 {
            if !rig.dir.join(".mutants").exists() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(!rig.dir.join(".mutants").exists());
        first.abort();
    });
}
