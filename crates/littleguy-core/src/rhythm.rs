//! The rhythm kernel (ADR `the-owner-sees-when-they-write`): when in the
//! week the owner writes, and the hours of each day when they never do.
//!
//! The history keeps each turn of the owner with the time it arrived. The
//! heartbeat has quiet hours, but the owner sets them by guess. This
//! kernel puts the turns of a window on a grid of seven local weekdays by
//! 24 local hours, sums each hour of the day across the week, and finds
//! the longest run of hours with no turn, across midnight too. That run is
//! a line that the owner can paste into `[heartbeat] quiet`.
//!
//! The daemon turns each time into a local weekday and hour. This kernel
//! knows no time zone.
//!
//! `formal/verus/src/rhythm.rs` proves [`cell`] and [`run_at`]. Each body
//! between the mirror markers matches the proof. `verus_mirror` fails when
//! they drift.

use serde::{Deserialize, Serialize};

use crate::plural::counted;

/// The default window, in days: four weeks, so each weekday counts four
/// times.
pub const DEFAULT_DAYS: u32 = 28;

/// The widest window, in days. The runtime keeps the runs of
/// `[runs] keep_days`, 30 by default, so a wider window needs a longer
/// keep.
pub const MAX_DAYS: u32 = 90;

/// The hours of a day.
pub const HOURS: usize = 24;

/// The days of a week.
pub const WEEKDAYS: usize = 7;

/// The cells of the grid: one for each hour of each weekday.
pub const CELLS: usize = WEEKDAYS * HOURS;

/// The fewest turns that tell quiet hours. Fewer turns leave most hours
/// empty by chance.
pub const MIN_TURNS: u64 = 20;

/// The fewest local days with a turn that tell quiet hours. Turns of one
/// long evening tell nothing of the other hours.
pub const MIN_DAYS: u64 = 5;

/// The shortest run of empty hours that counts as quiet.
pub const MIN_QUIET_HOURS: usize = 4;

/// The short names of the weekdays, Monday first.
pub const WEEKDAY_NAMES: [&str; WEEKDAYS] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

/// The index of the cell of `hour` on `weekday`, Monday 0. [`CELLS`] for
/// a weekday or an hour out of range, which no cell holds.
#[must_use]
pub const fn cell(weekday: usize, hour: usize) -> usize {
    // mirror-begin cell
    if weekday < WEEKDAYS && hour < HOURS {
        weekday * HOURS + hour
    } else {
        CELLS
    }
    // mirror-end cell
}

/// The hours with no turn from the hour `start` on, across midnight, at
/// most `left`. `counts` holds the turns of each hour of the day.
#[must_use]
pub fn run_at(counts: &[u64], start: usize, left: usize) -> usize {
    // mirror-begin run_at
    if left == 0 || start >= counts.len() || counts[start] != 0 {
        0
    } else {
        1 + run_at(counts, (start + 1) % HOURS, left - 1)
    }
    // mirror-end run_at
}

/// A run of local hours with no turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Quiet {
    /// The first quiet hour, from 0 to 23.
    pub start: u8,
    /// The quiet hours, from [`MIN_QUIET_HOURS`] to 23.
    pub hours: u8,
}

impl Quiet {
    /// The hour that ends the run, from 0 to 23.
    #[must_use]
    pub const fn end(self) -> u8 {
        // Both parts are below 24, so the sum fits a u8.
        (self.start + self.hours) % 24
    }

    /// The run as `[heartbeat] quiet` takes it, such as `23:00-07:00`.
    #[must_use]
    pub fn line(self) -> String {
        format!("{:02}:00-{:02}:00", self.start, self.end())
    }
}

/// The turns of a window on the grid of the week.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rhythm {
    /// The turns of each weekday, Monday first, by local hour.
    pub grid: Vec<[u64; HOURS]>,
    /// Every turn of the window.
    pub turns: u64,
    /// The local days of the window with a turn.
    pub days: u64,
    /// The longest run of hours with no turn on any day, when the window
    /// holds enough turns to tell it.
    pub quiet: Option<Quiet>,
}

impl Rhythm {
    /// The turns of each hour of the day, summed across the week.
    #[must_use]
    pub fn by_hour(&self) -> [u64; HOURS] {
        let mut sums = [0; HOURS];
        for row in &self.grid {
            for (sum, count) in sums.iter_mut().zip(row) {
                *sum = crate::diary::add(*sum, *count);
            }
        }
        sums
    }

    /// The most turns of one cell.
    #[must_use]
    pub fn most(&self) -> u64 {
        self.grid.iter().flatten().copied().max().unwrap_or(0)
    }

    /// The shade of `count` against the busiest cell: 0 for none, then 1
    /// to 4.
    #[must_use]
    pub fn level(&self, count: u64) -> u64 {
        crate::diary::share(count, self.most()).div_ceil(25)
    }
}

/// Whether `turns` on `days` local days are enough to tell quiet hours.
#[must_use]
pub const fn enough(turns: u64, days: u64) -> bool {
    turns >= MIN_TURNS && days >= MIN_DAYS
}

/// The longest run of hours with no turn in `by_hour`, when `turns` on
/// `days` local days are [`enough`] to tell it and the run is at least
/// [`MIN_QUIET_HOURS`] long. Of two runs of one length, the earlier start
/// wins.
#[must_use]
pub fn quiet(by_hour: &[u64; HOURS], turns: u64, days: u64) -> Option<Quiet> {
    if !enough(turns, days) {
        return None;
    }
    let mut best: Option<Quiet> = None;
    for start in 0..HOURS {
        // A run starts after an hour with a turn, so no run counts twice.
        if by_hour[(start + HOURS - 1) % HOURS] == 0 {
            continue;
        }
        let hours = run_at(by_hour, start, HOURS);
        let longer = best.is_none_or(|best| hours > usize::from(best.hours));
        // With a turn in some hour, no run fills the day.
        if longer && (MIN_QUIET_HOURS..HOURS).contains(&hours) {
            best = Some(Quiet {
                start: u8::try_from(start).unwrap_or(0),
                hours: u8::try_from(hours).unwrap_or(0),
            });
        }
    }
    best
}

/// The rhythm of the turns at `moments`, each a local weekday, Monday 0,
/// and a local hour, which fall on `days` local days. A moment out of
/// range counts nowhere.
#[must_use]
pub fn tally(moments: &[(usize, usize)], days: u64) -> Rhythm {
    let mut cells = [0_u64; CELLS];
    let mut turns = 0;
    for &(weekday, hour) in moments {
        if let Some(count) = cells.get_mut(cell(weekday, hour)) {
            *count = crate::diary::add(*count, 1);
            turns = crate::diary::add(turns, 1);
        }
    }
    let grid = cells.as_chunks::<HOURS>().0.to_vec();
    let mut rhythm = Rhythm {
        grid,
        turns,
        days,
        quiet: None,
    };
    rhythm.quiet = quiet(&rhythm.by_hour(), turns, days);
    rhythm
}

/// The heartbeat as the rhythm sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Heartbeat {
    /// Its `quiet` hours, such as `23:00-07:00`, when it has any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quiet: Option<String>,
    /// The IANA zone of its quiet hours.
    pub zone: String,
}

/// What the rhythm tells the owner about the quiet hours of the
/// heartbeat. It changes nothing: the owner edits `lg.toml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Advice {
    /// The window holds too few turns, or too few days, to tell quiet
    /// hours.
    Few {
        /// The turns of the window.
        turns: u64,
        /// The local days of the window with a turn.
        days: u64,
    },
    /// No run of empty hours is long enough to count as quiet.
    Busy,
    /// The owner rests in `quiet`, and no heartbeat runs.
    Off {
        /// The quiet hours of the owner.
        quiet: Quiet,
    },
    /// The heartbeat already keeps the quiet hours of the owner.
    Kept {
        /// The quiet hours of the owner.
        quiet: Quiet,
    },
    /// The heartbeat could keep `quiet`.
    Set {
        /// The quiet hours of the owner.
        quiet: Quiet,
        /// The zone to set too, when the heartbeat runs in another zone.
        zone: Option<String>,
    },
}

impl Advice {
    /// What the owner reads.
    #[must_use]
    pub fn text(&self) -> String {
        match self {
            Self::Few { turns, days } => format!(
                "{} on {} {} too few to tell when you rest. \
                 {MIN_TURNS} turns on {MIN_DAYS} days or more tell it.",
                counted(*turns, "turn"),
                counted(*days, "day"),
                if *turns == 1 { "is" } else { "are" }
            ),
            Self::Busy => format!(
                "You wrote in every stretch of {MIN_QUIET_HOURS} hours, so no hours are quiet."
            ),
            Self::Off { quiet } => format!(
                "You never wrote from {:02}:00 to {:02}:00. No heartbeat runs.",
                quiet.start,
                quiet.end()
            ),
            Self::Kept { quiet } => format!(
                "You never wrote from {:02}:00 to {:02}:00, and the heartbeat keeps those hours quiet.",
                quiet.start,
                quiet.end()
            ),
            Self::Set { quiet, .. } => format!(
                "You never wrote from {:02}:00 to {:02}:00. To keep the heartbeat quiet then, \
                 set this in the [heartbeat] section of lg.toml, keep its other keys, \
                 and run lg reload:",
                quiet.start,
                quiet.end()
            ),
        }
    }

    /// The lines to set in the `[heartbeat]` section of `lg.toml`, when
    /// there are any. They have no section header: a pasted section would
    /// replace the other keys of the owner (issue #414).
    #[must_use]
    pub fn snippet(&self) -> Option<String> {
        let Self::Set { quiet, zone } = self else {
            return None;
        };
        let zone = zone
            .as_ref()
            .map(|zone| format!("\ntimezone = \"{zone}\""))
            .unwrap_or_default();
        Some(format!("quiet = \"{}\"{zone}", quiet.line()))
    }
}

/// The advice of `rhythm`, whose hours are local to `zone`, for
/// `heartbeat`.
#[must_use]
pub fn advice(rhythm: &Rhythm, zone: &str, heartbeat: Option<&Heartbeat>) -> Advice {
    let Some(quiet) = rhythm.quiet else {
        return if enough(rhythm.turns, rhythm.days) {
            Advice::Busy
        } else {
            Advice::Few {
                turns: rhythm.turns,
                days: rhythm.days,
            }
        };
    };
    let Some(heartbeat) = heartbeat else {
        return Advice::Off { quiet };
    };
    let same_zone = heartbeat.zone == zone;
    if same_zone && heartbeat.quiet.as_deref() == Some(quiet.line().as_str()) {
        Advice::Kept { quiet }
    } else {
        Advice::Set {
            quiet,
            zone: (!same_zone).then(|| zone.to_owned()),
        }
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    /// `n` turns at each of `hours` on Monday.
    fn at(hours: &[usize], n: usize) -> Vec<(usize, usize)> {
        hours
            .iter()
            .flat_map(|&hour| std::iter::repeat_n((0, hour), n))
            .collect()
    }

    #[test]
    fn each_cell_has_its_own_index_and_bad_input_has_none() {
        assert_eq!(cell(0, 0), 0);
        assert_eq!(cell(0, 23), 23);
        assert_eq!(cell(1, 0), 24);
        assert_eq!(cell(6, 23), CELLS - 1);
        assert_eq!(cell(7, 0), CELLS);
        assert_eq!(cell(0, 24), CELLS);
    }

    #[test]
    fn a_run_crosses_midnight_and_stops_at_a_turn() {
        let mut counts = [1_u64; HOURS];
        for hour in [22, 23, 0, 1, 2] {
            counts[hour] = 0;
        }
        assert_eq!(run_at(&counts, 22, HOURS), 5);
        assert_eq!(run_at(&counts, 23, HOURS), 4);
        assert_eq!(run_at(&counts, 22, 3), 3);
        assert_eq!(run_at(&counts, 3, HOURS), 0);
        assert_eq!(run_at(&counts, HOURS, HOURS), 0);
        assert_eq!(run_at(&[0; HOURS], 5, HOURS), HOURS);
    }

    #[test]
    fn the_night_of_a_day_worker_is_quiet_across_midnight() {
        // Turns from 07:00 to 22:59, none from 23:00 to 06:59.
        let rhythm = tally(&at(&(7..23).collect::<Vec<_>>(), 2), 7);
        assert_eq!(rhythm.turns, 32);
        assert_eq!(
            rhythm.quiet,
            Some(Quiet {
                start: 23,
                hours: 8
            })
        );
        assert_eq!(
            rhythm.quiet.map(Quiet::line).as_deref(),
            Some("23:00-07:00")
        );
    }

    #[test]
    fn few_turns_tell_no_quiet_hours() {
        let rhythm = tally(&at(&[9, 12], 9), 7);
        assert_eq!(rhythm.turns, 18);
        assert_eq!(rhythm.quiet, None);
        assert_eq!(tally(&at(&[9, 12], 10), 7).quiet.map(|q| q.hours), Some(20));
        // Many turns of a few days tell nothing either.
        let one_evening = tally(&at(&[20, 21], 30), 4);
        assert_eq!(one_evening.quiet, None);
        assert_eq!(
            advice(&one_evening, "UTC", None),
            Advice::Few { turns: 60, days: 4 }
        );
    }

    #[test]
    fn short_gaps_are_no_quiet_hours() {
        // A turn every third hour leaves gaps of two hours.
        let hours: Vec<usize> = (0..HOURS).step_by(3).collect();
        assert_eq!(tally(&at(&hours, 5), 7).quiet, None);
    }

    #[test]
    fn of_two_long_runs_the_longer_wins_then_the_earlier() {
        let rhythm = tally(&at(&[0, 5, 11], 10), 7);
        // Runs: 1-4 (4), 6-10 (5), 12-23 (12).
        assert_eq!(
            rhythm.quiet,
            Some(Quiet {
                start: 12,
                hours: 12
            })
        );
        let rhythm = tally(&at(&[0, 6, 12, 18], 10), 7);
        assert_eq!(rhythm.quiet, Some(Quiet { start: 1, hours: 5 }));
    }

    #[test]
    fn the_grid_counts_each_weekday_and_drops_bad_moments() {
        let rhythm = tally(&[(0, 9), (0, 9), (6, 23), (7, 1), (2, 24)], 7);
        assert_eq!(rhythm.turns, 3);
        assert_eq!(rhythm.grid.len(), WEEKDAYS);
        assert_eq!(rhythm.grid[0][9], 2);
        assert_eq!(rhythm.grid[6][23], 1);
        assert_eq!(rhythm.by_hour()[9], 2);
        assert_eq!(rhythm.most(), 2);
        assert_eq!(rhythm.level(2), 4);
        assert_eq!(rhythm.level(1), 2);
        assert_eq!(rhythm.level(0), 0);
    }

    #[test]
    fn the_advice_names_the_line_to_paste_and_the_zone_when_it_differs() {
        let night = tally(&at(&(7..23).collect::<Vec<_>>(), 2), 7);
        let beat = |quiet: Option<&str>, zone: &str| Heartbeat {
            quiet: quiet.map(str::to_owned),
            zone: zone.to_owned(),
        };
        let paris = "Europe/Paris";
        let set = advice(&night, paris, Some(&beat(None, paris)));
        assert_eq!(set.snippet().as_deref(), Some("quiet = \"23:00-07:00\""));
        assert!(set.text().contains("from 23:00 to 07:00"));
        // Issue #414: a whole section to paste dropped the other keys.
        assert!(set.text().ends_with(
            "set this in the [heartbeat] section of lg.toml, keep its other keys, and run lg reload:"
        ));
        let elsewhere = advice(&night, paris, Some(&beat(Some("23:00-07:00"), "UTC")));
        assert_eq!(
            elsewhere.snippet().as_deref(),
            Some("quiet = \"23:00-07:00\"\ntimezone = \"Europe/Paris\"")
        );
        let kept = advice(&night, paris, Some(&beat(Some("23:00-07:00"), paris)));
        assert_eq!(
            kept,
            Advice::Kept {
                quiet: Quiet {
                    start: 23,
                    hours: 8
                }
            }
        );
        assert_eq!(kept.snippet(), None);
        assert!(kept.text().contains("keeps those hours quiet"));
        let off = advice(&night, paris, None);
        assert!(matches!(off, Advice::Off { .. }));
        assert_eq!(off.snippet(), None);
        assert_eq!(
            advice(&tally(&at(&[9], 3), 7), paris, None),
            Advice::Few { turns: 3, days: 7 }
        );
        let every: Vec<usize> = (0..HOURS).step_by(3).collect();
        assert_eq!(advice(&tally(&at(&every, 5), 7), paris, None), Advice::Busy);
        assert!(Advice::Busy.text().contains("no hours are quiet"));
        assert!(
            Advice::Few { turns: 3, days: 1 }
                .text()
                .starts_with("3 turns on 1 day are")
        );
    }

    proptest! {
        #[test]
        fn a_quiet_run_holds_no_turn_and_a_turn_bounds_it(
            moments in proptest::collection::vec((0..WEEKDAYS, 0..HOURS), 0..200),
        ) {
            let rhythm = tally(&moments, 7);
            prop_assert_eq!(rhythm.turns, moments.len() as u64);
            let by_hour = rhythm.by_hour();
            if let Some(quiet) = rhythm.quiet {
                let start = usize::from(quiet.start);
                let hours = usize::from(quiet.hours);
                prop_assert!((MIN_QUIET_HOURS..HOURS).contains(&hours));
                for i in 0..hours {
                    prop_assert_eq!(by_hour[(start + i) % HOURS], 0);
                }
                prop_assert!(by_hour[(start + HOURS - 1) % HOURS] > 0);
                prop_assert!(by_hour[(start + hours) % HOURS] > 0);
                // No run is longer.
                for other in 0..HOURS {
                    prop_assert!(run_at(&by_hour, other, HOURS) <= hours);
                }
            } else if enough(rhythm.turns, 7) {
                for other in 0..HOURS {
                    prop_assert!(run_at(&by_hour, other, HOURS) < MIN_QUIET_HOURS);
                }
            }
        }
    }
}
