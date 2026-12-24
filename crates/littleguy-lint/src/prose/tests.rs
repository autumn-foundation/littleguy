//! The prose keeps its places, and a sentence ends where a reader ends it.

use proptest::prelude::*;

use super::*;

fn parts(text: &str) -> Vec<&str> {
    let prose = mask(text);
    sentences(&prose)
        .into_iter()
        .map(|range| &text[range])
        .collect()
}

#[test]
fn each_pattern_compiles() {
    for pattern in [&HIDDEN, &CODE_SPAN, &BLOCK, &STOP] {
        assert!(pattern.is_some());
    }
}

#[test]
fn a_mask_hides_code_comments_and_front_matter() {
    let text = "---\nname: a\n---\nKeep `this code`.\n<!-- a\nnote -->\n```sh\nrm it\n```\n> Say hi.\nEnd.\n";
    let prose = mask(text);
    assert_eq!(prose.len(), text.len());
    for hidden in ["name", "code", "note", "rm", "hi"] {
        assert!(!prose.contains(hidden), "{hidden}: {prose}");
    }
    assert!(prose.contains("Keep xxxxxxxxxxx.") && prose.contains("End."));
}

#[test]
fn a_fence_closes_only_with_its_own_mark() {
    let text = "````\n```\ninside\n```\n````\nafter\n";
    let prose = mask(text);
    assert!(!prose.contains("inside") && prose.contains("after"));
}

#[test]
fn a_line_with_dashes_in_the_text_is_no_front_matter() {
    assert!(mask("a\n---\nb\n---\nc").contains('b'));
}

#[test]
fn a_sentence_goes_over_lines_and_a_list_item_ends_it() {
    let text = "# Title\nOne goes\non here. Two!\n- three\n- four\n  and more\n\nFive";
    assert_eq!(
        parts(text),
        [
            "# Title\nOne goes\non here.",
            "Two!",
            "- three",
            "- four\n  and more",
            "Five"
        ]
    );
}

proptest! {
    /// A finding points into the text of the owner, so no mask may move a
    /// byte or break a character.
    #[test]
    fn a_mask_keeps_the_length_and_the_lines(text in "(?s)[a-z`~\\-<>!é\u{2013} \n]{0,200}") {
        for prose in [mask(&text), without_blocks(&text)] {
            prop_assert_eq!(prose.len(), text.len());
            let lines = |text: &str| -> Vec<usize> {
                text.match_indices('\n').map(|(at, _)| at).collect()
            };
            prop_assert_eq!(lines(&prose), lines(&text));
        }
    }

    #[test]
    fn sentences_are_in_order_and_on_characters(text in "(?s)[a-z.!`#\\- é\n]{0,200}") {
        let prose = mask(&text);
        let mut last = 0;
        for range in sentences(&prose) {
            prop_assert!(last <= range.start && range.start < range.end);
            prop_assert!(text.get(range.clone()).is_some());
            last = range.end;
        }
    }
}
