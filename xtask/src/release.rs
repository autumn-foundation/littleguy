//! `cargo xtask release`: publish the files of `dist/` as a GitHub release.
//!
//! A push to `main` replaces the `edge` prerelease. A `v*` tag makes a
//! release that does not change, for a fleet to pin. zerg installs the `lg`
//! of these releases on each Sprite (zerg ADR 0008).
//!
//! `cargo xtask release-add` adds the files of a slower build, such as the
//! `lg.exe` of Windows, to the release of the same commit.

use std::path::{Path, PathBuf};

use serde::Deserialize;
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
    if let Some(tag) = tag_of(git_ref) {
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

/// The parts of a GitHub release that an added file needs.
#[derive(Debug, Deserialize)]
struct Published {
    id: u64,
    target_commitish: String,
    assets: Vec<Asset>,
}

/// One file of a release.
#[derive(Debug, Deserialize)]
struct Asset {
    name: String,
}

/// What `release-add` does with its files.
#[derive(Debug, PartialEq, Eq)]
enum Add {
    /// Uploads these files to the release with this id.
    To(u64, Vec<String>),
    /// Adds nothing, because `edge` has another build now.
    Replaced,
}

/// The tag of the release that a push to `git_ref` makes.
fn tag_of(git_ref: &str) -> Option<&str> {
    if git_ref == "refs/heads/main" {
        return Some(EDGE);
    }
    git_ref
        .strip_prefix("refs/tags/")
        .filter(|tag| tag.starts_with('v'))
}

/// Which of `files`, built at `sha`, go to the release `published` of `tag`.
///
/// `edge` moves to each new commit, so it takes the files of its own commit
/// only. A `v*` release never moves. GitHub gives it no commit here, and its
/// workflow run builds its tag. A file that the release has stays, so a
/// second run of a job adds only what is missing.
fn add_plan(
    tag: &str,
    sha: &str,
    published: Option<&Published>,
    files: Vec<String>,
) -> Result<Add> {
    let Some(published) = published else {
        // A newer build deletes `edge` before it makes it again.
        ensure!(tag == EDGE, "the release {tag} does not exist");
        return Ok(Add::Replaced);
    };
    if tag == EDGE && published.target_commitish != sha {
        return Ok(Add::Replaced);
    }
    let missing = files
        .into_iter()
        .filter(|file| {
            let name = file_name(file);
            published.assets.iter().all(|asset| asset.name != name)
        })
        .collect();
    Ok(Add::To(published.id, missing))
}

/// The last part of the path `file`, on Unix and on Windows.
fn file_name(file: &str) -> &str {
    file.rsplit(['/', '\\']).next().unwrap_or(file)
}

/// The arguments of the `gh` call that uploads `file` to the release `id`
/// of `repo`.
///
/// `gh release upload` finds a release by its tag, and `edge` can move
/// between two calls. An id names one build for good. So a late upload to a
/// deleted `edge` fails, and never lands beside the files of another commit.
fn upload_args(repo: &str, id: u64, file: &str) -> Vec<String> {
    let name = file_name(file);
    let mut args: Vec<String> = ["api", "--method", "POST", "--silent", "-H"]
        .map(String::from)
        .into();
    args.push("Content-Type: application/octet-stream".to_owned());
    args.push("--input".to_owned());
    args.push(file.to_owned());
    args.push(format!(
        "https://uploads.github.com/repos/{repo}/releases/{id}/assets?name={name}"
    ));
    args
}

/// Reads the release `tag` of `repo`, or `None` when it does not exist.
fn read_release(repo: &str, tag: &str) -> Result<Option<Published>> {
    let answer = sh::cmd("gh")
        .args(["api", &format!("repos/{repo}/releases/tags/{tag}")])
        .output_raw()?;
    if answer.status.success() {
        return Ok(Some(serde_json::from_slice(&answer.stdout)?));
    }
    let error = String::from_utf8_lossy(&answer.stderr);
    ensure!(
        error.contains("HTTP 404"),
        "gh did not read the release {tag}: {error}"
    );
    Ok(None)
}

/// Adds the files of `dist/` to the release of `GITHUB_SHA`. It runs only
/// in CI, after [`publish`] made the release.
pub fn add(root: &Path) -> Result<()> {
    ensure!(
        env::is_ci(),
        "`cargo xtask release-add` changes a release; it runs only in CI"
    );
    let git_ref: String = env::var("GITHUB_REF")?;
    let sha: String = env::var("GITHUB_SHA")?;
    let repo: String = env::var("GITHUB_REPOSITORY")?;
    let Some(tag) = tag_of(&git_ref) else {
        println!("{git_ref} has no release");
        return Ok(());
    };
    let replaced = || println!("::notice::a newer build replaced {tag}, so {sha} adds no file");
    let published = read_release(&repo, tag)?;
    match add_plan(tag, &sha, published.as_ref(), dist_files(root)?)? {
        Add::Replaced => replaced(),
        Add::To(id, files) => {
            for file in files {
                let ok = sh::cmd("gh")
                    .args(upload_args(&repo, id, &file))
                    .dir(root)
                    .echo()
                    .success()?;
                if !ok {
                    let now = read_release(&repo, tag)?;
                    ensure!(
                        tag == EDGE && now.is_none_or(|now| now.id != id),
                        "the upload of {file} failed"
                    );
                    replaced();
                    return Ok(());
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXE: &str = "dist\\lg-x86_64-pc-windows-msvc.exe";

    fn published(sha: &str, names: &[&str]) -> Published {
        serde_json::from_value(serde_json::json!({
            "id": 7,
            "target_commitish": sha,
            "assets": names.iter().map(|name| serde_json::json!({"name": name})).collect::<Vec<_>>(),
        }))
        .unwrap()
    }

    #[test]
    fn edge_takes_the_files_of_its_own_commit_only() {
        let exe = || vec![EXE.to_owned()];
        let edge = published("abc", &["lg-x86_64-unknown-linux-gnu"]);
        let to = |sha: &str| add_plan(EDGE, sha, Some(&edge), exe()).unwrap();
        assert_eq!(to("abc"), Add::To(7, exe()));
        assert_eq!(to("def"), Add::Replaced);
        // A newer build is between its delete and its create.
        assert_eq!(add_plan(EDGE, "abc", None, exe()).unwrap(), Add::Replaced);
    }

    #[test]
    fn a_version_release_must_exist_and_takes_the_files_of_its_tag() {
        let exe = || vec![EXE.to_owned()];
        // GitHub names the default branch for the release of a tag.
        let release = published("main", &[]);
        assert_eq!(
            add_plan("v0.4.0", "abc", Some(&release), exe()).unwrap(),
            Add::To(7, exe())
        );
        assert!(add_plan("v0.4.0", "abc", None, exe()).is_err());
    }

    #[test]
    fn a_second_run_adds_only_what_is_missing() {
        let edge = published("abc", &["lg-x86_64-pc-windows-msvc.exe"]);
        let sum = format!("{EXE}.sha256");
        assert_eq!(
            add_plan(EDGE, "abc", Some(&edge), vec![EXE.to_owned(), sum.clone()]).unwrap(),
            Add::To(7, vec![sum])
        );
    }

    #[test]
    fn an_upload_names_the_release_by_its_id() {
        let args = upload_args("o/r", 7, EXE);
        assert!(args.windows(2).any(|w| w == ["--input", EXE]));
        assert_eq!(
            args.last().map(String::as_str),
            Some(
                "https://uploads.github.com/repos/o/r/releases/7/assets?name=lg-x86_64-pc-windows-msvc.exe"
            )
        );
    }

    #[test]
    fn only_main_and_version_tags_have_a_release() {
        assert_eq!(tag_of("refs/heads/main"), Some(EDGE));
        assert_eq!(tag_of("refs/tags/v0.4.0"), Some("v0.4.0"));
        assert_eq!(tag_of("refs/heads/feature"), None);
        assert_eq!(tag_of("refs/tags/nightly"), None);
    }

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
