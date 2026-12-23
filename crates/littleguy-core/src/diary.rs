//! The diary kernel (ADR `the-owner-reads-the-diary`): what each day of
//! the owner cost, beside what the assistant did on its own that day.
//!
//! The cost ledger knows what each model call cost. The tick log knows
//! which ticks ran and which skipped with no model call. Neither knows the
//! days of the owner. This kernel puts both on the same calendar: the
//! daemon gives it the bounds of each local day, the ledger in slots of
//! [`SLOT_MS`] and the ticks of the tick log, and it sums each day.
//!
//! A slot of a quarter hour falls inside one local day. Every offset of
//! the tz database is a whole quarter hour, so a midnight never cuts a
//! slot.
//!
//! `formal/verus/src/diary.rs` proves [`in_day`], [`add`] and [`share`].
//! Each body between the mirror markers matches the proof. `verus_mirror`
//! fails when they drift.

use serde::{Deserialize, Serialize};

use crate::lately::Tick;

/// The default diary, in days: one week.
pub const DEFAULT_DAYS: u32 = 7;

/// The longest diary, in days. The ledger keeps the rows of the runs that
/// `[runs] keep_days` keeps, 30 days by default.
pub const MAX_DAYS: u32 = 30;

/// The width of one ledger slot in milliseconds: a quarter hour.
pub const SLOT_MS: i64 = 15 * 60_000;

/// The model calls of one slot of the ledger.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Slot {
    /// The start of the slot, in epoch milliseconds.
    pub start_ms: i64,
    /// The model calls.
    pub calls: u64,
    /// The cost of the priced calls in millionths of a US dollar.
    pub cost_usd_micros: u64,
    /// The calls that had no price.
    pub unpriced_calls: u64,
}

/// One local day of the diary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Day {
    /// The day as the owner reads it, such as `Thu 2026-12-10`.
    pub label: String,
    /// The local midnight that starts the day, in epoch milliseconds.
    pub start_ms: i64,
    /// The local midnight that ends the day, in epoch milliseconds.
    pub end_ms: i64,
    /// The model calls of the day, the owner's and the ticks'.
    pub calls: u64,
    /// The cost of the priced calls in millionths of a US dollar.
    pub cost_usd_micros: u64,
    /// The calls that had no price. With any, the cost is a floor.
    pub unpriced_calls: u64,
    /// The ticks that ran on their own that day.
    pub ticks: u64,
    /// The ticks that ended with no model call. Never more than `ticks`.
    pub quiet_ticks: u64,
    /// The share of the busiest day, in percent: by cost, or by calls when
    /// no day has a price.
    pub bar: u64,
}

impl Day {
    /// An empty day from `start_ms` to `end_ms`.
    #[must_use]
    pub const fn new(label: String, start_ms: i64, end_ms: i64) -> Self {
        Self {
            label,
            start_ms,
            end_ms,
            calls: 0,
            cost_usd_micros: 0,
            unpriced_calls: 0,
            ticks: 0,
            quiet_ticks: 0,
            bar: 0,
        }
    }

    /// Whether the moment `at_ms` falls on this day.
    #[must_use]
    pub const fn holds(&self, at_ms: i64) -> bool {
        in_day(at_ms, self.start_ms, self.end_ms)
    }

    /// The ticks that spent a model call.
    #[must_use]
    pub const fn spent_ticks(&self) -> u64 {
        self.ticks.saturating_sub(self.quiet_ticks)
    }

    /// The cost for the owner, such as `$0.42`, with a `+` when some calls
    /// had no price.
    #[must_use]
    pub fn cost(&self) -> String {
        dollars(self.cost_usd_micros, self.unpriced_calls > 0)
    }
}

/// Whether `at_ms` falls in the day from `start_ms` up to, not at,
/// `end_ms`.
#[must_use]
pub const fn in_day(at_ms: i64, start_ms: i64, end_ms: i64) -> bool {
    // mirror-begin in_day
    start_ms <= at_ms && at_ms < end_ms
    // mirror-end in_day
}

/// `total` with `more` added. The sum stops at `u64::MAX`.
#[must_use]
pub const fn add(total: u64, more: u64) -> u64 {
    // mirror-begin add
    if more <= u64::MAX - total {
        total + more
    } else {
        u64::MAX
    }
    // mirror-end add
}

/// The share of `part` in `whole`, in whole percent, rounded up: a day
/// that spent anything shows. 0 when the whole is 0, and 100 at most.
#[must_use]
#[expect(
    clippy::cast_possible_truncation,
    reason = "the share is at most 100, so it fits a u64"
)]
#[expect(
    clippy::manual_div_ceil,
    reason = "Verus proves this form, and vstd has no spec for div_ceil"
)]
pub const fn share(part: u64, whole: u64) -> u64 {
    // The product runs in `u128`, so it never overflows.
    // mirror-begin share
    if whole == 0 || part == 0 {
        0
    } else if part >= whole {
        100
    } else {
        ((part as u128 * 100 + whole as u128 - 1) / whole as u128) as u64
    }
    // mirror-end share
}

/// `micros` as dollars for the owner, exact, with two decimals at least
/// and a `+` when the sum is a `floor`.
///
/// It never rounds. Rows that each round to the cent do not add up to a
/// total that rounds on its own (issue #522).
#[must_use]
pub fn dollars(micros: u64, floor: bool) -> String {
    let part = format!("{:06}", micros % 1_000_000);
    let (cents, rest) = part.split_at(2);
    format!(
        "${}.{cents}{}{}",
        micros / 1_000_000,
        rest.trim_end_matches('0'),
        if floor { "+" } else { "" }
    )
}

/// Sums each slot and each tick into the day that holds it, then sets the
/// bar of each day. A slot or a tick outside every day counts nowhere.
pub fn fill(days: &mut [Day], slots: &[Slot], ticks: &[Tick]) {
    for slot in slots {
        if let Some(day) = days.iter_mut().find(|day| day.holds(slot.start_ms)) {
            day.calls = add(day.calls, slot.calls);
            day.cost_usd_micros = add(day.cost_usd_micros, slot.cost_usd_micros);
            day.unpriced_calls = add(day.unpriced_calls, slot.unpriced_calls);
        }
    }
    for tick in ticks {
        if let Some(day) = days.iter_mut().find(|day| day.holds(tick.seen_ms)) {
            (day.ticks, day.quiet_ticks) =
                crate::lately::count(day.ticks, day.quiet_ticks, tick.quiet());
        }
    }
    let by_cost = days.iter().any(|day| day.cost_usd_micros > 0);
    let measure = |day: &Day| {
        if by_cost {
            day.cost_usd_micros
        } else {
            day.calls
        }
    };
    let most = days.iter().map(measure).max().unwrap_or(0);
    for day in days.iter_mut() {
        day.bar = share(measure(day), most);
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    const DAY: i64 = 86_400_000;

    fn days() -> Vec<Day> {
        // Newest first, as the daemon builds them.
        vec![
            Day::new(String::from("Wed"), 2 * DAY, 3 * DAY),
            Day::new(String::from("Tue"), DAY, 2 * DAY),
            Day::new(String::from("Mon"), 0, DAY),
        ]
    }

    fn slot(start_ms: i64, calls: u64, cost: u64, unpriced: u64) -> Slot {
        Slot {
            start_ms,
            calls,
            cost_usd_micros: cost,
            unpriced_calls: unpriced,
        }
    }

    fn tick(seen_ms: i64, outcome: &str) -> Tick {
        Tick {
            kind: String::from("heartbeat"),
            due_ms: seen_ms - 60_000,
            seen_ms,
            outcome: String::from(outcome),
        }
    }

    #[test]
    fn each_slot_and_each_tick_lands_on_its_own_day() {
        let mut days = days();
        let slots = [
            slot(0, 2, 1_000, 0),
            slot(DAY - SLOT_MS, 1, 3_000, 0),
            slot(DAY, 4, 0, 4),
            slot(2 * DAY + SLOT_MS, 1, 8_000, 0),
            // Before the first day: it counts nowhere.
            slot(-SLOT_MS, 9, 9_000, 0),
        ];
        let ticks = [
            tick(DAY + 1, "ran"),
            tick(DAY + 2, "skipped by the precheck; no model call"),
            tick(2 * DAY - 1, "skipped by the precheck; no model call"),
            tick(3 * DAY, "ran"),
        ];
        fill(&mut days, &slots, &ticks);
        let [wed, tue, mon] = days.as_slice() else {
            panic!("three days");
        };
        assert_eq!(
            (mon.calls, mon.cost_usd_micros, mon.unpriced_calls),
            (3, 4_000, 0)
        );
        assert_eq!(
            (tue.calls, tue.cost_usd_micros, tue.unpriced_calls),
            (4, 0, 4)
        );
        assert_eq!((wed.calls, wed.cost_usd_micros), (1, 8_000));
        assert_eq!((tue.ticks, tue.quiet_ticks, tue.spent_ticks()), (3, 2, 1));
        assert_eq!(
            (mon.ticks, wed.ticks),
            (0, 0),
            "a tick at the end bound is the next day"
        );
        // The bar measures cost when any day has a price.
        assert_eq!((wed.bar, mon.bar, tue.bar), (100, 50, 0));
        assert_eq!(tue.cost(), "$0.00+");
        assert_eq!(wed.cost(), "$0.008");
    }

    #[test]
    fn with_no_price_the_bar_measures_calls() {
        let mut days = days();
        fill(&mut days, &[slot(0, 4, 0, 4), slot(DAY, 1, 0, 1)], &[]);
        assert_eq!(
            days.iter().map(|day| day.bar).collect::<Vec<_>>(),
            [0, 25, 100]
        );
    }

    #[test]
    fn an_empty_diary_has_no_bars() {
        let mut days = days();
        fill(&mut days, &[], &[]);
        assert!(days.iter().all(|day| day.bar == 0 && day.calls == 0));
    }

    #[test]
    fn dollars_are_exact_with_two_decimals_at_least() {
        assert_eq!(dollars(0, false), "$0.00");
        assert_eq!(dollars(1, false), "$0.000001");
        assert_eq!(dollars(12_238, false), "$0.012238");
        assert_eq!(dollars(1_234_567, true), "$1.234567+");
        assert_eq!(dollars(500_000, false), "$0.50");
        assert_eq!(dollars(12_000_000, false), "$12.00");
        assert_eq!(dollars(1_250_000, true), "$1.25+");
    }

    #[test]
    fn the_sum_stops_at_the_top() {
        assert_eq!(add(1, 2), 3);
        assert_eq!(add(u64::MAX - 1, 5), u64::MAX);
    }

    /// The micros that the owner reads in `text`.
    fn micros(text: &str) -> u64 {
        let (whole, part) = text.trim_start_matches('$').split_once('.').unwrap();
        whole.parse::<u64>().unwrap() * 1_000_000 + format!("{part:0<6}").parse::<u64>().unwrap()
    }

    proptest! {
        /// Rows that the owner adds up give the total that they read
        /// (issue #522).
        #[test]
        fn the_shown_rows_add_up_to_the_shown_total(
            rows in proptest::collection::vec(0..1_000_000_000_u64, 0..8),
        ) {
            let shown: u64 = rows.iter().map(|&row| micros(&dollars(row, false))).sum();
            prop_assert_eq!(shown, micros(&dollars(rows.iter().sum(), false)));
        }

        #[test]
        fn a_share_stays_in_bounds(part: u64, whole: u64) {
            let r = share(part, whole);
            prop_assert!(r <= 100);
            if part == 0 || whole == 0 {
                prop_assert_eq!(r, 0);
            } else {
                prop_assert!(r >= 1);
            }
            if whole > 0 && part >= whole {
                prop_assert_eq!(r, 100);
            }
        }

        #[test]
        fn a_moment_is_in_one_day_at_most(at in -10 * DAY..10 * DAY) {
            let days = days();
            prop_assert!(days.iter().filter(|day| day.holds(at)).count() <= 1);
            prop_assert_eq!(
                days.iter().any(|day| day.holds(at)),
                (0..3 * DAY).contains(&at)
            );
        }

        #[test]
        fn quiet_ticks_never_pass_the_ticks(quiet in proptest::collection::vec(any::<bool>(), 0..20)) {
            let mut days = days();
            let ticks: Vec<Tick> = quiet
                .iter()
                .map(|&q| tick(DAY + 5, if q { "skipped; no model call" } else { "ran" }))
                .collect();
            fill(&mut days, &[], &ticks);
            prop_assert!(days.iter().all(|day| day.quiet_ticks <= day.ticks));
            prop_assert_eq!(days[1].ticks, quiet.len() as u64);
        }
    }
}
