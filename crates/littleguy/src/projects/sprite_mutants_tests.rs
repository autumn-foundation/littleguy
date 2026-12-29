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

use super::{ArmStep, Pace, Shards as _, SpriteShards, StepError};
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

/// A `cargo` with a `mutants` command. Its tests catch the mutant of `add`
/// when the tests name `add`, and the one of `big` when they name `big`. It
/// leaves its mutant in the tree, as a kill mid-way does.
const CARGO: &str = r#"#!/bin/bash
case "$*" in
  "mutants --version") echo "cargo-mutants 27.1.0"; exit 0 ;;
  "fetch --locked") exit 0 ;;
  "mutants --list "*) printf '%s\n' "src/calc.rs:2:7: replace + with - in add" "src/calc.rs:6:7: replace > with == in big"; exit 0 ;;
esac
while [ $# -gt 0 ]; do
  case $1 in
    --output) out=$2; shift ;;
    --config) config=$2; shift ;;
  esac
  shift
done
echo "$CARGO_TARGET_DIR $CARGO_NET_OFFLINE" >>"$out/../seen"
mkdir -p "$out/mutants.out/log"
if grep -q MUTATED src/calc.rs; then echo "the tree is not clean"; exit 1; fi
if grep -q broken src/calc/tests.rs; then
  echo "test broken ... FAILED" >"$out/mutants.out/log/baseline.log"
  echo '{"outcomes":[{"scenario":"Baseline","summary":"Failure"}]}' >"$out/mutants.out/outcomes.json"
  exit 4
fi
rows='{"scenario":"Baseline","summary":"Success"}'
one() {
  grep -q "in $1" "$config" || return
  if grep -q "$1(" src/calc/tests.rs; then summary=CaughtMutant; else summary=MissedMutant; fi
  rows="$rows,{\"scenario\":{\"Mutant\":{\"name\":\"$2\"}},\"summary\":\"$summary\"}"
}
one add "src/calc.rs:2:7: replace + with - in add"
echo "{\"outcomes\":[$rows]}" >"$out/mutants.out/outcomes.json"
if grep -q slow src/calc/tests.rs; then
  trap 'echo ended >"$out/../ended"; exit 130' INT TERM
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
    }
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
    assert_eq!((run.counted, run.gained, run.lost), (2, 1, 0));
    // Each arm builds offline in a folder of its own.
    let seen = std::fs::read_to_string(folder(&fake).join("seen")).unwrap();
    let lines: Vec<&str> = seen.lines().collect();
    assert_eq!(lines.len(), 2, "{seen}");
    assert!(lines[0].ends_with("/target-new true"), "{seen}");
    assert!(lines[1].ends_with("/target-old true"), "{seen}");
}

#[tokio::test(flavor = "multi_thread")]
async fn broken_tests_name_what_failed() {
    let (run, _fake) = verdict("// broken\n", false).await;
    assert_eq!(run.verdict.as_deref(), Some("unmeasured"), "{run:?}");
    assert!(run.reason.contains("test broken ... FAILED"), "{run:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_step_puts_the_tree_back_and_a_late_one_keeps_its_outcomes() {
    let (rig, _stores, run, fake) = branch(&format!("{BIG_TEST}// slow\n"), false).await;
    let steps = shards(&rig);
    let alive = || true;
    let ready = steps.prepare(&run, "k:0", &alive).await.unwrap();
    assert_eq!(ready.names.len(), 2);
    let step = |arm, tree, limit_secs| ArmStep {
        arm,
        tree,
        names: &ready.names,
        limit_secs,
    };
    let late = steps
        .arm(&run, "k:1", step(Arm::New, &run.head, 1), &alive)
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

#[tokio::test(flavor = "multi_thread")]
async fn a_new_head_stops_the_step_on_the_sprite() {
    let (rig, _stores, run, fake) = branch("// slow\n", false).await;
    let steps = shards(&rig);
    let ready = steps.prepare(&run, "k:0", &|| true).await.unwrap();
    let begun = std::time::Instant::now();
    let alive = move || begun.elapsed() < Duration::from_secs(1);
    let step = ArmStep {
        arm: Arm::New,
        tree: &run.head,
        names: &ready.names,
        limit_secs: 600,
    };
    let stopped = steps.arm(&run, "k:1", step, &alive).await;
    assert_eq!(stopped, Err(StepError::Superseded));
    for _ in 0..100 {
        if folder(&fake).join("ended").exists() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the tool still runs");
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
    assert_eq!(run.lost, 0, "{run:?}");
    assert_eq!(run.counted, 10, "{run:?}");
    let same =
        format!("{ADD_TEST}\n#[test]\nfn adds_again() {{\n    assert_eq!(add(1, 1), 2);\n}}\n");
    let (run, _fake) = verdict(&same, true).await;
    assert_eq!(run.verdict.as_deref(), Some("no_gain"), "{run:?}");
    assert!(run.survivors.iter().any(|name| name.contains("big")));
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
