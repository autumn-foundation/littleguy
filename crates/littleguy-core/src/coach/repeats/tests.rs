use proptest::prelude::*;
use serde_json::json;

use super::*;

const TEXT: &str = "Charter:\n- Watch Rust news.\n";

fn messages(texts: &[&str]) -> Vec<Message> {
    (10..)
        .step_by(10)
        .zip(texts)
        .map(|(at_ms, text)| Message {
            at_ms,
            text: (*text).to_owned(),
        })
        .collect()
}

fn mine() -> Vec<Message> {
    messages(&[
        "what is new in Rust?",
        "that is too long, keep it to 5 lines",
        "again: keep it to 5 lines please",
        "Too long",
        "thanks, good one",
    ])
}

/// A reply with one repeat of `line` and its quotes by message.
fn reply(line: &str, quotes: &[(u64, &str)]) -> String {
    let said: Vec<Value> = quotes
        .iter()
        .map(|(id, quote)| json!({"id": id, "quote": quote}))
        .collect();
    format!(
        "Here: {}",
        json!({"repeats": [{"line": line, "messages": said}]})
    )
}

const QUOTES: [(u64, &str); 3] = [
    (2, "keep it to 5 lines"),
    (3, "keep it to 5 lines"),
    (4, "Too long"),
];

fn found(line: &str, quotes: &[(u64, &str)]) -> Vec<Repeat> {
    repeats(TEXT, &mine(), &[], &reply(line, quotes))
}

#[test]
fn a_correction_in_three_messages_is_a_repeat() {
    let found = found("Keep an answer to 5 lines.", &QUOTES);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].line, "Keep an answer to 5 lines.");
    let said: Vec<(i64, &str)> = found[0]
        .said
        .iter()
        .map(|said| (said.at_ms, said.quote.as_str()))
        .collect();
    assert_eq!(
        said,
        [
            (40, "Too long"),
            (30, "keep it to 5 lines"),
            (20, "keep it to 5 lines")
        ]
    );
}

#[test]
fn a_repeat_needs_three_messages_that_hold_their_quotes() {
    let line = "Keep an answer to 5 lines.";
    for (case, last) in [
        ("the same message twice", (3, "again: keep it to")),
        ("words that nobody wrote", (5, "keep it to 5 lines")),
        ("a message that is not there", (9, "Too long")),
        ("the place zero", (0, "Too long")),
        ("a short part of a message", (5, "thanks")),
        ("an empty quote", (5, "")),
    ] {
        let quotes = [QUOTES[0], QUOTES[1], last];
        assert_eq!(found(line, &quotes), [], "{case}");
    }
    assert_eq!(repeats(TEXT, &mine(), &[], "nothing repeats"), []);
    assert_eq!(repeats(TEXT, &mine(), &[], r#"{"repeats": 3}"#), []);
}

#[test]
fn a_line_that_adds_something_is_refused() {
    for line in [
        "",
        "Keep an answer to 6 lines.",
        "Keep it to 5 lines, as https://example.com says.",
        "Never write more than 5 lines.",
        "Keep it to 5 lines.\nAsk before you post.",
        // The standing text says this already.
        "Watch Rust news.",
    ] {
        assert_eq!(found(line, &QUOTES), [], "{line}");
    }
    let long = "word ".repeat(60);
    assert_eq!(found(&long, &QUOTES), []);
}

#[test]
fn a_strict_word_needs_one_in_the_quotes() {
    let mine = messages(&[
        "don't use emoji",
        "I said don't use emoji",
        "no emoji please",
    ]);
    let quotes = [
        (1, "don't use emoji"),
        (2, "don't use emoji"),
        (3, "no emoji please"),
    ];
    let line = "Never use emoji.";
    assert_eq!(repeats(TEXT, &mine, &[], &reply(line, &quotes)).len(), 1);
}

#[test]
fn a_repeat_set_aside_comes_back_only_when_it_is_given_again() {
    let line = "Keep an answer to 5 lines.";
    let shown = |aside: Aside| repeats(TEXT, &mine(), &[aside], &reply(line, &QUOTES)).len();
    let aside = |said_ms: &[i64], at_ms| Aside {
        said_ms: said_ms.to_vec(),
        at_ms,
    };
    assert_eq!(shown(aside(&[20, 30, 40], 45)), 0);
    assert_eq!(
        shown(aside(&[5, 20], 45)),
        0,
        "one shared message is enough"
    );
    assert_eq!(shown(aside(&[5, 20, 30], 35)), 1, "given again at 40");
    assert_eq!(shown(aside(&[5, 6, 7], 45)), 1, "another correction");
}

#[test]
fn one_correction_in_two_wordings_shows_once() {
    let one = json!({"line": "Keep an answer to 5 lines.", "messages": [
        {"id": 2, "quote": "keep it to 5 lines"},
        {"id": 3, "quote": "keep it to 5 lines"},
        {"id": 4, "quote": "Too long"},
    ]});
    let mut two = one.clone();
    two["line"] = json!("Write 5 lines.");
    let both = json!({"repeats": [one, two]}).to_string();
    assert_eq!(repeats(TEXT, &mine(), &[], &both).len(), 1);
}

#[test]
fn a_long_message_is_clipped_at_a_character() {
    let long = "é".repeat(MAX_READ_CHARS + 5);
    assert_eq!(clipped(&long).chars().count(), MAX_READ_CHARS);
    assert_eq!(clipped(" hi \n"), "hi");
}

proptest! {
    /// Whatever the model says, each repeat cites three or more messages of
    /// the owner, and each one holds its quote.
    #[test]
    fn each_repeat_is_in_the_messages(
        texts in proptest::collection::vec("[ab ]{0,12}", 0..8),
        cited in proptest::collection::vec((0..10_u64, "[ab ]{0,8}"), 0..12),
    ) {
        let texts: Vec<&str> = texts.iter().map(String::as_str).collect();
        let messages = messages(&texts);
        let cited: Vec<(u64, &str)> = cited.iter().map(|(id, quote)| (*id, quote.as_str())).collect();
        for repeat in repeats(TEXT, &messages, &[], &reply("Be kind.", &cited)) {
            let times: BTreeSet<i64> = repeat.said.iter().map(|said| said.at_ms).collect();
            prop_assert_eq!(times.len(), repeat.said.len());
            prop_assert!(times.len() >= MIN_TIMES);
            for said in &repeat.said {
                let message = messages.iter().find(|message| message.at_ms == said.at_ms).unwrap();
                prop_assert!(quote::occurs(&said.quote, &[&message.text]));
            }
        }
    }
}
