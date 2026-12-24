//! The rerun protocol: the verdict of each test across runs of one commit.
//!
//! A green run says only that each test passed once. A flaky test is a
//! number: the share of runs of the same build that fail it. This command
//! builds the test binaries of the workspace once, runs each of them `N`
//! times, and counts the verdict of each test in each run. A test with mixed
//! verdicts is flaky at a measured rate. A test that fails every run is
//! broken. Each failure keeps its signature, the place of its panic, so the
//! report clusters the failures by cause.
//!
//! With `--shuffle`, run `i` orders the tests of each binary with seed `i`.
//! libtest keeps its shuffle behind `-Z unstable-options`, and
//! `RUSTC_BOOTSTRAP=1` lets a stable test binary take it. A test that passes
//! in order and fails under a shuffle depends on the state of another test.
//! The report names the seed of each failure, so one run reproduces it.
//!
//! The command never retries a test. It reports and fails when a test fails.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use smop::prelude::*;
use smop::serde_json::Value;

/// Arguments of `cargo xtask reruns`.
#[derive(Debug, Args)]
pub struct RerunsArgs {
    /// How many times to run each test binary.
    #[arg(long, default_value_t = 20)]
    pub runs: u32,
    /// Shuffle the order of the tests in each run, with the run number as
    /// the seed.
    #[arg(long)]
    pub shuffle: bool,
    /// Run only the test binaries of this package.
    #[arg(long, short)]
    pub package: Option<String>,
    /// Run only the tests whose name holds this text.
    pub filter: Option<String>,
}

/// One test binary that `cargo test --no-run` built.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Binary {
    /// The package and target of the binary, such as `littleguy/lg`.
    pub name: String,
    /// The path of the executable.
    pub executable: PathBuf,
    /// The folder of the package manifest. cargo runs tests there.
    pub dir: PathBuf,
}

/// The verdict of one test in one run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// The test passed.
    Passed,
    /// The test failed, with the place of its panic when the output names
    /// one.
    Failed(Option<String>),
}

/// The tally of one test across the runs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Tally {
    /// The runs that passed it.
    pub passed: u32,
    /// The runs that failed it, by signature, with the seed of each run.
    pub failed: BTreeMap<String, Vec<u32>>,
}

impl Tally {
    /// The count of failed runs.
    #[must_use]
    pub fn failures(&self) -> u32 {
        self.failed
            .values()
            .map(|seeds| u32::try_from(seeds.len()).unwrap_or(u32::MAX))
            .sum()
    }
}

/// The signature of a failure whose output names no panic.
const NO_PANIC: &str = "(no panic in the output)";

/// The signature of a failed run of a binary that ended without the
/// summary of libtest: a custom harness that failed, a crash, an abort or
/// a signal.
const CRASH: &str = "(the binary ended with no test summary)";

/// The signature of a failed run of a binary in which no test failed.
const UNEXPLAINED: &str = "(the binary failed, and no test of it did)";

/// The test binaries in the JSON lines of `cargo test --no-run
/// --message-format=json`, in the order of the build.
///
/// # Errors
///
/// Returns an error when a line is not JSON.
pub fn parse_binaries(text: &str) -> Result<Vec<Binary>> {
    let mut binaries = Vec::new();
    for line in text.lines().filter(|line| line.starts_with('{')) {
        let message: Value = smop::serde_json::from_str(line).context("cargo message")?;
        if message["reason"] != "compiler-artifact" || message["profile"]["test"] != true {
            continue;
        }
        let Some(executable) = message["executable"].as_str() else {
            continue;
        };
        let manifest = message["manifest_path"].as_str().unwrap_or_default();
        let dir = Path::new(manifest)
            .parent()
            .map_or_else(PathBuf::new, Path::to_path_buf);
        let package = dir
            .file_name()
            .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
        let target = message["target"]["name"].as_str().unwrap_or_default();
        binaries.push(Binary {
            name: format!("{package}/{target}"),
            executable: PathBuf::from(executable),
            dir,
        });
    }
    Ok(binaries)
}

/// The verdict of each test in the output of one run of a libtest binary.
///
/// A failed test takes the first `panicked at <file>:<line>` of its own
/// output section as its signature, without the column.
#[must_use]
pub fn parse_run(output: &str) -> BTreeMap<String, Verdict> {
    let mut verdicts = BTreeMap::new();
    for line in output.lines() {
        let Some(rest) = line.strip_prefix("test ") else {
            continue;
        };
        if let Some(name) = rest.strip_suffix(" ... ok") {
            verdicts.insert(name.to_string(), Verdict::Passed);
        } else if let Some(name) = rest.strip_suffix(" ... FAILED") {
            verdicts.insert(name.to_string(), Verdict::Failed(None));
        }
    }
    let mut section: Option<&str> = None;
    for line in output.lines() {
        if let Some(name) = line
            .strip_prefix("---- ")
            .and_then(|rest| rest.strip_suffix(" stdout ----"))
        {
            section = Some(name);
            continue;
        }
        let (Some(name), Some(place)) = (section, panic_place(line)) else {
            continue;
        };
        if let Some(Verdict::Failed(signature @ None)) = verdicts.get_mut(name) {
            *signature = Some(place);
        }
    }
    verdicts
}

/// The `<file>:<line>` of a libtest panic line, without the column.
fn panic_place(line: &str) -> Option<String> {
    let place = line.split("panicked at ").nth(1)?.trim_end_matches(':');
    let mut parts = place.rsplitn(3, ':');
    let _column = parts.next()?;
    let row = parts.next()?;
    let file = parts.next()?;
    Some(format!("{file}:{row}"))
}

/// Whether the output of one run holds the summary line of libtest.
fn has_summary(output: &str) -> bool {
    output.lines().any(|line| line.starts_with("test result: "))
}

/// The verdict of a whole run of a binary, kept under `(binary)` beside
/// the verdicts per test. A run that failed with no libtest summary is a
/// crash, or a failed custom harness (`harness = false`). A run that failed
/// while no test of it failed is unexplained, and fails too, so a failed
/// exit never reads as a pass. Every other run passes, so the rate of a
/// crash counts every run.
fn binary_verdict(success: bool, summary: bool, a_test_failed: bool) -> Verdict {
    if success || a_test_failed {
        Verdict::Passed
    } else if summary {
        Verdict::Failed(Some(UNEXPLAINED.to_string()))
    } else {
        Verdict::Failed(Some(CRASH.to_string()))
    }
}

/// Adds the verdicts of run `seed` of `binary` to `tallies`.
pub fn record(
    tallies: &mut BTreeMap<String, Tally>,
    binary: &str,
    seed: u32,
    verdicts: &BTreeMap<String, Verdict>,
) {
    for (test, verdict) in verdicts {
        let tally = tallies.entry(format!("{binary}::{test}")).or_default();
        match verdict {
            Verdict::Passed => tally.passed += 1,
            Verdict::Failed(signature) => tally
                .failed
                .entry(signature.clone().unwrap_or_else(|| NO_PANIC.to_string()))
                .or_default()
                .push(seed),
        }
    }
}

/// The report of the tests that failed at least once, the worst first.
///
/// A test with mixed verdicts is `flaky`, a test that never passed is
/// `broken`. Each signature lists the seeds of its runs.
#[must_use]
pub fn report(tallies: &BTreeMap<String, Tally>, runs: u32, shuffle: bool) -> String {
    let mut failing: Vec<(&String, &Tally)> = tallies
        .iter()
        .filter(|(_, tally)| tally.failures() > 0)
        .collect();
    failing.sort_by(|a, b| b.1.failures().cmp(&a.1.failures()).then(a.0.cmp(b.0)));
    let order = if shuffle { "shuffled" } else { "in order" };
    let mut out = format!(
        "{} tests, {runs} runs each, {order}: {} failed at least once\n",
        tallies.len(),
        failing.len()
    );
    for (test, tally) in failing {
        let kind = if tally.passed == 0 { "broken" } else { "flaky" };
        let total = tally.passed + tally.failures();
        let _ = writeln!(out, "{kind} {}/{total} {test}", tally.failures());
        for (signature, seeds) in &tally.failed {
            let seeds: Vec<String> = seeds.iter().map(ToString::to_string).collect();
            let _ = writeln!(out, "    {signature} (runs {})", seeds.join(" "));
        }
    }
    out
}

/// Builds the test binaries once with the flags of `cargo xtask test`.
fn build(root: &Path, package: Option<&str>) -> Result<Vec<Binary>> {
    let mut args = vec!["test", "--all-features", "--locked", "--no-run"];
    match package {
        Some(name) => args.extend(["-p", name]),
        None => args.extend(["--workspace", "--exclude", crate::BRAIN]),
    }
    args.push("--message-format=json");
    let text = sh::cargo().args(args).dir(root).output()?;
    parse_binaries(&text)
}

/// Runs `binary` once and returns its verdicts. A binary that ends with no
/// summary counts as one failure of a test named after the binary. The
/// output of a run with a failure stays in `logs`, so a rare failure keeps
/// its evidence.
fn run_once(
    binary: &Binary,
    seed: u32,
    args: &RerunsArgs,
    logs: &Path,
) -> Result<BTreeMap<String, Verdict>> {
    let mut command = sh::cmd(&binary.executable)
        .dir(&binary.dir)
        .env("LG_SQL_STRICT", "1")
        .env("CARGO_MANIFEST_DIR", &binary.dir)
        // Under no-capture, libtest prints the name of a test before its
        // output, and a panic splits the name from its verdict.
        .env_remove("RUST_TEST_NOCAPTURE")
        .stderr_to_stdout();
    if let Some(filter) = &args.filter {
        command = command.arg(filter);
    }
    if args.shuffle {
        command = command
            .env("RUSTC_BOOTSTRAP", "1")
            .args(["-Z", "unstable-options", "--shuffle-seed"])
            .arg(seed.to_string());
    }
    let captured = command.capture()?;
    let mut verdicts = parse_run(captured.stdout());
    let a_test_failed = verdicts.values().any(|v| matches!(v, Verdict::Failed(_)));
    verdicts.insert(
        String::from("(binary)"),
        binary_verdict(
            captured.success(),
            has_summary(captured.stdout()),
            a_test_failed,
        ),
    );
    if verdicts.values().any(|v| matches!(v, Verdict::Failed(_))) {
        let name = format!("{}-run{seed}.log", binary.name.replace('/', "-"));
        fs::write_string(logs.join(&name), captured.stdout())?;
        eprintln!("run {seed}: the output is in target/reruns/{name}");
    }
    Ok(verdicts)
}

/// Runs the protocol and writes the report to `target/reruns/report.txt`,
/// beside the output of each run that failed a test.
///
/// # Errors
///
/// Returns an error when the build fails, a binary does not start, or a
/// test failed in any run.
pub fn run(root: &Path, args: &RerunsArgs) -> Result<()> {
    if args.runs == 0 {
        bail!("--runs must be at least 1");
    }
    let binaries = build(root, args.package.as_deref())?;
    let out = root.join("target/reruns");
    fs::create_dir_all(&out)?;
    let mut tallies = BTreeMap::new();
    for seed in 1..=args.runs {
        for binary in &binaries {
            let verdicts = run_once(binary, seed, args, &out)?;
            for (test, verdict) in &verdicts {
                if let Verdict::Failed(signature) = verdict {
                    let place = signature.as_deref().unwrap_or(NO_PANIC);
                    eprintln!("run {seed}: {}::{test} FAILED at {place}", binary.name);
                }
            }
            record(&mut tallies, &binary.name, seed, &verdicts);
        }
        let failing = tallies.values().filter(|t| t.failures() > 0).count();
        eprintln!("run {seed}/{}: {failing} tests failed so far", args.runs);
    }
    let text = report(&tallies, args.runs, args.shuffle);
    fs::write_string(out.join("report.txt"), &text)?;
    print!("{text}");
    if tallies.values().any(|t| t.failures() > 0) {
        bail!("a test failed in a rerun; see target/reruns/report.txt");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const RUN: &str = "\
running 3 tests
test a::passes ... ok
test a::fails ... FAILED
test a::skipped ... ignored

failures:

---- a::fails stdout ----

thread 'a::fails' (6029) panicked at crates/x/src/a.rs:319:5:
the child still runs

failures:
    a::fails

test result: FAILED. 1 passed; 1 failed; 1 ignored; 0 measured; 0 filtered out
";

    #[test]
    fn a_run_gives_each_verdict_and_the_place_of_the_panic() {
        let verdicts = parse_run(RUN);
        assert_eq!(verdicts.len(), 2, "{verdicts:?}");
        assert_eq!(verdicts["a::passes"], Verdict::Passed);
        assert_eq!(
            verdicts["a::fails"],
            Verdict::Failed(Some(String::from("crates/x/src/a.rs:319")))
        );
    }

    #[test]
    fn a_panic_of_another_test_is_not_the_signature() {
        let output = "\
test a::one ... FAILED
test a::two ... FAILED
---- a::one stdout ----
assertion failed
---- a::two stdout ----
thread 'a::two' panicked at src/two.rs:7:9:
";
        let verdicts = parse_run(output);
        assert_eq!(verdicts["a::one"], Verdict::Failed(None));
        assert_eq!(
            verdicts["a::two"],
            Verdict::Failed(Some(String::from("src/two.rs:7")))
        );
    }

    #[test]
    fn mixed_verdicts_are_flaky_and_no_pass_is_broken() {
        let mut tallies = BTreeMap::new();
        let mut pass = BTreeMap::new();
        pass.insert(String::from("t"), Verdict::Passed);
        let mut fail = BTreeMap::new();
        fail.insert(
            String::from("t"),
            Verdict::Failed(Some(String::from("f.rs:1"))),
        );
        fail.insert(String::from("u"), Verdict::Failed(None));
        record(&mut tallies, "bin", 1, &pass);
        record(&mut tallies, "bin", 2, &fail);
        record(&mut tallies, "bin", 3, &pass);
        assert_eq!(tallies["bin::t"].failures(), 1);
        let text = report(&tallies, 3, true);
        assert!(
            text.starts_with("2 tests, 3 runs each, shuffled: 2 failed at least once\n"),
            "{text}"
        );
        assert!(
            text.contains("flaky 1/3 bin::t\n    f.rs:1 (runs 2)\n"),
            "{text}"
        );
        assert!(
            text.contains(&format!("broken 1/1 bin::u\n    {NO_PANIC} (runs 2)\n")),
            "{text}"
        );
    }

    #[test]
    fn a_clean_tally_reports_no_failure() {
        let mut tallies = BTreeMap::new();
        let mut pass = BTreeMap::new();
        pass.insert(String::from("t"), Verdict::Passed);
        record(&mut tallies, "bin", 1, &pass);
        assert_eq!(
            report(&tallies, 1, false),
            "1 tests, 1 runs each, in order: 0 failed at least once\n"
        );
    }

    #[test]
    fn only_test_artifacts_with_an_executable_are_binaries() {
        let text = concat!(
            r#"{"reason":"compiler-artifact","profile":{"test":true},"executable":"/t/deps/lg-1","manifest_path":"/r/crates/littleguy/Cargo.toml","target":{"name":"lg"}}"#,
            "\n",
            r#"{"reason":"compiler-artifact","profile":{"test":false},"executable":"/t/lg","manifest_path":"/r/crates/littleguy/Cargo.toml","target":{"name":"lg"}}"#,
            "\n",
            r#"{"reason":"compiler-artifact","profile":{"test":true},"executable":null,"manifest_path":"/r/x/Cargo.toml","target":{"name":"x"}}"#,
            "\n",
            r#"{"reason":"build-finished","success":true}"#,
            "\n",
            "   Compiling something\n",
        );
        let binaries = parse_binaries(text).unwrap();
        assert_eq!(
            binaries,
            vec![Binary {
                name: String::from("littleguy/lg"),
                executable: PathBuf::from("/t/deps/lg-1"),
                dir: PathBuf::from("/r/crates/littleguy"),
            }]
        );
    }

    #[test]
    fn each_run_of_a_binary_counts_toward_its_crash_rate() {
        let mut tallies = BTreeMap::new();
        // A custom harness passes, fails, passes; a libtest binary crashes
        // once and ends with its summary twice, once with a test failure.
        let runs = [(1, true, false), (2, false, false), (3, true, false)];
        for (seed, success, summary) in runs {
            let mut verdicts = BTreeMap::new();
            verdicts.insert(
                String::from("(binary)"),
                binary_verdict(success, summary, false),
            );
            record(&mut tallies, "tools/mcp_stdio", seed, &verdicts);
        }
        let runs = [(1, true, true), (2, false, false), (3, false, true)];
        for (seed, success, summary) in runs {
            let mut verdicts = BTreeMap::new();
            verdicts.insert(
                String::from("(binary)"),
                binary_verdict(success, summary, !success && summary),
            );
            record(&mut tallies, "littleguy/lg", seed, &verdicts);
        }
        assert_eq!(binary_verdict(false, true, true), Verdict::Passed);
        assert_eq!(
            binary_verdict(false, true, false),
            Verdict::Failed(Some(UNEXPLAINED.to_string()))
        );
        let text = report(&tallies, 3, false);
        for binary in ["tools/mcp_stdio", "littleguy/lg"] {
            assert!(
                text.contains(&format!(
                    "flaky 1/3 {binary}::(binary)\n    {CRASH} (runs 2)\n"
                )),
                "{text}"
            );
        }
    }

    #[test]
    fn a_run_with_no_summary_is_a_crash() {
        assert!(!has_summary("test a ... ok\n"));
        assert!(has_summary(RUN));
    }
}
