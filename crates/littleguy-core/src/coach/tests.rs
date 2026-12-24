use proptest::prelude::*;
use serde_json::json;

use super::*;

const TEXT: &str = "Charter:\n- Watch Rust news and tell me about anything interesting.\n- \
                    Never post with web_post.\n\nBe brief.\n";

fn edit(replace: &str, with: &str) -> String {
    json!({"replace": replace, "with": with}).to_string()
}

#[test]
fn a_quote_counts_only_when_the_text_holds_it() {
    let reply = json!({
        "purpose": "Watch Rust  news and tell me",
        "sources": "Trust the Rust blog only",
        "reader": "tell me",
        "ask-first": null,
        "made-up": "Watch Rust news",
    });
    let found = quotes(
        TEXT,
        &["reader", "purpose", "sources", "ask-first"],
        &format!("Here: {reply}"),
    );
    assert_eq!(
        found,
        [(
            String::from("purpose"),
            String::from("Watch Rust news and tell me")
        )]
    );
    assert_eq!(quotes(TEXT, &["purpose"], "It is covered."), []);
    assert_eq!(quotes(TEXT, &["purpose"], "} {"), []);
}

#[test]
fn a_tidy_puts_the_answer_in_the_place_of_a_passage() {
    let answer = "a release or RFC that touches async or SQLite";
    let with = "a release or RFC that touches async or SQLite";
    assert_eq!(
        tidied(TEXT, answer, &edit("anything interesting", with)),
        Ok(Edit {
            replace: String::from("anything interesting"),
            with: String::from(with),
        })
    );
}

#[test]
fn a_tidy_outside_its_limits_is_refused() {
    let refused = |answer: &str, replace: &str, with: &str| {
        tidied(TEXT, answer, &edit(replace, with)).unwrap_err()
    };
    assert_eq!(tidied(TEXT, "x", "no edit"), Err(Refusal::NoEdit));
    assert_eq!(refused("x", "", "x"), Refusal::NoEdit);
    assert_eq!(refused("x", "Be long.", "x"), Refusal::NotOnce(0));
    assert_eq!(refused("x", "-", "x"), Refusal::NotOnce(2));
    assert_eq!(refused("x", "Be brief.", "Be brief."), Refusal::Same);
    assert_eq!(
        refused("and kind", "Be brief.", "Be brief and kind to all"),
        Refusal::TooLong { found: 6, most: 4 }
    );
    let brings = |answer: &str, with: &str| match refused(answer, "Be brief.", with) {
        Refusal::Brings(token) => token,
        other => panic!("{other:?}"),
    };
    assert_eq!(brings("use few words", "Use at most 50 words."), "50");
    assert_eq!(brings("use few words", "Use `cut_text` words."), "cut_text");
    assert_eq!(
        brings("see the blog", "See https://x.dev/a."),
        "https://x.dev/a"
    );
    // The text holds "Never" in another rule.
    assert_eq!(
        brings("skip the small talk", "Never use small talk."),
        "Never"
    );
    assert_eq!(
        refused("at most 50 words", "Be brief.", "Be very brief."),
        Refusal::Drops(String::from("50"))
    );
}

#[test]
fn a_tidy_may_use_a_name_of_the_text_and_a_strict_word_of_the_answer() {
    let with = "Be brief, and never call web_post twice.";
    assert!(tidied(TEXT, "never call it two times", &edit("Be brief.", with)).is_ok());
    let quoted = "Don\u{2019}t chat.";
    assert!(tidied(TEXT, "don't chat", &edit("Be brief.", quoted)).is_ok());
}

/// The mark before a hidden file, a flag or a variable is a part of its
/// name.
#[test]
fn a_tidy_holds_the_mark_before_a_name() {
    for name in [
        ".env", "--force", "-f", "$home", "../up", "./here", "~/notes", "/",
    ] {
        let with = format!("Use `{name}`.");
        let edit = edit("Be brief.", &with);
        assert_eq!(
            tidied(TEXT, "use few words", &edit),
            Err(Refusal::Brings(name.to_owned()))
        );
        let answer = format!("use ({name})");
        assert!(tidied(TEXT, &answer, &edit).is_ok(), "{name}");
        assert_eq!(
            tidied(TEXT, &answer, &self::edit("Be brief.", "Use it.")),
            Err(Refusal::Drops(name.to_owned()))
        );
    }
    // Two paths that differ only in their start are two paths.
    for (answer, with) in [
        ("read ../a.md", "Read /a.md"),
        ("read /a.md", "Read ../a.md"),
        ("read ~/a.md", "Read /a.md"),
        ("read ./a.md", "Read ../a.md"),
        ("keep 50% free", "Keep 50 free"),
    ] {
        assert!(
            matches!(
                tidied(TEXT, answer, &edit("Be brief.", with)),
                Err(Refusal::Brings(_))
            ),
            "{answer}"
        );
    }
    // A mark does not hide a strict word.
    assert_eq!(
        tidied(TEXT, "be kind", &edit("Be brief.", "Be kind -never.")),
        Err(Refusal::Brings(String::from("-never")))
    );
    assert_eq!(
        tidied(TEXT, "be kind", &edit("Be brief.", "Be kind +always.")),
        Err(Refusal::Brings(String::from("+always")))
    );
    // Dots of an ellipsis are no name.
    assert!(tidied(TEXT, "be kind", &edit("Be brief.", "Be ...kind.")).is_ok());
}

/// An edit inside a word makes a word that neither side holds.
#[test]
fn a_tidy_changes_whole_words() {
    let text = "Read /safe/file.\n(Be *brief*.) Run cut_text now.";
    let tidy = |replace: &str, with: &str| tidied(text, "use few words", &edit(replace, with));
    for (replace, with) in [
        ("safe", "other"),
        ("Read /safe", "Read"),
        ("cut", "drop"),
        ("text now.", "now."),
        ("/file.", "."),
    ] {
        assert_eq!(tidy(replace, with), Err(Refusal::InsideWord), "{replace}");
    }
    for replace in ["Be *brief*.", "brief", "Read", "Run"] {
        assert!(tidy(replace, "use few").is_ok(), "{replace}");
    }
}

proptest! {
    /// Whatever the model says, an edit that passes changes one passage,
    /// stays in its length and brings no number.
    #[test]
    fn an_edit_that_passes_is_inside_its_limits(
        text in "[a-c0-9 .\n]{0,40}",
        answer in "[a-d0-9 ]{0,20}",
        replace in "[a-c0-9 .]{0,6}",
        with in "[a-d0-9 .]{0,20}",
    ) {
        if let Ok(edit) = tidied(&text, &answer, &edit(&replace, &with)) {
            prop_assert_eq!(text.matches(&edit.replace).count(), 1);
            prop_assert!(words(&edit.with) <= words(&edit.replace) + words(&answer));
            let known = [tokens(&text), tokens(&answer)].concat();
            for token in tokens(&edit.with).into_iter().filter(|token| is_literal(token)) {
                prop_assert!(known.contains(&token));
            }
        }
    }

    /// Each quote that passes is in the text.
    #[test]
    fn a_quote_that_passes_is_in_the_text(text in "[a-b \n]{0,30}", quote in "[a-b ]{0,12}") {
        for (_, quote) in quotes(&text, &["x"], &json!({"x": quote}).to_string()) {
            prop_assert!(quote::fold(&text).contains(&quote));
        }
    }
}
