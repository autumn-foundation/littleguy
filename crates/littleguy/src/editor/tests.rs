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

/// The bridge keeps its own copy of the wire. Each request that it writes
/// reads as the same request here.
#[test]
fn each_request_of_the_bridge_reads_in_the_daemon() {
    use littleguy_acp::wire::Request as Wire;
    let cases = [
        (
            Wire::EditorChat {
                message_id: String::from("m"),
                text: String::from("t"),
            },
            Request::EditorChat {
                message_id: String::from("m"),
                text: String::from("t"),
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
        read(&Response::Waiting { approval: 2 }),
        WireResponse::Waiting { approval: 2 }
    );
    assert_eq!(
        read(&Response::Busy { approval: 2 }),
        WireResponse::Busy { approval: 2 }
    );
    assert_eq!(read(&Response::Cleared), WireResponse::Cleared);
    assert_eq!(
        read(&Response::Error {
            message: String::from("e")
        }),
        WireResponse::Error {
            message: String::from("e")
        }
    );
    assert_eq!(
        read(&Response::Approvals {
            entries: vec![ApprovalEntry {
                id: 1,
                tool: String::from("run_code"),
                text: String::from("x"),
            }],
        }),
        WireResponse::Approvals {
            entries: vec![WireEntry {
                id: 1,
                tool: String::from("run_code"),
                text: String::from("x"),
            }],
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
