use std::collections::BTreeSet;

use proptest::prelude::*;

use super::*;
use crate::mutant_gate::{Outcome, Verdict};

fn tree(paths: &[&str]) -> BTreeSet<String> {
    paths.iter().map(|p| (*p).to_owned()).collect()
}

#[test]
fn rust_test_paths_follow_the_table() {
    for path in [
        "tests/run.rs",
        "tests/common/mod.rs",
        "benches/speed.rs",
        "src/calc/tests.rs",
        "crates/a/src/calc_tests.rs",
        "crates/a/tests/run.rs",
        "src/calc/tests/case.rs",
        "crates/a/benches/speed.rs",
    ] {
        assert!(is_test_path(path), "{path}");
    }
    for path in [
        "src/calc.rs",
        "src/tests_helper.rs",
        "src/contests.rs",
        "README.md",
        "crates/a/benches_old.rs",
    ] {
        assert!(!is_test_path(path), "{path}");
    }
}

#[test]
fn a_changed_source_file_is_mutated() {
    let files = tree(&[
        "Cargo.toml",
        "src/lib.rs",
        "src/calc.rs",
        "src/calc/tests.rs",
    ]);
    let set = mutate_set(&["src/calc.rs", "src/calc/tests.rs", "README.md"], &files);
    assert_eq!(set, vec!["src/calc.rs"]);
}

#[test]
fn a_unit_test_file_names_its_module() {
    let files = tree(&[
        "Cargo.toml",
        "src/calc.rs",
        "src/calc/tests.rs",
        "src/shape/mod.rs",
        "src/shape/tests.rs",
        "src/math.rs",
        "src/math_tests.rs",
        "src/gate.rs",
        "src/gate/tests/cases.rs",
    ]);
    let set = mutate_set(
        &[
            "src/calc/tests.rs",
            "src/shape/tests.rs",
            "src/math_tests.rs",
            "src/gate/tests/cases.rs",
        ],
        &files,
    );
    assert_eq!(
        set,
        vec![
            "src/calc.rs",
            "src/gate.rs",
            "src/math.rs",
            "src/shape/mod.rs"
        ]
    );
}

#[test]
fn an_integration_test_names_the_src_of_its_crate() {
    let files = tree(&[
        "Cargo.toml",
        "src/lib.rs",
        "src/calc.rs",
        "src/calc/tests.rs",
        "crates/a/Cargo.toml",
        "crates/a/src/lib.rs",
        "crates/a/tests/run.rs",
        "tests/top.rs",
    ]);
    assert_eq!(
        mutate_set(&["crates/a/tests/run.rs"], &files),
        vec!["crates/a/src/lib.rs"]
    );
    assert_eq!(
        mutate_set(&["tests/top.rs"], &files),
        vec!["src/calc.rs", "src/lib.rs"]
    );
}

#[test]
fn a_deleted_or_missing_file_is_not_mutated() {
    let files = tree(&["Cargo.toml", "src/lib.rs"]);
    assert_eq!(
        mutate_set(&["src/gone.rs", "src/gone/tests.rs"], &files),
        Vec::<String>::new()
    );
}

#[test]
fn a_range_changes_tests_only_with_a_test_path() {
    assert!(changes_tests(&["src/a.rs", "tests/b.rs"]));
    assert!(!changes_tests(&["src/a.rs", "README.md"]));
    assert!(!changes_tests(&[]));
}

/// `n` mutants, and the words of a test that names each one.
fn named(n: usize) -> (Vec<String>, BTreeSet<String>) {
    let names = (0..n).map(|i| format!("src/a.rs:{i}:1: replace m{i} -> u8 with 0"));
    (names.collect(), (0..n).map(|i| format!("m{i}")).collect())
}

fn none() -> ChangedLines {
    ChangedLines::default()
}

#[test]
fn a_sample_under_the_bound_keeps_every_name() {
    let (names, words) = named(2);
    let mut picked = sample("abc", names.clone(), &none(), &words, 5);
    picked.sort();
    assert_eq!(picked, names);
}

#[test]
fn a_sample_over_the_bound_is_fixed_by_the_head() {
    let (names, words) = named(50);
    let one = sample("head1", names.clone(), &none(), &words, 10);
    let again = sample("head1", names.clone(), &none(), &words, 10);
    let other = sample("head2", names.clone(), &none(), &words, 10);
    assert_eq!(one.len(), 10);
    assert_eq!(one, again);
    assert_ne!(one, other);
    assert!(one.iter().all(|name| names.contains(name)));
}

/// Only the code that the tests are for counts: what they name, and what the
/// branch changes.
#[test]
fn a_sample_holds_only_the_code_of_the_tests() {
    let changed = ChangedLines::of_diff(DIFF);
    let words: BTreeSet<String> = ["big", "new", "at"].map(String::from).into();
    let both = "src/a.rs:101:7: replace > with == in Calc::big";
    let called = "src/b.rs:9:1: replace at -> P with Default::default()";
    let near = "src/a.rs:100:1: replace other -> u8 with 0";
    let mut names = vec![near, called, both, "src/b.rs:30:1: replace far with ()"];
    // A name in many files does not say what the test calls.
    names.extend([
        "src/c.rs:1:1: replace new with ()",
        "src/d.rs:1:1: replace new with ()",
        "src/e.rs:1:1: replace new with ()",
        "src/f.rs:1:1: replace new with ()",
    ]);
    let names: Vec<String> = names.into_iter().map(String::from).collect();
    assert_eq!(
        sample("h", names, &changed, &words, 99),
        [both, called, near]
    );
}

/// A diff with no context: lines 100 and 101 are new, line 300 changed, and
/// the lines after 500 went.
const DIFF: &str = "diff --git a/src/a.rs b/src/a.rs\n\
    index 1..2 100644\n\
    --- a/src/a.rs\n\
    +++ b/src/a.rs\n\
    @@ -99,0 +100,2 @@ fn f() {\n\
    +let x = 1;\n\
    +++ b/src/trap.rs\n\
    @@ -298 +300 @@\n\
    -old\n\
    +new\n\
    \\ No newline at end of file\n\
    @@ -499,3 +500,0 @@\n\
    -a\n\
    -b\n\
    -c\n\
    diff --git a/src/gone.rs b/src/gone.rs\n\
    --- a/src/gone.rs\n\
    +++ /dev/null\n\
    @@ -1 +0,0 @@\n\
    -x\n";

#[test]
fn a_diff_gives_the_lines_near_a_change() {
    let changed = ChangedLines::of_diff(DIFF);
    let near = |at: &str| changed.near(&format!("src/{at}:5: replace f"));
    for at in ["a.rs:100", "a.rs:101", "a.rs:300", "a.rs:500", "a.rs:501"] {
        assert!(near(at), "{at}");
    }
    assert!(
        near("a.rs:80") && near("a.rs:121"),
        "the code around counts"
    );
    for at in [
        "a.rs:79",
        "a.rs:122",
        "a.rs:1",
        "b.rs:100",
        "trap.rs:300",
        "gone.rs:1",
    ] {
        assert!(!near(at), "{at}");
    }
    assert!(!changed.near("no place"));
}

fn outcomes(baseline: &str, rows: &[(&str, &str)]) -> String {
    let mut outcomes = vec![serde_json::json!({"scenario": "Baseline", "summary": baseline})];
    for (name, summary) in rows {
        outcomes.push(serde_json::json!({
            "scenario": {"Mutant": {"name": name, "file": "src/calc.rs"}},
            "summary": summary,
        }));
    }
    serde_json::json!({"outcomes": outcomes, "total_mutants": rows.len()}).to_string()
}

#[test]
fn an_outcome_file_gives_each_mutant() {
    let report = parse_outcomes(&outcomes(
        "Success",
        &[
            ("m1", "CaughtMutant"),
            ("m2", "MissedMutant"),
            ("m3", "Timeout"),
            ("m4", "Unviable"),
            ("m5", "SomethingNew"),
        ],
    ))
    .unwrap();
    assert!(report.baseline_ok);
    assert_eq!(report.mutants.len(), 4);
    assert_eq!(report.mutants["m1"], Outcome::Caught);
    assert_eq!(report.mutants["m2"], Outcome::Missed);
    assert_eq!(report.mutants["m3"], Outcome::Timeout);
    assert_eq!(report.mutants["m4"], Outcome::Unviable);
}

#[test]
fn a_failed_or_missing_baseline_is_not_ok() {
    assert!(
        !parse_outcomes(&outcomes("Failure", &[]))
            .unwrap()
            .baseline_ok
    );
    let none = r#"{"outcomes": []}"#;
    assert!(!parse_outcomes(none).unwrap().baseline_ok);
    assert!(parse_outcomes("{").is_err());
}

fn report(baseline_ok: bool, rows: &[(&str, Outcome)]) -> ArmReport {
    ArmReport {
        baseline_ok,
        cut: false,
        absent: false,
        mutants: rows.iter().map(|(n, o)| ((*n).to_owned(), *o)).collect(),
    }
}

#[test]
fn arms_pair_by_name_and_leave_out_the_rest() {
    let old = report(
        true,
        &[
            ("a", Outcome::Missed),
            ("b", Outcome::Caught),
            ("x", Outcome::Caught),
        ],
    );
    let new = report(
        true,
        &[
            ("a", Outcome::Caught),
            ("b", Outcome::Missed),
            ("y", Outcome::Missed),
        ],
    );
    let result = compare(&old, &new);
    assert_eq!(result.judgement.counted, 2);
    assert_eq!(result.judgement.gained, 1);
    assert_eq!(result.judgement.lost, 1);
    assert_eq!(result.survivors, vec!["b"]);
    assert_eq!(result.missed, 1);
}

#[test]
fn a_failed_old_baseline_is_unmeasured() {
    // A branch can make the old arm fail on purpose, for example with a
    // source file that reads a test file that the old arm does not have.
    // So a failed old arm gives no gain.
    let old = report(false, &[]);
    let new = report(true, &[("a", Outcome::Caught), ("b", Outcome::Missed)]);
    let result = compare(&old, &new);
    assert_eq!(
        result.judgement.verdict,
        crate::mutant_gate::Verdict::Unmeasured
    );
    assert_eq!(result.judgement.gained, 0);
    assert_eq!(result.survivors, Vec::<String>::new());
}

#[test]
fn a_failed_new_baseline_is_unmeasured() {
    let old = report(true, &[("a", Outcome::Missed)]);
    let new = report(false, &[]);
    let result = compare(&old, &new);
    assert_eq!(
        result.judgement.verdict,
        crate::mutant_gate::Verdict::Unmeasured
    );
}

#[test]
fn survivors_stop_at_the_bound() {
    let rows: Vec<(String, Outcome)> = (0..30)
        .map(|n| (format!("m{n:02}"), Outcome::Missed))
        .collect();
    let rows: Vec<(&str, Outcome)> = rows.iter().map(|(n, o)| (n.as_str(), *o)).collect();
    let result = compare(&report(true, &rows), &report(true, &rows));
    assert_eq!(result.survivors.len(), MAX_SURVIVORS);
    assert_eq!(result.missed, 30);
}

proptest! {
    #[test]
    fn a_smaller_sample_starts_a_larger_one(n in 0usize..60, max in 1usize..40) {
        let (names, words) = named(n);
        let whole = sample("h", names.clone(), &none(), &words, n);
        let part = sample("h", names, &none(), &words, max);
        prop_assert_eq!(&whole[..part.len()], &part[..]);
    }

    #[test]
    fn a_sample_never_passes_the_bound(n in 0usize..80, max in 1usize..40, head in "[a-f0-9]{8}") {
        let (names, words) = named(n);
        let picked = sample(&head, names, &none(), &words, max);
        prop_assert_eq!(picked.len(), n.min(max));
        let unique: BTreeSet<&String> = picked.iter().collect();
        prop_assert_eq!(unique.len(), picked.len());
    }

    #[test]
    fn the_mutate_set_holds_only_files_of_the_tree(paths in prop::collection::vec("[a-z/_.]{1,20}", 0..10)) {
        let files: BTreeSet<String> = paths.iter().cloned().collect();
        let changed: Vec<&str> = paths.iter().map(String::as_str).collect();
        for file in mutate_set(&changed, &files) {
            prop_assert!(files.contains(&file));
            prop_assert!(!is_test_path(&file));
            prop_assert!(Path::new(&file).extension().is_some_and(|e| e == "rs"));
        }
    }
}

#[test]
fn the_tool_config_names_the_files_and_the_exact_names() {
    let files = vec![String::from("src/calc.rs"), String::from("src/odd[1].rs")];
    let names = vec![String::from("src/calc.rs:2:32: replace > with == in big")];
    let target = Target {
        packages: vec![String::from("app")],
        args: vec![String::from("--lib")],
    };
    let text = tool_config(&files, Some((&names, &target)));
    let doc: toml::Table = toml::from_str(&text).unwrap();
    assert_eq!(doc["test_package"][0].as_str(), Some("app"));
    assert_eq!(doc["additional_cargo_args"][0].as_str(), Some("--lib"));
    assert_eq!(doc["examine_globs"].as_array().unwrap().len(), 1);
    assert_eq!(doc["examine_globs"][0].as_str(), Some("src/calc.rs"));
    let re = doc["examine_re"][0].as_str().unwrap();
    assert_eq!(re, r"^src/calc\.rs:2:32: replace > with == in big$");
    let listing: toml::Table = toml::from_str(&tool_config(&files, None)).unwrap();
    assert!(!listing.contains_key("examine_re"));
}

#[test]
fn a_path_with_a_glob_character_is_not_plain() {
    assert!(is_plain_glob("src/calc.rs"));
    for path in [
        "src/*.rs",
        "src/a?.rs",
        "src/[a].rs",
        "src/{a}.rs",
        "src/a\\b.rs",
        "!src/a.rs",
    ] {
        assert!(!is_plain_glob(path), "{path}");
    }
}

#[test]
fn a_unit_test_file_at_the_crate_root_names_the_crate_root() {
    let files = tree(&[
        "Cargo.toml",
        "src/lib.rs",
        "crates/x/Cargo.toml",
        "crates/x/src/main.rs",
        "crates/x/src/other.rs",
    ]);
    assert_eq!(mutate_set(&["src/tests.rs"], &files), vec!["src/lib.rs"]);
    assert_eq!(
        mutate_set(&["crates/x/src/tests/foo.rs"], &files),
        vec!["crates/x/src/main.rs"]
    );
}

#[test]
fn only_files_in_a_folder_go_to_the_tool() {
    // A glob with no `/` matches a file of that name in each folder, so a
    // root file would widen the run.
    let files = vec![
        String::from("build.rs"),
        String::from("src/calc.rs"),
        String::from("src/*.rs"),
    ];
    assert_eq!(examinable(&files), vec!["src/calc.rs"]);
    let doc: toml::Table = toml::from_str(&tool_config(&files, None)).unwrap();
    assert_eq!(doc["examine_globs"].as_array().unwrap().len(), 1);
}

#[test]
fn a_name_that_is_empty_or_too_long_is_left_out() {
    let long = "x".repeat(MAX_NAME_CHARS + 1);
    let (ok, words) = named(1);
    let names = vec![
        String::new(),
        format!("src/a.rs:0:1: replace m0 with {long}"),
        ok[0].clone(),
    ];
    assert_eq!(sample("h", names, &none(), &words, 5), ok);
    assert!(parse_outcomes("{}").is_err());
}

#[test]
fn a_timeout_or_an_unviable_mutant_is_no_survivor() {
    let old = report(true, &[("a", Outcome::Missed), ("b", Outcome::Missed)]);
    let new = report(true, &[("a", Outcome::Timeout), ("b", Outcome::Unviable)]);
    let result = compare(&old, &new);
    assert_eq!(result.survivors, Vec::<String>::new());
    assert_eq!(result.missed, 0);
    assert_eq!(result.judgement.counted, 0);
}

#[test]
fn completed_runs_require_a_baseline_scenario() {
    let err = parse_gate_outcomes(r#"{"outcomes": []}"#).unwrap_err();
    assert!(err.to_string().contains("no baseline result"));
    for summary in ["Failure", "Success"] {
        let text = outcomes(summary, &[]);
        assert_eq!(
            parse_gate_outcomes(&text).unwrap(),
            parse_outcomes(&text).unwrap()
        );
    }
}

#[test]
fn the_lines_of_a_shard_have_no_copy() {
    let names = |names: &[&str]| -> Vec<String> { names.iter().map(|n| (*n).to_owned()).collect() };
    let lines = lines_of(&names(&[
        "src/b.rs:9:1: replace f -> u8 with 0",
        "src/a.rs:10:5: delete field x from struct P expression in f",
        "src/a.rs:2:32: replace > with == in g",
        "src/a.rs:2:32: replace > with < in g",
    ]))
    .unwrap();
    let lines: Vec<(&str, u32)> = lines.iter().map(|(f, l)| (f.as_str(), *l)).collect();
    assert_eq!(lines, [("src/a.rs", 2), ("src/a.rs", 10), ("src/b.rs", 9)]);
    for odd in [
        "",
        "src/a.rs",
        "src/a.rs:x:1: f",
        "src/a.rs:1: f",
        ":1:2: f",
    ] {
        assert_eq!(lines_of(&names(&["src/a.rs:2:32: f", odd])), None, "{odd}");
    }
}

#[test]
fn a_part_of_the_code_shows_a_gain_and_never_no_gain() {
    use Outcome::{Caught, Missed};
    let arms = |old: &[(&str, Outcome)], new: &[(&str, Outcome)]| {
        compare_part(&report(true, old), &report(true, new))
    };
    let gain = arms(
        &[("a", Missed), ("b", Missed)],
        &[("a", Caught), ("b", Missed)],
    );
    assert_eq!(gain.judgement.verdict, Verdict::Gain);
    // Nothing shows that a build held `b`, so it is no survivor.
    assert_eq!((gain.judgement.counted, gain.missed), (1, 0));
    assert_eq!(gain.survivors, Vec::<String>::new());
    let same = arms(&[("a", Missed)], &[("a", Missed)]);
    assert_eq!(same.judgement.verdict, Verdict::Unmeasured);
    let lost = arms(&[("a", Caught)], &[("a", Missed)]);
    assert_eq!(lost.judgement.verdict, Verdict::Unmeasured);
    assert_eq!(lost.judgement.lost, 1);
    let broken = compare_part(&report(false, &[]), &report(true, &[("a", Caught)]));
    assert_eq!(broken.judgement.verdict, Verdict::Unmeasured);
}
