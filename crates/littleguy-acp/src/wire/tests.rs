use super::*;

#[test]
fn a_piece_line_reads_as_a_piece() {
    assert_eq!(
        Line::parse(r#"{"kind":"delta","text":"hi"}"#).unwrap(),
        Line::Piece(Piece::Delta {
            text: String::from("hi")
        })
    );
    assert_eq!(
        Line::parse(r#"{"kind":"restart"}"#).unwrap(),
        Line::Piece(Piece::Restart)
    );
    let tool = r#"{"kind":"tool","call":"c1","tool":"web_fetch","effect":"read_only","phase":"start","input":"{}"}"#;
    assert_eq!(
        Line::parse(tool).unwrap(),
        Line::Piece(Piece::Tool(ToolPiece {
            call: String::from("c1"),
            tool: String::from("web_fetch"),
            effect: String::from("read_only"),
            phase: ToolPhase::Start,
            input: Some(String::from("{}")),
            output: None,
        }))
    );
}

#[test]
fn each_known_response_reads() {
    let cases = [
        (
            r#"{"kind":"reply","text":"hi","usage":{"calls":1}}"#,
            Response::Reply {
                text: String::from("hi"),
            },
        ),
        (
            r#"{"kind":"duplicate","last_answer":null}"#,
            Response::Duplicate { last_answer: None },
        ),
        (
            r#"{"kind":"no_answer","reason":"stopped"}"#,
            Response::NoAnswer {
                reason: String::from("stopped"),
            },
        ),
        (r#"{"kind":"dropped"}"#, Response::Dropped),
        (
            r#"{"kind":"waiting","approval":3,"connect":{"integration":"acme"}}"#,
            Response::Waiting { approval: 3 },
        ),
        (
            r#"{"kind":"busy","approval":4}"#,
            Response::Busy { approval: 4 },
        ),
        (r#"{"kind":"cleared"}"#, Response::Cleared),
        (
            r#"{"kind":"error","message":"no"}"#,
            Response::Error {
                message: String::from("no"),
            },
        ),
        (
            r#"{"kind":"approvals","entries":[{"id":1,"tool":"run_code","text":"Runtime: bash"}]}"#,
            Response::Approvals {
                entries: vec![ApprovalEntry {
                    id: 1,
                    tool: String::from("run_code"),
                    text: String::from("Runtime: bash"),
                    connect: None,
                }],
            },
        ),
    ];
    for (line, want) in cases {
        assert_eq!(Response::parse(line).unwrap(), want, "{line}");
    }
}

#[test]
fn an_unknown_kind_reads_as_other_and_a_broken_line_fails() {
    assert_eq!(
        Response::parse(r#"{"kind":"pairing","code":"AB"}"#).unwrap(),
        Response::Other {
            kind: String::from("pairing")
        }
    );
    assert!(Line::parse("not json").is_err());
    assert!(Line::parse(r#"{"kind":"waiting"}"#).is_err());
    assert!(Line::parse(r#"{"text":"no kind"}"#).is_err());
    assert_eq!(
        Response::parse(r#"{"kind":"delta","text":"x"}"#).unwrap(),
        Response::Other {
            kind: String::from("piece")
        }
    );
}

#[test]
fn each_request_writes_its_kind_and_fields() {
    let line = |request: &Request| serde_json::to_string(request).unwrap();
    assert_eq!(
        line(&Request::EditorChat {
            message_id: String::from("m"),
            text: String::from("t"),
            editor: None,
        }),
        r#"{"kind":"editor_chat","message_id":"m","text":"t"}"#
    );
    assert_eq!(
        line(&Request::EditorCommand {
            line: String::from("/new")
        }),
        r#"{"kind":"editor_command","line":"/new"}"#
    );
    assert_eq!(line(&Request::Approvals), r#"{"kind":"approvals"}"#);
    assert_eq!(
        line(&Request::Approve { id: 2 }),
        r#"{"kind":"approve","id":2}"#
    );
    assert_eq!(
        line(&Request::Deny {
            id: 2,
            reason: None
        }),
        r#"{"kind":"deny","id":2}"#
    );
    assert_eq!(
        line(&Request::Deny {
            id: 2,
            reason: Some(String::from("no"))
        }),
        r#"{"kind":"deny","id":2,"reason":"no"}"#
    );
}

/// The messages of `error` and each source below it, as `{:#}` of an
/// `anyhow::Error` joins them.
fn chain(error: &dyn std::error::Error) -> String {
    let mut text = error.to_string();
    let mut next = error.source();
    while let Some(cause) = next {
        text = format!("{text}: {cause}");
        next = cause.source();
    }
    text
}

/// Issue 130: a line that does not read prints its cause once.
#[test]
fn a_bad_line_prints_its_cause_once() {
    let error = Line::parse("{").unwrap_err();
    let text = chain(&error);
    assert!(
        text.starts_with("the line of the assistant is not valid: "),
        "{text}"
    );
    assert_eq!(text, error.to_string());
}

/// An `editor_answer` with a text whose line has `bytes` bytes.
fn text_answer(bytes: usize) -> Request {
    let request = |text: String| Request::EditorAnswer {
        call: String::from("e-0"),
        answer: EditorAnswer::Text { text },
    };
    let empty = serde_json::to_vec(&request(String::new())).unwrap().len() + 1;
    request("x".repeat(bytes - empty))
}

/// The answer that `editor_answer` sends for `request`.
fn sent(request: Request) -> EditorAnswer {
    let Request::EditorAnswer { call, answer } = request else {
        panic!("not an answer");
    };
    match Request::editor_answer(call, answer) {
        Request::EditorAnswer { answer, .. } => answer,
        other => panic!("not an answer: {other:?}"),
    }
}

#[test]
fn an_answer_at_the_limit_goes_whole_and_one_byte_more_fails() {
    let at = text_answer(MAX_ANSWER_BYTES);
    let Request::EditorAnswer { answer, .. } = at.clone() else {
        panic!("not an answer");
    };
    assert_eq!(sent(at), answer);
    match sent(text_answer(MAX_ANSWER_BYTES + 1)) {
        EditorAnswer::Failed { message } => {
            assert!(message.starts_with("the file is too large for the editor link"));
            assert!(
                message.contains(&(MAX_ANSWER_BYTES + 1).to_string()),
                "{message}"
            );
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_long_output_that_does_not_fit_goes_as_a_failure() {
    let ran = Request::EditorAnswer {
        call: String::from("e-0"),
        answer: EditorAnswer::Ran {
            output: "x".repeat(MAX_ANSWER_BYTES),
            truncated: false,
            exit_code: Some(0),
            signal: None,
            timed_out: false,
        },
    };
    assert!(matches!(
        sent(ran),
        EditorAnswer::Failed { message } if message.starts_with("the answer of the editor is too large")
    ));
}

/// The terminal output of the editor is at most `OUTPUT_LIMIT` bytes. Its
/// line always fits, even when each byte escapes to six (issue #305).
#[test]
fn the_longest_output_of_a_terminal_fits() {
    let limit = usize::try_from(crate::files::OUTPUT_LIMIT).unwrap();
    let answer = EditorAnswer::Ran {
        output: "\u{1}".repeat(limit),
        truncated: true,
        exit_code: Some(1),
        signal: None,
        timed_out: false,
    };
    let request = Request::EditorAnswer {
        call: String::from("e-0"),
        answer: answer.clone(),
    };
    assert_eq!(sent(request), answer);
}
