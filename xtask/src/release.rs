//! `cargo xtask release`: publish the files of `dist/` as a GitHub release.
//!
//! A push to `main` replaces the `edge` prerelease. A `v*` tag makes a
//! release that does not change, for a fleet to pin. zerg installs the `lg`
//! of these releases on each Sprite (zerg ADR 0008).

use std::path::{Path, PathBuf};

use smop::prelude::*;

/// The tag of the prerelease that follows `main`.
pub const EDGE: &str = "edge";

/// One `gh` call of a publish, and whether a failure stops it.
#[derive(Debug, PartialEq, Eq)]
pub struct GhCall {
    /// The arguments after `gh`.
    pub args: Vec<String>,
    /// A failure only warns. A delete of a missing release fails, and that
    /// is fine.
    pub may_fail: bool,
}

/// The `gh` calls that publish `files` for the ref `git_ref` at `sha`.
///
/// A push to `main` deletes the old `edge` release with its tag, then
/// creates it again at `sha`. A `v*` tag creates its release. Each other
/// ref publishes nothing.
pub fn plan(git_ref: &str, sha: &str, files: &[String]) -> Vec<GhCall> {
    let call = |args: Vec<String>, may_fail| GhCall { args, may_fail };
    let strings = |items: &[&str]| items.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    if git_ref == "refs/heads/main" {
        let mut create = strings(&["release", "create", EDGE]);
        create.extend(files.iter().cloned());
        create.extend(strings(&["--prerelease", "--target", sha, "--title", EDGE]));
        create.push("--notes".to_owned());
        create.push(format!(
            "The newest build of main, {sha}. Pin a version release for a fleet that must not change."
        ));
        return vec![
            call(
                strings(&["release", "delete", EDGE, "--cleanup-tag", "--yes"]),
                true,
            ),
            call(create, false),
        ];
    }
    if let Some(tag) = git_ref
        .strip_prefix("refs/tags/")
        .filter(|tag| tag.starts_with('v'))
    {
        let mut create = strings(&["release", "create", tag]);
        create.extend(files.iter().cloned());
        create.extend(strings(&["--verify-tag", "--title", tag, "--notes"]));
        create.push(format!(
            "lg {tag} for Linux and Windows x86_64, lg-brain, the Elder Brain, for Linux x86_64, and lg-acp, the editor bridge, for Linux, macOS and Windows."
        ));
        return vec![call(create, false)];
    }
    Vec::new()
}

/// The files of `dist`, sorted, as paths relative to `root`.
fn dist_files(root: &Path) -> Result<Vec<String>> {
    let dist = root.join("dist");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dist)
        .with_context(|| format!("reading {}", dist.display()))?
        .map(|entry| entry.map(|e| e.path()))
        .collect::<std::io::Result<_>>()?;
    files.retain(|path| path.is_file());
    files.sort();
    ensure!(
        !files.is_empty(),
        "dist/ is empty; run `cargo xtask dist` first"
    );
    Ok(files
        .iter()
        .filter_map(|path| path.strip_prefix(root).ok())
        .map(|path| path.to_string_lossy().into_owned())
        .collect())
}

/// Publishes `dist/` for `GITHUB_REF`. It runs only in CI, where
/// `GH_TOKEN` can write releases.
pub fn publish(root: &Path) -> Result<()> {
    ensure!(
        env::is_ci(),
        "`cargo xtask release` publishes a release; it runs only in CI"
    );
    let git_ref: String = env::var("GITHUB_REF")?;
    let sha: String = env::var("GITHUB_SHA")?;
    let calls = plan(&git_ref, &sha, &dist_files(root)?);
    if calls.is_empty() {
        println!("{git_ref} publishes no release");
        return Ok(());
    }
    for call in calls {
        let ok = sh::cmd("gh").args(&call.args).dir(root).echo().success()?;
        if !ok {
            ensure!(call.may_fail, "gh {} failed", call.args.join(" "));
            println!(
                "::notice::gh {} failed; it may not exist yet",
                call.args[..3].join(" ")
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files() -> Vec<String> {
        vec![
            "dist/lg-x86_64-unknown-linux-gnu".to_owned(),
            "dist/lg-x86_64-unknown-linux-gnu.sha256".to_owned(),
        ]
    }

    #[test]
    fn a_push_to_main_replaces_the_edge_prerelease() {
        let calls = plan("refs/heads/main", "abc123", &files());
        assert_eq!(calls.len(), 2);
        assert_eq!(
            calls[0].args,
            ["release", "delete", "edge", "--cleanup-tag", "--yes"]
        );
        assert!(calls[0].may_fail);
        let create = &calls[1].args;
        assert_eq!(
            &create[..5],
            ["release", "create", "edge", &files()[0], &files()[1]]
        );
        assert!(create.windows(2).any(|w| w == ["--target", "abc123"]));
        assert!(create.contains(&"--prerelease".to_owned()));
        assert!(!calls[1].may_fail);
    }

    #[test]
    fn a_version_tag_makes_a_release_from_the_tag() {
        let calls = plan("refs/tags/v0.4.0", "abc123", &files());
        assert_eq!(calls.len(), 1);
        let create = &calls[0].args;
        assert_eq!(&create[..3], ["release", "create", "v0.4.0"]);
        assert!(create.contains(&"--verify-tag".to_owned()));
        assert!(!create.contains(&"--prerelease".to_owned()));
        assert_eq!(
            create.last().map(String::as_str),
            Some(
                "lg v0.4.0 for Linux and Windows x86_64, lg-brain, the Elder Brain, for Linux x86_64, and lg-acp, the editor bridge, for Linux, macOS and Windows."
            )
        );
    }

    #[test]
    fn another_ref_publishes_nothing() {
        assert_eq!(plan("refs/heads/feature", "abc", &files()), Vec::new());
        assert_eq!(plan("refs/tags/nightly", "abc", &files()), Vec::new());
    }
}
