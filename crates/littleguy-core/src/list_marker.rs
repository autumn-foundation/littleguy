//! The list markers and the `old` text of a memory edit (issue #241).
//!
//! The engine shows each memory entry after `- `. A model writes list items,
//! so the entry `- x` shows as `- - x`. A model also copies the shown line
//! `- x` into the `old` text of a replace. No entry holds `- x`, so the edit
//! fails.
//!
//! The engine trims `old`. Thus `old: "fact 1 "` becomes `fact 1`, and the
//! space that makes `old` unique is lost.
//!
//! [`entry_text`] removes the markers from a new entry. [`resolve_old`]
//! finds the one entry that the model means.
//!
//! `formal/verus/src/list_marker.rs` proves [`lead_end`]. Each body between
//! the mirror markers matches the proof. The test `verus_mirror` fails when
//! they drift.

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

/// Whether a blank or a marker is at `i`. The caller keeps `i` below the
/// length of `t`.
const fn in_lead(t: &[u8], i: usize) -> bool {
    // mirror-begin in_lead
    is_blank(t[i]) || marker_at(t, i) > 0
    // mirror-end in_lead
}

/// The end of the list markers at the start of `t`: the byte after the
/// blank of the last marker, or 0 when no marker starts `t`.
///
/// The cut removes only blanks and whole markers. It never splits a
/// character. After the cut, no marker follows blanks alone.
#[must_use]
pub const fn lead_end(t: &[u8]) -> usize {
    // mirror-begin lead_start
    let mut i = 0;
    let mut end = 0;
    // mirror-end lead_start
    while i < t.len() && in_lead(t, i) {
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
/// follows its `-`. `- 5 °C` loses its `-`.
#[must_use]
pub fn entry_text(text: &str) -> &str {
    let mut rest = text.trim();
    // `str::trim` also removes white space that is not a blank, such as
    // U+3000. A marker can come after that white space, so the loop cuts
    // again. Each turn removes at least one marker.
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
/// The engine trims `old` and needs one entry that holds it. When that
/// fails, the function tries `old` as given, then `old` with no list marker,
/// then that text trimmed. The first text that only one entry holds
/// identifies the entry. A text after a marker is a copy of a shown line,
/// so the entry must start with it. Equal entries count as one, as in the
/// engine.
///
/// An entry that holds the full text of the found entry also holds the
/// matched text. Only the found entry holds that text. Thus the engine
/// edits the found entry and no other.
#[must_use]
pub fn resolve_old(entries: &[String], old: &str) -> Option<String> {
    if !may_resolve(old) || find_unique(entries, old).is_some() {
        return None;
    }
    let cut = old.get(lead_end(old.as_bytes())..).unwrap_or_default();
    [(old, false), (cut, true), (entry_text(old), true)]
        .into_iter()
        .filter(|(part, _)| !part.trim().is_empty())
        .find_map(|(part, at_start)| {
            one_entry(entries, part)
                .filter(|entry| !at_start || entry_text(entry).starts_with(part.trim()))
                // The engine trims the text that the store sends. If the
                // entry has white space at an end, the trimmed text can
                // match more entries. It must also match only this entry.
                .filter(|entry| find_unique(entries, entry) == Some(*entry))
        })
        .cloned()
}

/// The entry that the engine edits for `old`, as its `find_unique` finds
/// it. The engine trims `old`, refuses an empty text, and takes any of
/// equal entries. `None` when no entry or more than one entry holds `old`.
#[must_use]
pub fn find_unique<'a>(entries: &'a [String], old: &str) -> Option<&'a String> {
    let old = old.trim();
    if old.is_empty() {
        return None;
    }
    one_entry(entries, old)
}

/// The entry that holds `part`, when every entry that holds it is equal.
fn one_entry<'a>(entries: &'a [String], part: &str) -> Option<&'a String> {
    let mut found = entries.iter().filter(|entry| entry.contains(part));
    let first = found.next()?;
    found.all(|entry| entry == first).then_some(first)
}

/// Whether [`resolve_old`] can change `old`: `old` has white space at an
/// end, or a list marker at its start. A store reads the block only then.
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
            // The second turn of the loop: a marker after U+3000.
            ("- \u{3000}- prefers tea", "prefers tea"),
            ("-\u{a0}x", "-\u{a0}x"),
            ("+ 1 for this", "1 for this"),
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
    fn a_shown_line_names_the_start_of_its_entry() {
        // The prompt shows `- prefers tea`, never `- tea`.
        let held = entries(&["prefers tea", "likes rain"]);
        assert_eq!(resolve_old(&held, "- tea"), None);
        assert_eq!(
            resolve_old(&held, "- prefers").as_deref(),
            Some("prefers tea")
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
    fn an_entry_with_padding_must_stay_unique_after_the_trim() {
        // `b ` is in `a b ` alone, but the engine trims `a b ` to `a b`,
        // which `a bc` holds too.
        let held = entries(&["a b ", "a bc"]);
        assert_eq!(resolve_old(&held, "b "), None);
    }

    #[test]
    fn find_unique_reads_old_as_the_engine_does() {
        let held = entries(&["fact 1 a", "fact 1 a", "fact 10 b"]);
        assert_eq!(
            find_unique(&held, " 1 a ").map(String::as_str),
            Some("fact 1 a")
        );
        assert_eq!(find_unique(&held, "fact 1"), None);
        assert_eq!(find_unique(&held, "  "), None);
        assert_eq!(find_unique(&held, "zz"), None);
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
        proptest::string::string_regex("[ab \\-*+\u{2022}\t\n\u{3000}]{0,6}").unwrap()
    }

    proptest! {
        #[test]
        fn the_cut_matches_the_proof(t in text()) {
            let bytes = t.as_bytes();
            let end = lead_end(bytes);
            prop_assert!(end <= bytes.len());
            prop_assert!(t.is_char_boundary(end));
            prop_assert!(end == 0 || matches!(bytes[end - 1], b' ' | b'\t'));
            // The cut removes only blanks and the bytes of markers.
            prop_assert!(
                bytes[..end]
                    .iter()
                    .all(|b| matches!(b, b' ' | b'\t' | b'-' | b'*' | b'+' | 226 | 128 | 162))
            );
            // After the cut, no marker follows blanks alone.
            let rest = &bytes[end..];
            let blanks = rest.iter().take_while(|b| matches!(b, b' ' | b'\t')).count();
            prop_assert_eq!(lead_end(&rest[blanks..]), 0);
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
