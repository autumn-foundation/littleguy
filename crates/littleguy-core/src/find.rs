//! The find kernel of the history (ADR `the-owner-finds-a-past-conversation`).
//!
//! The History page lists the past conversations newest first, by their
//! first line. An owner who remembers a word, and not the day, reads
//! the whole list. This kernel finds a phrase in the text of a turn and
//! cuts the snippet around it that the owner sees.
//!
//! - **The phrase.** Each run of white space in the words of the owner and
//!   in the text of a turn counts as one space. So a phrase finds a line
//!   that a turn broke in two. Both sides are in NFC first, so a composed
//!   letter and a letter with a mark match.
//! - **The case.** ASCII letters fold with ASCII letters only. Other
//!   letters fold with other letters by their lower or upper case. So
//!   `école` finds `ÉCOLE`, `ς` finds `Σ`, and `i` never finds `İ`.
//! - **The marks.** A hit never ends before a mark with a combining
//!   class, such as an accent. So `cafe` does not find `café`, and a hit
//!   never cuts an accent from its letter. A spacing vowel sign, a
//!   variation selector or a skin tone has no combining class, so `भारत`
//!   finds `भारतीय` and `👍` finds `👍🏽`.
//! - **The probe.** The store sifts rows with SQLite `lower`, which folds
//!   only ASCII. So the probe holds only ASCII that no other code point
//!   becomes in NFC. A test checks each code point.
//! - **The snippet.** At most [`SNIPPET_CHARS`] code points, with the hit
//!   whole in it, as near the middle as the text allows.
//!
//! `formal/verus/src/find.rs` proves [`window`]. Its body between the
//! mirror markers matches the proof. `verus_mirror` fails when they drift.

use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::canonical_combining_class;

/// The most hits that one find returns, the newest first.
pub const MAX_HITS: usize = 50;

/// The longest phrase that a find takes, in code points.
pub const MAX_PHRASE_CHARS: usize = 200;

/// The most code points of a snippet, when the hit is shorter.
pub const SNIPPET_CHARS: usize = 160;

/// A part of a turn around one hit, in NFC.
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

/// The words of the owner as a phrase: in NFC, each run of white space as
/// one space, with none at either end. `None` when no word is left.
#[must_use]
pub fn phrase(words: &str) -> Option<String> {
    let phrase = flat(words);
    (!phrase.is_empty()).then_some(phrase)
}

/// The longest run of probe characters in `phrase`, the first of equal ones.
///
/// A row that holds the phrase holds this run too, in some ASCII case, so
/// the store sifts rows by it. It is empty when `phrase` has no probe
/// character, and then the sift keeps each row.
#[must_use]
pub fn probe(phrase: &str) -> &str {
    phrase.split(|c| !sifts(c)).fold(
        "",
        |best, run| if run.len() > best.len() { run } else { best },
    )
}

/// The snippet of the first hit of `phrase` in `text`. `None` when the
/// text does not hold the phrase, or the phrase is empty.
#[must_use]
pub fn snippet(text: &str, phrase: &str) -> Option<Snippet> {
    let text: Vec<char> = flat(text).chars().collect();
    let phrase: Vec<char> = phrase.nfc().collect();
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

/// Whether `c` can be in the probe: printable ASCII that no other code
/// point becomes in NFC. The store keeps its own white space, so a space
/// never sifts. NFC turns U+212A into `K`, U+037E into `;` and U+1FEF into
/// a grave accent. So `K`, `k`, `;` and `` ` `` never sift.
const fn sifts(c: char) -> bool {
    c.is_ascii_graphic() && !matches!(c, 'K' | 'k' | ';' | '`')
}

/// `text` in NFC, with each run of white space as one space, trimmed.
fn flat(text: &str) -> String {
    let text: String = text.nfc().collect();
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Whether the code points `a` and `b` match. ASCII folds only with
/// ASCII. Other code points fold by their lower or upper case.
fn same(a: char, b: char) -> bool {
    if a.is_ascii() || b.is_ascii() {
        a.eq_ignore_ascii_case(&b)
    } else {
        a == b || a.to_lowercase().eq(b.to_lowercase()) || a.to_uppercase().eq(b.to_uppercase())
    }
}

/// The first index of `needle` in `hay` by [`same`], where no mark with a
/// combining class follows the hit. `None` for an empty needle.
fn position(hay: &[char], needle: &[char]) -> Option<usize> {
    if needle.is_empty() {
        return None;
    }
    hay.windows(needle.len())
        .enumerate()
        .find_map(|(at, part)| {
            let whole = hay
                .get(at + needle.len())
                .is_none_or(|next| canonical_combining_class(*next) == 0);
            (whole && part.iter().zip(needle).all(|(a, b)| same(*a, *b))).then_some(at)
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

    /// Text from a small set of hard code points: ASCII, letters with
    /// marks in both forms, U+212A, the NFC singletons of `;` and a grave
    /// accent, and white space.
    fn hard_text(max: usize) -> impl Strategy<Value = String> {
        let pool = prop::sample::select(vec![
            "a", "A", "e", "E", "k", "K", "\u{212A}", ";", "\u{37E}", "`", "\u{1FEF}", "\u{e9}",
            "\u{c9}", "e\u{301}", "\u{301}", "\u{338}", "\u{130}", "i", "ß", "\u{3a3}", "\u{3c3}",
            "\u{3c2}", "\u{1e9e}", " ", "\n", "\t",
        ]);
        prop::collection::vec(pool, 0..max).prop_map(|parts| parts.concat())
    }

    #[test]
    fn a_phrase_folds_its_white_space() {
        assert_eq!(
            phrase("  the \n dentist\t"),
            Some(String::from("the dentist"))
        );
        assert_eq!(phrase(" \n\t"), None);
        assert_eq!(phrase(""), None);
        // Unicode white space folds too.
        assert_eq!(
            phrase("a\u{a0}b\u{3000}c\u{85}d"),
            Some(String::from("a b c d"))
        );
    }

    #[test]
    fn the_probe_is_the_longest_run() {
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
    fn the_letters_of_each_script_fold() {
        // Issue #287: `école` did not find `ÉCOLE`.
        assert_eq!(snippet("ÉCOLE", "école").unwrap().hit, "ÉCOLE");
        assert!(snippet("ΟΔΟΣ", "οδοσ").is_some());
        // A final sigma folds by its upper case.
        assert!(snippet("ΟΔΟΣ", "οδος").is_some());
        assert!(snippet("ΟΔΌΣ", "οδός").is_some());
        assert!(snippet("école", "ecole").is_none(), "a mark is no case");
    }

    #[test]
    fn ascii_and_other_letters_never_fold_together() {
        // U+0130 folds to `i` and a dot. It is no ASCII `i`.
        assert!(snippet("\u{130}", "i").is_none());
        assert!(snippet("i", "\u{130}").is_none());
    }

    #[test]
    fn composed_and_decomposed_text_match() {
        // Issue #287: an NFC `café` did not find an NFD `café`.
        let found = snippet("un cafe\u{301} noir", "caf\u{e9}").unwrap();
        assert_eq!(found.hit, "caf\u{e9}");
        assert!(snippet("un caf\u{e9} noir", "cafe\u{301}").is_some());
        assert_eq!(phrase("cafe\u{301}"), Some(String::from("caf\u{e9}")));
        // Hangul jamo compose, an excluded letter stays split, and a
        // singleton becomes its target.
        assert!(snippet("\u{1100}\u{1161}", "\u{ac00}").is_some());
        assert!(snippet("\u{958}", "\u{915}\u{93c}").is_some());
        assert!(snippet("\u{2126}", "\u{3a9}").is_some());
    }

    #[test]
    fn a_hit_never_splits_a_letter_from_its_mark() {
        // Issue #287: `cafe` found an NFD `café`, and the accent fell
        // outside the hit.
        assert!(snippet("cafe\u{301}", "cafe").is_none());
        // U+0338 composes with no `e`, so it stays a mark after NFC.
        assert!(snippet("cafe\u{338} au lait", "cafe").is_none());
        assert!(snippet("cafe\u{338} au lait", "cafe\u{338}").is_some());
        assert!(snippet("cafe\u{338}", "cafe").is_none());
        // The find goes on past a refused place.
        assert_eq!(
            snippet("cafe\u{338} cafe", "cafe").unwrap().before,
            "cafe\u{338} "
        );
        assert!(snippet("cafe au lait", "cafe").is_some());
        // A spacing vowel sign, a variation selector and a skin tone have
        // no combining class, so a hit can end before them.
        assert!(snippet("भारतीय", "भारत").is_some());
        assert!(snippet("I \u{2764}\u{fe0f} tea", "\u{2764}").is_some());
        assert!(snippet("ok \u{1F44D}\u{1F3FD}", "\u{1F44D}").is_some());
        // The end of the text is a boundary.
        assert_eq!(snippet("un cafe", "cafe").unwrap().after, "");
    }

    #[test]
    fn the_probe_keeps_only_letters_that_sqlite_folds_the_same() {
        assert_eq!(probe(&phrase("\u{212A}iosk").unwrap()), "ios");
        assert_eq!(probe("école"), "cole");
        assert_eq!(probe("日本"), "");
        // NFC turns U+212A into `K`, so `k` never sifts.
        assert_eq!(probe("bookkeeper"), "eeper");
        assert_eq!(probe("a;b`c"), "a");
    }

    #[test]
    fn no_other_code_point_becomes_a_probe_letter() {
        // NFC of one code point that is not ASCII must hold no probe
        // character, in either case. If it does, the sift can drop a row.
        for code in 0x80..=0x0010_FFFF_u32 {
            let Some(other) = char::from_u32(code) else {
                continue;
            };
            let nfc: String = std::iter::once(other).nfc().collect();
            for c in nfc.chars() {
                assert!(
                    !sifts(c.to_ascii_lowercase()) && !sifts(c.to_ascii_uppercase()),
                    "U+{code:04X} gives {c:?}"
                );
            }
        }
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

        #[test]
        fn the_sift_never_drops_a_hit(
            before in hard_text(8),
            words in hard_text(6),
            after in hard_text(8),
            other in hard_text(12),
        ) {
            // SQLite sifts with `instr(lower(text), lower(probe))`, and
            // `lower` folds only ASCII.
            let Some(phrase) = phrase(&words) else {
                return Ok(());
            };
            let probe = probe(&phrase).to_ascii_lowercase();
            // Spaces keep the words apart, so the find must hit.
            let apart = format!("{before} {words} {after}");
            prop_assert!(snippet(&apart, &phrase).is_some(), "{apart:?}");
            let kelvin = format!("{before} {} {after}", words.replace(['k', 'K'], "\u{212A}"));
            for text in [format!("{before}{words}{after}"), apart, kelvin, other] {
                if snippet(&text, &phrase).is_some() {
                    prop_assert!(
                        text.to_ascii_lowercase().contains(&probe),
                        "{text:?} holds {phrase:?}, and the sift drops it by {probe:?}"
                    );
                }
            }
        }
    }
}
