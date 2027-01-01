//! The boundary of littleguy: every part of it runs on a laptop, with no
//! control plane (ADR `everything-runs-on-a-laptop`).
//!
//! [`check`] counts the lines of `crates/` that name zerg or a Sprite, and
//! fails when a change adds to them. The old code that waits to move is in
//! [`WAITING`], so a fix there still lands. The base commit holds the count,
//! so no file of numbers needs an edit, and two pull requests never meet in
//! one.
//!
//! [`laptop`] builds `lg` with all features and starts it on
//! `docs/config/laptop.toml`. A test fails on a config section that is
//! neither in that file nor in [`NOT_YET`].

use std::collections::BTreeMap;
use std::path::Path;

use smop::prelude::*;

use crate::onramp::blocks;

/// The config of `cargo xtask laptop`.
const LAPTOP: &str = "docs/config/laptop.toml";

/// Code of a control plane that is here until it moves. Only remove an
/// entry: a new one is the thing that this check stops. A path that ends in
/// `/` covers its folder.
const WAITING: &[&str] = &[
    "crates/littleguy-acp/src/zerg.rs",
    "crates/littleguy-acp/src/zerg/",
    "crates/littleguy-brain/",
    "crates/littleguy-channels/src/relay.rs",
    "crates/littleguy-core/src/project_sprite.rs",
    "crates/littleguy-core/src/sprite_hold.rs",
    "crates/littleguy/src/daemon/lessons.rs",
    "crates/littleguy/src/durability/ownership.rs",
    "crates/littleguy/src/projects/sprite.rs",
    "crates/littleguy/src/projects/sprite_jobs.rs",
    "crates/littleguy/src/projects/sprite_mutants.rs",
    "crates/littleguy/src/projects/sprite_mutants_tests.rs",
    "crates/littleguy/src/projects/sprite_tests.rs",
    "crates/littleguy/src/projects/zerg.rs",
    "crates/littleguy/src/sprite_task.rs",
];

/// The words that name a control plane or its hosts.
const WORDS: [&str; 2] = ["zerg", "sprite"];

/// The names of the keep-awake guard. All background work must call it
/// (ADR `background-work-holds-the-sprite`), so a call of it is no new tie.
/// The guard gets a general name when it moves.
const GUARD: [&str; 2] = ["sprite_task", "sprite_hold"];

/// The config sections that do not start on a laptop yet, each with its
/// reason. Only remove an entry.
const NOT_YET: &[(&str, &str)] = &[
    ("chat_relay", "it needs the relay of a control plane"),
    ("scripts", "no sandbox backend of a Mac runs a saved script"),
];

/// The replica folder of [`LAPTOP`]. Each run of [`laptop`] takes a fresh
/// folder in its place, so no run restores the replica of another one.
const REPLICA: &str = "/tmp/lg-laptop-replica";

/// Arguments of `cargo xtask boundary`.
#[derive(Debug, Args)]
pub struct BoundaryArgs {
    /// The commit to compare with. The run takes its merge base with HEAD.
    #[arg(long, default_value = "origin/main")]
    pub base: String,
}

/// Whether the code at `path` waits to move.
fn waits(path: &str) -> bool {
    WAITING
        .iter()
        .any(|known| path == *known || (known.ends_with('/') && path.starts_with(known)))
}

/// Whether `line` names a control plane or its hosts.
fn names_one(line: &str) -> bool {
    let mut line = line.to_lowercase();
    for guard in GUARD {
        line = line.replace(guard, "");
    }
    WORDS.iter().any(|word| line.contains(word))
}

/// One line of the sources that names a control plane.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Named {
    /// The file and the line number, as `path:line`.
    place: String,
    /// The text, with no space around it.
    text: String,
}

/// The lines in the output of `git grep -n -z` that count. Each row is a
/// path, a line number and a text, with a zero byte between them.
fn named(output: &str) -> Vec<Named> {
    output
        .lines()
        .filter_map(|row| {
            let mut parts = row.splitn(3, '\0');
            let (path, number, text) = (parts.next()?, parts.next()?, parts.next()?);
            // With a commit, git writes `commit:path`.
            let path = path.rsplit_once(':').map_or(path, |(_, path)| path);
            (!waits(path) && names_one(text)).then(|| Named {
                place: format!("{path}:{number}"),
                text: text.trim().to_owned(),
            })
        })
        .collect()
}

/// The lines of `now` that are new, when `now` holds more lines than `old`.
/// A change may move or reword a line, so only a higher count fails.
fn added(old: &[Named], now: &[Named]) -> Vec<Named> {
    if now.len() <= old.len() {
        return Vec::new();
    }
    let mut known: BTreeMap<&str, usize> = BTreeMap::new();
    for line in old {
        *known.entry(&line.text).or_default() += 1;
    }
    now.iter()
        .filter(|line| match known.get_mut(line.text.as_str()) {
            Some(left) if *left > 0 => {
                *left -= 1;
                false
            }
            _ => true,
        })
        .cloned()
        .collect()
}

/// The lines of `crates/` that count, at `commit` or in the work tree.
fn read(root: &Path, commit: Option<&str>) -> Result<Vec<Named>> {
    let mut args = vec!["grep", "-I", "-i", "-n", "-z", "-E"];
    let words = WORDS.join("|");
    if commit.is_none() {
        args.push("--untracked");
    }
    args.extend(["-e", &words]);
    args.extend(commit);
    args.extend(["--", "crates"]);
    let output = sh::cmd("git").args(args).dir(root).output()?;
    Ok(named(&output))
}

/// Fails when the change adds lines to `crates/` that name zerg or a
/// Sprite.
///
/// # Errors
///
/// Returns an error with each new line, or when git does not know the base.
pub fn check(root: &Path, args: &BoundaryArgs) -> Result<()> {
    let base = sh::cmd("git")
        .args(["merge-base", &args.base, "HEAD"])
        .dir(root)
        .output()
        .with_context(|| format!("finding the merge base with {}", args.base))?;
    let old = read(root, Some(base.trim()))?;
    let now = read(root, None)?;
    let new = added(&old, &now);
    if new.is_empty() {
        println!(
            "boundary: {} lines name zerg or a Sprite, {} before",
            now.len(),
            old.len()
        );
        return Ok(());
    }
    for line in &new {
        eprintln!("{}: {}", line.place, line.text);
    }
    bail!(
        "{} lines of crates/ name zerg or a Sprite, and the base has {}. littleguy runs on a \
         laptop with no control plane. Put the zerg part in zerg, behind a general extension \
         point here, and use neutral words (docs/adr/everything-runs-on-a-laptop.md)",
        now.len(),
        old.len()
    )
}

/// The tests that need the system of a laptop: code in a checkout runs on the
/// real sandbox of this system, and no other job has Seatbelt.
const ON_THIS_SYSTEM: [&str; 2] = ["projects::local::", "sandbox::checkout::"];

/// Builds `lg` with all features, starts it on `docs/config/laptop.toml`
/// in a fresh home, and runs the tests of [`ON_THIS_SYSTEM`].
///
/// # Errors
///
/// Returns an error when the build fails, `lg serve` does not start or a test
/// fails.
pub fn laptop(root: &Path) -> Result<()> {
    sh::cargo()
        .args(["build", "--workspace", "--all-features", "--locked"])
        .dir(root)
        .echo()
        .run()?;
    let config = fs::read_string(root.join(LAPTOP))?;
    let lg = root.join("target").join("debug").join("lg");
    let replica = std::env::temp_dir().join(format!("lg-laptop-{}", std::process::id()));
    let config = config.replace(REPLICA, &replica.display().to_string());
    let started = blocks::starts(root, &lg, &config);
    if replica.exists() {
        std::fs::remove_dir_all(&replica).context("removing the replica of the run")?;
    }
    started.with_context(|| format!("lg serve on {LAPTOP}"))?;
    for (section, reason) in NOT_YET {
        println!("laptop: [{section}] does not start yet: {reason}");
    }
    println!("laptop: lg serve starts on {LAPTOP} with all features");
    sh::cargo()
        .args([
            "test",
            "--package",
            "littleguy",
            "--all-features",
            "--locked",
        ])
        .args(["--bin", "lg", "--"])
        .args(ON_THIS_SYSTEM)
        .dir(root)
        .echo()
        .run()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn line(place: &str, text: &str) -> Named {
        Named {
            place: place.to_owned(),
            text: text.to_owned(),
        }
    }

    fn root() -> std::path::PathBuf {
        crate::repo_root()
    }

    #[test]
    fn a_line_counts_in_any_case_and_the_guard_does_not() {
        assert!(names_one("struct ZergClient;"));
        assert!(names_one("// A Sprite pauses."));
        assert!(!names_one("sprite_task::spawn(work);"));
        assert!(names_one("sprite_task::spawn(zerg);"));
        assert!(!names_one("let fleet = 1;"));
    }

    #[test]
    fn a_row_of_git_grep_reads_with_and_without_a_commit() {
        let rows = "abc:crates/a.rs\x003\x00  // zerg: x\n\
                    crates/littleguy-brain/src/lib.rs\x001\x00// zerg\n\
                    crates/b.rs\x007\x00sprite_task::spawn(x)\n";
        assert_eq!(named(rows), [line("crates/a.rs:3", "// zerg: x")]);
    }

    #[test]
    fn a_new_line_is_found_and_a_moved_one_is_not() {
        let old = [line("a:1", "zerg one"), line("a:2", "zerg two")];
        let moved = [line("b:9", "zerg two"), line("b:8", "zerg one, again")];
        assert_eq!(added(&old, &moved), []);
        let more = [
            line("a:1", "zerg one"),
            line("a:2", "zerg two"),
            line("c:1", "zerg two"),
        ];
        assert_eq!(added(&old, &more), [line("c:1", "zerg two")]);
    }

    #[test]
    fn each_waiting_path_exists() {
        for path in WAITING {
            assert!(
                root().join(path).exists(),
                "{path} is gone: remove it from WAITING"
            );
        }
    }

    /// A new section starts on a laptop, or it does not land.
    #[test]
    fn the_laptop_config_holds_each_section() {
        let schema: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(root().join("docs/config/lg-config.schema.json")).unwrap(),
        )
        .unwrap();
        let text = std::fs::read_to_string(root().join(LAPTOP)).unwrap();
        let config: toml::Table = text.parse().unwrap();
        let sections: BTreeSet<&str> = schema["properties"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        let mut held: BTreeSet<&str> = config.keys().map(String::as_str).collect();
        for (section, reason) in NOT_YET {
            assert!(
                held.insert(section),
                "[{section}] starts now: remove it from NOT_YET ({reason})"
            );
        }
        assert!(text.contains(REPLICA), "{LAPTOP} names no {REPLICA}");
        assert_eq!(held, sections, "add each new section to {LAPTOP}");
        assert!(
            !text.lines().any(names_one),
            "{LAPTOP} names a control plane"
        );
    }
}
