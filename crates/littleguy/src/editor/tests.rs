use littleguy_acp::wire::{
    ApprovalEntry as WireEntry, Line, Piece as WirePiece, Response as WireResponse,
    ToolPhase as WirePhase,
};

use super::*;
use crate::protocol::{ApprovalEntry, Piece, ToolPhase, ToolPiece};

const NOW: i64 = 10 * 24 * 60 * 60 * 1000;

#[test]
fn each_command_names_its_owner_request() {
    assert_eq!(parse("/new", NOW), Ok(Request::NewConversation));
    assert_eq!(parse("/approvals", NOW), Ok(Request::Approvals));
    assert_eq!(parse("/ahead", NOW), Ok(Request::Ahead { hours: None }));
    assert_eq!(
        parse("/ahead 12", NOW),
        Ok(Request::Ahead { hours: Some(12) })
    );
    assert_eq!(
        parse("/lately 3", NOW),
        Ok(Request::Lately { hours: Some(3) })
    );
    assert_eq!(
        parse("/spend", NOW),
        Ok(Request::Spend {
            since_ms: NOW - i64::from(SPEND_DAYS) * 24 * 60 * 60 * 1000
        })
    );
    assert_eq!(
        parse("/spend 1", NOW),
        Ok(Request::Spend {
            since_ms: NOW - 24 * 60 * 60 * 1000
        })
    );
    assert_eq!(
        parse("/recall the deploy key", NOW),
        Ok(Request::Recall {
            query: String::from("the deploy key"),
            what: None,
            limit: None,
            as_of: None,
        })
    );
}

#[test]
fn every_listed_command_parses() {
    for command in COMMANDS {
        let line = match command.name {
            "recall" => String::from("/recall x"),
            name => format!("/{name}"),
        };
        assert!(parse(&line, NOW).is_ok(), "{line}");
    }
}

#[test]
fn a_bad_argument_or_line_says_what_is_wrong() {
    assert!(
        parse("/ahead nine", NOW)
            .unwrap_err()
            .contains("whole number")
    );
    assert!(
        parse("/ahead 0", NOW)
            .unwrap_err()
            .contains("from 1 to 168")
    );
    assert!(parse("/lately 169", NOW).is_err());
    assert!(parse("/new now", NOW).unwrap_err().contains("no argument"));
    assert!(
        parse("/recall", NOW)
            .unwrap_err()
            .contains("what to look for")
    );
    let listed = parse("hello", NOW).unwrap_err();
    assert_eq!(listed, help());
    for command in COMMANDS {
        assert!(listed.contains(&format!("/{}", command.name)));
    }
}

#[test]
fn an_answer_reads_as_lg_prints_it_and_an_error_stays() {
    let cleared = answer(&Response::Cleared);
    assert!(
        matches!(&cleared, Response::Reply { text, .. } if text.starts_with("a new conversation"))
    );
    let error = Response::Error {
        message: String::from("no"),
    };
    assert_eq!(answer(&error), error);
}

/// One folder that lends all, as the bridge and as the daemon spell it.
fn one_folder() -> (
    littleguy_acp::wire::EditorFolder,
    crate::protocol::EditorFolder,
) {
    let cwd = String::from("C:\\w");
    (
        littleguy_acp::wire::EditorFolder {
            cwd: cwd.clone(),
            read: true,
            write: true,
            terminal: true,
            cancels: true,
        },
        crate::protocol::EditorFolder {
            cwd,
            read: true,
            write: true,
            terminal: true,
            cancels: true,
        },
    )
}

/// The bridge keeps its own copy of the wire. Each request that it writes
/// reads as the same request here.
#[test]
fn each_request_of_the_bridge_reads_in_the_daemon() {
    use littleguy_acp::wire::Request as Wire;
    let (wire_folder, folder) = one_folder();
    let cases = [
        (
            Wire::EditorChat {
                message_id: String::from("m"),
                text: String::from("t"),
                editor: None,
            },
            Request::EditorChat {
                message_id: String::from("m"),
                text: String::from("t"),
                editor: None,
            },
        ),
        (
            Wire::EditorChat {
                message_id: String::from("m"),
                text: String::from("t"),
                editor: Some(wire_folder),
            },
            Request::EditorChat {
                message_id: String::from("m"),
                text: String::from("t"),
                editor: Some(folder),
            },
        ),
        (
            Wire::EditorDecide {
                message_id: String::from("m-d1"),
                id: 4,
                approve: false,
                reason: Some(String::from("no")),
                editor: None,
            },
            Request::EditorDecide {
                message_id: String::from("m-d1"),
                id: 4,
                approve: false,
                reason: Some(String::from("no")),
                editor: None,
            },
        ),
        (
            Wire::EditorCommand {
                line: String::from("/new"),
            },
            Request::EditorCommand {
                line: String::from("/new"),
            },
        ),
        (
            Wire::EditorStop {
                message_id: String::from("m-d1"),
            },
            Request::EditorStop {
                message_id: String::from("m-d1"),
            },
        ),
        (Wire::Approvals, Request::Approvals),
        (Wire::Approve { id: 3 }, Request::Approve { id: 3 }),
        (
            Wire::Deny {
                id: 3,
                reason: Some(String::from("no")),
            },
            Request::Deny {
                id: 3,
                reason: Some(String::from("no")),
            },
        ),
        (
            Wire::Deny {
                id: 4,
                reason: None,
            },
            Request::Deny {
                id: 4,
                reason: None,
            },
        ),
    ];
    for (wire, daemon) in cases {
        let line = serde_json::to_string(&wire).unwrap();
        assert_eq!(
            serde_json::from_str::<Request>(&line).unwrap(),
            daemon,
            "{line}"
        );
    }
}

/// Each response and piece that the daemon writes reads the same in the
/// bridge.
#[test]
fn each_line_of_the_daemon_reads_in_the_bridge() {
    let read = |response: &Response| {
        let line = serde_json::to_string(response).unwrap();
        WireResponse::parse(&line).unwrap()
    };
    assert_eq!(
        read(&Response::Reply {
            text: String::from("hi"),
            usage: Some(crate::protocol::Usage::default()),
        }),
        WireResponse::Reply {
            text: String::from("hi")
        }
    );
    assert_eq!(
        read(&Response::Duplicate { last_answer: None }),
        WireResponse::Duplicate { last_answer: None }
    );
    assert_eq!(
        read(&Response::NoAnswer {
            reason: String::from("r")
        }),
        WireResponse::NoAnswer {
            reason: String::from("r")
        }
    );
    assert_eq!(read(&Response::Dropped), WireResponse::Dropped);
    assert_eq!(
        read(&Response::Waiting {
            approval: 2,
            connect: None
        }),
        WireResponse::Waiting { approval: 2 }
    );
    assert_eq!(
        read(&Response::Busy {
            approval: 2,
            connect: None
        }),
        WireResponse::Busy { approval: 2 }
    );
    assert_eq!(read(&Response::Cleared), WireResponse::Cleared);
    assert_eq!(
        read(&Response::Stopped { stopped: true }),
        WireResponse::Stopped { stopped: true }
    );
    assert_eq!(
        read(&Response::Error {
            message: String::from("e")
        }),
        WireResponse::Error {
            message: String::from("e")
        }
    );
    assert_eq!(
        read(&Response::Pairing { code: None }),
        WireResponse::Other {
            kind: String::from("pairing")
        }
    );
    let piece = Piece::Tool(ToolPiece {
        call: String::from("c"),
        tool: String::from("now"),
        effect: String::from("read_only"),
        phase: ToolPhase::Failed,
        about: None,
        input: None,
        output: Some(String::from("boom")),
    });
    let line = serde_json::to_string(&piece).unwrap();
    match Line::parse(&line).unwrap() {
        Line::Piece(WirePiece::Tool(tool)) => {
            assert_eq!(tool.phase, WirePhase::Failed);
            assert_eq!(tool.output.as_deref(), Some("boom"));
        }
        other => panic!("not a tool piece: {other:?}"),
    }
    let line = serde_json::to_string(&Piece::Restart).unwrap();
    assert_eq!(Line::parse(&line).unwrap(), Line::Piece(WirePiece::Restart));
}

/// The bridge shows the text and the connect of a request, and drops the
/// undo steps that it does not know.
#[test]
fn a_listing_of_the_daemon_reads_in_the_bridge() {
    let read = |response: &Response| {
        let line = serde_json::to_string(response).unwrap();
        WireResponse::parse(&line).unwrap()
    };
    assert_eq!(
        read(&Response::Approvals {
            entries: vec![ApprovalEntry {
                subthread: None,
                id: 1,
                tool: String::from("run_code"),
                text: String::from("x"),
                // An editor of an older `lg-acp` drops the undo steps.
                undo: vec![crate::protocol::UndoStep {
                    call: String::from("1:0"),
                    tool: String::from("note"),
                    text: String::new(),
                }],
                undo_asked: None,
                approval_ends_undo: true,
                happened: vec![crate::protocol::Happened::Ran],
                connect: Some(crate::protocol::ConnectNeed {
                    integration: Some(String::from("acme"))
                }),
            }],
        }),
        WireResponse::Approvals {
            entries: vec![WireEntry {
                id: 1,
                tool: String::from("run_code"),
                text: String::from("x"),
                connect: Some(littleguy_acp::wire::ConnectNeed {
                    integration: Some(String::from("acme"))
                }),
            }],
        }
    );
}

#[test]
fn an_editor_message_says_which_files_the_tools_reach() {
    use crate::protocol::EditorFolder;
    assert_eq!(framed("hi", None), "hi");
    let mut folder = EditorFolder {
        cwd: String::from("/w"),
        read: true,
        write: true,
        terminal: false,
        cancels: true,
    };
    let text = framed("fix it", Some(&folder));
    // The words of the owner come first, so a title and a find snippet
    // show them (issue 319).
    assert!(
        text.starts_with(
            "fix it\n[From the editor, in the folder `/w`: editor_read and editor_edit"
        ),
        "{text}"
    );
    assert!(text.ends_with(']'), "{text}");
    folder.write = false;
    assert!(framed("x", Some(&folder)).contains("lets you change none"));
    folder.read = false;
    folder.terminal = true;
    assert!(framed("x", Some(&folder)).contains("only its terminals"));
    folder.terminal = false;
    assert!(framed("x", Some(&folder)).contains("no files and no terminal"));
}

/// Each editor answer of the bridge reads as the same answer here.
#[test]
fn each_editor_answer_of_the_bridge_reads_in_the_daemon() {
    use littleguy_acp::wire::Request as Wire;
    let answers = [
        (
            littleguy_acp::wire::EditorAnswer::Text {
                text: String::from("t"),
            },
            crate::protocol::EditorAnswer::Text {
                text: String::from("t"),
            },
        ),
        (
            littleguy_acp::wire::EditorAnswer::Missing,
            crate::protocol::EditorAnswer::Missing,
        ),
        (
            littleguy_acp::wire::EditorAnswer::Done,
            crate::protocol::EditorAnswer::Done,
        ),
        (
            littleguy_acp::wire::EditorAnswer::Refused,
            crate::protocol::EditorAnswer::Refused,
        ),
        (
            littleguy_acp::wire::EditorAnswer::Ran {
                output: String::from("o"),
                truncated: true,
                exit_code: Some(2),
                signal: Some(String::from("SIGKILL")),
                timed_out: true,
            },
            crate::protocol::EditorAnswer::Ran {
                output: String::from("o"),
                truncated: true,
                exit_code: Some(2),
                signal: Some(String::from("SIGKILL")),
                timed_out: true,
            },
        ),
        (
            littleguy_acp::wire::EditorAnswer::Failed {
                message: String::from("m"),
            },
            crate::protocol::EditorAnswer::Failed {
                message: String::from("m"),
            },
        ),
    ];
    let answered = answers.into_iter().map(|(wire, daemon)| {
        (
            Wire::EditorAnswer {
                call: String::from("e-1"),
                answer: wire,
            },
            Request::EditorAnswer {
                call: String::from("e-1"),
                answer: daemon,
            },
        )
    });
    for (wire, daemon) in answered {
        let line = serde_json::to_string(&wire).unwrap();
        assert_eq!(
            serde_json::from_str::<Request>(&line).unwrap(),
            daemon,
            "{line}"
        );
    }
}

/// Each editor call of the daemon reads the same in the bridge.
#[test]
fn each_editor_call_of_the_daemon_reads_in_the_bridge() {
    let line = serde_json::to_string(&Response::Answered).unwrap();
    assert_eq!(WireResponse::parse(&line).unwrap(), WireResponse::Answered);
    for op in [
        crate::protocol::EditorOp::Read {
            path: String::from("src/a.rs"),
            line: Some(3),
            limit: None,
        },
        crate::protocol::EditorOp::Run {
            command: String::from("cargo"),
            args: vec![String::from("test")],
        },
        crate::protocol::EditorOp::Cancel,
        crate::protocol::EditorOp::Write {
            files: vec![crate::protocol::FileWrite {
                path: String::from("b.rs"),
                old: None,
                new: String::from("x"),
            }],
        },
    ] {
        let piece = Piece::EditorCall(crate::protocol::EditorCall {
            call: String::from("e-0"),
            tool_call: String::from("t-1"),
            op,
        });
        let line = serde_json::to_string(&piece).unwrap();
        match Line::parse(&line).unwrap() {
            Line::Piece(wire @ WirePiece::EditorCall(_)) => assert_eq!(
                serde_json::to_value(&wire).unwrap(),
                serde_json::to_value(&piece).unwrap()
            ),
            other => panic!("not an editor call: {other:?}"),
        }
    }
}

/// The bridge and the daemon have one limit for an editor answer
/// (issue #305).
#[test]
fn the_bridge_and_the_daemon_have_one_answer_limit() {
    assert_eq!(
        littleguy_acp::wire::MAX_ANSWER_BYTES,
        littleguy_core::request_size::MAX_ANSWER_BYTES
    );
}

/// Issue #305: an older daemon refuses an answer over 64 KiB and closes
/// before it reads the rest. The socket still returns its refusal, as
/// `client::exchange` does (issue #126), so the bridge can send a failure.
#[tokio::test]
async fn a_refusal_comes_back_when_the_daemon_closes_early() {
    use littleguy_acp::Daemon as _;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("old.sock");
    let listener = crate::local::bind(&path).unwrap();
    let old = tokio::spawn(async move {
        let stream = crate::local::accept(&listener).await.unwrap();
        let (read, mut write) = stream.into_split();
        let mut head = Vec::new();
        read.take(u64::try_from(crate::protocol::MAX_REQUEST_BYTES).unwrap() + 1)
            .read_to_end(&mut head)
            .await
            .unwrap();
        let refused = serde_json::json!({"kind": "error", "message": crate::protocol::too_long()});
        write
            .write_all(format!("{refused}\n").as_bytes())
            .await
            .unwrap();
    });
    let request = littleguy_acp::wire::Request::EditorAnswer {
        call: String::from("e-0"),
        answer: littleguy_acp::wire::EditorAnswer::Text {
            text: "x".repeat(4 << 20),
        },
    };
    let answer = super::Socket::new(path).call(request).await;
    old.await.unwrap();
    assert_eq!(
        answer,
        Ok(littleguy_acp::wire::Response::Error {
            message: crate::protocol::too_long()
        })
    );
}

/// The bridge reads the conversation that goes on and its turns, to
/// reopen a thread of the editor (ADR
/// `an-editor-thread-outlives-a-restart`). Each request and each answer
/// reads the same on both sides.
#[cfg(feature = "acp-load")]
#[test]
fn the_reads_of_a_load_read_the_same_in_the_bridge_and_the_daemon() {
    use littleguy_acp::wire::{ConversationEntry as WireEntry, Request as Wire, Speaker, Turn};

    use crate::protocol::{ConversationEntry, Speaker as Who, Turn as DaemonTurn};
    for (wire, daemon) in [
        (Wire::History, Request::History),
        (Wire::Conversations, Request::Conversations),
        (
            Wire::EditorReplay {
                conversation: Some(9),
            },
            Request::EditorReplay {
                conversation: Some(9),
            },
        ),
        (
            Wire::EditorReplay { conversation: None },
            Request::EditorReplay { conversation: None },
        ),
        (
            Wire::EditorThread {
                session: String::from("s"),
            },
            Request::EditorThread {
                session: String::from("s"),
            },
        ),
    ] {
        let line = serde_json::to_string(&wire).unwrap();
        assert_eq!(serde_json::from_str::<Request>(&line).unwrap(), daemon);
    }
    let read = |response: &Response| {
        let line = serde_json::to_string(response).unwrap();
        WireResponse::parse(&line).unwrap()
    };
    for joined in [true, false] {
        assert_eq!(
            read(&Response::EditorThread { joined }),
            WireResponse::EditorThread { joined }
        );
    }
    let turns = [Who::Person, Who::Assistant, Who::Unprompted]
        .into_iter()
        .map(|from| DaemonTurn {
            from,
            text: String::from("t"),
        })
        .collect();
    assert_eq!(
        read(&Response::EditorReplay {
            turns: vec![DaemonTurn {
                from: Who::Person,
                text: String::from("t"),
            }],
            older: 40,
        }),
        WireResponse::EditorReplay {
            turns: vec![Turn {
                from: Speaker::Person,
                text: String::from("t"),
            }],
            older: 40,
        }
    );
    assert_eq!(
        read(&Response::History { turns }),
        WireResponse::History {
            turns: [Speaker::Person, Speaker::Assistant, Speaker::Unprompted]
                .into_iter()
                .map(|from| Turn {
                    from,
                    text: String::from("t"),
                })
                .collect()
        }
    );
    let entry = |id, live| ConversationEntry {
        id,
        started_ms: 1,
        last_ms: 2,
        turns: 3,
        first_text: String::from("hi"),
        live,
    };
    assert_eq!(
        read(&Response::Conversations {
            entries: vec![entry(9, true), entry(4, false)],
            keep_days: 30,
            partial: true,
            owner: Some(String::from("mark")),
        }),
        WireResponse::Conversations {
            entries: vec![
                WireEntry { id: 9, live: true },
                WireEntry { id: 4, live: false },
            ],
            partial: true,
        }
    );
}

/// A reopened thread shows the words of the owner without the line that
/// the daemon adds to an editor message.
#[cfg(feature = "acp-load")]
#[test]
fn a_reopened_thread_drops_each_frame_that_the_daemon_adds() {
    use crate::protocol::EditorFolder;
    for (read, write, terminal) in [
        (true, true, false),
        (true, false, false),
        (false, false, true),
        (false, false, false),
    ] {
        let folder = EditorFolder {
            cwd: String::from("C:\\w [x]"),
            read,
            write,
            terminal,
            cancels: true,
        };
        let text = framed("fix [it]\nnow", Some(&folder));
        assert_eq!(littleguy_acp::load::unframed(&text), "fix [it]\nnow");
    }
}
