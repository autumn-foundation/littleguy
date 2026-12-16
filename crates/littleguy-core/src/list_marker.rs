//! The list markers and the `old` text of a memory edit (issue #241).
//!
//! The engine shows each memory entry after `- `. A model writes list items,
//! so an entry `- x` shows as `- - x`. A model also copies the shown line,
//! `- x`, into the `old` text of a replace. No entry holds `- x`, so the
//! edit fails.
//!
//! The engine trims `old`. So `old: "fact 1 "` reads as `fact 1`, and the
//! space that made it unique goes.
//!
//! [`entry_text`] removes the markers from a new entry. [`resolve_old`]
//! finds the one entry that the model means.
//!
//! `formal/verus/src/list_marker.rs` proves [`lead_end`]. Each body between
//! the mirror markers matches the proof, and `verus_mirror` fails when they
//! drift.

/// Whether `b` is a blank: a space (32) or a tab (9).
const fn is_blank(b: u8) -> bool {
    // mirror-begin is_blank
    b == 32 || b == 9
    // mirror-end is_blank
}

/// The length of the marker at `i` with the blank after it, or 0. A marker
/// is `-`, `*` or `+`, or `•` (U+2022, bytes 226 128 162). The caller keeps
/// `i` below the length of `t`.
const fn marker_at(t: &[u8], i: usize) -> usize {
    // mirror-begin marker_at
    if t.len() - i >= 2 && (t[i] == 45 || t[i] == 42 || t[i] == 43) && is_blank(t[i + 1]) {
        2
    } else if t.len() - i >= 4
        && t[i] == 226
        && t[i + 1] == 128
        && t[i + 2] == 162
        && is_blank(t[i + 3])
    {
        4
    } else {
        0
    }
    // mirror-end marker_at
}

/// The end of the list markers at the start of `t`: the byte after the
/// blank of the last marker, or 0 when no marker starts `t`.
///
/// The cut removes only blanks and markers, and it never splits a
/// character. After the cut, no marker follows blanks alone.
#[must_use]
pub const fn lead_end(t: &[u8]) -> usize {
    // mirror-begin lead_start
    let mut i = 0;
    let mut end = 0;
    // mirror-end lead_start
    while i < t.len() && (is_blank(t[i]) || marker_at(t, i) > 0) {
        // mirror-begin lead_step
        if is_blank(t[i]) {
            i += 1;
        } else {
            i += marker_at(t, i);
            end = i;
        }
        // mirror-end lead_step
    }
    // mirror-begin lead_tail
    end
    // mirror-end lead_tail
}

/// `text` with no list marker at its start and no white space at its ends.
///
/// `- prefers tea` becomes `prefers tea`. `-5 °C` stays, because no blank
/// follows its `-`.
#[must_use]
pub fn entry_text(text: &str) -> &str {
    let mut rest = text.trim();
    // `str::trim` removes more white space than a blank, so a marker can
    // follow it. Each turn removes at least one marker.
    loop {
        match lead_end(rest.as_bytes()) {
            0 => return rest,
            end => rest = rest.get(end..).unwrap_or_default().trim(),
        }
    }
}

/// The full text of the entry that `old` means, or `None` to send `old` as
/// it is.
///
/// The engine trims `old` and needs exactly one entry that holds it. When
/// that fails, this tries `old` as given, then `old` with no list marker,
/// then that text trimmed. The first text that one entry alone holds names
/// it. Equal entries count as one, as in the engine.
///
/// The full text of the entry is unique: an entry that holds it also holds
/// `old`. So the engine then edits that entry and no other.
#[must_use]
pub fn resolve_old(entries: &[String], old: &str) -> Option<String> {
    if !may_resolve(old) || one_entry(entries, old.trim()).is_some() {
        return None;
    }
    let cut = old.get(lead_end(old.as_bytes())..).unwrap_or_default();
    [old, cut, entry_text(old)]
        .into_iter()
        .filter(|part| !part.trim().is_empty())
        .find_map(|part| {
            // The engine trims the text that this sends. An entry with
            // white space at an end can then name more entries, so it
            // must still name one alone.
            one_entry(entries, part)
                .filter(|entry| one_entry(entries, entry.trim()) == Some(*entry))
        })
        .cloned()
}

/// The entry that holds `part`, when every entry that holds it is equal.
fn one_entry<'a>(entries: &'a [String], part: &str) -> Option<&'a String> {
    let mut found = entries.iter().filter(|entry| entry.contains(part));
    let first = found.next()?;
    found.all(|entry| entry == first).then_some(first)
}

/// Whether [`resolve_old`] can change `old`: it has white space at an end,
/// or a list marker at its start. A store reads the block only then.
#[must_use]
pub fn may_resolve(old: &str) -> bool {
    old.trim() != old || lead_end(old.as_bytes()) > 0
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn entries(texts: &[&str]) -> Vec<String> {
        texts.iter().map(|text| (*text).to_owned()).collect()
    }

    #[test]
    fn a_marker_and_its_blank_go() {
        for (text, end) in [
            ("- x", 2),
            ("* x", 2),
            ("+ x", 2),
            ("-\tx", 2),
            ("• x", 4),
            ("- - x", 4),
            ("  - x", 4),
            ("- ", 2),
        ] {
            assert_eq!(lead_end(text.as_bytes()), end, "{text:?}");
        }
    }

    #[test]
    fn a_dash_that_is_part_of_the_text_stays() {
        for text in ["-x", "-5 °C", "--verbose", "x - y", "-", "", "  x", "•x"] {
            assert_eq!(lead_end(text.as_bytes()), 0, "{text:?}");
        }
    }

    #[test]
    fn an_entry_loses_its_list_marker() {
        for (text, entry) in [
            ("- prefers tea", "prefers tea"),
            ("  - - prefers tea ", "prefers tea"),
            ("• prefers tea", "prefers tea"),
            // A space that `str::trim` removes, and a blank does not.
            ("\u{3000}- prefers tea", "prefers tea"),
            ("-5 °C outside", "-5 °C outside"),
            ("prefers tea", "prefers tea"),
            ("- ", "-"),
        ] {
            assert_eq!(entry_text(text), entry, "{text:?}");
        }
    }

    #[test]
    fn a_trailing_space_tells_the_entries_apart() {
        // Issue #241: the engine reads `fact 1`, which all three hold.
        let held = entries(&["fact 1 a", "fact 10 b", "fact 11 c"]);
        assert!(may_resolve("fact 1 "));
        assert_eq!(resolve_old(&held, "fact 1 ").as_deref(), Some("fact 1 a"));
    }

    #[test]
    fn an_old_text_copied_from_the_prompt_finds_its_entry() {
        let held = entries(&["prefers tea", "likes rain"]);
        assert!(may_resolve("- prefers tea"));
        assert_eq!(
            resolve_old(&held, "- prefers tea").as_deref(),
            Some("prefers tea")
        );
        // An entry from before the fix keeps its dash, and shows as `- - x`.
        let legacy = entries(&["- prefers tea", "likes rain"]);
        assert_eq!(
            resolve_old(&legacy, "- - prefers tea").as_deref(),
            Some("- prefers tea")
        );
    }

    #[test]
    fn what_the_engine_finds_stays_as_it_is() {
        // The engine finds `- x` in `a - x`: the dash is text here.
        let held = entries(&["a - x", "x y"]);
        assert_eq!(resolve_old(&held, "- x"), None);
        // No padding and no marker: nothing to do.
        assert!(!may_resolve("fact 1"));
        assert_eq!(resolve_old(&entries(&["fact 1"]), "fact 1"), None);
        // Equal entries are one entry to the engine.
        let twins = entries(&["a b", "a b", "a c"]);
        assert_eq!(resolve_old(&twins, "a b "), None);
    }

    #[test]
    fn no_unique_entry_leaves_old_for_the_engine_error() {
        let held = entries(&["fact 1 a", "fact 10 b"]);
        assert_eq!(resolve_old(&held, " fact 1"), None);
        assert_eq!(resolve_old(&held, "fact "), None);
        assert_eq!(resolve_old(&held, "no such "), None);
        assert_eq!(resolve_old(&held, "   "), None);
        assert_eq!(resolve_old(&held, "- "), None);
        assert_eq!(resolve_old(&[], "- x"), None);
    }

    /// Short texts of few letters, so entries often hold each other.
    fn text() -> impl Strategy<Value = String> {
        proptest::string::string_regex("[ab \\-*\u{2022}\t]{0,6}").unwrap()
    }

    proptest! {
        #[test]
        fn the_cut_matches_the_proof(t in text()) {
            let bytes = t.as_bytes();
            let end = lead_end(bytes);
            prop_assert!(end <= bytes.len());
            prop_assert!(t.is_char_boundary(end));
            prop_assert!(end == 0 || matches!(bytes[end - 1], b' ' | b'\t'));
        }

        #[test]
        fn an_entry_text_is_stable(t in text()) {
            let once = entry_text(&t);
            prop_assert_eq!(entry_text(once), once);
            prop_assert_eq!(once.trim(), once);
            prop_assert_eq!(lead_end(once.as_bytes()), 0);
        }

        #[test]
        fn a_resolved_entry_is_the_one_the_engine_edits(
            held in proptest::collection::vec(text(), 0..5),
            old in text(),
        ) {
            if let Some(entry) = resolve_old(&held, &old) {
                prop_assert!(may_resolve(&old));
                prop_assert!(held.contains(&entry));
                // The engine trims `old` and needs one entry alone.
                let key = entry.trim();
                prop_assert!(!key.is_empty());
                for other in &held {
                    if other.contains(key) {
                        prop_assert_eq!(other, &entry);
                    }
                }
                // The entry holds a text that the model gave.
                let cut = &old[lead_end(old.as_bytes())..];
                prop_assert!(
                    entry.contains(old.as_str())
                        || entry.contains(cut)
                        || entry.contains(entry_text(&old))
                );
            }
        }
    }
}
