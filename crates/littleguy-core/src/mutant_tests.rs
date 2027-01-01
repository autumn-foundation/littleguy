//! The tests that a branch writes (ADR `a-gate-for-the-tests-you-write`).
//!
//! The mutant gate runs only these tests. This module compares the test files
//! of the fork point and of the head, finds the test functions that the
//! branch adds or edits, and names the package and the test target of each.
//! It reads rustfmt text by lines: a function ends at the first line that
//! holds only its closing brace at the indent of its `fn`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

static FN: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"^(\s*)(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?(?:unsafe\s+)?fn\s+([A-Za-z_]\w*)")
        .ok()
});

/// An attribute whose own name has the word `test`: `#[test]`,
/// `#[tokio::test(...)]`, `#[rstest]`. `#[cfg(test)]` is not one.
static TEST_ATTR: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^#\[\s*(?:\w+::)*\w*test\w*\s*[\](]").ok());

static WORD: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"[A-Za-z_]\w*").ok());

/// One test function, as a run looks for it in the list of a test binary.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct TestName {
    /// A module that the path of the test probably holds. Two files can have
    /// a test of the same name.
    pub module: Option<String>,
    /// Whether the test can be at the root of its binary, in no module.
    #[serde(default)]
    pub root: bool,
    /// The name of the function.
    pub name: String,
}

/// The tests that a branch writes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Written {
    /// The tests that the fork point does not have.
    pub added: Vec<TestName>,
    /// The tests that the fork point has with another body.
    pub edited: Vec<TestName>,
    /// Each word in the text of those tests. A function that they call is one.
    /// Only the sample reads them, so the progress of a run leaves them out.
    #[serde(skip)]
    pub words: BTreeSet<String>,
}

/// A changed test file: its path, and its text at the fork point and at the
/// head. A file that is not there has an empty text.
#[derive(Debug, Clone, Copy)]
pub struct TestFile<'a> {
    /// The path in the repository.
    pub path: &'a str,
    /// The text at the fork point.
    pub fork: &'a str,
    /// The text at the head.
    pub head: &'a str,
}

/// A test function in a text.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Found {
    name: String,
    /// The attributes and the function, with no comment line, no indent and
    /// no name. So a move, a new name or a new comment is no edit.
    body: String,
}

/// The first line of the attributes and comments over line `at`.
fn head_of(lines: &[&str], at: usize) -> usize {
    let mut first = at;
    while let Some(above) = first.checked_sub(1) {
        let line = lines[above].trim();
        if line.starts_with("#[") || line.starts_with("//") {
            first = above;
        } else if line.ends_with(']') {
            // The end of an attribute of more than one line.
            let Some(start) = (0..above)
                .rev()
                .take(20)
                .find(|&at| lines[at].trim_start().starts_with("#["))
            else {
                break;
            };
            first = start;
        } else {
            break;
        }
    }
    first
}

/// The test functions of `text`.
fn tests_in(text: &str) -> Vec<Found> {
    let (Some(function), Some(attr)) = (FN.as_ref(), TEST_ATTR.as_ref()) else {
        return Vec::new();
    };
    let lines: Vec<&str> = text.lines().collect();
    let mut found = Vec::new();
    for (at, line) in lines.iter().enumerate() {
        let Some(parts) = function.captures(line) else {
            continue;
        };
        let first = head_of(&lines, at);
        if !lines[first..at].iter().any(|l| attr.is_match(l.trim())) {
            continue;
        }
        let name = parts[2].to_owned();
        let close = format!("{}}}", &parts[1]);
        let last = if line.trim_end().ends_with('}') {
            at
        } else {
            (at + 1..lines.len())
                .find(|&end| lines[end].trim_end() == close)
                .unwrap_or(lines.len() - 1)
        };
        let body: Vec<String> = (first..=last)
            .filter(|&l| !lines[l].trim().starts_with("//") && !lines[l].trim().is_empty())
            .map(|l| {
                let text = lines[l].trim();
                if l == at {
                    text.replacen(&name, "", 1)
                } else {
                    text.to_owned()
                }
            })
            .collect();
        found.push(Found {
            name,
            body: body.join("\n"),
        });
    }
    found
}

/// The module that the tests of the file `path` probably have in their path,
/// and whether their path can have no module of the file.
///
/// The root file of a test binary, such as `tests/run.rs`, gives no module.
fn module_of(path: &str) -> (Option<String>, bool) {
    let mut parts: Vec<&str> = path.split('/').collect();
    let file = parts.pop().unwrap_or_default();
    let stem = file.strip_suffix(".rs").unwrap_or(file);
    let in_src = parts.contains(&"src");
    let folder = parts
        .iter()
        .rfind(|f| !matches!(**f, "src" | "tests"))
        .filter(|_| parts.last() != Some(&"src"))
        .map(|f| (*f).to_owned());
    match stem {
        // `src/tests.rs`: the module `tests` of the crate itself.
        "tests" | "mod" | "main" => {
            let root = !in_src || folder.is_none();
            (folder, root)
        }
        _ => {
            let root = !in_src && parts.last() == Some(&"tests");
            let module = stem.strip_suffix("_tests").unwrap_or(stem);
            (Some(module.to_owned()), root)
        }
    }
}

impl Written {
    /// The tests that `files` add or edit. A test that only moved to another
    /// file or got another name is neither. An ignored test does not run, so it
    /// can catch nothing, and it does not count.
    #[must_use]
    pub fn of(files: &[TestFile<'_>]) -> Self {
        let before: Vec<Vec<Found>> = files.iter().map(|file| tests_in(file.fork)).collect();
        // How often the fork point has each body, less the tests that stay.
        let mut moved: BTreeMap<&str, usize> = BTreeMap::new();
        for found in before.iter().flatten() {
            *moved.entry(&found.body).or_default() += 1;
        }
        let after: Vec<Vec<Found>> = files.iter().map(|file| tests_in(file.head)).collect();
        for (old, new) in before.iter().zip(&after) {
            for found in new.iter().filter(|found| old.contains(found)) {
                if let Some(left) = moved.get_mut(found.body.as_str()) {
                    *left = left.saturating_sub(1);
                }
            }
        }
        let mut written = Self::default();
        for ((file, old), new) in files.iter().zip(&before).zip(&after) {
            let runs = |found: &&Found| !found.body.lines().any(|l| l.starts_with("#[ignore"));
            let changed = new.iter().filter(|found| !old.contains(found));
            for found in changed.filter(runs) {
                if let Some(left) = moved.get_mut(found.body.as_str()).filter(|left| **left > 0) {
                    *left -= 1;
                    continue;
                }
                let (module, root) = module_of(file.path);
                let test = TestName {
                    module,
                    root,
                    name: found.name.clone(),
                };
                if old.iter().any(|old| old.name == found.name) {
                    written.edited.push(test);
                } else {
                    written.added.push(test);
                }
                if let Some(word) = WORD.as_ref() {
                    let words = word.find_iter(&found.body).map(|w| w.as_str().to_owned());
                    written.words.extend(words);
                }
            }
        }
        written
    }

    /// Whether the branch writes no test.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.added.is_empty() && self.edited.is_empty()
    }
}

/// What a run builds: the packages and the test targets of the tests.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Target {
    /// The names of the packages.
    pub packages: Vec<String>,
    /// The words of `cargo test` that pick the targets, such as `--lib`.
    pub args: Vec<String>,
}

/// The folder of the crate of `path`, with a `/` at its end, or empty at the
/// root: the nearest one that has a `Cargo.toml` in `files`.
#[must_use]
pub fn crate_of(path: &str, files: &BTreeSet<String>) -> Option<String> {
    let mut folder = path;
    loop {
        folder = folder.rsplit_once('/').map_or("", |(folder, _)| folder);
        let root = if folder.is_empty() {
            String::new()
        } else {
            format!("{folder}/")
        };
        if files.contains(&format!("{root}Cargo.toml")) {
            return Some(root);
        }
        if folder.is_empty() {
            return None;
        }
    }
}

/// The words that pick the test target of the file `path` of the crate in
/// `root`, whose manifest is `manifest`.
fn args_of(
    path: &str,
    root: &str,
    manifest: &toml::Table,
    files: &BTreeSet<String>,
) -> Vec<String> {
    let has = |file: &str| files.contains(&format!("{root}{file}"));
    let rest = path.strip_prefix(root).unwrap_or(path);
    if rest.starts_with("src/") {
        let mut args = Vec::new();
        if has("src/lib.rs") || manifest.contains_key("lib") {
            args.push(String::from("--lib"));
        }
        let bins = format!("{root}src/bin/");
        if has("src/main.rs")
            || manifest.contains_key("bin")
            || files.iter().any(|file| file.starts_with(&bins))
        {
            args.push(String::from("--bins"));
        }
        return args;
    }
    let named = manifest
        .get("test")
        .and_then(toml::Value::as_array)
        .into_iter()
        .flatten()
        .find_map(|test| {
            let at = test.get("path")?.as_str()?;
            let folder = at.rsplit_once('/').map_or("", |(folder, _)| folder);
            let inside = folder != "tests" && rest.starts_with(&format!("{folder}/"));
            (at == rest || inside)
                .then(|| test.get("name")?.as_str().map(str::to_owned))
                .flatten()
        });
    let found = named.or_else(|| {
        let rest = rest.strip_prefix("tests/")?;
        match rest.split_once('/') {
            None => rest.strip_suffix(".rs").map(str::to_owned),
            Some((folder, _)) => has(&format!("tests/{folder}/main.rs")).then(|| folder.to_owned()),
        }
    });
    // Another layout: each integration test of the crate.
    vec![found.map_or_else(|| String::from("--tests"), |name| format!("--test={name}"))]
}

impl Target {
    /// The target of the tests in the files `tests`. `manifests` holds the
    /// text of the `Cargo.toml` of each crate, by the folder of [`crate_of`].
    #[must_use]
    pub fn of(
        tests: &[&str],
        files: &BTreeSet<String>,
        manifests: &BTreeMap<String, String>,
    ) -> Self {
        let mut packages = BTreeSet::new();
        let mut args = BTreeSet::new();
        for path in tests {
            let Some(root) = crate_of(path, files) else {
                continue;
            };
            let manifest: toml::Table = manifests
                .get(&root)
                .and_then(|text| toml::from_str(text).ok())
                .unwrap_or_default();
            if let Some(name) = manifest
                .get("package")
                .and_then(|package| package.get("name")?.as_str())
            {
                packages.insert(name.to_owned());
                args.extend(args_of(path, &root, &manifest, files));
            }
        }
        Self {
            packages: packages.into_iter().collect(),
            args: args.into_iter().collect(),
        }
    }
}

#[cfg(test)]
mod tests;
