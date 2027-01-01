//! Tests of how much output of a git call the daemon keeps.

use std::ops::ControlFlow;
use std::path::Path;

use super::{Git, MAX_OUTPUT, PART};
use crate::projects::login::{Login, tests::One};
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

/// The head of the first HTTP request that a remote call of `git` sends.
async fn sent_head(login: impl Into<Login>, of: impl FnOnce(Git) -> Git) -> String {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let temp = tempfile::tempdir().unwrap();
    sh_git(temp.path(), &["init", "-q"]);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/git/app", listener.local_addr().unwrap());
    let git = of(Git::new(
        temp.path().to_path_buf(),
        temp.path().join(".git"),
        url.clone(),
        login,
        "mark",
    ));
    // The port closes at the answer, so no later request of git waits.
    let serve = async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.push(stream.read_u8().await.unwrap());
        }
        let answer = b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        stream.write_all(answer).await.unwrap();
        String::from_utf8(head).unwrap()
    };
    let args = ["ls-remote", &url];
    let call = git.run(&args, true);
    tokio::pin!(serve, call);
    // A git that never connects ends first. Its words then fail the test,
    // in place of a wait with no end.
    let head = tokio::select! {
        biased;
        head = &mut serve => head,
        called = &mut call => panic!("git sent no request: {called:?}"),
    };
    assert!(!call.await.unwrap().ok);
    head
}

/// zerg shows the branch of a coding session, so a push says its thread.
#[cfg(all(feature = "project-sprite", feature = "subthreads"))]
#[tokio::test]
async fn a_thread_with_its_own_sprite_names_itself_to_the_proxy() {
    let head = sent_head(String::from("token"), |git| git.of_seat(3)).await;
    assert!(head.contains("Authorization: Bearer token\r\n"), "{head}");
    assert!(head.contains("Zerg-Thread: 3\r\n"), "{head}");
    let head = sent_head(String::from("token"), |git| git).await;
    assert!(head.contains("Authorization: Bearer token\r\n"), "{head}");
    assert!(!head.contains("Zerg-Thread"), "{head}");
}

/// ADR `projects-with-your-own-account`: a git host gets the token of the
/// account as a basic password.
#[tokio::test]
async fn a_connected_account_signs_in_to_the_git_host() {
    let login = Login::Account {
        integration: String::from("github"),
        accounts: std::sync::Arc::new(One("gho_secret")),
        last: std::sync::Arc::default(),
    };
    let head = sent_head(login, |git| git).await;
    let sent = "Authorization: Basic eC1hY2Nlc3MtdG9rZW46Z2hvX3NlY3JldA==\r\n";
    assert!(head.contains(sent), "{head}");
}
