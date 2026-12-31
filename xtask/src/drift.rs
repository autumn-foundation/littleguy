//! `cargo xtask drift`: names in the docs that the code no longer has.
//!
//! A reader copies a name from a page and gets nothing back. A wrong name
//! is worse than a missing page, because the reader cannot tell that it
//! is wrong. So this check takes each name of one kind from the docs and
//! looks for it in the code.
//!
//! The kind it checks is an environment variable of littleguy: a word
//! that starts with `LG_`. The docs are the Markdown pages and
//! `lg.toml.example`. The code is every Rust file, the container files
//! and the CI workflows.
//!
//! A line with `_env =` names a variable that the owner picks, such as
//! `client_secret_env = "LG_GITHUB_CLIENT_SECRET"`. The code never names
//! it, so the check skips that line.
//!
//! The second kind is a config key of `lg.toml`, such as
//! `[permissions] unattended`. [`keys`] checks it against the committed
//! schema.
//!
//! The third kind is a cargo feature, such as "the `web` feature, on by
//! default". [`claims`] checks the name and the default against the
//! manifests.
//!
//! `check` runs in `cargo xtask ci` and in a test, so CI refuses a page
//! that names a variable the code dropped or a key that `lg.toml` dropped, or
//! that gives a feature the wrong default.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use smop::prelude::*;

mod claims;
mod keys;

/// The docs files at the root of the repository.
const ROOT_DOCS: &[&str] = &["README.md", "AGENTS.md", "lg.toml.example"];
/// The directory of the docs pages, from the repository root.
const DOCS: &str = "docs";
/// The code files outside the Rust sources that read a variable.
const ROOT_CODE: &[&str] = &["compose.yaml", "Dockerfile"];
/// The directories whose files read a variable, from the repository root.
const CODE_DIRS: &[&str] = &["crates", "xtask/src", ".github/workflows"];
/// This file. Its tests name variables that no code reads.
const THIS_FILE: &str = "drift.rs";
/// The marker of a config key whose value names a variable.
const OWNER_PICKS: &str = "_env =";

/// Each `LG_` variable in `text`, with the number of each line that names it.
/// A line that sets a config key to a variable name is skipped.
pub fn variables(text: &str) -> BTreeMap<String, Vec<usize>> {
    let mut found: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (index, line) in text.lines().enumerate() {
        if line.contains(OWNER_PICKS) {
            continue;
        }
        for name in names_in(line) {
            let lines = found.entry(name.to_owned()).or_default();
            if lines.last() != Some(&(index + 1)) {
                lines.push(index + 1);
            }
        }
    }
    found
}

/// The `LG_` words of `line`. A word is upper-case letters, digits and
/// underscores, and must not continue a longer word.
fn names_in(line: &str) -> Vec<&str> {
    let bytes = line.as_bytes();
    let is_word = |byte: u8| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_';
    let mut names = Vec::new();
    let mut start = 0;
    while let Some(offset) = line[start..].find("LG_") {
        let begin = start + offset;
        let mut end = begin + 3;
        while end < bytes.len() && is_word(bytes[end]) {
            end += 1;
        }
        let joined =
            begin > 0 && (bytes[begin - 1].is_ascii_alphanumeric() || bytes[begin - 1] == b'_');
        let name = line[begin..end].trim_end_matches('_');
        if !joined && name.len() > 3 {
            names.push(name);
        }
        start = end;
    }
    names
}

/// The variables that `docs` names and `code` does not, with each place
/// as `path:line`.
pub fn missing(docs: &[(String, String)], code: &BTreeSet<String>) -> Vec<String> {
    let mut problems = Vec::new();
    for (path, text) in docs {
        for (name, lines) in variables(text) {
            if code.contains(&name) {
                continue;
            }
            for line in lines {
                problems.push(format!(
                    "{path}:{line}: `{name}` is in no code, so a reader who sets it gets nothing"
                ));
            }
        }
    }
    problems
}

/// The files under `dir` whose extension is one of `extensions`, in order.
/// An empty list takes every file. A missing directory gives none.
pub fn files_under(dir: &Path, extensions: &[&str]) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(next) = pending.pop() {
        let Ok(items) = std::fs::read_dir(&next) else {
            continue;
        };
        for item in items {
            let path = item
                .with_context(|| format!("read {}", next.display()))?
                .path();
            if path.is_dir() {
                if path.file_name() != Some(OsStr::new("target")) {
                    pending.push(path);
                }
            } else if extensions.is_empty()
                || path
                    .extension()
                    .and_then(OsStr::to_str)
                    .is_some_and(|ext| extensions.contains(&ext))
            {
                files.push(path);
            }
        }
    }
    files.sort();
    Ok(files)
}

/// The text of `path` with its path from `root`.
pub fn read(root: &Path, path: &Path) -> Result<(String, String)> {
    let text = std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    let shown = path
        .strip_prefix(root)
        .unwrap_or(path)
        .display()
        .to_string();
    Ok((shown, text))
}

/// The docs files of the repository, with their text.
fn docs_of(root: &Path) -> Result<Vec<(String, String)>> {
    let mut paths: Vec<PathBuf> = ROOT_DOCS.iter().map(|name| root.join(name)).collect();
    paths.extend(files_under(&root.join(DOCS), &["md"])?);
    paths.iter().map(|path| read(root, path)).collect()
}

/// Each variable that the code of the repository names.
fn code_of(root: &Path) -> Result<BTreeSet<String>> {
    let mut paths: Vec<PathBuf> = ROOT_CODE
        .iter()
        .map(|name| root.join(name))
        .filter(|path| path.is_file())
        .collect();
    for dir in CODE_DIRS {
        let extensions: &[&str] = if dir.starts_with(".github") {
            &[]
        } else {
            &["rs"]
        };
        paths.extend(files_under(&root.join(dir), extensions)?);
    }
    let mut names = BTreeSet::new();
    for path in paths {
        if path.file_name() == Some(OsStr::new(THIS_FILE)) {
            continue;
        }
        let (_, text) = read(root, &path)?;
        for line in text.lines() {
            names.extend(names_in(line).into_iter().map(str::to_owned));
        }
    }
    Ok(names)
}

/// Fails with each variable that the docs name and the code does not,
/// with each config key that the docs name and `lg.toml` does not, and
/// with each false word about a cargo feature.
pub fn check(root: &Path) -> Result<()> {
    let docs = docs_of(root)?;
    let code = code_of(root)?;
    let mut problems = missing(&docs, &code);
    let (stale_keys, read) = keys::problems(root)?;
    problems.extend(stale_keys);
    let (false_claims, claims) = claims::problems(root)?;
    problems.extend(false_claims);
    if problems.is_empty() {
        println!(
            "drift: every LG_ variable in {} docs files is in the code, \
             every config key in {read} files is in lg.toml, \
             and {claims} mentions of a cargo feature are true",
            docs.len()
        );
        return Ok(());
    }
    for problem in &problems {
        eprintln!("{problem}");
    }
    bail!(
        "{} places in the docs name a variable, a config key or a feature that the code does not \
         have, or give a feature the wrong default",
        problems.len()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn a_variable_is_found_once_per_line_with_its_line() {
        let found = variables("set `LG_DB`\nLG_DB and LG_DB and $LG_CONFIG.\n");
        assert_eq!(found.get("LG_DB"), Some(&vec![1, 2]));
        assert_eq!(found.get("LG_CONFIG"), Some(&vec![2]));
    }

    #[test]
    fn a_longer_word_and_a_bare_prefix_are_not_variables() {
        assert_eq!(variables("XLG_DB lg_db LG_ my_LG_DB"), BTreeMap::new());
        assert_eq!(names_in("${LG_PORT:-3004}"), vec!["LG_PORT"]);
    }

    #[test]
    fn a_variable_that_the_owner_picks_is_skipped() {
        let found = variables("client_secret_env = \"LG_GITHUB_CLIENT_SECRET\"\n");
        assert_eq!(found, BTreeMap::new());
    }

    #[test]
    fn a_dropped_variable_is_a_problem_with_its_place() {
        let docs = vec![(
            "docs/adr/x.md".to_owned(),
            "`LG_DB`\nthe token in `LG_GONE`\n".to_owned(),
        )];
        assert_eq!(
            missing(&docs, &set(&["LG_DB"])),
            vec![
                "docs/adr/x.md:2: `LG_GONE` is in no code, so a reader who sets it gets nothing"
                    .to_owned()
            ]
        );
        assert_eq!(
            missing(&docs, &set(&["LG_DB", "LG_GONE"])),
            Vec::<String>::new()
        );
    }

    #[test]
    fn the_docs_name_no_variable_that_the_code_dropped() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap_or_else(|| Path::new("."));
        check(root).unwrap();
    }
}
