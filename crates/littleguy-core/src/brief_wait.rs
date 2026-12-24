//! The brief-wait kernel (ADR `the-brief-meets-the-owner`): how long the
//! morning brief waits each day before the owner writes, and the time
//! that would have it ready just before them.
//!
//! The tick log says when each brief ran. The history says
//! when the owner first wrote each morning. This kernel puts the two side
//! by side for each local day of a window: the minute of the brief, the
//! minute of the first turn of the owner after the start of the day, and
//! the wait between them. A brief that waits hours goes stale; a brief
//! that comes after the owner already wrote comes too late. The median
//! first turn, less [`LEAD_MINUTES`], is the time to suggest.
//!
//! The daemon turns each time into a local date and a minute of the day
//! in the zone of the brief. This kernel knows no time zone.
//!
//! `formal/verus/src/brief_wait.rs` proves [`wait`] and [`slot_before`].
//! Each body between the mirror markers matches the proof.
//! `verus_mirror` fails when they drift.

use serde::{Deserialize, Serialize};

use crate::plural::counted;

/// The default window, in days: four weeks, so each weekday counts four
/// times.
pub const DEFAULT_DAYS: u32 = 28;

/// The widest window, in days, as wide as the rhythm.
pub const MAX_DAYS: u32 = crate::rhythm::MAX_DAYS;

/// The minutes of one day.
pub const DAY_MINUTES: u32 = 24 * 60;

/// The minute that starts a morning: 04:00. A turn before it belongs to
/// the night before, unless the brief itself comes earlier.
pub const DAY_START_MINUTE: u32 = 4 * 60;

/// How many minutes before the first turn of the owner the suggested
/// brief lands.
pub const LEAD_MINUTES: u32 = 15;

/// The step of a suggested time, in minutes: a brief lands on a round
/// five minutes.
pub const STEP_MINUTES: u32 = 5;

/// The fewest mornings with a turn that tell a time. Fewer mornings are
/// chance.
pub const MIN_MORNINGS: u64 = 5;

/// The smallest move of the brief worth a suggestion, in minutes.
pub const MIN_SHIFT_MINUTES: u32 = 30;

/// The minutes from a brief at `brief` to a first turn at `first`, both
/// minutes of one day. `None` when the owner wrote first.
#[must_use]
pub const fn wait(brief: u32, first: u32) -> Option<u32> {
    // mirror-begin wait
    if first >= brief {
        Some(first - brief)
    } else {
        None
    }
    // mirror-end wait
}

/// The round minute [`LEAD_MINUTES`] or a little more before `minute`, on
/// a step of [`STEP_MINUTES`]. Midnight for a minute too early to lead.
#[must_use]
pub const fn slot_before(minute: u32) -> u32 {
    // mirror-begin slot_before
    if minute >= LEAD_MINUTES {
        (minute - LEAD_MINUTES) / STEP_MINUTES * STEP_MINUTES
    } else {
        0
    }
    // mirror-end slot_before
}

/// The first minute of the morning of a brief at `brief`: 04:00, or the
/// brief when it comes earlier.
#[must_use]
pub const fn day_start(brief: u32) -> u32 {
    if brief < DAY_START_MINUTE {
        brief
    } else {
        DAY_START_MINUTE
    }
}

/// The first turn of a morning: the earliest of `turns` at or after the
/// start of the morning of a brief at `brief`.
#[must_use]
pub fn first_turn(brief: u32, turns: &[u32]) -> Option<u32> {
    let start = day_start(brief);
    turns
        .iter()
        .copied()
        .filter(|&minute| minute >= start && minute < DAY_MINUTES)
        .min()
}

/// The lower median of `values`. `None` for no value.
#[must_use]
pub fn median(values: &[u32]) -> Option<u32> {
    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    let middle = sorted.len().checked_sub(1)? / 2;
    sorted.get(middle).copied()
}

/// One local day with a brief, as the daemon reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Day {
    /// The local date, such as `2026-12-14`.
    pub date: String,
    /// The minute of the day of the first brief that ran.
    pub brief: u32,
    /// Whether the brief ran at another time than the first slot that the
    /// schedule has on that date now.
    pub moved: bool,
    /// The minute of the day of each turn of the owner on that date.
    pub turns: Vec<u32>,
}

/// One morning of the window: the brief, and when the owner wrote.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Morning {
    /// The local date, such as `2026-12-14`.
    pub date: String,
    /// The minute of the day of the brief.
    pub brief: u32,
    /// Whether the brief ran at another time than the schedule has now. It
    /// says nothing about the schedule of today.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub moved: bool,
    /// The minute of the day of the first turn, when the owner wrote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first: Option<u32>,
}

impl Morning {
    /// The minutes that the brief waited for the owner. `None` when the
    /// owner wrote first, or not at all.
    #[must_use]
    pub fn waited(&self) -> Option<u32> {
        self.first.and_then(|first| wait(self.brief, first))
    }
}

/// The mornings of a window.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BriefWait {
    /// Each morning with a brief, the newest first.
    pub mornings: Vec<Morning>,
    /// The mornings when the owner wrote after the brief.
    pub after: u64,
    /// The mornings when the owner wrote before the brief.
    pub before: u64,
    /// The mornings with no turn, without the open one.
    pub silent: u64,
    /// The date of the open morning: today, while the owner has not
    /// written yet. It counts nowhere until it ends or the owner writes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open: Option<String>,
    /// The median minutes that the brief waited, over the mornings when
    /// the owner wrote after it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub median_wait: Option<u32>,
    /// The median minute of the first turn, over the mornings with a
    /// turn and a brief on the schedule of today.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub median_first: Option<u32>,
    /// The median minute of the brief, over the mornings with a brief on
    /// the schedule of today.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub median_brief: Option<u32>,
}

impl BriefWait {
    /// The mornings with a turn.
    #[must_use]
    pub const fn written(&self) -> u64 {
        self.after.saturating_add(self.before)
    }

    /// Opens the morning of the local date `today`, when it has a brief
    /// and no turn: the owner can still write, so it is not silent.
    #[must_use]
    pub fn on(mut self, today: &str) -> Self {
        let waits = |morning: &Morning| morning.date == today && morning.first.is_none();
        if self.open.is_none() && self.mornings.iter().any(waits) {
            self.silent = self.silent.saturating_sub(1);
            self.open = Some(today.to_owned());
        }
        self
    }

    /// What the table shows for a `morning` with no turn.
    #[must_use]
    pub fn no_turn(&self, morning: &Morning) -> &'static str {
        if self.open.as_deref() == Some(morning.date.as_str()) {
            "no turn yet"
        } else {
            "no turn"
        }
    }

    /// The mornings with a turn and a brief on the schedule of today. Only
    /// they tell how that schedule fits the owner.
    #[must_use]
    pub fn timed(&self) -> u64 {
        count(
            self.mornings
                .iter()
                .filter(|morning| !morning.moved && morning.first.is_some())
                .count(),
        )
    }
}

/// `n` as the wire counts it.
fn count(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

/// The mornings of `days`, in any order.
#[must_use]
pub fn tally(days: &[Day]) -> BriefWait {
    let mut mornings: Vec<Morning> = days
        .iter()
        .map(|day| Morning {
            date: day.date.clone(),
            brief: day.brief,
            moved: day.moved,
            first: first_turn(day.brief, &day.turns),
        })
        .collect();
    mornings.sort_by(|a, b| b.date.cmp(&a.date));
    let waits: Vec<u32> = mornings.iter().filter_map(Morning::waited).collect();
    let on_time = || mornings.iter().filter(|morning| !morning.moved);
    let firsts: Vec<u32> = on_time().filter_map(|morning| morning.first).collect();
    let briefs: Vec<u32> = on_time().map(|morning| morning.brief).collect();
    let after = count(waits.len());
    let written = count(mornings.iter().filter(|m| m.first.is_some()).count());
    BriefWait {
        after,
        before: written.saturating_sub(after),
        silent: count(mornings.len()).saturating_sub(written),
        open: None,
        median_wait: median(&waits),
        median_first: median(&firsts),
        median_brief: median(&briefs),
        mornings,
    }
}

/// The brief as the wait sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Brief {
    /// The cron expression of `[brief] schedule`.
    pub schedule: String,
    /// The IANA zone of the schedule.
    pub zone: String,
}

/// `schedule` with its minute and hour set to `minute` of the day, when
/// both fields are one plain number each. `None` for a brief of several
/// slots a day, which the owner times by hand.
#[must_use]
pub fn schedule_at(schedule: &str, minute: u32) -> Option<String> {
    let fields: Vec<&str> = schedule.split_whitespace().collect();
    let [minutes, hours, rest @ ..] = fields.as_slice() else {
        return None;
    };
    let plain = |field: &str, below: u32| field.parse::<u32>().is_ok_and(|value| value < below);
    if rest.len() != 3 || !plain(minutes, 60) || !plain(hours, 24) || minute >= DAY_MINUTES {
        return None;
    }
    Some(format!(
        "{} {} {}",
        minute % 60,
        minute / 60,
        rest.join(" ")
    ))
}

/// A minute of the day as a clock, such as `07:30`.
#[must_use]
pub fn clock(minute: u32) -> String {
    format!("{:02}:{:02}", minute / 60 % 24, minute % 60)
}

/// A span of minutes, such as `1h 40m` or `25m`.
#[must_use]
pub fn span(minutes: u32) -> String {
    match (minutes / 60, minutes % 60) {
        (0, rest) => format!("{rest}m"),
        (hours, 0) => format!("{hours}h"),
        (hours, rest) => format!("{hours}h {rest}m"),
    }
}

/// What the wait tells the owner about the time of the brief. It changes
/// nothing: the owner edits `lg.toml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Advice {
    /// `lg.toml` has no `[brief]`.
    NoBrief,
    /// Too few mornings with a turn on the schedule of today to tell a time.
    Few {
        /// The mornings with a turn on the schedule of today.
        written: u64,
    },
    /// The brief lands close enough before the owner.
    Fits {
        /// The median first turn.
        first: u32,
        /// The suggested minute, within [`MIN_SHIFT_MINUTES`] of the brief.
        at: u32,
    },
    /// The brief could land at `at`.
    Move {
        /// The median minute of the brief.
        brief: u32,
        /// The median first turn.
        first: u32,
        /// The suggested minute.
        at: u32,
        /// The schedule to paste, when the old one has one slot a day.
        schedule: Option<String>,
    },
}

/// The advice of `wait` on the brief `brief`.
#[must_use]
pub fn advice(wait: &BriefWait, brief: Option<&Brief>) -> Advice {
    let Some(brief) = brief else {
        return Advice::NoBrief;
    };
    let written = wait.timed();
    let (Some(first), Some(now)) = (wait.median_first, wait.median_brief) else {
        return Advice::Few { written };
    };
    if written < MIN_MORNINGS {
        return Advice::Few { written };
    }
    let at = slot_before(first);
    if at.abs_diff(now) < MIN_SHIFT_MINUTES {
        return Advice::Fits { first, at };
    }
    Advice::Move {
        brief: now,
        first,
        at,
        schedule: schedule_at(&brief.schedule, at),
    }
}

impl Advice {
    /// What the owner reads.
    #[must_use]
    pub fn text(&self) -> String {
        match self {
            Self::NoBrief => String::from(
                "lg.toml has no [brief], so no brief waits. Add one to get a morning brief.",
            ),
            Self::Few { written } => format!(
                "{} with a turn on this schedule {} too few to time the brief. \
                 {MIN_MORNINGS} mornings or more tell it.",
                counted(*written, "morning"),
                if *written == 1 { "is" } else { "are" }
            ),
            Self::Fits { first, .. } => format!(
                "You first write at about {} on a median morning, so the brief lands about right.",
                clock(*first)
            ),
            Self::Move {
                brief,
                first,
                at,
                schedule,
            } => {
                let when = if first >= brief {
                    format!(
                        "The brief lands at {} and you first write at about {}, so it waits {}.",
                        clock(*brief),
                        clock(*first),
                        span(first - brief)
                    )
                } else {
                    format!(
                        "You first write at about {}, {} before the brief at {}.",
                        clock(*first),
                        span(brief - first),
                        clock(*brief)
                    )
                };
                let then = if schedule.is_some() {
                    format!(
                        " To have it ready at {}, set this in the [brief] section of lg.toml, \
                         keep its other keys, and run lg reload:",
                        clock(*at)
                    )
                } else {
                    format!(
                        " The schedule has several slots a day: move its morning slot to {} by hand.",
                        clock(*at)
                    )
                };
                when + &then
            }
        }
    }

    /// The line to set in the `[brief]` section of `lg.toml`, when there is
    /// one. It has no section header: a pasted section would replace the
    /// `timezone`, `to` and `prompt` of the owner (issue #414).
    #[must_use]
    pub fn snippet(&self) -> Option<String> {
        match self {
            Self::Move {
                schedule: Some(schedule),
                ..
            } => Some(format!("schedule = \"{schedule}\"")),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn day(date: &str, brief: u32, turns: &[u32]) -> Day {
        Day {
            date: String::from(date),
            brief,
            moved: false,
            turns: turns.to_vec(),
        }
    }

    fn brief(schedule: &str) -> Brief {
        Brief {
            schedule: String::from(schedule),
            zone: String::from("UTC"),
        }
    }

    const BRIEF: u32 = 7 * 60 + 30;

    #[test]
    fn a_brief_waits_until_the_owner_writes() {
        assert_eq!(wait(BRIEF, 9 * 60 + 10), Some(100));
        assert_eq!(wait(BRIEF, BRIEF), Some(0));
        assert_eq!(wait(BRIEF, 6 * 60), None, "the owner wrote first");
    }

    #[test]
    fn a_suggested_slot_leads_by_a_quarter_hour_on_a_round_minute() {
        assert_eq!(slot_before(9 * 60 + 10), 8 * 60 + 55);
        assert_eq!(slot_before(9 * 60 + 12), 8 * 60 + 55);
        assert_eq!(slot_before(9 * 60 + 14), 8 * 60 + 55);
        assert_eq!(slot_before(9 * 60 + 15), 9 * 60);
        assert_eq!(slot_before(10), 0, "too early to lead");
    }

    #[test]
    fn the_first_turn_of_a_morning_skips_the_night_before() {
        // 01:10 belongs to the night; 08:05 starts the morning.
        assert_eq!(first_turn(BRIEF, &[70, 600, 485]), Some(485));
        assert_eq!(first_turn(BRIEF, &[70]), None);
        // A brief at 03:00 starts its own morning.
        assert_eq!(first_turn(180, &[70, 200]), Some(200));
        assert_eq!(first_turn(BRIEF, &[]), None);
    }

    #[test]
    fn the_median_is_the_lower_middle() {
        assert_eq!(median(&[]), None);
        assert_eq!(median(&[5]), Some(5));
        assert_eq!(median(&[9, 1, 5]), Some(5));
        assert_eq!(median(&[9, 1, 5, 7]), Some(5));
    }

    #[test]
    fn the_tally_counts_after_before_and_silent_mornings() {
        let wait = tally(&[
            day("2026-12-07", BRIEF, &[9 * 60 + 10, 12 * 60]),
            day("2026-12-09", BRIEF, &[6 * 60 + 50]),
            day("2026-12-08", BRIEF, &[9 * 60]),
            day("2026-12-10", BRIEF, &[]),
        ]);
        let dates: Vec<&str> = wait.mornings.iter().map(|m| m.date.as_str()).collect();
        assert_eq!(
            dates,
            ["2026-12-10", "2026-12-09", "2026-12-08", "2026-12-07"]
        );
        assert_eq!((wait.after, wait.before, wait.silent), (2, 1, 1));
        assert_eq!(wait.written(), 3);
        assert_eq!(wait.median_wait, Some(90), "the lower of 90 and 100");
        assert_eq!(wait.median_first, Some(9 * 60));
        assert_eq!(wait.median_brief, Some(BRIEF));
        assert_eq!(wait.mornings[0].first, None);
        assert_eq!(wait.mornings[1].waited(), None);
        assert_eq!(wait.mornings[3].waited(), Some(100));
    }

    #[test]
    fn today_is_not_silent_before_the_owner_writes() {
        let quiet = [day("2026-12-09", BRIEF, &[]), day("2026-12-10", BRIEF, &[])];
        let wait = tally(&quiet).on("2026-12-10");
        assert_eq!((wait.silent, wait.open.as_deref()), (1, Some("2026-12-10")));
        assert_eq!(wait.no_turn(&wait.mornings[0]), "no turn yet");
        assert_eq!(wait.no_turn(&wait.mornings[1]), "no turn");
        assert_eq!(wait.clone().on("2026-12-10"), wait, "it opens once");
        // A turn at 01:10 belongs to the night before, so today stays open.
        let night = tally(&[day("2026-12-10", BRIEF, &[70])]).on("2026-12-10");
        assert_eq!((night.silent, night.open.is_some()), (0, true));
        // Today counts as soon as the owner writes, and a day with no
        // brief opens nothing.
        let written = tally(&[day("2026-12-10", BRIEF, &[480])]);
        assert_eq!(written.clone().on("2026-12-10"), written);
        assert_eq!(tally(&quiet).on("2026-12-11"), tally(&quiet));
    }

    #[test]
    fn a_one_slot_schedule_moves_and_keeps_its_days() {
        assert_eq!(
            schedule_at("30 7 * * 1-5", 8 * 60 + 55).as_deref(),
            Some("55 8 * * 1-5")
        );
        assert_eq!(schedule_at("0 7,19 * * *", 60), None, "two slots a day");
        assert_eq!(schedule_at("*/30 7 * * *", 60), None);
        assert_eq!(schedule_at("30 7 * *", 60), None, "four fields");
        assert_eq!(schedule_at("30 7 * * *", DAY_MINUTES), None);
    }

    #[test]
    fn a_late_owner_gets_a_later_brief_to_paste() {
        let days: Vec<Day> = (1..=6)
            .map(|n| day(&format!("2026-12-0{n}"), BRIEF, &[9 * 60 + 10]))
            .collect();
        let wait = tally(&days);
        let advice = advice(&wait, Some(&brief("30 7 * * 1-5")));
        assert_eq!(
            advice,
            Advice::Move {
                brief: BRIEF,
                first: 9 * 60 + 10,
                at: 8 * 60 + 55,
                schedule: Some(String::from("55 8 * * 1-5")),
            }
        );
        assert_eq!(
            advice.text(),
            "The brief lands at 07:30 and you first write at about 09:10, so it waits 1h 40m. \
             To have it ready at 08:55, set this in the [brief] section of lg.toml, \
             keep its other keys, and run lg reload:"
        );
        assert_eq!(
            advice.snippet().as_deref(),
            Some("schedule = \"55 8 * * 1-5\"")
        );
    }

    /// Issue #414: a whole `[brief]` section to paste dropped the zone and
    /// the chat user of the brief.
    #[test]
    fn a_brief_that_follows_the_advice_keeps_its_zone_and_its_user() {
        let toml = |line: &str| {
            format!(
                "owner = \"mark\"\n[memory]\ntimezone = \"Europe/Paris\"\n\
                 [brief]\n{line}\ntimezone = \"UTC\"\nto = \"discord:123\"\n"
            )
        };
        let old = "schedule = \"0 6 * * *\"";
        let days: Vec<Day> = (1..=5)
            .map(|n| day(&format!("2026-12-0{n}"), 6 * 60, &[9 * 60 + 10]))
            .collect();
        let line = advice(&tally(&days), Some(&brief("0 6 * * *")))
            .snippet()
            .unwrap();
        let parse = |text: &str| crate::config::Config::parse(text).unwrap().brief.unwrap();
        let before = parse(&toml(old));
        let after = parse(&toml(&line));
        assert_eq!(after.schedule, "55 8 * * *");
        assert_eq!(after.timezone, before.timezone);
        assert_eq!(after.to, before.to);
    }

    #[test]
    fn an_early_owner_gets_an_earlier_brief() {
        let days: Vec<Day> = (1..=5)
            .map(|n| day(&format!("2026-12-0{n}"), BRIEF, &[6 * 60 + 20]))
            .collect();
        let advice = advice(&tally(&days), Some(&brief("0 7,19 * * *")));
        assert_eq!(
            advice.text(),
            "You first write at about 06:20, 1h 10m before the brief at 07:30. \
             The schedule has several slots a day: move its morning slot to 06:05 by hand."
        );
        assert_eq!(advice.snippet(), None);
    }

    #[test]
    fn a_close_brief_fits_and_few_mornings_tell_nothing() {
        let days: Vec<Day> = (1..=5)
            .map(|n| day(&format!("2026-12-0{n}"), BRIEF, &[7 * 60 + 50]))
            .collect();
        let fits = advice(&tally(&days), Some(&brief("30 7 * * *")));
        assert_eq!(
            fits,
            Advice::Fits {
                first: 7 * 60 + 50,
                at: 7 * 60 + 35
            }
        );
        assert_eq!(
            fits.text(),
            "You first write at about 07:50 on a median morning, so the brief lands about right."
        );
        let few = advice(&tally(&days[..4]), Some(&brief("30 7 * * *")));
        assert_eq!(few, Advice::Few { written: 4 });
        assert!(
            Advice::Few { written: 1 }
                .text()
                .starts_with("1 morning with a turn on this schedule is too few")
        );
        assert!(
            few.text()
                .starts_with("4 mornings with a turn on this schedule are too few")
        );
        assert_eq!(advice(&tally(&[]), None), Advice::NoBrief);
        assert_eq!(
            advice(&tally(&[]), Some(&brief("30 7 * * *"))),
            Advice::Few { written: 0 }
        );
    }

    #[test]
    fn a_moved_brief_keeps_its_old_waits_and_tells_nothing_of_the_new_time() {
        // Six mornings at 07:30, then the owner moved the brief to 08:55.
        let mut days: Vec<Day> = (1..=6)
            .map(|n| Day {
                moved: true,
                ..day(&format!("2026-12-0{n}"), BRIEF, &[9 * 60 + 10])
            })
            .collect();
        let new = brief("55 8 * * *");
        let wait = tally(&days);
        assert_eq!((wait.after, wait.median_wait), (6, Some(100)));
        assert_eq!((wait.median_first, wait.median_brief), (None, None));
        assert_eq!(advice(&wait, Some(&new)), Advice::Few { written: 0 });
        // Four mornings on the new schedule are still too few. The fifth
        // tells, and the old mornings do not count.
        days.extend((10..=13).map(|n| day(&format!("2026-12-{n}"), 535, &[550])));
        assert_eq!(
            advice(&tally(&days), Some(&new)),
            Advice::Few { written: 4 }
        );
        days.push(day("2026-12-14", 535, &[550]));
        assert_eq!(
            advice(&tally(&days), Some(&new)),
            Advice::Fits {
                first: 550,
                at: 535
            }
        );
    }

    #[test]
    fn spans_and_clocks_read_as_people_write_them() {
        assert_eq!(span(25), "25m");
        assert_eq!(span(60), "1h");
        assert_eq!(span(100), "1h 40m");
        assert_eq!(clock(0), "00:00");
        assert_eq!(clock(8 * 60 + 5), "08:05");
    }

    proptest! {
        #[test]
        fn a_suggested_slot_is_round_and_just_before(minute in 0_u32..DAY_MINUTES) {
            let at = slot_before(minute);
            prop_assert_eq!(at % STEP_MINUTES, 0);
            prop_assert!(at <= minute);
            if minute >= LEAD_MINUTES {
                prop_assert!(minute - at >= LEAD_MINUTES);
                prop_assert!(minute - at < LEAD_MINUTES + STEP_MINUTES);
            }
        }

        #[test]
        fn each_morning_counts_once(
            firsts in proptest::collection::vec(proptest::option::of(0_u32..DAY_MINUTES), 0..40),
        ) {
            let days: Vec<Day> = firsts
                .iter()
                .enumerate()
                .map(|(n, first)| day(&format!("d{n:03}"), BRIEF, &first.map_or_else(Vec::new, |f| vec![f])))
                .collect();
            let wait = tally(&days);
            prop_assert_eq!(wait.after + wait.before + wait.silent, u64::try_from(days.len()).unwrap());
        }
    }
}
