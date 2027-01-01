//! The plan and the read of a mutant run (ADR `a-test-proves-its-kills`).
//!
//! This module names the test paths of the `rust` toolchain, picks the
//! source files to mutate, takes a fixed sample of the mutants, and reads
//! the output of `cargo mutants`. [`crate::mutant_gate`] decides the
//! verdict from what it reads.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::mutant_gate::{self, Judgement, Outcome};
use crate::mutant_tests::Target;

/// The most survivors that a verdict lists.
pub const MAX_SURVIVORS: usize = 20;

/// The most characters of a mutant name. A run leaves out a longer name.
pub const MAX_NAME_CHARS: usize = 500;

/// Whether `path` is a test path of the `rust` toolchain: `**/tests/**`,
/// `**/benches/**`, `**/tests.rs` or `**/*_tests.rs`.
#[must_use]
pub fn is_test_path(path: &str) -> bool {
    let parts: Vec<&str> = path.split('/').collect();
    let Some((file, folders)) = parts.split_last() else {
        return false;
    };
    folders.contains(&"benches")
        || folders.contains(&"tests")
        || *file == "tests.rs"
        || file.ends_with("_tests.rs")
}

/// Whether a range that changes `paths` changes a test path.
#[must_use]
pub fn changes_tests(paths: &[&str]) -> bool {
    paths.iter().any(|path| is_test_path(path))
}

/// Whether `path` is a Rust source file that is not a test path.
fn is_source(path: &str) -> bool {
    Path::new(path).extension().is_some_and(|ext| ext == "rs") && !is_test_path(path)
}

/// The folder of `path`, with a `/` at its end, or empty at the root.
fn folder_of(path: &str) -> &str {
    path.rfind('/').map_or("", |at| &path[..=at])
}

/// The module files of the folder `module`, such as `src/calc`: `src/calc.rs`
/// and `src/calc/mod.rs`. The `src` folder of a crate gives its roots,
/// `src/lib.rs` and `src/main.rs`.
fn module_files(module: &str) -> [String; 2] {
    if module == "src" || module.ends_with("/src") {
        return [format!("{module}/lib.rs"), format!("{module}/main.rs")];
    }
    [format!("{module}.rs"), format!("{module}/mod.rs")]
}

/// The source files that a changed test path names.
fn sources_of_test(path: &str, files: &BTreeSet<String>) -> Vec<String> {
    let parts: Vec<&str> = path.split('/').collect();
    // An integration test: `tests/**` of a crate mutates its `src/`.
    if let Some(at) = parts.iter().position(|part| *part == "tests") {
        let root = parts[..at].join("/");
        let prefix = if root.is_empty() {
            String::new()
        } else {
            format!("{root}/")
        };
        if files.contains(&format!("{prefix}Cargo.toml")) {
            let src = format!("{prefix}src/");
            return files
                .iter()
                .filter(|file| file.starts_with(&src) && is_source(file))
                .cloned()
                .collect();
        }
        // A test folder inside a module: `a/b/tests/x.rs` names `a/b`.
        if !root.is_empty() {
            return module_files(&root).into();
        }
        return Vec::new();
    }
    let file = parts.last().copied().unwrap_or_default();
    if file == "tests.rs" {
        // `a/b/tests.rs` names the module `a/b`.
        let folder = folder_of(path).trim_end_matches('/');
        if folder.is_empty() {
            return Vec::new();
        }
        return module_files(folder).into();
    }
    if let Some(stem) = path.strip_suffix("_tests.rs") {
        // `a/b_tests.rs` names `a/b.rs`.
        return vec![format!("{stem}.rs")];
    }
    Vec::new()
}

/// The source files that a run mutates, sorted: each changed source file,
/// and the source files that each changed test path names. Only the files
/// of `files`, the tree of the head, stay.
#[must_use]
pub fn mutate_set(changed: &[&str], files: &BTreeSet<String>) -> Vec<String> {
    let mut set = BTreeSet::new();
    for path in changed {
        if is_test_path(path) {
            set.extend(sources_of_test(path, files));
        } else {
            set.insert((*path).to_owned());
        }
    }
    set.into_iter()
        .filter(|file| files.contains(file) && is_source(file))
        .collect()
}

/// How far from a changed line a mutant still counts as near, in lines. The
/// mutant that replaces a function names its first line, and the change is
/// often some lines below.
const NEAR: u32 = 20;

/// The lines that a branch changed, by file, as the head counts them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChangedLines(BTreeMap<String, Vec<(u32, u32)>>);

impl ChangedLines {
    /// The lines of `diff`, the output of `git diff -U0`. A hunk that only
    /// removes lines counts as the two lines beside it.
    #[must_use]
    pub fn of_diff(diff: &str) -> Self {
        let mut found = Self::default();
        let mut file = None;
        // The lines of the hunk that are left. A changed line can look like
        // the head of a file.
        let mut body = 0_u32;
        for line in diff.lines() {
            if body > 0 && line.starts_with(['+', '-']) {
                body -= 1;
            } else if let Some(path) = line.strip_prefix("+++ ") {
                file = path.strip_prefix("b/").map(str::to_owned);
            } else if let Some((old, (start, count))) = hunk_of(line) {
                body = old.saturating_add(count);
                if let Some(file) = &file {
                    // With no new line, git names the line before the gap.
                    let more = if count == 0 { 1 } else { count - 1 };
                    let last = start.saturating_add(more);
                    found.0.entry(file.clone()).or_default().push((start, last));
                }
            }
        }
        found
    }

    /// Whether the mutant `name` is at most [`NEAR`] lines from a change.
    #[must_use]
    pub fn near(&self, name: &str) -> bool {
        let Some((file, line)) = line_of(name) else {
            return false;
        };
        self.0.get(&file).is_some_and(|hunks| {
            hunks.iter().any(|&(first, last)| {
                line >= first.saturating_sub(NEAR) && line <= last.saturating_add(NEAR)
            })
        })
    }
}

/// How many old lines `@@ -a,b +c,d @@` has, and the start and the count of
/// its new ones. A count that is not there is 1.
fn hunk_of(line: &str) -> Option<(u32, (u32, u32))> {
    let mut parts = line.strip_prefix("@@ -")?.split(' ');
    let range = |text: &str| {
        let (start, count) = text.split_once(',').unwrap_or((text, "1"));
        Some((start.parse().ok()?, count.parse().ok()?))
    };
    let (_, old): (u32, u32) = range(parts.next()?)?;
    let new = range(parts.next()?.strip_prefix('+')?)?;
    Some((old, new))
}

/// The key of `name` in the sample of `head`.
fn sample_key(head: &str, name: &str) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(head.as_bytes());
    hash.update([0]);
    hash.update(name.as_bytes());
    hash.finalize().into()
}

/// The name of the function that the mutant `name` changes, or `None` when the
/// name does not say. `replace a::f -> T with X` and `... in a::f` give `f`.
fn function_of(name: &str) -> Option<&str> {
    let what = name.splitn(4, ':').nth(3)?.trim_start();
    let path = match what.rsplit_once(" in ") {
        Some((_, path)) => path,
        None => what
            .strip_prefix("replace ")?
            .split(" -> ")
            .next()?
            .split(" with ")
            .next()?,
    };
    let last = path.rsplit("::").next()?.trim();
    (!last.is_empty()).then_some(last)
}

/// The most files where a word of a test names a function. `new` is in many
/// files, so it says nothing of what the test calls.
const MAX_NAMESAKES: usize = 3;

/// At most `max` of `names`, with no copy, in the order of their shards.
///
/// Only the code that the tests of the branch are for stays: a function that
/// one of `words`, the words of those tests, names, and the mutants near a
/// line of `changed`. Functions that are both come first, then the other ones
/// that the tests name. So the first mutant often gives the verdict.
///
/// Each part sorts by the SHA-256 of `head` and the name, and the first `max`
/// stay. So the same head always gives the same sample.
#[must_use]
pub fn sample(
    head: &str,
    names: Vec<String>,
    changed: &ChangedLines,
    words: &BTreeSet<String>,
    max: usize,
) -> Vec<String> {
    let unique: BTreeSet<String> = names.into_iter().filter(|name| fits(name)).collect();
    let mut places: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for name in &unique {
        if let (Some(function), Some((file, _))) = (function_of(name), name.split_once(':'))
            && words.contains(function)
        {
            places.entry(function).or_default().insert(file);
        }
    }
    let in_a_test = |name: &str| {
        function_of(name)
            .and_then(|function| places.get(function))
            .is_some_and(|files| files.len() <= MAX_NAMESAKES)
    };
    let mut keyed: Vec<(u8, [u8; 32], &String)> = unique
        .iter()
        .filter_map(|name| {
            let part = match (in_a_test(name), changed.near(name)) {
                (true, true) => 0,
                (true, false) => 1,
                (false, true) => 2,
                (false, false) => return None,
            };
            Some((part, sample_key(head, name), name))
        })
        .collect();
    keyed.sort();
    keyed
        .into_iter()
        .take(max)
        .map(|(_, _, name)| name.clone())
        .collect()
}

/// An output of `cargo mutants` that does not read.
#[derive(Debug, thiserror::Error)]
#[error("the mutant tool wrote output that does not read: {0}")]
pub struct ReadError(String);

/// Whether `name` is a name that a run keeps.
fn fits(name: &str) -> bool {
    !name.is_empty() && name.chars().count() <= MAX_NAME_CHARS
}

/// Whether `path` matches only itself as a glob of the mutant tool. A run
/// drops a path with a glob character, a backslash or a leading `!`.
#[must_use]
pub fn is_plain_glob(path: &str) -> bool {
    !path.starts_with('!') && !path.contains(['*', '?', '[', ']', '{', '}', '\\'])
}

/// The files of `files` that go to the mutant tool: each plain path in a
/// folder. The tool matches a glob with no `/` in each folder, so a root
/// file would widen the run.
#[must_use]
pub fn examinable(files: &[String]) -> Vec<String> {
    files
        .iter()
        .filter(|file| file.contains('/') && is_plain_glob(file))
        .cloned()
        .collect()
}

/// The config file of `cargo mutants` for a run.
///
/// It examines each file of [`examinable`], and, with `names`, only the
/// mutants of those exact names, with the tests of `target`. A run passes it with `--config`, so the
/// tool does not read the config of the repository.
#[must_use]
pub fn tool_config(files: &[String], only: Option<(&[String], &Target)>) -> String {
    let mut doc = toml::Table::new();
    let globs: Vec<toml::Value> = examinable(files)
        .into_iter()
        .map(toml::Value::String)
        .collect();
    doc.insert(String::from("examine_globs"), toml::Value::Array(globs));
    if let Some((names, target)) = only {
        let exact: Vec<toml::Value> = names
            .iter()
            .map(|name| toml::Value::String(format!("^{}$", regex::escape(name))))
            .collect();
        doc.insert(String::from("examine_re"), toml::Value::Array(exact));
        let list = |words: &[String]| {
            toml::Value::Array(words.iter().cloned().map(toml::Value::String).collect())
        };
        // A mutant of one package often has its test in another one.
        doc.insert(String::from("test_package"), list(&target.packages));
        doc.insert(String::from("additional_cargo_args"), list(&target.args));
    }
    toml::to_string(&doc).unwrap_or_default()
}

/// The file and the line of each mutant of `names`, sorted, with no copy.
/// `None` when a name does not start with them.
///
/// `cargo mutants` 27.1.0 runs each mutant that deletes a field, whatever
/// the names of [`tool_config`] say. A step turns these lines into a diff,
/// which that tool does apply to each mutant.
#[must_use]
pub fn lines_of(names: &[String]) -> Option<BTreeSet<(String, u32)>> {
    names.iter().map(|name| line_of(name)).collect()
}

/// The file and the line of `src/a.rs:2:32: replace > with ==`.
fn line_of(name: &str) -> Option<(String, u32)> {
    let mut parts = name.splitn(4, ':');
    let path = parts.next().filter(|path| !path.is_empty())?;
    let line = parts.next()?.parse().ok()?;
    let _column: u32 = parts.next()?.parse().ok()?;
    parts.next()?;
    Some((path.to_owned(), line))
}

/// What one arm did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArmReport {
    /// Whether the tests passed on the code with no mutant.
    pub baseline_ok: bool,
    /// The outcome of each mutant, by name.
    pub mutants: BTreeMap<String, Outcome>,
    /// Whether the clock stopped the arm before its last mutant.
    pub cut: bool,
    /// Whether the build had only a part of the tests to run.
    #[serde(default)]
    pub absent: bool,
}

/// The outcome of a summary of `cargo mutants`, or `None` for another one.
fn outcome_of(summary: &str) -> Option<Outcome> {
    match summary {
        "CaughtMutant" => Some(Outcome::Caught),
        "MissedMutant" => Some(Outcome::Missed),
        "Timeout" => Some(Outcome::Timeout),
        "Unviable" => Some(Outcome::Unviable),
        _ => None,
    }
}

/// The report of `mutants.out/outcomes.json`. A file with no baseline, or
/// a baseline that did not succeed, has a failed baseline. The report
/// drops a mutant with another summary.
///
/// # Errors
///
/// Returns an error when `text` is not the JSON of an outcome file.
pub fn parse_outcomes(text: &str) -> Result<ArmReport, ReadError> {
    read_outcomes(text).map(|(report, _)| report)
}

/// Reads a completed gate run, distinguishing an absent baseline from a failed one.
///
/// # Errors
///
/// Returns an error for invalid outcomes or a missing baseline scenario.
pub fn parse_gate_outcomes(text: &str) -> Result<ArmReport, ReadError> {
    let (report, saw_baseline) = read_outcomes(text)?;
    if !saw_baseline {
        return Err(ReadError(String::from(
            "outcomes.json contains no baseline result",
        )));
    }
    Ok(report)
}

fn read_outcomes(text: &str) -> Result<(ArmReport, bool), ReadError> {
    let doc: Value = serde_json::from_str(text).map_err(|e| ReadError(e.to_string()))?;
    let items = doc["outcomes"]
        .as_array()
        .ok_or_else(|| ReadError(String::from("the file has no outcomes")))?;
    let mut report = ArmReport::default();
    let mut saw_baseline = false;
    for item in items {
        let summary = item["summary"].as_str().unwrap_or_default();
        if item["scenario"].as_str() == Some("Baseline") {
            saw_baseline = true;
            report.baseline_ok = summary == "Success";
            continue;
        }
        let name = item["scenario"]["Mutant"]["name"]
            .as_str()
            .unwrap_or_default();
        if let (true, Some(outcome)) = (fits(name), outcome_of(summary)) {
            report.mutants.insert(name.to_owned(), outcome);
        }
    }
    Ok((report, saw_baseline))
}

/// What the gate makes of two arms.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Comparison {
    /// The verdict and the counts.
    pub judgement: Judgement,
    /// The counted mutants that the new arm missed, at most
    /// [`MAX_SURVIVORS`], by name.
    pub survivors: Vec<String>,
    /// All the counted mutants that the new arm missed.
    pub missed: u32,
}

/// Pairs the mutants of the two arms by name, and judges them.
///
/// The gate leaves out a mutant that only one arm has. A failed baseline
/// of either arm gives `unmeasured`. The branch can make the old arm fail
/// on purpose, so a failed old arm must not count as a gain.
#[must_use]
pub fn compare(old: &ArmReport, new: &ArmReport) -> Comparison {
    if !old.baseline_ok {
        return Comparison {
            judgement: mutant_gate::judge(false, &[], &[]),
            survivors: Vec::new(),
            missed: 0,
        };
    }
    let mut olds = Vec::new();
    let mut news = Vec::new();
    let mut survivors = Vec::new();
    let mut missed = 0_u32;
    for (name, new_outcome) in &new.mutants {
        let Some(&old_outcome) = old.mutants.get(name) else {
            continue;
        };
        if mutant_gate::counts(old_outcome, *new_outcome) && *new_outcome == Outcome::Missed {
            missed = missed.saturating_add(1);
            if survivors.len() < MAX_SURVIVORS {
                survivors.push(name.clone());
            }
        }
        olds.push(old_outcome);
        news.push(*new_outcome);
    }
    Comparison {
        judgement: mutant_gate::judge(new.baseline_ok, &olds, &news),
        survivors,
        missed,
    }
}

/// Pairs the mutants of two arms that built only a part of the code.
///
/// A mutant that no arm caught may be in code that no arm built. So only a
/// mutant that an arm caught counts, and the verdict is never `no_gain`.
#[must_use]
pub fn compare_part(old: &ArmReport, new: &ArmReport) -> Comparison {
    let caught =
        |report: &ArmReport, name: &str| report.mutants.get(name) == Some(&Outcome::Caught);
    let mut built = new.clone();
    built
        .mutants
        .retain(|name, _| caught(old, name) || caught(new, name));
    let mut compared = compare(old, &built);
    let judged = &mut compared.judgement;
    judged.verdict = mutant_gate::part_verdict(
        old.baseline_ok && new.baseline_ok,
        judged.counted,
        judged.lost,
        judged.gained,
    );
    compared
}

#[cfg(test)]
mod tests;
