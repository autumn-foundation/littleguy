use crate::schema::{ContentBlock, ToolKind};
use proptest::prelude::*;

use super::*;

#[test]
fn a_prompt_keeps_its_text_and_turns_links_into_markdown() {
    let blocks = vec![
        ContentBlock::text("Fix this file:"),
        ContentBlock::ResourceLink {
            name: String::from("main.rs"),
            uri: String::from("file:///w/src/main.rs"),
        },
    ];
    assert_eq!(
        prompt_text(&blocks),
        "Fix this file:\n[main.rs](file:///w/src/main.rs)"
    );
    assert_eq!(prompt_text(&[]), "");
}

#[test]
fn a_title_names_what_the_call_acts_on() {
    assert_eq!(
        title("web_fetch", Some(r#"{"url":"https://a.b/c"}"#)),
        "web_fetch: https://a.b/c"
    );
    assert_eq!(
        title("recall", Some(r#"{"query":"the  deploy\nkey","limit":3}"#)),
        "recall: the deploy key"
    );
    assert_eq!(title("note", Some(r#"{"text":"x"}"#)), "note");
    assert_eq!(title("note", Some("not json")), "note");
    assert_eq!(title("note", None), "note");
    assert_eq!(title("x", Some(r#"{"path":"  "}"#)), "x");
    let long = format!(r#"{{"path":"{}"}}"#, "a".repeat(200));
    let shown = title("project_read", Some(&long));
    assert_eq!(
        shown.chars().count(),
        "project_read: ".len() + MAX_TITLE_ARGUMENT + 1
    );
}

#[test]
fn a_kind_comes_from_the_tool_then_the_effect() {
    assert_eq!(kind("run_code", "external"), ToolKind::Execute);
    assert_eq!(kind("editor_run", "external"), ToolKind::Execute);
    assert_eq!(kind("web_fetch", "read_only"), ToolKind::Fetch);
    assert_eq!(kind("web_search", "read_only"), ToolKind::Search);
    assert_eq!(kind("recall", "read_only"), ToolKind::Search);
    assert_eq!(kind("read_note", "read_only"), ToolKind::Read);
    assert_eq!(kind("note", "internal"), ToolKind::Edit);
    assert_eq!(kind("project_edit", "write"), ToolKind::Edit);
    assert_eq!(kind("send_mail", "external"), ToolKind::Other);
}

#[test]
fn a_streamed_answer_needs_nothing_more() {
    let mut answer = Answer::default();
    answer.restart();
    assert_eq!(answer.delta("Hel"), "Hel");
    assert_eq!(answer.delta("lo"), "lo");
    assert_eq!(answer.missing("Hello"), None);
}

#[test]
fn a_lost_piece_brings_the_rest_or_the_whole_answer() {
    let mut answer = Answer::default();
    answer.delta("Hel");
    assert_eq!(answer.missing("Hello"), Some(String::from("lo")));
    let mut answer = Answer::default();
    answer.delta("Hxx");
    assert_eq!(answer.missing("Hello"), Some(format!("{BREAK}Hello")));
    let answer = Answer::default();
    assert_eq!(answer.missing("Hello"), Some(String::from("Hello")));
    assert_eq!(answer.missing(""), None);
}

#[test]
fn each_model_call_is_its_own_paragraph() {
    let mut answer = Answer::default();
    answer.restart();
    assert_eq!(answer.delta("Let me look."), "Let me look.");
    answer.restart();
    assert_eq!(answer.delta("Found it."), format!("{BREAK}Found it."));
    assert_eq!(answer.missing("Found it."), None);
    answer.restart();
    assert_eq!(answer.missing("Done."), Some(format!("{BREAK}Done.")));
}

proptest! {
    #[test]
    fn what_shows_ends_with_the_answer(
        earlier in proptest::collection::vec("[a-z ]{0,8}", 0..3),
        last in proptest::collection::vec("[a-z ]{0,8}", 0..4),
        keep in proptest::collection::vec(any::<bool>(), 4),
    ) {
        let mut answer = Answer::default();
        let mut shown = String::new();
        for text in &earlier {
            answer.restart();
            shown.push_str(&answer.delta(text));
        }
        answer.restart();
        let full: String = last.concat();
        for (i, text) in last.iter().enumerate() {
            // Some pieces of the last call are lost on the way.
            if keep[i] {
                shown.push_str(&answer.delta(text));
            }
        }
        if let Some(rest) = answer.missing(&full) {
            shown.push_str(&rest);
        }
        prop_assert!(shown.ends_with(&full), "{shown:?} does not end with {full:?}");
    }
}
