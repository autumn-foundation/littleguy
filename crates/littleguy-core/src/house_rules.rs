//! Which rule files of a repository count for a piece of work (ADR
//! `a-repository-brings-its-rules`).
//!
//! A repository keeps its rules for coding agents in an `AGENTS.md`, at the
//! top and in any folder. A folder with no `AGENTS.md` can have a
//! `CLAUDE.md` in its place. A file counts for the work in its own folder
//! and below it.
//!
//! The module is pure. It reads names, never a file.

use std::collections::BTreeMap;

/// The names of a rule file, the main one first.
const NAMES: [&str; 2] = ["AGENTS.md", "CLAUDE.md"];

/// The rule files of a tree: each folder that has one, with the paths to
/// try in order. The top folder is the empty text.
pub type Folders = BTreeMap<String, Vec<String>>;

/// The rule files among `paths`, the files of a tree.
pub fn folders<'a>(paths: impl IntoIterator<Item = &'a str>) -> Folders {
    let mut found: BTreeMap<String, [Option<String>; 2]> = BTreeMap::new();
    for path in paths {
        let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
        if let Some(rank) = NAMES.iter().position(|known| *known == name) {
            found.entry(folder.to_owned()).or_default()[rank] = Some(path.to_owned());
        }
    }
    found
        .into_iter()
        .map(|(folder, ranked)| (folder, ranked.into_iter().flatten().collect()))
        .collect()
}

/// Whether work on `path` is work in `folder`: the folder itself, or
/// something below it. All work is in the top folder.
#[must_use]
pub fn covers(folder: &str, path: &str) -> bool {
    folder.is_empty()
        || path
            .strip_prefix(folder)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// The texts in `script` that can be paths of the repository. It reads
/// words, not the language of the script, so a word that is no path can be
/// among them. That costs one rule file too many, never a call.
///
/// A word can hold a full path of the host, such as
/// `/home/sprite/app/src/lib.rs`. So each end of it that starts after a `/`
/// is there too.
#[must_use]
pub fn paths_in(script: &str) -> Vec<&str> {
    let mut found = Vec::new();
    let part = |c: char| c.is_alphanumeric() || matches!(c, '/' | '.' | '_' | '-' | '@' | '+');
    for word in script.split(|c| !part(c)) {
        let host = word.starts_with('/');
        let mut path = word;
        while let Some(rest) = path.strip_prefix("./") {
            path = rest;
        }
        let path = path.trim_matches('/');
        if path.is_empty() {
            continue;
        }
        found.push(path);
        if host {
            found.extend(path.match_indices('/').map(|(at, _)| &path[at + 1..]));
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agents_md_comes_before_claude_md_in_each_folder() {
        let found = folders([
            "CLAUDE.md",
            "AGENTS.md",
            "README.md",
            "crates/a/CLAUDE.md",
            "crates/b/AGENTS.md",
            "docs/MY-AGENTS.md",
            "docs/agents.md",
        ]);
        let expected = [
            ("", vec!["AGENTS.md", "CLAUDE.md"]),
            ("crates/a", vec!["crates/a/CLAUDE.md"]),
            ("crates/b", vec!["crates/b/AGENTS.md"]),
        ];
        assert_eq!(
            found,
            expected
                .into_iter()
                .map(|(folder, paths)| (
                    folder.to_owned(),
                    paths.into_iter().map(str::to_owned).collect()
                ))
                .collect()
        );
    }

    #[test]
    fn a_folder_covers_itself_and_what_is_below_it() {
        assert!(covers("", "src/lib.rs"));
        assert!(covers("", ""));
        assert!(covers("crates/a", "crates/a"));
        assert!(covers("crates/a", "crates/a/src/lib.rs"));
        assert!(!covers("crates/a", "crates/ab/src/lib.rs"));
        assert!(!covers("crates/a", "crates"));
        assert!(!covers("crates/a", ""));
    }

    #[test]
    fn a_script_names_the_folders_that_it_works_in() {
        let covered = |folder: &str, script: &str| {
            paths_in(script)
                .into_iter()
                .any(|path| covers(folder, path))
        };
        for script in [
            "cd crates/a && cargo test",
            "sed -n 1,20p ./crates/a/src/lib.rs",
            "cat \"crates/a/src/lib.rs\"",
            "open('crates/a/x.py').read()",
            "ls crates/a/",
            "cat /home/sprite/app/crates/a/src/lib.rs",
            "cat a.txt > crates/a/out",
        ] {
            assert!(covered("crates/a", script), "{script}");
        }
        for script in [
            "cargo test",
            "ls crates",
            "cat crates/ab/x",
            "cat b/crates/a/x",
        ] {
            assert!(!covered("crates/a", script), "{script}");
        }
    }

    proptest::proptest! {
        /// Any text is a script, and a path in it is found.
        #[test]
        fn a_path_between_other_text_is_found(
            before in "\\PC{0,20}", after in "\\PC{0,20}"
        ) {
            let script = format!("{before} crates/a/x.rs {after}");
            proptest::prop_assert!(paths_in(&script).contains(&"crates/a/x.rs"));
        }
    }
}
