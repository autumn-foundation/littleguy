//! The changes kernel (ADR `changes-between-two-times`): what became of an
//! entry of the memory between two times.
//!
//! The `changes` view of `explore` compares what the memory held at `since`
//! with what it held at `until`. An entry has the time it was added and,
//! when an edit replaced or removed it, the time it ended. [`fate`] gives
//! each entry one fate, by the as-of rule of [`crate::as_of::held`].
//!
//! `formal/verus/src/changes.rs` proves that an entry that stayed was held
//! at each time between the two, that an entry that passed was never held
//! at either, and that the counts add up: the memory held at `until` what
//! it held at `since`, plus what came, less what went. The body between
//! the mirror markers matches the proof. `verus_mirror` fails when they
//! drift.

use crate::as_of::held;
use crate::conflict::{date_len, split};

/// What became of an entry between two times.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Fate {
    /// The memory held it at neither time, nor at a time between them.
    Absent,
    /// It came after the first time and ended by the second.
    Passed,
    /// The memory held it at both times.
    Stayed,
    /// The memory held it at the second time only.
    Came,
    /// The memory held it at the first time only.
    Went,
}

/// The fate of an entry between `since` and `until`. The caller keeps
/// `since <= until`. The other values are those of [`held`]. An `undated`
/// entry never came: nothing tells when it was added.
#[must_use]
pub const fn fate(
    since: i64,
    until: i64,
    added_ms: i64,
    undated: bool,
    ended_ms: Option<i64>,
) -> Fate {
    // mirror-begin fate
    let then = held(since, added_ms, undated, ended_ms);
    let later = held(until, added_ms, undated, ended_ms);
    if then && later {
        Fate::Stayed
    } else if then {
        Fate::Went
    } else if later {
        Fate::Came
    } else if !undated && since < added_ms && added_ms <= until {
        Fate::Passed
    } else {
        Fate::Absent
    }
    // mirror-end fate
}

/// The text and the outside tag of the fact `entry`.
///
/// It leaves out the date and the episode list. Two versions with the same words say the same
/// thing. The pass can date a fact again, or cite one more episode for it.
#[must_use]
pub fn words(entry: &str) -> String {
    let (text, tag, _) = split(entry);
    format!("{}{tag}", &text[..text.len() - date_len(text)])
}

/// The characters before a difference that [`differ`] keeps.
const LEAD: usize = 80;

/// The parts of `from` and `to` that show where they first differ.
///
/// Each part holds at most `most` characters. Both start at one place, a
/// little before the first difference, so two long texts that share a
/// start never read as the same. An ellipsis marks each side that the cut
/// took text from. Two texts that both fit stay whole.
#[must_use]
pub fn differ(from: &str, to: &str, most: usize) -> (String, String) {
    if from.chars().count() <= most && to.chars().count() <= most {
        return (from.to_owned(), to.to_owned());
    }
    let same = from
        .chars()
        .zip(to.chars())
        .take_while(|(a, b)| a == b)
        .count();
    let start = same.saturating_sub(LEAD.min(most / 2));
    let part = |text: &str| {
        let mut rest = text.chars().skip(start);
        let mut part = String::from(if start > 0 { "…" } else { "" });
        part.extend(rest.by_ref().take(most));
        if rest.next().is_some() {
            part.push('…');
        }
        part
    };
    (part(from), part(to))
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn an_entry_has_the_fate_of_its_lifetime() {
        let fate = |added, ended| fate(10, 20, added, false, ended);
        assert_eq!(fate(5, None), Fate::Stayed);
        assert_eq!(fate(10, Some(21)), Fate::Stayed, "both ends count");
        assert_eq!(fate(5, Some(20)), Fate::Went, "an end is not held");
        assert_eq!(fate(11, None), Fate::Came);
        assert_eq!(fate(20, None), Fate::Came);
        assert_eq!(fate(11, Some(15)), Fate::Passed);
        assert_eq!(fate(5, Some(10)), Fate::Absent, "it ended before");
        assert_eq!(fate(21, None), Fate::Absent, "it came after");
    }

    #[test]
    fn an_undated_entry_never_came_or_passed() {
        assert_eq!(fate(10, 20, 15, true, None), Fate::Stayed);
        assert_eq!(fate(10, 20, 15, true, Some(18)), Fate::Went);
        assert_eq!(fate(10, 20, 15, true, Some(9)), Fate::Absent);
    }

    #[test]
    fn the_words_of_a_fact_leave_out_its_date_and_its_episodes() {
        assert_eq!(words("tea is green"), "tea is green");
        assert_eq!(words("tea is green (2026-12-01)"), "tea is green");
        assert_eq!(
            words("tea is green (2026-12-01) [episodes: e1, e2]"),
            words("tea is green (2026-12-20) [episodes: e1]")
        );
        assert_ne!(
            words("tea is green"),
            words(&crate::held::with_tag("tea is green")),
            "the outside tag says who wrote the fact"
        );
    }

    #[test]
    fn a_long_text_shows_where_it_differs() {
        assert_eq!(
            differ("soup", "salad", 400),
            ("soup".to_owned(), "salad".to_owned())
        );
        let long = "é".repeat(1_000);
        let (from, to) = differ(&format!("{long}soup"), &format!("{long}pie"), 400);
        assert_eq!(from, format!("…{}soup", "é".repeat(80)));
        assert_eq!(to, format!("…{}pie", "é".repeat(80)));
        let (from, to) = differ(&format!("a{long}"), "b", 400);
        assert_eq!(
            from,
            format!("a{}…", "é".repeat(399)),
            "a change at the start"
        );
        assert_eq!(to, "b");
    }

    proptest! {
        #[test]
        fn two_texts_that_differ_never_show_as_the_same(
            start in "[a-c]{0,60}",
            from in "[a-c]{0,60}",
            to in "[a-c]{0,60}",
            most in 1..40_usize,
        ) {
            let (from, to) = (format!("{start}{from}"), format!("{start}{to}"));
            let (a, b) = differ(&from, &to, most);
            prop_assert_eq!(a == b, from == to);
            prop_assert!(a.chars().count() <= most + 2, "the two ellipses");
        }

        #[test]
        fn the_counts_of_a_memory_add_up(
            entries in proptest::collection::vec(
                (0..40_i64, any::<bool>(), proptest::option::of(0..40_i64)),
                0..60,
            ),
            since in 0..40_i64,
            span in 0..40_i64,
        ) {
            let until = since + span;
            let count = |wanted: Fate| entries
                .iter()
                .filter(|(added, undated, ended)| {
                    fate(since, until, *added, *undated, *ended) == wanted
                })
                .count();
            let holds = |then: i64| entries
                .iter()
                .filter(|(added, undated, ended)| held(then, *added, *undated, *ended))
                .count();
            prop_assert_eq!(
                holds(until) + count(Fate::Went),
                holds(since) + count(Fate::Came)
            );
        }

        #[test]
        fn the_memory_held_an_absent_entry_at_no_time_between(
            added in 0..40_i64,
            life in 1..40_i64,
            since in 0..40_i64,
            span in 0..40_i64,
        ) {
            let until = since + span;
            let ended = Some(added + life);
            let ever = (since..=until).any(|then| held(then, added, false, ended));
            prop_assert_eq!(
                fate(since, until, added, false, ended) == Fate::Absent,
                !ever
            );
        }
    }
}
