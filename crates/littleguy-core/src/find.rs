//! The find kernel of the history (ADR `the-owner-finds-a-past-conversation`).
//!
//! The History page lists the past conversations newest first, by their
//! first line. An owner who remembers a word, and not the day, reads
//! the whole list. This kernel finds a phrase in the text of a turn and
//! cuts the snippet around it that the owner sees.
//!
//! - **The phrase.** Each run of white space in the words of the owner and
//!   in the text of a turn counts as one space. So a phrase finds a line
//!   that a turn broke in two.
//! - **The case.** ASCII letters match in either case, and every other
//!   code point matches only itself. `lower` of SQLite folds the same
//!   letters, so the store can sift the rows with it first.
//! - **The snippet.** At most [`SNIPPET_CHARS`] code points, with the hit
//!   whole in it, as near the middle as the text allows.
//!
//! `formal/verus/src/find.rs` proves [`window`]. Its body between the
//! mirror markers matches the proof. `verus_mirror` fails when they drift.

use serde::{Deserialize, Serialize};

/// The most hits that one find returns, the newest first.
pub const MAX_HITS: usize = 50;

/// The longest phrase that a find takes, in code points.
pub const MAX_PHRASE_CHARS: usize = 200;

/// The most code points of a snippet, when the hit is shorter.
pub const SNIPPET_CHARS: usize = 160;

/// A part of a turn around one hit.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snippet {
    /// The text before the hit.
    pub before: String,
    /// The hit, as the turn wrote it.
    pub hit: String,
    /// The text after the hit.
    pub after: String,
    /// Whether the turn goes on before the snippet.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cut_before: bool,
    /// Whether the turn goes on after the snippet.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cut_after: bool,
}

/// One turn of the owner that holds the phrase.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hit {
    /// The id of its conversation, as the listing gives it.
    pub conversation: i64,
    /// The `signal_seq` of the turn.
    pub seq: i64,
    /// When the turn arrived, in epoch milliseconds.
    pub at_ms: i64,
    /// Whether its conversation goes on now.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub live: bool,
    /// The text around the hit.
    pub snippet: Snippet,
}

/// The words of the owner as a phrase: each run of white space as one
/// space, with none at either end. `None` when no word is left.
#[must_use]
pub fn phrase(words: &str) -> Option<String> {
    let phrase = flat(words);
    (!phrase.is_empty()).then_some(phrase)
}

/// The longest word of `phrase`, the first of equal ones. A row that
/// holds the phrase holds this word too, so the store sifts rows by it.
#[must_use]
pub fn probe(phrase: &str) -> &str {
    phrase.split(' ').fold(
        "",
        |best, word| if word.len() > best.len() { word } else { best },
    )
}

/// The snippet of the first hit of `phrase` in `text`. `None` when the
/// text does not hold the phrase, or the phrase is empty.
#[must_use]
pub fn snippet(text: &str, phrase: &str) -> Option<Snippet> {
    let text: Vec<char> = flat(text).chars().collect();
    let phrase: Vec<char> = phrase.chars().collect();
    let at = position(&text, &phrase)?;
    let (start, end) = window(text.len(), at, phrase.len(), SNIPPET_CHARS);
    let cut = |from: usize, to: usize| text[from..to].iter().collect::<String>();
    Some(Snippet {
        before: cut(start, at),
        hit: cut(at, at + phrase.len()),
        after: cut(at + phrase.len(), end),
        cut_before: start > 0,
        cut_after: end < text.len(),
    })
}

/// `text` with each run of white space as one space, trimmed.
fn flat(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The first index of `needle` in `hay`, with ASCII letters in either
/// case. `None` for an empty needle.
fn position(hay: &[char], needle: &[char]) -> Option<usize> {
    if needle.is_empty() {
        return None;
    }
    hay.windows(needle.len()).position(|part| {
        part.iter()
            .zip(needle)
            .all(|(a, b)| a.eq_ignore_ascii_case(b))
    })
}

/// The bounds of the snippet in a text of `len` code points, for a hit of
/// `hit` code points at `at`. The caller keeps `at + hit <= len`.
///
/// The snippet holds the whole hit and stays in the text. It holds at most
/// `width` code points, or the hit alone when the hit is longer. It
/// centres the hit, and slides back from the end of the text, so a hit
/// near the end still gets `width` code points.
#[must_use]
pub const fn window(len: usize, at: usize, hit: usize, width: usize) -> (usize, usize) {
    // mirror-begin window
    if len <= width {
        (0, len)
    } else if hit >= width {
        (at, at + hit)
    } else {
        let before = (width - hit) / 2;
        let back = if at < before { at } else { before };
        let start = if at - back < len - width {
            at - back
        } else {
            len - width
        };
        (start, start + width)
    }
    // mirror-end window
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn a_phrase_folds_its_white_space() {
        assert_eq!(
            phrase("  the \n dentist\t"),
            Some(String::from("the dentist"))
        );
        assert_eq!(phrase(" \n\t"), None);
        assert_eq!(phrase(""), None);
    }

    #[test]
    fn the_probe_is_the_longest_word() {
        assert_eq!(probe("call the dentist"), "dentist");
        assert_eq!(probe("ab cd"), "ab");
        assert_eq!(probe(""), "");
    }

    #[test]
    fn a_short_turn_shows_whole() {
        let found = snippet("Book the Dentist\nfor Friday", "the dentist").unwrap();
        assert_eq!(
            found,
            Snippet {
                before: String::from("Book "),
                hit: String::from("the Dentist"),
                after: String::from(" for Friday"),
                cut_before: false,
                cut_after: false,
            }
        );
    }

    #[test]
    fn a_turn_without_the_phrase_finds_nothing() {
        assert_eq!(snippet("Book a table", "dentist"), None);
        assert_eq!(snippet("Book a table", ""), None);
    }

    #[test]
    fn only_ascii_letters_fold() {
        assert!(snippet("ÉCOLE", "école").is_none());
        assert!(snippet("école", "école").is_some());
        assert!(snippet("ÉCOLE", "ÉCole").is_some());
    }

    #[test]
    fn a_long_turn_cuts_around_the_hit() {
        let text = format!("{}needle{}", "a".repeat(500), "b".repeat(500));
        let found = snippet(&text, "NEEDLE").unwrap();
        assert_eq!(found.hit, "needle");
        assert!(found.cut_before && found.cut_after);
        let total = found.before.len() + found.hit.len() + found.after.len();
        assert_eq!(total, SNIPPET_CHARS);
        assert_eq!(found.before.len(), (SNIPPET_CHARS - 6) / 2);
    }

    #[test]
    fn a_hit_at_the_end_slides_the_window_back() {
        let text = format!("{}needle", "a".repeat(500));
        let found = snippet(&text, "needle").unwrap();
        assert!(found.cut_before);
        assert!(!found.cut_after);
        assert_eq!(found.before.len(), SNIPPET_CHARS - 6);
    }

    #[test]
    fn a_hit_longer_than_the_snippet_shows_alone() {
        assert_eq!(window(500, 10, 300, SNIPPET_CHARS), (10, 310));
    }

    #[test]
    fn the_snippet_counts_code_points_not_bytes() {
        let text = format!("{}ü{}", "é".repeat(300), "ö".repeat(300));
        let found = snippet(&text, "ü").unwrap();
        assert_eq!(
            found.before.chars().count() + 1 + found.after.chars().count(),
            SNIPPET_CHARS
        );
    }

    proptest! {
        #[test]
        fn the_window_holds_the_hit_inside_the_text(
            len in 0usize..2_000,
            at_seed in 0usize..2_000,
            hit_seed in 0usize..2_000,
            width in 0usize..400,
        ) {
            let at = at_seed % (len + 1);
            let hit = hit_seed % (len - at + 1);
            let (start, end) = window(len, at, hit, width);
            prop_assert!(start <= at);
            prop_assert!(at + hit <= end);
            prop_assert!(end <= len);
            prop_assert!(end - start <= width.max(hit));
        }

        #[test]
        fn a_found_snippet_holds_the_phrase(
            before in "[a-z ]{0,300}",
            after in "[a-z ]{0,300}",
            word in "[a-z]{1,12}",
        ) {
            let text = format!("{before} {word} {after}");
            let found = snippet(&text, &word).unwrap();
            prop_assert!(found.hit.eq_ignore_ascii_case(&word));
            prop_assert!(
                found.before.chars().count() + found.hit.chars().count()
                    + found.after.chars().count() <= SNIPPET_CHARS.max(word.len())
            );
        }
    }
}
