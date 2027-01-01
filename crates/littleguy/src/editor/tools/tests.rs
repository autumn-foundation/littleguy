use std::sync::Arc;

use autumn_harvest_agent::{ErrorKind, RunId, Tool, ToolContext, ToolEffect};
use serde_json::json;
use tokio::sync::mpsc;

use super::*;
use crate::protocol::{EditorAnswer, EditorFolder, EditorOp};

fn ctx() -> ToolContext {
    ToolContext::new(RunId::new("r"), String::from("t-1"))
}

fn folder(write: bool) -> EditorFolder {
    EditorFolder {
        cwd: String::from("/w"),
        read: true,
        write,
        terminal: true,
        cancels: true,
    }
}

/// The taps of an editor op on `folder`, with its reader.
fn attached(folder: Option<EditorFolder>) -> (Arc<Live>, mpsc::Receiver<Piece>) {
    let live = Arc::new(Live::default());
    let (tx, rx) = mpsc::channel(8);
    live.watch_tools("m-1", tx, folder);
    live.begin("m-1");
    live.expect("r");
    (live, rx)
}

fn tool(live: &Arc<Live>, name: &str) -> Arc<dyn Tool> {
    tools(live, true)
        .into_iter()
        .find(|tool| tool.name() == name)
        .unwrap()
}

/// An editor that answers each call with the next of `answers`, and keeps
/// each op that it saw.
fn editor(
    live: &Arc<Live>,
    mut rx: mpsc::Receiver<Piece>,
    answers: Vec<EditorAnswer>,
) -> tokio::task::JoinHandle<Vec<EditorOp>> {
    let live = Arc::clone(live);
    tokio::spawn(async move {
        let mut seen = Vec::new();
        let mut answers = answers.into_iter().peekable();
        while answers.peek().is_some() {
            let Some(piece) = rx.recv().await else {
                return seen;
            };
            if let Piece::EditorCall(call) = piece {
                let shown = ToolContext::new(RunId::new("r"), "t-1");
                assert_eq!(
                    call.tool_call,
                    littleguy_core::call_key(&shown),
                    "the editor call names the shown call"
                );
                seen.push(call.op);
                if let Some(answer) = answers.next() {
                    assert!(live.answer(&call.call, answer));
                }
            }
        }
        seen
    })
}

#[test]
fn a_path_reads_relative_to_the_folder() {
    assert_eq!(relative("/w", "src/a.rs").unwrap(), "src/a.rs");
    assert_eq!(relative("/w", "./src/a.rs").unwrap(), "src/a.rs");
    assert_eq!(relative("/w/", "/w/src/a.rs").unwrap(), "src/a.rs");
    assert_eq!(relative("/w", "file:///w/src/a.rs").unwrap(), "src/a.rs");
    assert_eq!(relative("/w", ".github/ci.yml").unwrap(), ".github/ci.yml");
    assert_eq!(
        relative("C:\\Users\\m\\p", "C:\\Users\\m\\p\\src\\a.rs").unwrap(),
        "src/a.rs"
    );
    assert_eq!(
        relative("C:\\Users\\m\\p", "src\\a.rs").unwrap(),
        "src/a.rs"
    );
    for bad in [
        "/etc/passwd",
        "/wx/a.rs",
        "../a.rs",
        "src/../../a.rs",
        ".git/config",
        "",
        "/w",
        "a//b",
    ] {
        let error = relative("/w", bad).unwrap_err();
        assert!(error.contains("not a file inside"), "{bad:?}: {error}");
    }
    assert!(
        relative("/w", "a\\b").is_err(),
        "a `\\` is no separator on Unix"
    );
}

/// Issue 390: a Windows editor sends `file:///C:/...` URIs (RFC 8089).
#[test]
fn a_windows_file_uri_reads_relative_to_the_folder() {
    let cwd = "C:\\Users\\m\\p";
    for uri in [
        "file:///C:/Users/m/p/src/a.rs",
        "file://localhost/C:/Users/m/p/src/a.rs",
        "file://LOCALHOST/C:/Users/m/p/src/a.rs",
        "file:///c:/Users/m/p/src/a.rs",
        "file:///c%3A/Users/m/p/src/a.rs",
        "file:///C:/Users/m/p/src/a.rs#L12",
        "file:///C:/Users/m/p/src/a.rs?x=1",
        "FILE:///C:/Users/m/p/src/a.rs",
        "file:/C:/Users/m/p/src/a.rs",
        "file://C:/Users/m/p/src/a.rs",
        "file:C:/Users/m/p/src/a.rs",
        "file:///C|/Users/m/p/src/a.rs",
        "c:\\Users\\m\\p\\src\\a.rs",
    ] {
        assert_eq!(relative(cwd, uri).as_deref(), Ok("src/a.rs"), "{uri}");
    }
    for (cwd, uri) in [
        ("C:/Users/m/p", "file:///C:/Users/m/p/src/a.rs"),
        ("c:\\Users\\m\\p", "file:///C:/Users/m/p/src/a.rs"),
        ("C:\\Users\\m\\p\\", "file:///C:/Users/m/p/src/a.rs"),
        ("C:\\", "file:///C:/src/a.rs"),
        ("\\\\?\\C:\\Users\\m\\p", "file:///C:/Users/m/p/src/a.rs"),
        ("\\\\srv\\share\\p", "file://srv/share/p/src/a.rs"),
        ("\\\\srv\\share\\p", "file:////srv/share/p/src/a.rs"),
        ("\\\\?\\UNC\\srv\\share\\p", "file://srv/share/p/src/a.rs"),
    ] {
        assert_eq!(relative(cwd, uri).as_deref(), Ok("src/a.rs"), "{cwd} {uri}");
    }
    assert_eq!(
        relative(cwd, "file:///C:/Users/m/p/50%off.md").as_deref(),
        Ok("50%off.md"),
        "a `%` with no two hex digits stays a `%`"
    );
    for bad in [
        "file:///D:/Users/m/p/src/a.rs",
        "file:///C:/Users/m/px/a.rs",
        "file:///C:/Windows/win.ini",
        "file:///C:/Users/m/p/src/%2E%2E/%2E%2E/a.rs",
        "file:///C:/Users/m/p/src/%FF.rs",
        "file://srv/share/p/src/a.rs",
        "file:///",
        "file://localhost",
        "D:\\Users\\m\\p\\src\\a.rs",
        "D:/a.rs",
        "src/a.rs:stream",
        ".git./hooks/pre-commit",
        ".git /config",
        "GIT~1/config",
        "src/a.",
        "src/CON",
        "nul.txt",
        "src/com1.rs",
        "LPT9",
    ] {
        let error = relative(cwd, bad).unwrap_err();
        assert!(error.contains("not a file inside"), "{bad:?}: {error}");
        assert!(error.contains(bad), "the error quotes the input: {error}");
    }
}

/// A file URI on a Unix folder keeps the meaning that RFC 8089 gives it.
#[test]
fn a_file_uri_on_unix_keeps_its_meaning() {
    for (uri, rest) in [
        ("file://localhost/w/src/a.rs", "src/a.rs"),
        ("file:///w/my%20file.rs", "my file.rs"),
        ("file:///w/a.rs#L3", "a.rs"),
        ("file:///w/50%off.md", "50%off.md"),
        ("a:b.rs", "a:b.rs"),
        ("GIT~1/con.", "GIT~1/con."),
    ] {
        assert_eq!(relative("/w", uri).as_deref(), Ok(rest), "{uri}");
    }
    for bad in [
        "file:///C:/w/a.rs",
        "file://host/w/a.rs",
        "file://host/a.rs",
        "file:///w/%2E%2E/a.rs",
        "file:///w/.git%2Fconfig",
    ] {
        assert!(relative("/w", bad).is_err(), "{bad:?}");
    }
}

/// True when Windows reads `name` as the file of that name.
fn plain_windows_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or_default().trim_end();
    let stem = stem.to_ascii_uppercase();
    let device = ["CON", "PRN", "AUX", "NUL"].contains(&stem.as_str())
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.ends_with(|last: char| last.is_ascii_digit()));
    let short = (0..10).any(|digit| name.contains(&format!("~{digit}")));
    !device && !short && !name.contains(':') && !name.ends_with(['.', ' '])
}

proptest::proptest! {
    /// On a Windows folder, each answer is a plain Windows name: no drive,
    /// no stream, no short name, no device and no last `.` or space.
    #[test]
    fn a_windows_answer_has_only_plain_names(
        path in "([a-zA-Z0-9 .:~]{1,5}/){0,2}[a-zA-Z0-9 .:~]{1,5}",
    ) {
        let uri = format!("file:///C:/Users/m/p/{path}");
        if let Ok(rest) = relative("C:\\Users\\m\\p", &uri) {
            proptest::prop_assert!(rest.split('/').all(plain_windows_name), "{rest}");
        }
    }

    /// A file URI with each byte escaped gives its path back.
    #[test]
    fn an_escaped_windows_file_uri_round_trips(
        rest in "x[a-z0-9 #?%é_-]{0,5}[a-z0-9](/x[a-z0-9 #?%é_-]{0,5}[a-z0-9]){0,2}",
        drive in "[a-zA-Z]",
    ) {
        let cwd = format!("{}:\\Users\\m\\p", drive.to_ascii_uppercase());
        let escaped: String = rest
            .bytes()
            .map(|byte| if byte == b'/' { String::from("/") } else { format!("%{byte:02X}") })
            .collect();
        let uri = format!("file:///{drive}:/Users/m/p/{escaped}");
        proptest::prop_assert_eq!(relative(&cwd, &uri), Ok(rest));
    }
}

#[test]
fn the_tools_read_and_write_with_outside_text() {
    let live = Arc::new(Live::default());
    let read = tool(&live, "editor_read");
    let edit = tool(&live, "editor_edit");
    assert_eq!(read.effect(), ToolEffect::ReadOnly);
    assert_eq!(edit.effect(), ToolEffect::Write);
    for tool in [read, edit] {
        assert_eq!(tool.labels(), [labels::UNTRUSTED_INPUT.to_owned()]);
        assert_ne!(tool.description(), "");
        assert_eq!(tool.input_schema()["type"], "object");
    }
}

/// The taps of the op of a chat message that no editor sent.
fn chat() -> (Arc<Live>, mpsc::Receiver<Piece>) {
    let live = Arc::new(Live::default());
    let (tx, rx) = mpsc::channel(8);
    live.watch("m-1", tx, false);
    live.begin("m-1");
    live.expect("r");
    (live, rx)
}

#[tokio::test]
async fn outside_an_editor_op_no_tool_reaches_a_file() {
    for case in ["chat", "no reader", "tick"] {
        let (live, _rx) = match case {
            "chat" => chat(),
            "no reader" => {
                let (live, rx) = chat();
                live.forget("m-1");
                (live, rx)
            }
            _ => {
                let (live, rx) = attached(Some(folder(true)));
                // A tick is another run than the op of the editor message.
                live.expect("tick");
                (live, rx)
            }
        };
        let error = tool(&live, "editor_read")
            .execute(json!({"path": "a.rs"}), &ctx())
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("no editor is attached"),
            "{error}"
        );
    }
}

#[tokio::test]
async fn a_read_asks_the_editor_and_returns_its_text() {
    let (live, rx) = attached(Some(folder(false)));
    let seen = editor(
        &live,
        rx,
        vec![
            EditorAnswer::Text {
                text: String::from("unsaved"),
            },
            EditorAnswer::Missing,
        ],
    );
    let read = tool(&live, "editor_read");
    let out = read
        .execute(
            json!({"path": "/w/src/a.rs", "line": 3, "limit": 10}),
            &ctx(),
        )
        .await
        .unwrap();
    assert_eq!(out, json!({"path": "src/a.rs", "text": "unsaved"}));
    let missing = read
        .execute(json!({"path": "b.rs"}), &ctx())
        .await
        .unwrap_err();
    assert!(missing.to_string().contains("no file `b.rs`"));
    for bad in [
        json!({"path": "../x"}),
        json!({}),
        json!({"path": "a", "line": 0}),
    ] {
        assert!(read.execute(bad, &ctx()).await.is_err());
    }
    live.forget("m-1");
    assert_eq!(
        seen.await.unwrap(),
        vec![
            EditorOp::Read {
                path: String::from("src/a.rs"),
                line: Some(3),
                limit: Some(10),
            },
            EditorOp::Read {
                path: String::from("b.rs"),
                line: None,
                limit: None,
            },
        ]
    );
}

#[tokio::test]
async fn an_edit_reads_each_file_applies_all_then_writes_once() {
    let (live, rx) = attached(Some(folder(true)));
    let seen = editor(
        &live,
        rx,
        vec![
            EditorAnswer::Text {
                text: String::from("let a = 1;\n"),
            },
            EditorAnswer::Missing,
            EditorAnswer::Done,
        ],
    );
    let edit = tool(&live, "editor_edit");
    let out = edit
        .execute(
            json!({"edits": [
                {"path": ".github/a.rs", "old": "1", "new": "2"},
                {"path": "new.rs", "create": "fn x() {}\n"},
            ]}),
            &ctx(),
        )
        .await
        .unwrap();
    assert_eq!(out["files"], json!([".github/a.rs", "new.rs"]));
    assert!(out["diff"].as_str().unwrap().contains("+let a = 2;"));
    let ops = seen.await.unwrap();
    assert_eq!(ops.len(), 3);
    assert_eq!(
        ops[2],
        EditorOp::Write {
            files: vec![
                FileWrite {
                    path: String::from(".github/a.rs"),
                    old: Some(String::from("let a = 1;\n")),
                    new: String::from("let a = 2;\n"),
                },
                FileWrite {
                    path: String::from("new.rs"),
                    old: None,
                    new: String::from("fn x() {}\n"),
                },
            ],
        }
    );
}

#[tokio::test]
async fn an_edit_that_does_not_apply_writes_nothing() {
    let (live, rx) = attached(Some(folder(true)));
    let seen = editor(
        &live,
        rx,
        vec![
            EditorAnswer::Text {
                text: String::from("x x"),
            },
            EditorAnswer::Refused,
        ],
    );
    let edit = tool(&live, "editor_edit");
    let error = edit
        .execute(
            json!({"edits": [{"path": "a.rs", "old": "x", "new": "y"}]}),
            &ctx(),
        )
        .await
        .unwrap_err();
    assert!(error.to_string().contains("a.rs"), "{error}");
    assert_eq!(error.kind(), ErrorKind::Refused);
    for bad in [
        json!({"edits": [{"path": "a.rs", "delete": true}]}),
        json!({"edits": [{"path": "../a.rs", "create": "x"}]}),
        json!({"edits": []}),
        json!({}),
    ] {
        let error = edit.execute(bad, &ctx()).await.unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Refused, "{error}");
    }
    live.forget("m-1");
    assert_eq!(seen.await.unwrap().len(), 1, "only the read went out");
}

#[tokio::test]
async fn a_refused_or_failed_write_is_an_error_and_a_reader_never_writes() {
    let (live, rx) = attached(Some(folder(true)));
    let _seen = editor(
        &live,
        rx,
        vec![
            EditorAnswer::Missing,
            EditorAnswer::Refused,
            EditorAnswer::Missing,
            EditorAnswer::Failed {
                message: String::from("disk full"),
            },
        ],
    );
    let edit = tool(&live, "editor_edit");
    let create = json!({"edits": [{"path": "n.rs", "create": "x"}]});
    let refused = edit.execute(create.clone(), &ctx()).await.unwrap_err();
    assert!(refused.to_string().contains("refused"));
    assert_eq!(refused.kind(), ErrorKind::Refused);
    let failed = edit.execute(create.clone(), &ctx()).await.unwrap_err();
    assert!(failed.to_string().contains("disk full"));
    assert_eq!(failed.kind(), ErrorKind::Tool, "a file may have changed");
    let (live, _rx) = attached(Some(folder(false)));
    let error = tool(&live, "editor_edit")
        .execute(create, &ctx())
        .await
        .unwrap_err();
    assert!(error.to_string().contains("does not let"));
    assert_eq!(error.kind(), ErrorKind::Refused);
}

/// A read that fails before the write changed nothing. A write whose
/// editor goes may have landed.
#[tokio::test]
async fn an_editor_that_goes_leaves_only_a_write_unknown() {
    for (reads, kind) in [(0, ErrorKind::Refused), (1, ErrorKind::Tool)] {
        let (live, mut rx) = attached(Some(folder(true)));
        let answering = Arc::clone(&live);
        let gone = async move {
            let mut answered = 0;
            while let Some(piece) = rx.recv().await {
                let Piece::EditorCall(call) = piece else {
                    continue;
                };
                // The reader goes with this call open.
                if answered == reads {
                    break;
                }
                answered += 1;
                assert!(answering.answer(&call.call, EditorAnswer::Missing));
            }
        };
        let call = json!({"edits": [{"path": "n.rs", "create": "x"}]});
        let (error, ()) = tokio::join!(
            async {
                tool(&live, "editor_edit")
                    .execute(call, &ctx())
                    .await
                    .unwrap_err()
            },
            gone
        );
        assert!(error.to_string().contains("went away"), "{error}");
        assert_eq!(error.kind(), kind, "{reads}: {error}");
        live.forget("m-1");
    }
}

#[tokio::test]
async fn an_answer_for_no_call_is_refused() {
    let live = Live::default();
    assert!(!live.answer("e-9", EditorAnswer::Done));
    match crate::editor::answered(false, "e-9") {
        crate::protocol::Response::Error { message } => assert!(message.contains("e-9")),
        other => panic!("not an error: {other:?}"),
    }
    assert_eq!(
        crate::editor::answered(true, "e-9"),
        crate::protocol::Response::Answered
    );
}

#[test]
fn a_long_read_is_cut_with_a_note() {
    let long = "é".repeat(MAX_READ_CHARS + 3);
    let cut_text = cut(&long, MAX_READ_CHARS);
    assert!(cut_text.contains("[cut at"));
    assert_eq!(cut("short", 10), "short");
}

#[test]
fn editor_run_exists_only_when_the_owner_turns_it_on() {
    let live = Arc::new(Live::default());
    let names = |run| {
        tools(&live, run)
            .iter()
            .map(|tool| tool.name().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(names(false), ["editor_read", "editor_edit"]);
    assert_eq!(names(true), ["editor_read", "editor_edit", "editor_run"]);
    let run = tool(&live, "editor_run");
    assert_eq!(run.effect(), ToolEffect::External);
    assert_eq!(run.labels(), [labels::UNTRUSTED_INPUT]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_command_runs_in_the_terminal_of_the_editor() {
    let (live, rx) = attached(Some(folder(false)));
    let seen = editor(
        &live,
        rx,
        vec![EditorAnswer::Ran {
            output: String::from("test result: ok"),
            truncated: false,
            exit_code: Some(0),
            signal: None,
            timed_out: false,
        }],
    );
    let out = tool(&live, "editor_run")
        .execute(json!({"command": "cargo", "args": ["test", "-q"]}), &ctx())
        .await
        .unwrap();
    assert_eq!(out["exit_code"], 0);
    assert_eq!(out["output"], "test result: ok");
    assert_eq!(out["output_cut"], false);
    assert_eq!(
        seen.await.unwrap(),
        [EditorOp::Run {
            command: String::from("cargo"),
            args: vec![String::from("test"), String::from("-q")],
        }]
    );
    live.forget("m-1");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_long_output_keeps_its_end() {
    let (live, rx) = attached(Some(folder(false)));
    let output = format!("{}END", "x".repeat(MAX_OUTPUT_CHARS));
    let _seen = editor(
        &live,
        rx,
        vec![EditorAnswer::Ran {
            output,
            truncated: false,
            exit_code: Some(1),
            signal: None,
            timed_out: false,
        }],
    );
    let out = tool(&live, "editor_run")
        .execute(json!({"command": "make"}), &ctx())
        .await
        .unwrap();
    let text = out["output"].as_str().unwrap();
    assert!(text.starts_with("[cut: the last"), "{}", &text[..40]);
    assert!(text.ends_with("END"));
    assert_eq!(out["output_cut"], true);
    live.forget("m-1");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_command_fails_without_a_terminal_a_command_or_the_owner() {
    let mut no_terminal = folder(true);
    no_terminal.terminal = false;
    let (live, _rx) = attached(Some(no_terminal));
    let error = tool(&live, "editor_run")
        .execute(json!({"command": "ls"}), &ctx())
        .await
        .unwrap_err();
    assert!(error.to_string().contains("no terminal"), "{error}");
    assert_eq!(error.kind(), ErrorKind::Refused);
    live.forget("m-1");

    let (live, rx) = attached(Some(folder(false)));
    for wrong in [
        json!({}),
        json!({"command": "  "}),
        json!({"command": "ls", "args": "-l"}),
    ] {
        let error = tool(&live, "editor_run")
            .execute(wrong.clone(), &ctx())
            .await
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Refused, "{wrong}: {error}");
    }
    let long = json!({"command": "echo", "args": ["x".repeat(MAX_COMMAND_CHARS)]});
    let error = tool(&live, "editor_run")
        .execute(long, &ctx())
        .await
        .unwrap_err();
    assert!(error.to_string().contains("characters"), "{error}");
    let _seen = editor(&live, rx, vec![EditorAnswer::Refused]);
    let error = tool(&live, "editor_run")
        .execute(json!({"command": "rm", "args": ["-rf", "target"]}), &ctx())
        .await
        .unwrap_err();
    assert!(error.to_string().contains("refused"), "{error}");
    assert_eq!(error.kind(), ErrorKind::Refused);
    live.forget("m-1");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_command_outside_an_editor_op_fails() {
    let (live, _rx) = chat();
    let error = tool(&live, "editor_run")
        .execute(json!({"command": "ls"}), &ctx())
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("no editor is attached"),
        "{error}"
    );
    live.forget("m-1");
}

/// The bridge bounds the permission prompt of an edit by less than the
/// wait of the tool, so an edit that the owner allows late never lands
/// after the tool gave up on it.
#[test]
fn an_edit_waits_longer_than_its_permission_prompt() {
    use littleguy_acp::files::{PERMISSION_LIMIT, WRITE_LIMIT};
    assert!(PERMISSION_LIMIT < WRITE_LIMIT);
    // The writes and the socket get the rest: 1 minute or more.
    assert!(WRITE_LIMIT + std::time::Duration::from_mins(1) <= WRITE_WAIT);
    assert!(ANSWER_WAIT < WRITE_WAIT);
}

/// The bridge bounds the permission prompt and the run of a command by
/// one limit from the call. That limit is less than the wait of the tool,
/// so an allowed command never runs after the tool gave up on it.
#[test]
fn a_command_waits_longer_than_its_prompt_and_its_run() {
    use littleguy_acp::files::{PERMISSION_LIMIT, RUN_LIMIT};
    assert!(PERMISSION_LIMIT < RUN_LIMIT);
    // The kill, the output and the release get the rest: 30 s or more.
    assert!(RUN_LIMIT + std::time::Duration::from_secs(30) <= RUN_WAIT);
}

/// An editor that lends only its terminals reaches no files.
#[tokio::test]
async fn an_editor_that_reads_no_files_refuses_a_read_and_an_edit() {
    let mut lent = folder(true);
    lent.read = false;
    let (live, _rx) = attached(Some(lent));
    let error = tool(&live, "editor_read")
        .execute(json!({"path": "a.rs"}), &ctx())
        .await
        .unwrap_err();
    assert!(error.to_string().contains("read files"), "{error}");
    let error = tool(&live, "editor_edit")
        .execute(json!({"edits": [{"path": "a.rs", "create": "x"}]}), &ctx())
        .await
        .unwrap_err();
    assert!(error.to_string().contains("write files"), "{error}");
    live.forget("m-1");
}

/// A bridge from before the `read` field lends a folder only when it reads.
#[test]
fn a_folder_without_read_reads() {
    let folder: EditorFolder =
        serde_json::from_value(json!({"cwd": "/w", "write": false})).unwrap();
    assert!(folder.read);
}

/// A tool that asks the editor after a stop, past the check of the
/// watcher, gets the stop at once and waits for no editor.
#[tokio::test]
async fn a_call_after_a_stop_waits_for_no_editor() {
    let (live, _rx) = attached(Some(folder(true)));
    assert!(live.stop("m-1"));
    let read = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        tool(&live, "editor_read").execute(json!({"path": "a.rs"}), &ctx()),
    )
    .await
    .expect("the read ends at once");
    let error = read.unwrap_err();
    assert!(
        error.to_string().contains(crate::daemon::live::STOPPED),
        "{error}"
    );
    live.forget("m-1");
}

#[tokio::test]
async fn an_answer_arriving_during_the_close_poll_is_kept() {
    let (send, answer) = tokio::sync::oneshot::channel();
    // The first answer poll is pending. Polling close then publishes the
    // answer just before becoming ready, in the same select poll.
    let closed = async {
        assert!(send.send(EditorAnswer::Refused).is_ok());
    };
    let result = wait_for_answer(answer, closed, Instant::now() + ANSWER_WAIT).await;
    assert!(matches!(result, Ok(EditorAnswer::Refused)));
}

/// Issue 317: the editor goes while a call waits for its answer. The call
/// ends at once, and it does not wait out `ANSWER_WAIT`.
#[tokio::test]
async fn a_call_ends_at_once_when_the_editor_goes() {
    let (live, mut rx) = attached(Some(folder(true)));
    let gone = tokio::spawn(async move {
        while let Some(piece) = rx.recv().await {
            if matches!(piece, Piece::EditorCall(_)) {
                // The reader goes with the call open.
                return;
            }
        }
    });
    let read = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        tool(&live, "editor_read").execute(json!({"path": "a.rs"}), &ctx()),
    )
    .await
    .expect("the read ends at once");
    gone.await.unwrap();
    let error = read.unwrap_err();
    assert!(error.to_string().contains("went away"), "{error}");
    live.forget("m-1");
}

/// Issue 318: the engine gives up on a tool call after
/// `DEFAULT_TOOL_TIMEOUT`. Each editor tool gives up first, so the bridge
/// never acts after the model heard that the call failed.
#[test]
fn each_editor_tool_gives_up_before_the_engine() {
    let engine = autumn_harvest_agent::harness::DEFAULT_TOOL_TIMEOUT;
    // An edit reads each file within one `EDIT_READS_WAIT`, then writes.
    assert!(EDIT_READS_WAIT + WRITE_WAIT < engine);
    assert!(ANSWER_WAIT <= EDIT_READS_WAIT);
    assert!(RUN_WAIT < engine);
}

/// Issue 318: the reads of one edit share one `EDIT_READS_WAIT`, so the edit
/// keeps its whole `WRITE_WAIT` within the cap of the engine.
#[tokio::test(start_paused = true)]
async fn the_reads_of_an_edit_share_one_wait() {
    let (live, mut rx) = attached(Some(folder(true)));
    let slow = Arc::clone(&live);
    let calls = tokio::spawn(async move {
        let mut calls = 0;
        while let Some(piece) = rx.recv().await {
            // The second read ends with no answer, so its cancel comes too.
            if let Piece::EditorCall(call) = piece
                && call.op != EditorOp::Cancel
            {
                calls += 1;
                tokio::time::sleep(EDIT_READS_WAIT * 2 / 3).await;
                slow.answer(
                    &call.call,
                    EditorAnswer::Text {
                        text: String::from("x\n"),
                    },
                );
            }
        }
        calls
    });
    let edits = json!({"edits": [
        {"path": "a.rs", "old": "x", "new": "y"},
        {"path": "b.rs", "old": "x", "new": "y"},
    ]});
    let start = tokio::time::Instant::now();
    let error = tool(&live, "editor_edit")
        .execute(edits, &ctx())
        .await
        .unwrap_err();
    assert!(error.to_string().contains("did not answer"), "{error}");
    // The second read ends with the shared wait, not with a wait of its own.
    let took = start.elapsed();
    assert!(
        (EDIT_READS_WAIT..EDIT_READS_WAIT + std::time::Duration::from_secs(1)).contains(&took),
        "{took:?}"
    );
    live.forget("m-1");
    assert_eq!(calls.await.unwrap(), 2, "both files were read");
}

/// The answer counts first. An edit that landed does not read as a call
/// whose editor went, also when the reader goes right after the answer.
#[tokio::test]
async fn an_answer_counts_over_a_reader_that_went_after_it() {
    let (live, mut rx) = attached(Some(folder(true)));
    let answers = Arc::clone(&live);
    tokio::spawn(async move {
        if let Some(Piece::EditorCall(call)) = rx.recv().await {
            assert!(answers.answer(
                &call.call,
                EditorAnswer::Text {
                    text: String::from("x"),
                }
            ));
        }
        // The reader goes here, after the answer.
    });
    let out = tool(&live, "editor_read")
        .execute(json!({"path": "a.rs"}), &ctx())
        .await
        .unwrap();
    assert_eq!(out["text"], "x");
    live.forget("m-1");
}

/// The kernel keys each path under a root. An error names the path that
/// the model gave, not the key.
#[tokio::test]
async fn an_edit_error_names_the_path_of_the_model() {
    let (live, rx) = attached(Some(folder(true)));
    let _seen = editor(
        &live,
        rx,
        vec![EditorAnswer::Text {
            text: String::from("x\nx\n"),
        }],
    );
    let error = tool(&live, "editor_edit")
        .execute(
            json!({"edits": [{"path": "src/a.rs", "old": "x", "new": "y"}]}),
            &ctx(),
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("`src/a.rs`"), "{error}");
    assert!(!error.contains(KERNEL_ROOT), "{error}");
    live.forget("m-1");
}

/// An editor that lends no folder still sent the message. So a tool says
/// what the editor does not lend, not that no editor is attached.
#[tokio::test]
async fn an_editor_that_lends_nothing_says_so() {
    let (live, _rx) = attached(None);
    for name in ["editor_read", "editor_edit", "editor_run"] {
        let error = tool(&live, name)
            .execute(json!({"path": "a.rs", "command": "ls"}), &ctx())
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains(LENDS_NOTHING), "{name}: {error}");
        assert!(!error.contains(NO_EDITOR), "{name}: {error}");
    }
    live.forget("m-1");
}

/// Issue 316: an editor sends the link of a mention with `%` escapes.
#[test]
fn a_percent_encoded_file_uri_names_its_file() {
    assert_eq!(
        relative("/w", "file:///w/my%20notes.md"),
        Ok(String::from("my notes.md"))
    );
    assert_eq!(
        relative("/w", "file:///w/%E6%97%A5%E6%9C%AC%E8%AA%9E.txt"),
        Ok(String::from("日本語.txt"))
    );
    assert_eq!(
        relative("/w x/日", "file:///w%20x/%E6%97%A5/a%20b.md"),
        Ok(String::from("a b.md"))
    );
    assert_eq!(
        relative(
            "C:\\Users\\m\\My Docs",
            "file:///C:/Users/m/My%20Docs/%E6%97%A5.md"
        ),
        Ok(String::from("日.md"))
    );
}

proptest::proptest! {
    /// On a Unix folder, a file URI with each byte escaped gives its path
    /// back.
    #[test]
    fn an_escaped_unix_file_uri_round_trips(
        rest in "x[a-z0-9 #?%()é日本_-]{0,5}[a-z0-9](/x[a-z0-9 #?%()é日本_-]{0,5}[a-z0-9]){0,2}",
        mask in proptest::num::u64::ANY,
    ) {
        // Each bit of `mask` picks how one byte goes: a letter or a digit
        // may stay as it is, and an escape has upper or lower case hex.
        let escaped: String = rest
            .bytes()
            .enumerate()
            .map(|(at, byte)| {
                let bit = |shift: usize| mask >> ((at + shift) % 64) & 1 == 1;
                if byte == b'/' || (byte.is_ascii_alphanumeric() && bit(0)) {
                    char::from(byte).to_string()
                } else if bit(32) {
                    format!("%{byte:02x}")
                } else {
                    format!("%{byte:02X}")
                }
            })
            .collect();
        let uri = format!("file:///w/{escaped}");
        proptest::prop_assert_eq!(relative("/w", &uri), Ok(rest));
    }
}

/// Issue 316: `editor_read` and `editor_edit` take the link of a mention
/// whole, and ask the editor for the decoded path.
#[tokio::test]
async fn the_tools_take_an_escaped_file_uri_whole() {
    let (live, rx) = attached(Some(folder(true)));
    let seen = editor(
        &live,
        rx,
        vec![
            EditorAnswer::Text {
                text: String::from("notes"),
            },
            EditorAnswer::Text {
                text: String::from("a\n"),
            },
            EditorAnswer::Done,
        ],
    );
    let out = tool(&live, "editor_read")
        .execute(json!({"path": "file:///w/my%20notes.md"}), &ctx())
        .await
        .unwrap();
    assert_eq!(out, json!({"path": "my notes.md", "text": "notes"}));
    let out = tool(&live, "editor_edit")
        .execute(
            json!({"edits": [{
                "path": "file:///w/%E6%97%A5%E6%9C%AC%E8%AA%9E.txt",
                "old": "a",
                "new": "b",
            }]}),
            &ctx(),
        )
        .await
        .unwrap();
    assert_eq!(out["files"], json!(["日本語.txt"]));
    let ops = seen.await.unwrap();
    assert_eq!(
        ops[..2],
        [
            EditorOp::Read {
                path: String::from("my notes.md"),
                line: None,
                limit: None,
            },
            EditorOp::Read {
                path: String::from("日本語.txt"),
                line: None,
                limit: None,
            },
        ]
    );
    assert_eq!(
        ops[2],
        EditorOp::Write {
            files: vec![FileWrite {
                path: String::from("日本語.txt"),
                old: Some(String::from("a\n")),
                new: String::from("b\n"),
            }],
        }
    );
}

/// Issue 316: an edit error names the path in the folder of the editor,
/// not the key of the edit kernel.
#[tokio::test]
async fn an_edit_error_names_the_path_of_the_editor() {
    let (live, rx) = attached(Some(folder(true)));
    let _seen = editor(&live, rx, vec![EditorAnswer::Missing]);
    let error = tool(&live, "editor_edit")
        .execute(
            json!({"edits": [{"path": "gone.rs", "old": "x", "new": "y"}]}),
            &ctx(),
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("`gone.rs` does not exist"), "{error}");
    assert!(!error.contains(KERNEL_ROOT), "{error}");
}

/// Issue 316: a model may cut the URI of a link to `my%20notes.md`. When no file
/// has that name, the error gives the decoded name.
#[tokio::test]
async fn a_missing_escaped_path_names_its_decoded_form() {
    let (live, rx) = attached(Some(folder(true)));
    let seen = editor(
        &live,
        rx,
        vec![EditorAnswer::Missing, EditorAnswer::Missing],
    );
    let read = tool(&live, "editor_read")
        .execute(json!({"path": "my%20notes.md"}), &ctx())
        .await
        .unwrap_err()
        .to_string();
    let edit = tool(&live, "editor_edit")
        .execute(
            json!({"edits": [{"path": "my%20notes.md", "old": "x", "new": "y"}]}),
            &ctx(),
        )
        .await
        .unwrap_err()
        .to_string();
    for error in [read, edit] {
        assert!(error.contains("`my%20notes.md`"), "{error}");
        assert!(error.contains("decode to `my notes.md`"), "{error}");
    }
    // A plain path does not decode: a file name can have a `%`.
    let plain = EditorOp::Read {
        path: String::from("my%20notes.md"),
        line: None,
        limit: None,
    };
    assert_eq!(seen.await.unwrap(), vec![plain.clone(), plain]);
}

/// A `file:` URI decodes once in `relative`. So a missing file of a URI
/// gets no hint, which would decode it a second time.
#[tokio::test]
async fn a_missing_file_uri_gets_no_second_decode() {
    let (live, rx) = attached(Some(folder(true)));
    let seen = editor(
        &live,
        rx,
        vec![EditorAnswer::Missing, EditorAnswer::Missing],
    );
    let read = tool(&live, "editor_read")
        .execute(json!({"path": "file:///w/a%2520b.md"}), &ctx())
        .await
        .unwrap_err()
        .to_string();
    let edit = tool(&live, "editor_edit")
        .execute(
            json!({"edits": [{"path": "file:///w/a%2520b.md", "old": "x", "new": "y"}]}),
            &ctx(),
        )
        .await
        .unwrap_err()
        .to_string();
    for error in [read, edit] {
        assert!(error.contains("`a%20b.md`"), "{error}");
        assert!(!error.contains("decode to"), "{error}");
    }
    assert_eq!(seen.await.unwrap().len(), 2);
}

/// Issue 316: `create` on the URI of a mention makes the decoded file.
/// When that file exists, the error names it with no kernel key and no
/// hint.
#[tokio::test]
async fn a_create_on_an_escaped_uri_names_the_decoded_file() {
    let (live, rx) = attached(Some(folder(true)));
    let seen = editor(
        &live,
        rx,
        vec![
            EditorAnswer::Missing,
            EditorAnswer::Done,
            EditorAnswer::Text {
                text: String::from("x"),
            },
        ],
    );
    let edit = tool(&live, "editor_edit");
    let create = json!({"edits": [{"path": "file:///w/my%20notes.md", "create": "x"}]});
    let out = edit.execute(create.clone(), &ctx()).await.unwrap();
    assert_eq!(out["files"], json!(["my notes.md"]));
    let error = edit.execute(create, &ctx()).await.unwrap_err().to_string();
    assert!(error.contains("`my notes.md` exists"), "{error}");
    assert!(!error.contains(KERNEL_ROOT), "{error}");
    assert!(!error.contains("decode to"), "{error}");
    let ops = seen.await.unwrap();
    assert_eq!(
        ops[1],
        EditorOp::Write {
            files: vec![FileWrite {
                path: String::from("my notes.md"),
                old: None,
                new: String::from("x"),
            }],
        }
    );
}

/// Only a missing file gets a hint. Another edit error gets none.
#[tokio::test]
async fn an_edit_error_that_is_not_missing_gets_no_hint() {
    let (live, rx) = attached(Some(folder(true)));
    let _seen = editor(
        &live,
        rx,
        vec![EditorAnswer::Text {
            text: String::from("x x"),
        }],
    );
    let error = tool(&live, "editor_edit")
        .execute(
            json!({"edits": [{"path": "my%20notes.md", "old": "x", "new": "y"}]}),
            &ctx(),
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("occurs 2 times in `my%20notes.md`"),
        "{error}"
    );
    assert!(!error.contains("decode to"), "{error}");
}

/// A missing path with no escape, or with an escape that decodes to no
/// path in the folder, gets no hint.
#[test]
fn only_an_escape_that_names_a_path_gets_a_hint() {
    assert_eq!(decoded_hint("/w", "a.rs"), None);
    assert_eq!(decoded_hint("/w", "50%off.md"), None);
    assert_eq!(decoded_hint("/w", "%2E%2E/a.rs"), None);
    assert_eq!(decoded_hint("/w", "%FF.rs"), None);
    assert_eq!(
        decoded_hint("/w", "my%20notes.md").as_deref(),
        Some("my notes.md")
    );
    // On a Windows folder, the hint must be a plain Windows name.
    assert_eq!(
        decoded_hint("C:\\p", "my%20notes.md").as_deref(),
        Some("my notes.md")
    );
    assert_eq!(decoded_hint("C:\\p", "a%3Ab.rs"), None);
    assert_eq!(decoded_hint("C:\\p", "con%2Etxt"), None);
}

/// Issue 316: the descriptions tell the model that the link of a mention
/// works as a path.
#[test]
fn the_descriptions_name_the_file_uri_of_a_link() {
    let live = Arc::new(Live::default());
    for name in ["editor_read", "editor_edit"] {
        let description = tool(&live, name).description().to_owned();
        assert!(description.contains("`file:` URI"), "{name}: {description}");
    }
}

/// Each edit error names the path without the kernel root.
#[test]
fn unrooted_cuts_the_kernel_root_of_each_path() {
    let path = || String::from("f/a.rs");
    for (error, cut) in [
        (
            EditError::Path {
                index: 1,
                path: path(),
            },
            "`a.rs` is not a path",
        ),
        (
            EditError::Missing {
                index: 1,
                path: path(),
            },
            "`a.rs` does not exist",
        ),
        (
            EditError::Exists {
                index: 1,
                path: path(),
            },
            "`a.rs` exists",
        ),
        (
            EditError::Binary {
                index: 1,
                path: path(),
            },
            "`a.rs` is not UTF-8",
        ),
        (
            EditError::Matches {
                index: 1,
                path: path(),
                found: 2,
            },
            "in `a.rs`",
        ),
    ] {
        let text = unrooted(error).to_string();
        assert!(text.contains(cut), "{text}");
    }
    let other = EditError::Missing {
        index: 1,
        path: String::from("g/a.rs"),
    };
    assert_eq!(unrooted(other.clone()), other);
    assert_eq!(unrooted(EditError::Empty), EditError::Empty);
}

/// Reads the next editor call of `rx`.
async fn next_call(rx: &mut mpsc::Receiver<Piece>) -> EditorCall {
    let next = tokio::time::timeout(Duration::from_secs(5), rx.recv()).await;
    match next {
        Ok(Some(Piece::EditorCall(call))) => call,
        other => panic!("not an editor call: {other:?}"),
    }
}

/// Issue 322: the engine drops the tool call at its time limit, or before
/// it when the deadline of the run is near. The bridge gets a cancel of
/// that call, so it kills the command. A reader with no room gets it too.
#[tokio::test]
async fn a_dropped_call_sends_a_cancel_also_to_a_full_reader() {
    let (live, mut rx) = attached(Some(folder(true)));
    let run = tool(&live, "editor_run");
    let input = json!({"command": "sleep", "args": ["600"]});
    let ctx = ctx();
    let mut running = run.execute(input, &ctx);
    let waits =
        std::future::poll_fn(|cx| std::task::Poll::Ready(running.as_mut().poll(cx).is_pending()));
    assert!(waits.await, "no one answered the call");
    // The model text fills each place that is left.
    for _ in 0..16 {
        live.tool(
            "r",
            crate::protocol::ToolPiece {
                call: String::from("other"),
                tool: String::from("t"),
                effect: String::from("read_only"),
                phase: crate::protocol::ToolPhase::Start,
                about: None,
                input: None,
                output: None,
            },
        );
    }
    drop(running);
    let call = next_call(&mut rx).await;
    assert!(matches!(call.op, EditorOp::Run { .. }));
    let mut last = None;
    while let Ok(piece) = rx.try_recv() {
        last = Some(piece);
    }
    match last {
        Some(Piece::EditorCall(cancel)) => {
            assert_eq!(cancel.op, EditorOp::Cancel);
            assert_eq!(cancel.call, call.call);
            assert_eq!(cancel.tool_call, call.tool_call);
        }
        other => panic!("not a cancel: {other:?}"),
    }
    assert!(
        !live.answer(&call.call, EditorAnswer::Done),
        "a dropped call waits for no answer"
    );
    live.forget("m-1");
}

/// Issue 322: a tool that gives up at its own limit cancels its call too.
#[tokio::test(start_paused = true)]
async fn a_call_past_its_wait_sends_a_cancel() {
    let (live, mut rx) = attached(Some(folder(true)));
    let error = tool(&live, "editor_run")
        .execute(json!({"command": "sleep"}), &ctx())
        .await
        .unwrap_err();
    assert!(error.to_string().contains("did not answer"), "{error}");
    let call = next_call(&mut rx).await;
    let cancel = next_call(&mut rx).await;
    assert_eq!((cancel.call, cancel.op), (call.call, EditorOp::Cancel));
    live.forget("m-1");
}

/// A call that got its answer sends no cancel. A bridge that takes no
/// cancel gets none, because it cannot read one.
#[tokio::test(start_paused = true)]
async fn an_answered_call_and_an_older_bridge_get_no_cancel() {
    let (live, mut rx) = attached(Some(folder(true)));
    let answers = Arc::clone(&live);
    let editor = tokio::spawn(async move {
        let call = next_call(&mut rx).await;
        assert!(answers.answer(&call.call, EditorAnswer::Missing));
        rx
    });
    let read = tool(&live, "editor_read")
        .execute(json!({"path": "a.rs"}), &ctx())
        .await;
    assert!(read.is_err());
    assert!(editor.await.unwrap().try_recv().is_err());

    let mut old = folder(true);
    old.cancels = false;
    let (live, mut rx) = attached(Some(old));
    let read = tool(&live, "editor_read")
        .execute(json!({"path": "a.rs"}), &ctx())
        .await;
    assert!(read.is_err());
    next_call(&mut rx).await;
    assert!(rx.try_recv().is_err());
}

/// A bridge from before the `cancels` field takes no cancel.
#[test]
fn a_folder_without_cancels_takes_no_cancel() {
    let folder: EditorFolder =
        serde_json::from_value(json!({"cwd": "/w", "write": false})).unwrap();
    assert!(!folder.cancels);
}
