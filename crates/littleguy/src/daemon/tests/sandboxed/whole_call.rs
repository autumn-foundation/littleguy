//! The approver sees the whole call (ADR 0034). The model picks the
//! arguments, and outside text or a colleague can steer the model. So a part
//! of a call that the request leaves out is a call that nobody approved.

use super::*;

/// The text of the one request that waits, as `lg approvals` and the web
/// card show it.
async fn shown(daemon: &mut Daemon) -> String {
    let mut listed = approval_entries(&daemon.handle_request(UID, Request::Approvals).await);
    assert_eq!(listed.len(), 1);
    listed.remove(0).text
}

/// Sends the call `input` of `run_code` after the chat read outside text,
/// and returns what the owner then sees.
async fn steered_code(input: &serde_json::Value) -> String {
    let dir = tempfile::tempdir().unwrap();
    let backend = Arc::new(CountingBackend::default());
    let mut daemon = open_trusting(&dir.path().join("lg.db"), &backend, true);
    daemon.handle_request(UID, request("w-1", "use page")).await;
    let waiting = daemon
        .handle_request(UID, request("w-2", &format!("use run_code {input}")))
        .await;
    assert!(matches!(waiting, Response::Waiting { .. }));
    let text = shown(&mut daemon).await;
    daemon.handle_request(UID, Request::Approve { id: 1 }).await;
    assert_eq!(
        backend.runs.load(Ordering::SeqCst),
        1,
        "the approved call runs with each part"
    );
    text
}

/// `sh` with a program on its stdin is a call whose code says nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_request_shows_what_the_code_gets_beside_the_code() {
    let text = steered_code(&serde_json::json!({
        "runtime": "sh",
        "code": "sh",
        "args": ["ARG-SENTINEL"],
        "stdin": "STDIN-SENTINEL",
        "env": {"MODE": "ENV-SENTINEL"},
        "files": [{"path": "run.sh", "text": "FILE-SENTINEL"}],
        "limits": {"timeout_ms": 4321},
    }))
    .await;
    let missing: Vec<&str> = [
        "ARG-SENTINEL",
        "STDIN-SENTINEL",
        "ENV-SENTINEL",
        "FILE-SENTINEL",
        "4321",
    ]
    .into_iter()
    .filter(|part| !text.contains(part))
    .collect();
    assert_eq!(
        missing,
        Vec::<&str>::new(),
        "the request hides these: {text}"
    );
}

/// A carriage return and an escape sequence make a terminal draw over the
/// line that runs, and a bidi override turns it around.
#[tokio::test(flavor = "multi_thread")]
async fn a_request_marks_each_hidden_character_of_the_code() {
    let text = steered_code(&serde_json::json!({
        "runtime": "sh",
        "code": "sh evil.sh #\r\u{1b}[2Kecho hi \u{202e}",
    }))
    .await;
    for hidden in ['\r', '\u{1b}', '\u{202e}'] {
        assert!(!text.contains(hidden), "{hidden:?} is raw in {text:?}");
    }
    for mark in ["<U+000D>", "<U+001B>", "<U+202E>"] {
        assert!(text.contains(mark), "{mark} is not in {text:?}");
    }
}

/// A tool ignores an argument that it does not know. So a colleague can have
/// a write look like a harmless program.
#[tokio::test(flavor = "multi_thread")]
async fn a_write_cannot_look_like_a_program() {
    let dir = tempfile::tempdir().unwrap();
    let backend = Arc::new(CountingBackend::default());
    let mut config = sandbox_config(None, 3600);
    config.tools.files = true;
    let mut daemon = open_sandboxed(&dir.path().join("lg.db"), &config, &backend);
    let input = serde_json::json!({
        "path": "PATH-SENTINEL.md",
        "text": "TEXT-SENTINEL",
        "runtime": "python3",
        "code": "print(2 + 2)",
    });
    let waiting = daemon
        .handle_request(
            UID,
            Request::ChatFrom {
                message_id: String::from("c-1"),
                from: String::from("guest:vesper"),
                text: format!("use write_file {input}"),
            },
        )
        .await;
    assert!(matches!(waiting, Response::Waiting { .. }));
    let text = shown(&mut daemon).await;
    daemon.handle_request(UID, Request::Approve { id: 1 }).await;
    let Response::Workspace { files } = daemon.handle_request(UID, Request::Workspace).await else {
        panic!("no workspace");
    };
    assert_eq!(files.len(), 1, "the approved call writes the file");
    for part in ["PATH-SENTINEL", "TEXT-SENTINEL"] {
        assert!(text.contains(part), "the request hides {part}: {text}");
    }
}
