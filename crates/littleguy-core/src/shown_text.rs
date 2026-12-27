//! The text of a memory entry as the prompt shows it.
//!
//! The engine escapes each entry in the prompt: `&`, `<`, `>` and `"`
//! show as entities, and a line break shows as a space. The memory tool
//! compares `old` with the stored text. So a model that copies a shown
//! entry into `old` finds no entry, and the shown text that it writes back
//! stays escaped in the memory.
//!
//! [`find`] finds the entry of a copied `old`. [`new_text`] undoes the
//! escape of the text that takes its place.

use std::borrow::Cow;

use crate::list_marker;

/// The characters that the engine escapes, with their entities.
const ENTITIES: [(char, &str); 4] = [
    ('&', "&amp;"),
    ('<', "&lt;"),
    ('>', "&gt;"),
    ('"', "&quot;"),
];

/// `text` with each line break as a space, as the prompt shows an entry.
#[must_use]
pub fn one_line(text: &str) -> String {
    text.replace(['\n', '\r', '\u{2028}', '\u{2029}'], " ")
}

/// `text` with one level of the engine escape undone. `&amp;lt;` becomes
/// `&lt;`, not `<`.
#[must_use]
pub fn unescape(text: &str) -> String {
    undo(text, |_, _| true)
}

/// `text` with each entity that `wanted` picks as its character, in one
/// pass.
fn undo(text: &str, wanted: impl Fn(char, &str) -> bool) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        let (before, from) = rest.split_at(at);
        out.push_str(before);
        let hit = ENTITIES
            .iter()
            .find(|(raw, entity)| from.starts_with(entity) && wanted(*raw, entity));
        let len = if let Some((raw, entity)) = hit {
            out.push(*raw);
            entity.len()
        } else {
            out.push('&');
            1
        };
        rest = from.get(len..).unwrap_or_default();
    }
    out.push_str(rest);
    out
}

/// The entry that an edit means.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Found<'a> {
    /// The stored text of the entry.
    pub entry: &'a str,
    /// Whether only the shown text of the entry holds `old`.
    pub shown: bool,
}

/// The entry of `entries` whose stored text or shown text `old` names, or
/// `None` when no single entry fits.
///
/// The stored text goes first, so an entry about `&lt;` stays reachable. A
/// `shown` entry is safe as the `old` of the engine: its full text names
/// this entry alone.
#[must_use]
pub fn find<'a>(entries: &'a [String], old: &str) -> Option<Found<'a>> {
    if let Some(entry) = list_marker::find_unique(entries, old) {
        return Some(Found {
            entry,
            shown: false,
        });
    }
    if let Some(entry) = list_marker::resolve_old(entries, old)
        .and_then(|found| entries.iter().find(|entry| **entry == found))
    {
        return Some(Found {
            entry,
            shown: false,
        });
    }
    // More than one stored entry can hold `old`. The engine then asks for more
    // text. A shown match would edit an entry that `old` does not name.
    let stored = list_marker::entry_text(old);
    if entries.iter().any(|entry| entry.contains(stored)) {
        return None;
    }
    let lines: Vec<String> = entries.iter().map(|entry| one_line(entry)).collect();
    let old = unescape(&one_line(old));
    let line = list_marker::find_unique(&lines, &old)
        .cloned()
        .or_else(|| list_marker::resolve_old(&lines, &old))?;
    let mut same = entries
        .iter()
        .zip(&lines)
        .filter(|(_, shown)| **shown == line)
        .map(|(entry, _)| entry);
    let entry = same.next()?;
    // Two entries can differ only in a line break. The shown text does not
    // tell them apart.
    if same.any(|other| other != entry) || list_marker::find_unique(entries, entry).is_none() {
        return None;
    }
    Some(Found { entry, shown: true })
}

/// The stored form of `text`, which takes the place of the entry `found`.
///
/// After a shown `old`, the model wrote from the prompt, so each entity in
/// `text` is an escape. After a stored `old`, an entity is an escape only
/// when the entry holds its character and not the entity itself. So an
/// entry can still tell of `&lt;`.
#[must_use]
pub fn new_text<'t>(found: Found<'_>, text: &'t str) -> Cow<'t, str> {
    if !text.contains('&') {
        return Cow::Borrowed(text);
    }
    Cow::Owned(undo(text, |raw, entity| {
        found.shown || (found.entry.contains(raw) && !found.entry.contains(entity))
    }))
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn entries(texts: &[&str]) -> Vec<String> {
        texts.iter().map(|text| (*text).to_owned()).collect()
    }

    /// The escape of the engine, `memory::escape`.
    fn escape(text: &str) -> String {
        one_line(text)
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
    }

    #[test]
    fn a_shown_text_finds_its_stored_entry() {
        let held = entries(&["run <id> of \"reader\"", "R&D\nplans", "tea"]);
        for (old, entry) in [
            ("run &lt;id&gt;", &held[0]),
            ("&quot;reader&quot;", &held[0]),
            ("- run &lt;id&gt; of", &held[0]),
            ("R&amp;D plans", &held[1]),
            // A copy that the model unescaped in part.
            ("<id> of &quot;reader", &held[0]),
        ] {
            let found = find(&held, old);
            assert_eq!(found, Some(Found { entry, shown: true }), "{old:?}");
        }
    }

    #[test]
    fn the_stored_text_goes_first() {
        let held = entries(&["write &lt; in HTML", "a < b"]);
        let found = find(&held, "&lt;").unwrap();
        assert_eq!((found.entry, found.shown), (held[0].as_str(), false));
    }

    #[test]
    fn no_single_entry_finds_nothing() {
        let held = entries(&["a <b> c", "a <b> d", "x\ny", "x y"]);
        assert_eq!(find(&held, "a &lt;b&gt;"), None);
        assert_eq!(find(&held, "&lt;z&gt;"), None);
        assert_eq!(find(&held, ""), None);
        // The shown text of `x\ny` is the stored text of `x y`.
        assert_eq!(find(&held, "x y").map(|found| found.entry), Some("x y"));
        let twins = entries(&["<x>\ny", "<x> y"]);
        assert_eq!(find(&twins, "&lt;x&gt; y"), None);
    }

    #[test]
    fn an_old_text_that_stored_entries_share_stays_ambiguous() {
        let held = entries(&["write &lt; in HTML", "escape &lt; in XML", "run <id>"]);
        assert_eq!(find(&held, "&lt;"), None);
        assert_eq!(find(&held, "- &lt;"), None);
        assert!(find(&held, "run &lt;").is_some());
    }

    #[test]
    fn a_new_text_from_the_prompt_loses_its_escape() {
        let shown = Found {
            entry: "a",
            shown: true,
        };
        assert_eq!(new_text(shown, "&lt;id&gt; &amp;lt; &x"), "<id> &lt; &x");
        // `old` named a plain part, and the rest came from the prompt.
        let stored = Found {
            entry: "path <owner>/x",
            shown: false,
        };
        assert_eq!(
            new_text(stored, "path &lt;owner&gt;/y &quot;"),
            "path <owner>/y &quot;"
        );
    }

    #[test]
    fn an_entity_that_is_text_stays() {
        for entry in ["write &lt; for <", "plain"] {
            let found = Found {
                entry,
                shown: false,
            };
            assert_eq!(new_text(found, "write &lt; now"), "write &lt; now");
        }
    }

    proptest! {
        #[test]
        fn unescape_undoes_the_escape(text in "[a&;<>\"ltgamp\n]{0,12}") {
            prop_assert_eq!(unescape(&escape(&text)), one_line(&text));
        }

        #[test]
        fn a_shown_entry_is_the_one_the_engine_edits(
            held in proptest::collection::vec("[ab&;<\"\n -]{0,5}", 0..5),
            old in "[ab&;<\"\n -]{0,5}",
        ) {
            if let Some(found) = find(&held, &escape(&old)) {
                let entry = list_marker::find_unique(&held, found.entry);
                if found.shown {
                    prop_assert_eq!(entry.map(String::as_str), Some(found.entry));
                }
            }
        }
    }
}
