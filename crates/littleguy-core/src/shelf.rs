//! The shelf kernel (ADR `the-owner-sees-which-skills-earn-their-place`):
//! which kept skills the conversations of the owner read, and which ones
//! only sit on the shelf.
//!
//! The gate log records each skill that a message op or a tick loaded, with or
//! without a gate. The skills folder holds each kept skill. Nothing set
//! the two side by side. This kernel does. Each skill gets a standing:
//!
//! - [`Standing::Used`]: an op of the window loaded it.
//! - [`Standing::Fresh`]: no op loaded it, but its file changed inside
//!   the window, so it is too soon to judge.
//! - [`Standing::Idle`]: no op loaded it, and its file is older than the
//!   window. It is a skill to retire, or to describe better.
//!
//! An idle skill that the system prompt lists costs its listing line in
//! every model call. The kernel adds those lines up.
//!
//! `formal/verus/src/shelf.rs` proves [`standing`]. Its body between the
//! mirror markers matches the proof. `verus_mirror` fails when they drift.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// The milliseconds of one day.
pub const DAY_MS: i64 = 86_400_000;

/// The default window, in days: four weeks.
pub const DEFAULT_DAYS: u32 = 28;

/// The widest window, in days.
pub const MAX_DAYS: u32 = 90;

/// How a skill stood in the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Standing {
    /// No op loaded it, and its file is older than the window.
    Idle,
    /// No op loaded it, and its file changed inside the window.
    Fresh,
    /// An op of the window loaded it.
    Used,
}

impl Standing {
    /// The word of the standing, as the page and the CLI show it.
    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Fresh => "fresh",
            Self::Used => "used",
        }
    }
}

/// The standing of a skill in a window that starts at `since_ms`.
///
/// `loaded` ops of the window loaded it, and its file changed at
/// `changed_ms`. A load wins. A skill with no load is fresh when its file
/// changed after the start, and idle otherwise.
#[must_use]
pub const fn standing(loaded: u64, changed_ms: i64, since_ms: i64) -> Standing {
    // mirror-begin standing
    if loaded > 0 {
        Standing::Used
    } else if changed_ms > since_ms {
        Standing::Fresh
    } else {
        Standing::Idle
    }
    // mirror-end standing
}

/// The days of a window: [`DEFAULT_DAYS`] when unset, and between one
/// and [`MAX_DAYS`].
#[must_use]
pub fn days_of(days: Option<u32>) -> u32 {
    days.unwrap_or(DEFAULT_DAYS).clamp(1, MAX_DAYS)
}

/// The start of a window of `days` days up to `now_ms`.
#[must_use]
pub fn since_ms(now_ms: i64, days: u32) -> i64 {
    now_ms.saturating_sub(i64::from(days).saturating_mul(DAY_MS))
}

/// The characters of the line that the engine lists for a skill in the
/// system prompt: ``- `name`: description`` and a line end.
#[must_use]
pub fn listing_chars(name: &str, description: &str) -> u64 {
    let chars = "- ``: \n".chars().count() + name.chars().count() + description.chars().count();
    u64::try_from(chars).unwrap_or(u64::MAX)
}

/// One kept skill, as the skills folder holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Kept {
    /// The name of the skill.
    pub name: String,
    /// When its file last changed, in epoch milliseconds. `None` when the
    /// file has no time, which counts as a change now.
    pub changed_ms: Option<i64>,
    /// Whether the system prompt lists it: no catalog, or a core skill.
    pub listed: bool,
    /// The characters of its line in the listing.
    pub listing_chars: u64,
}

/// The loads of one skill in the window, from the gate log.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Loads {
    /// The name of the skill.
    pub name: String,
    /// The ops that loaded it.
    pub loaded: u64,
    /// The ops whose gate line named it.
    pub named: u64,
    /// The newest op that loaded it, in epoch milliseconds.
    pub last_ms: Option<i64>,
}

/// One skill of the shelf.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Row {
    /// The name of the skill.
    pub name: String,
    /// How it stood in the window.
    pub standing: Standing,
    /// The ops of the window that loaded it.
    pub loaded: u64,
    /// The ops of the window whose gate line named it.
    pub named: u64,
    /// The newest op that loaded it, in epoch milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_ms: Option<i64>,
    /// Whether the system prompt lists it.
    pub listed: bool,
    /// The characters of its line in the listing.
    pub listing_chars: u64,
}

/// The shelf: each kept skill with its standing, idle first.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shelf {
    /// The skills: idle, then fresh, then used. Idle skills that the
    /// prompt lists come first, used skills with the most loads first,
    /// then by name.
    pub rows: Vec<Row>,
    /// The idle skills.
    pub idle: u32,
    /// The idle skills that the system prompt lists.
    pub idle_listed: u32,
    /// The characters that the idle skills add to each system prompt.
    pub idle_listing_chars: u64,
}

/// The shelf of `kept` beside the `loads` of a window that starts at
/// `since_ms`, read at `now_ms`. A load of a skill that the folder no
/// longer holds does not count.
#[must_use]
pub fn tally(kept: &[Kept], loads: &[Loads], since_ms: i64, now_ms: i64) -> Shelf {
    let by_name: BTreeMap<&str, &Loads> =
        loads.iter().map(|row| (row.name.as_str(), row)).collect();
    let mut rows: Vec<Row> = kept
        .iter()
        .map(|skill| {
            let found = by_name.get(skill.name.as_str());
            let loaded = found.map_or(0, |row| row.loaded);
            Row {
                name: skill.name.clone(),
                standing: standing(loaded, skill.changed_ms.unwrap_or(now_ms), since_ms),
                loaded,
                named: found.map_or(0, |row| row.named),
                last_ms: found.and_then(|row| row.last_ms),
                listed: skill.listed,
                listing_chars: skill.listing_chars,
            }
        })
        .collect();
    rows.sort_by(|a, b| {
        a.standing
            .cmp(&b.standing)
            .then_with(|| b.listed.cmp(&a.listed))
            .then_with(|| b.loaded.cmp(&a.loaded))
            .then_with(|| a.name.cmp(&b.name))
    });
    let idle_rows = rows.iter().filter(|row| row.standing == Standing::Idle);
    let listed_rows = idle_rows.clone().filter(|row| row.listed);
    let idle = u32::try_from(idle_rows.count()).unwrap_or(u32::MAX);
    let idle_listed = u32::try_from(listed_rows.clone().count()).unwrap_or(u32::MAX);
    let idle_listing_chars =
        listed_rows.fold(0_u64, |sum, row| sum.saturating_add(row.listing_chars));
    Shelf {
        rows,
        idle,
        idle_listed,
        idle_listing_chars,
    }
}

/// What the owner can do about the idle skills of `shelf`, when the
/// skill catalog is `catalog`. `None` with no idle skill.
#[must_use]
pub fn advice(shelf: &Shelf, catalog: bool) -> Option<String> {
    let hidden = shelf.idle.saturating_sub(shelf.idle_listed);
    let mut parts = Vec::new();
    if shelf.idle_listed > 0 {
        let (count, sit, them) = idle_words(shelf.idle_listed, "", ("sits", "sit"));
        let way = if catalog {
            format!("take {them} out of `[skills] catalog_keep`")
        } else {
            String::from("turn `[skills] catalog` on, so only the core skills stay")
        };
        parts.push(format!(
            "{count} {sit} in each system prompt, about {} characters. Retire {them}, or {way}.",
            shelf.idle_listing_chars
        ));
    }
    if hidden > 0 {
        let more = if shelf.idle_listed > 0 { " more" } else { "" };
        let (count, wait, them) = idle_words(hidden, more, ("waits", "wait"));
        parts.push(format!(
            "{count} {wait} behind the skill catalog, out of the prompt. Retire {them} \
             to keep `discover_skills` short."
        ));
    }
    (!parts.is_empty()).then(|| parts.join(" "))
}

/// The count, the verb and the pronoun of `n` idle skills, with `more`
/// after the number. `verbs` holds the verb for one skill and for many.
fn idle_words(
    n: u32,
    more: &str,
    verbs: (&'static str, &'static str),
) -> (String, &'static str, &'static str) {
    if n == 1 {
        (format!("1{more} idle skill"), verbs.0, "it")
    } else {
        (format!("{n}{more} idle skills"), verbs.1, "them")
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    /// 2026-12-15T12:00:00Z.
    const NOW: i64 = 1_797_336_000_000;

    fn kept(name: &str, age_days: i64, listed: bool) -> Kept {
        Kept {
            name: name.to_owned(),
            changed_ms: Some(NOW - age_days * DAY_MS),
            listed,
            listing_chars: listing_chars(name, "does a thing"),
        }
    }

    fn loads(name: &str, loaded: u64, named: u64) -> Loads {
        Loads {
            name: name.to_owned(),
            loaded,
            named,
            last_ms: (loaded > 0).then_some(NOW - DAY_MS),
        }
    }

    #[test]
    fn a_load_wins_and_an_old_unread_skill_is_idle() {
        assert_eq!(standing(1, NOW, NOW - DAY_MS), Standing::Used);
        assert_eq!(standing(0, NOW, NOW - DAY_MS), Standing::Fresh);
        assert_eq!(standing(0, NOW - 2 * DAY_MS, NOW - DAY_MS), Standing::Idle);
    }

    #[test]
    fn a_skill_that_changed_at_the_start_of_the_window_is_idle() {
        assert_eq!(standing(0, NOW - DAY_MS, NOW - DAY_MS), Standing::Idle);
    }

    #[test]
    fn the_shelf_puts_the_idle_skills_first_and_adds_their_listing() {
        let since = since_ms(NOW, 28);
        let shelf = tally(
            &[
                kept("read-a-page", 60, true),
                kept("triage-inbox", 60, false),
                kept("weekly-review", 60, true),
                kept("draft-reply", 3, false),
                kept("plan-trip", 40, false),
            ],
            &[
                loads("read-a-page", 9, 4),
                loads("plan-trip", 2, 0),
                loads("triage-inbox", 0, 3),
                loads("retired-skill", 5, 0),
            ],
            since,
            NOW,
        );
        let names: Vec<(&str, Standing)> = shelf
            .rows
            .iter()
            .map(|row| (row.name.as_str(), row.standing))
            .collect();
        assert_eq!(
            names,
            vec![
                ("weekly-review", Standing::Idle),
                ("triage-inbox", Standing::Idle),
                ("draft-reply", Standing::Fresh),
                ("read-a-page", Standing::Used),
                ("plan-trip", Standing::Used),
            ]
        );
        assert_eq!(shelf.idle, 2);
        assert_eq!(
            shelf.idle_listing_chars,
            listing_chars("weekly-review", "does a thing"),
            "only the listed idle skill costs the prompt"
        );
        assert_eq!(shelf.rows[1].named, 3, "the gate named it, no op read it");
        assert_eq!(shelf.rows[3].last_ms, Some(NOW - DAY_MS));
    }

    #[test]
    fn the_advice_names_the_cost_and_the_way_out() {
        let since = since_ms(NOW, 28);
        let listed = tally(&[kept("a", 60, true), kept("b", 60, true)], &[], since, NOW);
        let text = advice(&listed, true).unwrap();
        assert!(text.starts_with("2 idle skills sit in each system prompt, about "));
        assert!(text.ends_with("take them out of `[skills] catalog_keep`."));
        let text = advice(&listed, false).unwrap();
        assert!(text.ends_with("turn `[skills] catalog` on, so only the core skills stay."));
        let hidden = tally(&[kept("a", 60, false)], &[], since, NOW);
        assert_eq!(
            advice(&hidden, true).unwrap(),
            "1 idle skill waits behind the skill catalog, out of the prompt. Retire it to keep \
             `discover_skills` short."
        );
        let both = tally(
            &[kept("a", 60, true), kept("b", 60, false)],
            &[],
            since,
            NOW,
        );
        let text = advice(&both, true).unwrap();
        assert!(
            text.starts_with("1 idle skill sits in each system prompt, about "),
            "{text}"
        );
        assert!(text.contains("Retire it, or take it out of `[skills] catalog_keep`. "));
        assert!(text.ends_with("1 more idle skill waits behind the skill catalog, out of the prompt. Retire it to keep `discover_skills` short."));
        let used = tally(&[kept("a", 60, true)], &[loads("a", 1, 0)], since, NOW);
        assert_eq!(advice(&used, true), None);
    }

    #[test]
    fn a_skill_with_no_file_time_is_never_idle() {
        let mut skill = kept("odd", 60, true);
        skill.changed_ms = None;
        let shelf = tally(&[skill], &[], since_ms(NOW, 28), NOW);
        assert_eq!(shelf.rows[0].standing, Standing::Fresh);
        assert_eq!(shelf.idle, 0);
    }

    #[test]
    fn an_empty_shelf_is_empty() {
        assert_eq!(tally(&[], &[loads("x", 3, 0)], 0, NOW), Shelf::default());
    }

    #[test]
    fn the_listing_line_counts_its_marks() {
        assert_eq!(listing_chars("ab", "cde"), 7 + 2 + 3);
        assert_eq!(listing_chars("é", ""), 7 + 1, "it counts characters");
    }

    #[test]
    fn the_window_stays_between_one_day_and_ninety() {
        assert_eq!(days_of(None), DEFAULT_DAYS);
        assert_eq!(days_of(Some(0)), 1);
        assert_eq!(days_of(Some(500)), MAX_DAYS);
        assert_eq!(since_ms(NOW, 2), NOW - 2 * DAY_MS);
        assert_eq!(since_ms(i64::MIN + 1, 90), i64::MIN);
    }

    #[test]
    fn the_standing_serializes_as_a_word() {
        assert_eq!(serde_json::to_string(&Standing::Idle).unwrap(), "\"idle\"");
        assert_eq!(Standing::Fresh.word(), "fresh");
        assert_eq!(Standing::Used.word(), "used");
    }

    proptest! {
        /// Each kept skill gets one row, and the idle count and cost match
        /// the rows.
        #[test]
        fn each_skill_gets_one_row(
            skills in proptest::collection::btree_map("[a-z]{1,6}", (0_i64..100, any::<bool>(), 0_u64..3), 0..12),
            days in 1_u32..90,
        ) {
            let since = since_ms(NOW, days);
            let books: Vec<Kept> = skills
                .iter()
                .map(|(name, (age, listed, _))| kept(name, *age, *listed))
                .collect();
            let reads: Vec<Loads> = skills
                .iter()
                .map(|(name, (_, _, loaded))| loads(name, *loaded, 0))
                .collect();
            let shelf = tally(&books, &reads, since, NOW);
            prop_assert_eq!(shelf.rows.len(), books.len());
            let idle: Vec<&Row> = shelf.rows.iter().filter(|row| row.standing == Standing::Idle).collect();
            prop_assert_eq!(shelf.idle as usize, idle.len());
            prop_assert_eq!(shelf.idle_listed as usize, idle.iter().filter(|row| row.listed).count());
            prop_assert_eq!(
                shelf.idle_listing_chars,
                idle.iter().filter(|row| row.listed).map(|row| row.listing_chars).sum::<u64>()
            );
            for row in &shelf.rows {
                prop_assert_eq!(row.standing == Standing::Used, row.loaded > 0);
            }
            prop_assert!(shelf.rows.windows(2).all(|pair| pair[0].standing <= pair[1].standing));
        }
    }
}
