//! The scripts of a mutant run against a fake zerg that runs them.
//!
//! A `cargo` of the test stands in for the real one, so the scripts run on
//! each Linux host. One test takes the real `cargo mutants` when the host
//! has it.

use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use littleguy_core::mutant_gate::Outcome;
use littleguy_stores::SqliteStores;
use littleguy_stores::mutant_runs::MutantRun;

use super::{ArmStep, JobSeen, Pace, Shards as _, SpriteShards, StepError};
use crate::mutants::{Pass, Settings, pass};
use crate::projects::gate::Arm;
use crate::projects::gate::tests::{gated_with, push};
use crate::projects::sprite::tests::Fake;
use crate::projects::tests::Rig;

const CALC: &str = "pub fn add(a: i32, b: i32) -> i32 {\n    a + b\n}\n\n\
                    pub fn big(a: i32) -> bool {\n    a > 10\n}\n\n#[cfg(test)]\nmod tests;\n";

const ADD_TEST: &str = "use super::*;\n\n#[test]\nfn adds() {\n    assert_eq!(add(2, 3), 5);\n}\n";

const BIG_TEST: &str = "use super::*;\n\n#[test]\nfn adds() {\n    assert_eq!(add(2, 3), 5);\n}\n\n\
                        #[test]\nfn big_starts_past_ten() {\n    assert!(big(11));\n    \
                        assert!(!big(10));\n    assert!(!big(3));\n}\n";

/// [`BIG_TEST`] with an edit of the test that the base has.
const EDITED: &str = "use super::*;\n\n#[test]\nfn adds() {\n    assert_eq!(add(2, 3), 5, \"two\");\n}\n\n\
                      #[test]\nfn big_starts_past_ten() {\n    assert!(big(11));\n    \
                      assert!(!big(10));\n    assert!(!big(3));\n}\n";

/// A `cargo` with a `mutants` command. Its tests catch the mutant of `add`
/// when the tests name `add`, and the one of `big` when they name `big`. It
/// leaves its mutant in the tree, as a kill mid-way does.
/// Reset SIGINT before Bash starts: background runners can pass down
/// `SIG_IGN`, which Bash cannot override with a trap (unlike cargo-mutants).
const CARGO: &str = r#"#!/usr/bin/env -S --default-signal=INT /bin/bash
case "$*" in
  "mutants --version") echo "cargo-mutants 27.1.0"; exit 0 ;;
  "fetch --locked") exit 0 ;;
  "mutants --list "*) printf '%s\n' "src/calc.rs:2:7: replace + with - in add" "src/calc.rs:6:7: replace > with == in big"; exit 0 ;;
  "test "*" -- --list")
    mkdir -p "$CARGO_TARGET_DIR"
    echo "$*" >>"$CARGO_TARGET_DIR/../lists"
    grep -o 'fn [a-z_]*' src/calc/tests.rs | while read -r _ name; do echo "calc::tests::$name: test"; done
    printf "%s: test\n" other::adds calc::tests::many::case_1 calc::tests::many::case_2
    if grep -q listing src/calc/tests.rs; then echo "(signal: 9, SIGKILL: kill)" >&2; exit 101; fi
    exit 0 ;;
esac
flags=$*
while [ $# -gt 0 ]; do
  case $1 in
    --output) out=$2; shift ;;
    --config) config=$2; shift ;;
  esac
  shift
done
echo "$CARGO_TARGET_DIR $CARGO_NET_OFFLINE" >>"$out/../seen"
echo "$flags" >>"$out/../flags"
echo "$CARGO_BUILD_JOBS $RUST_TEST_THREADS ${CARGO_INCREMENTAL:-}" >>"$out/../width"
mkdir -p "$out/mutants.out/log"
if grep -q MUTATED src/calc.rs; then echo "the tree is not clean"; exit 1; fi
if grep -q broken src/calc/tests.rs; then
  echo "test broken ... FAILED" >"$out/mutants.out/log/baseline.log"
  if grep -q oom src/calc/tests.rs; then echo "(signal: 9, SIGKILL: kill)" >>"$out/mutants.out/log/baseline.log"; fi
  echo '{"outcomes":[{"scenario":"Baseline","summary":"Failure"}]}' >"$out/mutants.out/outcomes.json"
  exit 4
fi
rows='{"scenario":"Baseline","summary":"Success"}'
one() {
  grep -q "in $1" "$config" || return
  # Only the tests of the filter run.
  kill=
  for test in $(grep '^additional_cargo_test_args' "$config" | grep -o 'tests::[a-z_]*' | cut -d: -f3); do
    if sed -n "/fn $test()/,/^}/p" src/calc/tests.rs | grep -q "$1("; then kill=1; fi
  done
  if [ -n "$kill" ]; then summary=CaughtMutant; echo "$2" >>"$out/mutants.out/caught.txt"; else summary=MissedMutant; fi
  rows="$rows,{\"scenario\":{\"Mutant\":{\"name\":\"$2\"}},\"summary\":\"$summary\"}"
}
one add "src/calc.rs:2:7: replace + with - in add"
echo "{\"outcomes\":[$rows]}" >"$out/mutants.out/outcomes.json"
if grep -q slow src/calc/tests.rs; then
  trap 'echo ended >"$out/../ended"; exit 130' INT TERM
  : >"$out/../trap-ready"
  while :; do sleep 0.1; done
fi
one big "src/calc.rs:6:7: replace > with == in big"
echo "{\"outcomes\":[$rows]}" >"$out/mutants.out/outcomes.json"
echo MUTATED >>src/calc.rs
exit 2
"#;

/// The rig with a branch whose tests are `tests`, and its run. `real` keeps
/// the `cargo` of the host.
async fn branch(tests: &str, real: bool) -> (Rig, Arc<SqliteStores>, MutantRun, Fake) {
    let (rig, stores, _wake, fake) = gated_with(
        true,
        true,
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
    )
    .await;
    let bin = fake.tree().parent().unwrap().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    if !real {
        let cargo = bin.join("cargo");
        std::fs::write(&cargo, CARGO).unwrap();
        std::fs::set_permissions(&cargo, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    fake.state.lock().unwrap().real = Some(bin);
    let pushed = push(&rig, &fake, "calc", &[("src/calc/tests.rs", tests)]).await;
    let id = pushed["mutant_gate"]["run"].as_i64().unwrap();
    let run = stores.mutant_run(id).unwrap().unwrap();
    (rig, stores, run, fake)
}

fn shards(rig: &Rig) -> SpriteShards {
    SpriteShards {
        projects: Arc::clone(&rig.projects),
        pace: Pace {
            first: Duration::from_millis(20),
            most: Duration::from_millis(200),
            give_up: Duration::from_secs(2),
        },
        meminfo: super::MEMINFO,
    }
}

/// Writes the memory file `path` with `free` of 8,000 MB free.
fn memory(path: &str, free: u64) {
    let text = format!(
        "MemTotal: {} kB\nMemFree: 1 kB\nMemAvailable: {} kB\n",
        8_000 * 1024,
        free * 1024
    );
    // A rename, so the script never reads half a file.
    std::fs::write(format!("{path}.new"), text).unwrap();
    std::fs::rename(format!("{path}.new"), path).unwrap();
}

/// The folder of the mutant runs on the fake Sprite.
fn folder(fake: &Fake) -> PathBuf {
    fake.tree().parent().unwrap().join(".lg-mutants")
}

/// The verdict of the whole run.
async fn verdict(tests: &str, real: bool) -> (MutantRun, Fake) {
    let (rig, stores, run, fake) = branch(tests, real).await;
    // An edit of the agent that no push holds.
    std::fs::write(fake.tree().join("src/calc.rs"), "no rust\n").unwrap();
    let settings = Settings {
        projects: Arc::clone(&rig.projects),
        steps: Arc::new(shards(&rig)),
        alert: None,
    };
    assert_eq!(pass(&stores, &settings, 1_000).await.unwrap(), Pass::Ended);
    // The work tree stays as the agent left it.
    let kept = std::fs::read_to_string(fake.tree().join("src/calc.rs")).unwrap();
    assert_eq!(kept, "no rust\n");
    (stores.mutant_run(run.id).unwrap().unwrap(), fake)
}

#[tokio::test(flavor = "multi_thread")]
async fn the_scripts_measure_a_branch_beside_the_work_tree() {
    let (run, fake) = verdict(BIG_TEST, false).await;
    assert_eq!(run.verdict.as_deref(), Some("gain"), "{run:?}");
    // No test of the branch is for `add`, so its mutant does not run.
    assert_eq!((run.counted, run.gained, run.lost), (1, 1, 0));
    // The list and the tool hold only the crate and the target of the test.
    let lists = std::fs::read_to_string(folder(&fake).join("lists")).unwrap();
    assert_eq!(lists, "test --package=app --lib -- --list\n");
    let config = std::fs::read_to_string(folder(&fake).join("out-new/run.toml")).unwrap();
    let only = "[\"--\", \"--exact\", \"calc::tests::big_starts_past_ten\"]";
    assert!(config.contains(only), "{config}");
    // The old tests do not have the new one, so the old arm needs no build.
    let seen = std::fs::read_to_string(folder(&fake).join("seen")).unwrap();
    assert_eq!(seen.lines().count(), 1, "{seen}");
}

/// The old version of an edited test can show a lost kill, so it runs too.
#[tokio::test(flavor = "multi_thread")]
async fn the_scripts_run_both_versions_of_an_edited_test() {
    let (run, fake) = verdict(EDITED, false).await;
    assert_eq!(run.verdict.as_deref(), Some("gain"), "{run:?}");
    assert_eq!((run.counted, run.gained, run.lost), (2, 1, 0));
    // Each arm builds offline in a folder of its own.
    let seen = std::fs::read_to_string(folder(&fake).join("seen")).unwrap();
    let lines: Vec<&str> = seen.lines().collect();
    assert_eq!(lines.len(), 2, "{seen}");
    assert!(lines[0].ends_with("/target-new true"), "{seen}");
    assert!(lines[1].ends_with("/target-old true"), "{seen}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_prepare_step_finds_the_lines_of_the_branch() {
    let (rig, stores, _, fake) = branch(BIG_TEST, false).await;
    let calc = CALC.replace("a > 10", "a > 9");
    push(&rig, &fake, "calc", &[("src/calc.rs", &calc)]).await;
    let run = stores.next_mutant_run().unwrap().unwrap();
    let found = shards(&rig).prepare(&run, "k", &|| true).await.unwrap();
    assert!(found.changed.near("src/calc.rs:6:7: replace > with =="));
    assert!(!found.changed.near("src/lib.rs:1:1: replace f"));
}

/// The old arm does not have the file of an added test, so cargo would refuse
/// its target there.
#[tokio::test(flavor = "multi_thread")]
async fn the_old_arm_builds_only_the_edited_tests() {
    let (rig, stores, _, fake) = branch(EDITED, false).await;
    let case = "#[test]\nfn case() {\n    assert!(app::calc::big(11));\n}\n";
    push(&rig, &fake, "calc", &[("tests/new_case.rs", case)]).await;
    let run = stores.next_mutant_run().unwrap().unwrap();
    let found = shards(&rig).prepare(&run, "k", &|| true).await.unwrap();
    assert_eq!(found.target.args, ["--lib", "--test=new_case"]);
    assert_eq!(found.old_target.args, ["--lib"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn broken_tests_name_what_failed() {
    let (run, _fake) = verdict(&format!("{BIG_TEST}// broken\n"), false).await;
    assert_eq!(run.verdict.as_deref(), Some("unmeasured"), "{run:?}");
    assert!(run.reason.contains("test broken ... FAILED"), "{run:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_step_puts_the_tree_back_and_a_late_one_keeps_its_outcomes() {
    let (rig, _stores, run, fake) = branch(&format!("{EDITED}// slow\n"), false).await;
    let steps = shards(&rig);
    let alive = || true;
    let ready = steps.prepare(&run, "k:0", &alive).await.unwrap();
    assert_eq!(ready.names.len(), 2);
    let both = [&ready.written.added[..], &ready.written.edited[..]].concat();
    let step = |arm, tree, limit_secs| ArmStep {
        arm,
        tree,
        names: &ready.names,
        tests: if arm == Arm::New {
            &both
        } else {
            &ready.written.edited
        },
        target: &ready.target,
        until_kill: false,
        limit_secs,
        frugal: false,
        small: false,
    };
    // Bash counts whole seconds. A one-second limit can expire at the
    // first clock tick, before the fake cargo installs its trap.
    let late = steps
        .arm(&run, "k:1", step(Arm::New, &run.head, 3), &alive)
        .await
        .unwrap();
    assert!(late.cut && late.baseline_ok, "{late:?}");
    assert_eq!(late.mutants.len(), 1, "{late:?}");
    // The tool ended its build itself.
    assert!(folder(&fake).join("ended").exists());

    // The old arm left a mutant in its tree. The next step takes it out.
    for key in ["k:2", "k:3"] {
        let old = steps
            .arm(&run, key, step(Arm::Old, &ready.old, 60), &alive)
            .await
            .unwrap();
        let caught: Vec<Outcome> = old.mutants.values().copied().collect();
        assert_eq!(caught, [Outcome::Caught, Outcome::Missed], "{old:?}");
    }
    // A step with the key of one that ran gives its report again.
    let jobs = fake.state.lock().unwrap().jobs.len();
    let again = steps
        .arm(&run, "k:3", step(Arm::Old, &ready.old, 60), &alive)
        .await
        .unwrap();
    assert_eq!(again.mutants.len(), 2);
    assert_eq!(fake.state.lock().unwrap().jobs.len(), jobs);

    // A restore of a checkpoint can take the folder.
    std::fs::remove_dir_all(folder(&fake)).unwrap();
    let gone = steps
        .arm(&run, "k:4", step(Arm::Old, &ready.old, 60), &alive)
        .await;
    assert_eq!(gone, Err(StepError::Unprepared));
}

/// One kill of an added test is the verdict, so the tool does not go on.
#[tokio::test(flavor = "multi_thread")]
async fn a_step_that_wants_one_kill_ends_at_the_first() {
    let (rig, _stores, run, fake) = branch(&format!("{EDITED}// slow\n"), false).await;
    let steps = shards(&rig);
    let ready = steps.prepare(&run, "k:0", &|| true).await.unwrap();
    let step = ArmStep {
        arm: Arm::New,
        tree: &run.head,
        names: &ready.names,
        tests: &ready.written.edited,
        target: &ready.target,
        until_kill: true,
        limit_secs: 600,
        frugal: false,
        small: false,
    };
    let arm = steps.arm(&run, "k:1", step, &|| true);
    let report = tokio::time::timeout(Duration::from_secs(60), arm)
        .await
        .expect("the tool went on after the kill")
        .unwrap();
    assert!(report.cut && report.baseline_ok, "{report:?}");
    assert_eq!(report.mutants.len(), 1, "{report:?}");
    assert!(folder(&fake).join("ended").exists());
}

/// A restart of the Sprite can cut the files of a build that the disk did not
/// hold yet. Cargo takes such a file for a good one, so each later build of
/// the arm fails and the run says that the branch does not build.
#[tokio::test(flavor = "multi_thread")]
async fn a_restart_in_a_build_drops_what_it_built() {
    let (rig, _stores, run, fake) = branch(&format!("{EDITED}// slow\n"), false).await;
    let steps = shards(&rig);
    let alive = || true;
    let ready = steps.prepare(&run, "k:0", &alive).await.unwrap();
    let both = [&ready.written.added[..], &ready.written.edited[..]].concat();
    let step = |arm, tree, limit_secs| ArmStep {
        arm,
        tree,
        names: &ready.names,
        tests: if arm == Arm::New {
            &both
        } else {
            &ready.written.edited
        },
        target: &ready.target,
        until_kill: false,
        limit_secs,
        frugal: false,
        small: false,
    };
    let home = folder(&fake);
    let built = home.join("target-old/built");
    std::fs::create_dir_all(built.parent().unwrap()).unwrap();
    std::fs::write(&built, "cut").unwrap();

    // Nothing says that a step ended after this build.
    let old = |key| steps.arm(&run, key, step(Arm::Old, &ready.old, 60), &alive);
    old("k:1").await.unwrap();
    assert!(!built.exists(), "the step builds on what a restart cut");

    // A step that ended keeps its build for the next one.
    std::fs::create_dir_all(built.parent().unwrap()).unwrap();
    std::fs::write(&built, "whole").unwrap();
    old("k:2").await.unwrap();
    assert!(built.exists(), "the step threw a good build away");

    // While a build runs, a restart finds no word that it ended.
    let whole = home.join("whole-new");
    std::fs::write(&whole, "").unwrap();
    let width = home.join("width");
    let lines = || std::fs::read_to_string(&width).map_or(0, |text| text.lines().count());
    let before = lines();
    let during = async {
        while lines() == before {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        whole.exists()
    };
    let new = steps.arm(&run, "k:3", step(Arm::New, &run.head, 3), &alive);
    let (ended, there) = tokio::join!(new, during);
    assert!(ended.unwrap().cut);
    assert!(!there, "a build that runs counts as one that ended");
    assert!(whole.exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_head_stops_the_step_on_the_sprite() {
    let (rig, _stores, run, fake) = branch(&format!("{BIG_TEST}// slow\n"), false).await;
    let steps = shards(&rig);
    let ready = steps.prepare(&run, "k:0", &|| true).await.unwrap();
    // Supersede the job only once the fake cargo can catch the signal.
    let marker = folder(&fake).join("trap-ready");
    let alive = || !marker.exists();
    let step = ArmStep {
        arm: Arm::New,
        tree: &run.head,
        names: &ready.names,
        tests: &ready.written.added,
        target: &ready.target,
        until_kill: false,
        limit_secs: 600,
        frugal: false,
        small: false,
    };
    let stopped = tokio::time::timeout(
        Duration::from_secs(30),
        steps.arm(&run, "k:1", step, &alive),
    )
    .await
    .expect("the fake cargo never started");
    assert_eq!(stopped, Err(StepError::Superseded));
    for _ in 0..100 {
        if folder(&fake).join("ended").exists() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the tool still runs");
}

/// A build that takes the memory of the Sprite makes it restart, so the
/// script ends the build first.
#[tokio::test(flavor = "multi_thread")]
async fn a_build_that_takes_the_memory_is_ended_first() {
    let (rig, _stores, run, fake) = branch(&format!("{EDITED}// slow\n"), false).await;
    let file = fake.tree().parent().unwrap().join("meminfo");
    let meminfo: &'static str = file.to_string_lossy().into_owned().leak();
    memory(meminfo, 6_000);
    let steps = SpriteShards {
        meminfo,
        ..shards(&rig)
    };
    let ready = steps.prepare(&run, "k:0", &|| true).await.unwrap();
    let step = ArmStep {
        arm: Arm::New,
        tree: &run.head,
        names: &ready.names,
        tests: &ready.written.added,
        target: &ready.target,
        until_kill: false,
        limit_secs: 600,
        frugal: true,
        small: false,
    };
    let width = folder(&fake).join("width");
    let shrink = async {
        while !width.exists() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        memory(meminfo, 900);
    };
    let (ended, ()) = tokio::join!(steps.arm(&run, "k:1", step, &|| true), shrink);
    let Err(StepError::Memory(why)) = ended else {
        panic!("{ended:?}");
    };
    assert!(why.contains("memory: 6000 of 8000 MB free"), "{why}");
    assert!(why.contains("900 of 8000 MB were free"), "{why}");
    assert_eq!(std::fs::read_to_string(width).unwrap(), "1 1 0\n");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_compiler_that_the_kernel_ended_is_no_failed_test() {
    // The kernel can end it in the build of the list, and in the baseline.
    for end in ["listing", "broken oom"] {
        let (rig, _stores, run, _fake) = branch(&format!("{BIG_TEST}// {end}\n"), false).await;
        let steps = shards(&rig);
        let ready = steps.prepare(&run, "k:0", &|| true).await.unwrap();
        let step = ArmStep {
            arm: Arm::New,
            tree: &run.head,
            names: &ready.names,
            tests: &ready.written.added,
            target: &ready.target,
            until_kill: false,
            limit_secs: 60,
            frugal: false,
            small: false,
        };
        let ended = steps.arm(&run, "k:1", step, &|| true).await;
        assert!(matches!(ended, Err(StepError::Memory(_))), "{ended:?}");
    }
}

/// A run with no test of the branch would catch nothing and blame the branch.
#[tokio::test(flavor = "multi_thread")]
async fn a_build_without_the_tests_of_the_branch_is_refused() {
    let (rig, _stores, run, fake) = branch(BIG_TEST, false).await;
    let steps = shards(&rig);
    let ready = steps.prepare(&run, "k:0", &|| true).await.unwrap();
    let of = |module: &str, name: &str| {
        [littleguy_core::mutant_tests::TestName {
            module: Some(module.to_owned()),
            root: false,
            name: name.to_owned(),
        }]
    };
    // The build has `adds`, in the module `other` alone.
    let (hidden, many) = (of("gone", "adds"), of("calc", "many"));
    let step = |tests| ArmStep {
        arm: Arm::New,
        tree: &run.head,
        names: &ready.names,
        tests,
        target: &ready.target,
        until_kill: false,
        limit_secs: 60,
        frugal: false,
        small: false,
    };
    let ended = steps.arm(&run, "k:1", step(&hidden), &|| true).await;
    let Err(StepError::Refused(why)) = ended else {
        panic!("the tool ran with no test");
    };
    assert!(why.contains("in this build"), "{why}");
    // A test with cases runs each one.
    let whole = steps.arm(&run, "k:2", step(&many), &|| true).await;
    let whole = whole.unwrap();
    assert!(!whole.absent, "{whole:?}");
    let found = std::fs::read_to_string(folder(&fake).join("out-new/found")).unwrap();
    assert_eq!(
        found,
        "calc::tests::many::case_1\ncalc::tests::many::case_2\n"
    );
    // One of two tests is there. The report says that the other one is not.
    let both = [&many[..], &hidden[..]].concat();
    let part = steps.arm(&run, "k:3", step(&both), &|| true).await;
    let part = part.unwrap();
    assert!(part.absent, "{part:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_branch_that_writes_no_test_is_unmeasured() {
    let (run, _fake) = verdict(&format!("{ADD_TEST}\nfn helper() {{}}\n"), false).await;
    assert_eq!(run.verdict.as_deref(), Some("unmeasured"), "{run:?}");
    assert!(run.reason.contains("no test function"), "{run:?}");
}

#[test]
fn a_job_that_ended_says_whose_fault_it_was() {
    let ended = |why: &str| {
        super::ended(JobSeen {
            state: String::from("ended"),
            exit: Some(1),
            why: Some(why.to_owned()),
            log: String::new(),
            size: 0,
            tail: String::from("memory: 90 of 8000 MB free"),
        })
    };
    assert!(ended("exited").is_ok());
    let Err(StepError::Memory(why)) = ended("lost") else {
        panic!("a lost job is a restart of the Sprite");
    };
    assert!(why.contains("90 of 8000 MB"), "{why}");
    assert!(matches!(ended("unwatched"), Err(StepError::Unwatched(_))));
    assert!(matches!(ended("timeout"), Err(StepError::Failed(_))));
}

#[tokio::test]
async fn no_answer_waits_and_a_refusal_ends() {
    let (rig, _stores, run, fake) = branch(BIG_TEST, false).await;
    let mut other = run.clone();
    other.head = String::from("$(reboot)");
    let refused = shards(&rig).prepare(&other, "k:0", &|| true).await;
    assert!(matches!(refused, Err(StepError::Refused(_))), "{refused:?}");
    fake.state.lock().unwrap().real = None;
    fake.state.lock().unwrap().fail("start", 1);
    let away = shards(&rig).prepare(&run, "k:1", &|| true).await;
    assert!(matches!(away, Err(StepError::Away(_))), "{away:?}");
}

/// Whether this host has `cargo mutants`.
fn host_has_cargo_mutants() -> bool {
    std::process::Command::new("cargo")
        .args(["mutants", "--version"])
        .output()
        .is_ok_and(|output| output.status.success())
}

/// The real tool: a test for `big` catches the mutants of `big` that the
/// old tests miss, and a test that adds nothing gains nothing.
#[tokio::test(flavor = "multi_thread")]
async fn the_real_tool_finds_the_gain_of_a_real_test() {
    if !host_has_cargo_mutants() {
        eprintln!("this host has no cargo-mutants, so the real run is not measured here");
        return;
    }
    let (run, _fake) = verdict(BIG_TEST, true).await;
    assert_eq!(run.verdict.as_deref(), Some("gain"), "{run:?}");
    assert!(run.gained > 0 && run.lost == 0, "{run:?}");
    let idle = format!("{ADD_TEST}\n#[test]\nfn bigs() {{\n    let _ = big(11);\n}}\n");
    let (run, _fake) = verdict(&idle, true).await;
    assert_eq!(run.verdict.as_deref(), Some("no_gain"), "{run:?}");
    assert!(run.survivors.iter().all(|name| name.contains("big")));
    // An edit that checks less loses a kill.
    let weak = ADD_TEST.replace("assert_eq!(add(2, 3), 5)", "let _ = add(2, 3)");
    let (run, _fake) = verdict(&weak, true).await;
    assert_eq!(run.verdict.as_deref(), Some("no_gain"), "{run:?}");
    assert!(run.lost > 0, "{run:?}");
}

#[tokio::test]
async fn the_gate_accepts_a_full_list_but_not_a_prefix() {
    let (rig, _stores, run, fake) = branch(BIG_TEST, false).await;
    let steps = shards(&rig);
    std::fs::create_dir_all(folder(&fake)).unwrap();
    let path = folder(&fake).join("list.txt");
    let mut list = "name\n".repeat(super::MAX_LISTED);
    std::fs::write(&path, &list).unwrap();
    let names = steps.names(&run.project, "full").await.unwrap();
    assert_eq!(names.len(), super::MAX_LISTED);
    list.push_str("one more");
    std::fs::write(path, list).unwrap();
    let result = steps.names(&run.project, "overflow").await;
    assert!(matches!(result, Err(StepError::Refused(_))));
}

/// A page of the list counts bytes, because an answer has a bound of bytes.
/// 500 long names pass that bound.
#[tokio::test]
async fn a_list_of_long_names_reads_whole() {
    let (rig, _stores, run, fake) = branch(BIG_TEST, false).await;
    let steps = shards(&rig);
    std::fs::create_dir_all(folder(&fake)).unwrap();
    let path = folder(&fake).join("list.txt");
    // The two-byte letters fall on both sides of a page end.
    let names: Vec<String> = (0..2_000)
        .map(|n| format!("src/calc.rs:{n}: {}", "é".repeat(300 + n % 100)))
        .collect();
    let list = names.join("\n");
    std::fs::write(&path, format!("{list}\n")).unwrap();
    assert_eq!(steps.names(&run.project, "long").await.unwrap(), names);
    // The last name counts with no newline after it.
    std::fs::write(&path, &list).unwrap();
    assert_eq!(steps.names(&run.project, "bare").await.unwrap(), names);
    // A full last page is not the end of the list by itself.
    let line = "n".repeat(super::PAGE_BYTES / 4 - 1);
    std::fs::write(&path, format!("{line}\n").repeat(4)).unwrap();
    assert_eq!(
        steps.names(&run.project, "full").await.unwrap(),
        [&*line; 4]
    );

    // No page can hold this name, so the read ends and does not turn.
    std::fs::write(&path, "n".repeat(super::PAGE_BYTES + 1)).unwrap();
    let endless = steps.names(&run.project, "endless").await;
    assert!(matches!(endless, Err(StepError::Failed(_))), "{endless:?}");
    // A list that is gone is not a list with no mutant.
    std::fs::remove_file(&path).unwrap();
    let gone = steps.names(&run.project, "gone").await;
    assert!(matches!(gone, Err(StepError::Failed(_))), "{gone:?}");
}

/// Only a step that asks for the small build leaves the default features out.
#[tokio::test(flavor = "multi_thread")]
async fn a_small_step_builds_without_default_features() {
    let (rig, _stores, run, fake) = branch(EDITED, false).await;
    let steps = shards(&rig);
    let ready = steps.prepare(&run, "k:0", &|| true).await.unwrap();
    for (key, small) in [("k:1", false), ("k:2", true)] {
        let step = ArmStep {
            arm: Arm::New,
            tree: &run.head,
            names: &ready.names,
            tests: &ready.written.added,
            target: &ready.target,
            until_kill: false,
            limit_secs: 60,
            frugal: true,
            small,
        };
        steps.arm(&run, key, step, &|| true).await.unwrap();
    }
    let flags = std::fs::read_to_string(folder(&fake).join("flags")).unwrap();
    let small: Vec<bool> = flags
        .lines()
        .map(|line| line.contains(" --no-default-features "))
        .collect();
    assert_eq!(small, [false, true], "{flags}");
    // One compiler each. Only the build was too large, so the tests of the
    // small one run side by side again.
    let width = std::fs::read_to_string(folder(&fake).join("width")).unwrap();
    assert_eq!(width, "1 1 0\n1 4 0\n");
    // The diff names the line of each mutant of the shard, and no other.
    assert!(flags.lines().all(|line| line.contains(" --in-diff ")));
    let diff = std::fs::read_to_string(folder(&fake).join("out-new/only.diff")).unwrap();
    let shown: Vec<&str> = diff.lines().filter(|line| line.starts_with("+ ")).collect();
    assert_eq!(shown, ["+    a + b", "+    a > 10"], "{diff}");
}

/// The real tool runs each mutant that deletes a field, unless a diff leaves
/// it out. Each shard would run all of them again.
#[tokio::test(flavor = "multi_thread")]
async fn the_real_tool_runs_only_the_mutants_of_the_shard() {
    if !host_has_cargo_mutants() {
        eprintln!("this host has no cargo-mutants, so the real run is not measured here");
        return;
    }
    let point = "#[derive(Default)]\npub struct P {\n    pub x: i32,\n    pub y: i32,\n}\n\n\
                 pub fn at() -> P {\n    P {\n        x: 1,\n        y: 2,\n        \
                 ..P::default()\n    }\n}\n\n";
    let (rig, stores, _run, fake) = branch(BIG_TEST, true).await;
    let code = format!("{point}{CALC}");
    let files = [
        ("src/calc.rs", code.as_str()),
        ("src/calc/tests.rs", BIG_TEST),
    ];
    let pushed = push(&rig, &fake, "point", &files).await;
    let id = pushed["mutant_gate"]["run"].as_i64().unwrap();
    let run = stores.mutant_run(id).unwrap().unwrap();
    let steps = shards(&rig);
    let ready = steps.prepare(&run, "k:0", &|| true).await.unwrap();
    let field = |name: &&String| name.contains("delete field");
    assert_eq!(ready.names.iter().filter(field).count(), 2);
    let names: Vec<String> = ready.names.iter().filter(field).take(1).cloned().collect();
    let step = ArmStep {
        arm: Arm::New,
        tree: &run.head,
        names: &names,
        tests: &ready.written.added,
        target: &ready.target,
        until_kill: false,
        limit_secs: 60,
        frugal: false,
        small: false,
    };
    let report = steps.arm(&run, "k:1", step, &|| true).await.unwrap();
    assert_eq!(report.mutants.keys().collect::<Vec<_>>(), [&names[0]]);
}
