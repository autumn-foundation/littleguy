//! Tests of the text of a command.

use proptest::prelude::*;

use super::{hides, title, whole};

fn words(args: &[&str]) -> Vec<String> {
    args.iter().map(|arg| String::from(*arg)).collect()
}

/// The words of a call, read back from its whole text.
fn read_back(text: &str) -> Vec<String> {
    let body = text
        .strip_prefix("```json\n")
        .and_then(|text| text.strip_suffix("```"))
        .unwrap();
    body.lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[test]
fn a_command_shows_as_one_short_line() {
    assert_eq!(title("ls", &[]), "Run `ls`");
    assert_eq!(
        title("cargo", &words(&["test", "-q"])),
        "Run `cargo test -q`"
    );
    let long = title("echo", &["x".repeat(500)]);
    assert!(long.ends_with("…`"), "{long}");
    assert!(long.chars().count() < 220);
}

#[test]
fn a_title_quotes_each_word_that_is_not_plain() {
    assert_eq!(
        title("rm", &words(&["a b", "", "`x`", "straße"])),
        r#"Run `rm "a b" "" "\u0060x\u0060" straße`"#
    );
}

#[test]
fn the_whole_call_has_one_word_on_each_line() {
    assert_eq!(
        whole("sh", &words(&["-c", "a \"b\"\n```\nc"])),
        "```json\n\"sh\"\n\"-c\"\n\"a \\\"b\\\"\\n```\\nc\"\n```"
    );
}

/// The ranges of `argv::is_hidden` in `littleguy-core`, which this crate
/// does not depend on.
#[test]
fn each_character_that_draws_nothing_is_an_escape() {
    let ranges = [
        (0x00, 0x1F),
        (0x7F, 0x9F),
        (0xAD, 0xAD),
        (0x34F, 0x34F),
        (0x61C, 0x61C),
        (0x115F, 0x1160),
        (0x17B4, 0x17B5),
        (0x180B, 0x180F),
        (0x200B, 0x200F),
        (0x2028, 0x202E),
        (0x2060, 0x206F),
        (0x2800, 0x2800),
        (0x3164, 0x3164),
        (0xFE00, 0xFE0F),
        (0xFEFF, 0xFEFF),
        (0xFFA0, 0xFFA0),
        (0xFFF0, 0xFFF8),
        (0x1_BCA0, 0x1_BCA3),
        (0x1_D173, 0x1_D17A),
        (0xE_0000, 0xE_0FFF),
    ];
    for c in ranges
        .into_iter()
        .flat_map(|(first, last)| first..=last)
        .filter_map(char::from_u32)
    {
        assert!(hides(c), "{c:?} is raw");
    }
}

proptest! {
    /// The text holds the exact call, so two calls never look the same.
    #[test]
    fn the_whole_call_reads_back(
        command in any::<String>(),
        args in proptest::collection::vec(any::<String>(), 0..5),
    ) {
        let text = whole(&command, &args);
        prop_assert!(!text.chars().any(|c| c != '\n' && hides(c)));
        let mut call = vec![command];
        call.extend(args);
        prop_assert_eq!(read_back(&text), call);
    }

    /// A title is one line with one code span.
    #[test]
    fn a_title_is_one_code_span(command in any::<String>(), arg in any::<String>()) {
        let title = title(&command, &[arg]);
        prop_assert!(!title.chars().any(hides));
        prop_assert_eq!(title.matches('`').count(), 2);
    }
}
