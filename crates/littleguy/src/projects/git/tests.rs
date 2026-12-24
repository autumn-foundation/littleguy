//! Tests of how much output of a git call the daemon keeps.

use std::ops::ControlFlow;
use std::path::Path;

use super::{Git, MAX_OUTPUT, PART};
use crate::projects::tests::sh_git;

/// A git folder with one blob of `size` bytes, and the id of the blob.
fn blob_of(dir: &Path, size: usize) -> (Git, String) {
    sh_git(dir, &["init", "-q"]);
    std::fs::write(dir.join("big"), vec![b'a'; size]).unwrap();
    let id = sh_git(dir, &["hash-object", "-w", "big"]);
    let git = Git::new(
        dir.to_path_buf(),
        dir.join(".git"),
        String::from("file:///none"),
        String::from("token"),
        "mark",
    );
    (git, id.trim().to_owned())
}

#[tokio::test]
async fn a_large_output_comes_in_small_parts() {
    let temp = tempfile::tempdir().unwrap();
    let size = MAX_OUTPUT + 10;
    let (git, id) = blob_of(temp.path(), size);
    let (mut largest, mut total) = (0, 0);
    git.parts(&["cat-file", "blob", &id], &mut |part| {
        largest = largest.max(part.len());
        total += part.len();
        ControlFlow::Continue(())
    })
    .await
    .unwrap();
    assert_eq!(total, size);
    assert!(largest <= PART, "{largest}");
    // A check reads every byte, and a text for display is cut.
    let whole = git.bytes(&["cat-file", "blob", &id]).await.unwrap();
    assert_eq!(whole.len(), size);
    let shown = git.run(&["cat-file", "blob", &id], false).await.unwrap();
    assert!(shown.ok);
    assert_eq!(shown.stdout.len(), MAX_OUTPUT);
}

#[tokio::test]
async fn a_break_stops_git_and_is_no_error() {
    let temp = tempfile::tempdir().unwrap();
    let (git, id) = blob_of(temp.path(), MAX_OUTPUT);
    let mut parts = 0;
    git.parts(&["cat-file", "blob", &id], &mut |_| {
        parts += 1;
        ControlFlow::Break(())
    })
    .await
    .unwrap();
    assert_eq!(parts, 1);
}

#[tokio::test]
async fn a_git_call_that_fails_says_why() {
    let temp = tempfile::tempdir().unwrap();
    let (git, _) = blob_of(temp.path(), 1);
    let why = git
        .parts(&["cat-file", "blob", "missing"], &mut |_| {
            ControlFlow::Continue(())
        })
        .await
        .unwrap_err();
    assert!(why.starts_with("git cat-file failed: "), "{why}");
}
