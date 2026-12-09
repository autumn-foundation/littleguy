//! The look-back kernel (ADR `the-owner-looks-back`): what the assistant
//! did on its own lately, from the tick log.
//!
//! The Ahead page forecasts what wakes the assistant next. The tick log
//! records what each wake did, but only the assistant reads it. This
//! kernel turns the rows of a window into what the owner sees: one tally
//! for each kind of tick, how many ran, how many ended with no model call,
//! and the longest one, then the newest ticks themselves.
//!
//! `formal/verus/src/lately.rs` proves [`minutes_after`], [`in_window`]
//! and [`count`]. Each body between the mirror markers matches the proof.
//! `verus_mirror` fails when they drift.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// The milliseconds of one minute.
pub const MINUTE_MS: i64 = 60_000;

/// The default window, in hours: one day.
pub const DEFAULT_HOURS: u32 = 24;

/// The widest window, in hours: seven days.
pub const MAX_HOURS: u32 = 7 * 24;

/// The most ticks that the list holds. The tallies count each tick of
/// the window.
pub const MAX_TICKS: usize = 50;

/// The first word of the outcome of a tick that the daemon skipped. A tick
/// that ran starts with `ran`, and its outcome may hold the answer of the
/// model, so only the start of an outcome tells a skip.
pub const SKIPPED: &str = "skipped";

/// The words that end the outcome of a tick that made no model call. The
/// heartbeat precheck and the reflection both write them.
pub const NO_MODEL_CALL: &str = "no model call";

/// One tick that ran, as the tick log keeps it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tick {
    /// `heartbeat`, `brief`, `reflection` or `follow-up`.
    pub kind: String,
    /// When it was due, in epoch milliseconds.
    pub due_ms: i64,
    /// When the daemon saw it end, in epoch milliseconds.
    pub seen_ms: i64,
    /// How it went, in a few words.
    pub outcome: String,
}

impl Tick {
    /// Whether the tick ended with no model call: the daemon skipped it,
    /// and said so. The words in the answer of a tick that ran never count.
    #[must_use]
    pub fn quiet(&self) -> bool {
        self.outcome.starts_with(SKIPPED) && self.outcome.contains(NO_MODEL_CALL)
    }

    /// The whole minutes from its due time to its end.
    #[must_use]
    pub const fn minutes(&self) -> u64 {
        minutes_after(self.due_ms, self.seen_ms)
    }
}

/// The ticks of one kind in a window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tally {
    /// The kind of tick.
    pub kind: String,
    /// The ticks that ran.
    pub ran: u64,
    /// The ticks that ended with no model call. Never more than `ran`.
    pub quiet: u64,
    /// The most minutes that one tick took from its due time to its end.
    pub longest_minutes: u64,
}

impl Tally {
    /// The ticks that spent a model call.
    #[must_use]
    pub const fn spent(&self) -> u64 {
        self.ran.saturating_sub(self.quiet)
    }
}

/// What the owner sees of a window.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lately {
    /// One tally for each kind that ran, by kind.
    pub tallies: Vec<Tally>,
    /// The newest ticks of the window, newest first, at most the cap.
    pub ticks: Vec<Tick>,
}

/// The whole minutes from `due_ms` to `seen_ms`, rounded down. A tick that
/// ended by its due time is 0.
#[must_use]
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the gap is positive and below 2^64, so its minutes fit a u64"
)]
pub const fn minutes_after(due_ms: i64, seen_ms: i64) -> u64 {
    // The difference runs in `i128`, so it never overflows.
    // mirror-begin minutes_after
    let gap = seen_ms as i128 - due_ms as i128;
    if gap <= 0 { 0 } else { (gap / 60_000) as u64 }
    // mirror-end minutes_after
}

/// Whether a tick that ended at `seen_ms` ended no more than `horizon_ms`
/// before `now_ms`.
#[must_use]
pub const fn in_window(seen_ms: i64, now_ms: i64, horizon_ms: i64) -> bool {
    // mirror-begin in_window
    horizon_ms >= 0 && seen_ms as i128 + horizon_ms as i128 >= now_ms as i128
    // mirror-end in_window
}

/// The counts of a tally after one more tick: `ran` and `quiet` before,
/// and whether the tick was `skipped` with no model call. The counts stop
/// at `u64::MAX`, and `quiet` never passes `ran`.
#[must_use]
pub const fn count(ran: u64, quiet: u64, skipped: bool) -> (u64, u64) {
    // mirror-begin count
    let ran = if ran < u64::MAX { ran + 1 } else { ran };
    let quiet = if skipped && quiet < ran {
        quiet + 1
    } else {
        quiet
    };
    (ran, quiet)
    // mirror-end count
}

/// The window of `hours` in milliseconds, within [`MAX_HOURS`].
#[must_use]
pub fn horizon_ms(hours: u32) -> i64 {
    i64::from(hours.min(MAX_HOURS)) * 60 * MINUTE_MS
}

/// What the owner sees of `rows`, newest first as the tick log gives
/// them: a tally of each tick that ended no more than `horizon_ms` before
/// `now_ms`, and the newest `max` of those ticks.
#[must_use]
pub fn look_back(rows: Vec<Tick>, now_ms: i64, horizon_ms: i64, max: usize) -> Lately {
    let mut tallies: BTreeMap<String, Tally> = BTreeMap::new();
    let mut ticks = Vec::new();
    for tick in rows {
        if !in_window(tick.seen_ms, now_ms, horizon_ms) {
            continue;
        }
        let tally = tallies.entry(tick.kind.clone()).or_insert_with(|| Tally {
            kind: tick.kind.clone(),
            ran: 0,
            quiet: 0,
            longest_minutes: 0,
        });
        (tally.ran, tally.quiet) = count(tally.ran, tally.quiet, tick.quiet());
        tally.longest_minutes = tally.longest_minutes.max(tick.minutes());
        if ticks.len() < max {
            ticks.push(tick);
        }
    }
    Lately {
        tallies: tallies.into_values().collect(),
        ticks,
    }
}

/// How long ago `seen_ms` was, for the owner: `just now`, `5 min ago`,
/// `3 h 20 min ago` or `2 d 4 h ago`.
#[must_use]
pub fn ago(seen_ms: i64, now_ms: i64) -> String {
    let minutes = minutes_after(seen_ms, now_ms);
    match minutes {
        0 => String::from("just now"),
        1..60 => format!("{minutes} min ago"),
        60..1_440 if minutes.is_multiple_of(60) => format!("{} h ago", minutes / 60),
        60..1_440 => format!("{} h {} min ago", minutes / 60, minutes % 60),
        _ if minutes % 1_440 / 60 == 0 => format!("{} d ago", minutes / 1_440),
        _ => format!("{} d {} h ago", minutes / 1_440, minutes % 1_440 / 60),
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn tick(kind: &str, due_ms: i64, seen_ms: i64, outcome: &str) -> Tick {
        Tick {
            kind: String::from(kind),
            due_ms,
            seen_ms,
            outcome: String::from(outcome),
        }
    }

    const SKIPPED: &str = "skipped by the precheck: no goal due and no idea open; no model call";

    #[test]
    fn minutes_round_down_and_stop_at_zero() {
        assert_eq!(minutes_after(0, 0), 0);
        assert_eq!(minutes_after(5, 0), 0, "ended before it was due");
        assert_eq!(minutes_after(0, 59_999), 0);
        assert_eq!(minutes_after(0, 60_000), 1);
        assert_eq!(minutes_after(0, 179_999), 2);
        assert_eq!(
            minutes_after(i64::MIN, i64::MAX),
            u64::MAX / 60_000,
            "the widest gap does not overflow"
        );
    }

    #[test]
    fn the_window_holds_what_ended_lately() {
        assert!(in_window(90, 100, 10), "at the edge");
        assert!(!in_window(89, 100, 10), "too old");
        assert!(in_window(200, 100, 10), "a clock that stepped back");
        assert!(!in_window(100, 100, -1), "a negative window holds nothing");
        assert!(!in_window(i64::MIN, i64::MAX, i64::MAX), "no overflow");
        assert!(in_window(i64::MAX, i64::MIN, i64::MAX), "no overflow");
    }

    #[test]
    fn a_count_adds_one_tick_and_stops_at_the_cap() {
        assert_eq!(count(0, 0, false), (1, 0));
        assert_eq!(count(3, 1, true), (4, 2));
        assert_eq!(count(u64::MAX, u64::MAX - 1, true), (u64::MAX, u64::MAX));
        assert_eq!(count(u64::MAX, u64::MAX, true), (u64::MAX, u64::MAX));
    }

    #[test]
    fn a_tick_with_no_model_call_is_quiet() {
        assert!(tick("heartbeat", 0, 0, SKIPPED).quiet());
        assert!(
            tick(
                "heartbeat",
                0,
                0,
                &format!("{SKIPPED}; ended 1 booked wake")
            )
            .quiet()
        );
        assert!(!tick("heartbeat", 0, 0, "ran: 2 model calls").quiet());
        assert!(
            tick(
                "reflection",
                0,
                0,
                "skipped: no consolidation pass; no model call"
            )
            .quiet(),
            "a reflection skips too"
        );
        // A regression: the answer of a tick that ran is not the daemon's word.
        assert!(
            !tick(
                "heartbeat",
                0,
                0,
                "ran; no tool calls; answered: the next beat needs no model call"
            )
            .quiet()
        );
        assert!(
            !tick("heartbeat", 0, 0, "ran; called skipped_tool; no model call").quiet(),
            "a tick that ran is never quiet"
        );
    }

    #[test]
    fn the_look_back_tallies_each_kind_and_keeps_the_newest() {
        let minute = MINUTE_MS;
        let rows = vec![
            tick("heartbeat", 900 * minute, 903 * minute, "ran"),
            tick("follow-up", 850 * minute, 851 * minute, "ran"),
            tick("heartbeat", 800 * minute, 800 * minute, SKIPPED),
            tick("heartbeat", 700 * minute, 700 * minute, SKIPPED),
            // Older than the window.
            tick("brief", 10 * minute, 400 * minute, "ran"),
        ];
        let lately = look_back(rows, 1_000 * minute, 400 * minute - 1, 2);
        assert_eq!(
            lately.tallies,
            [
                Tally {
                    kind: String::from("follow-up"),
                    ran: 1,
                    quiet: 0,
                    longest_minutes: 1,
                },
                Tally {
                    kind: String::from("heartbeat"),
                    ran: 3,
                    quiet: 2,
                    longest_minutes: 3,
                },
            ]
        );
        assert_eq!(lately.tallies[1].spent(), 1);
        let kinds: Vec<_> = lately.ticks.iter().map(|t| t.kind.as_str()).collect();
        assert_eq!(kinds, ["heartbeat", "follow-up"], "the newest two");
    }

    #[test]
    fn an_empty_log_looks_back_on_nothing() {
        assert_eq!(
            look_back(Vec::new(), 0, horizon_ms(24), 50),
            Lately::default()
        );
    }

    #[test]
    fn the_time_ago_reads_in_minutes_hours_and_days() {
        assert_eq!(ago(0, 0), "just now");
        assert_eq!(ago(5, 0), "just now", "a clock that stepped back");
        assert_eq!(ago(0, MINUTE_MS), "1 min ago");
        assert_eq!(ago(0, 60 * MINUTE_MS), "1 h ago");
        assert_eq!(ago(0, 200 * MINUTE_MS), "3 h 20 min ago");
        assert_eq!(ago(0, 2 * 1_440 * MINUTE_MS), "2 d ago");
        assert_eq!(ago(0, (2 * 1_440 + 250) * MINUTE_MS), "2 d 4 h ago");
    }

    #[test]
    fn the_window_never_passes_seven_days() {
        assert_eq!(horizon_ms(1), 3_600_000);
        assert_eq!(horizon_ms(u32::MAX), horizon_ms(MAX_HOURS));
    }

    proptest! {
        #[test]
        fn the_tallies_count_each_tick_of_the_window_once(
            raw in proptest::collection::vec((0u8..3, -500i64..500, 0i64..200, any::<bool>()), 0..60),
            horizon in -10i64..600,
            max in 0usize..60,
        ) {
            let kinds = ["heartbeat", "brief", "follow-up"];
            let rows: Vec<Tick> = raw
                .iter()
                .map(|(kind, seen, took, skipped)| {
                    tick(kinds[usize::from(*kind)], seen - took, *seen, if *skipped { SKIPPED } else { "ran" })
                })
                .collect();
            let fits: Vec<&Tick> = rows.iter().filter(|t| in_window(t.seen_ms, 0, horizon)).collect();
            let lately = look_back(rows.clone(), 0, horizon, max);
            let ran: u64 = lately.tallies.iter().map(|t| t.ran).sum();
            prop_assert_eq!(ran, fits.len() as u64);
            let quiet: u64 = lately.tallies.iter().map(|t| t.quiet).sum();
            prop_assert_eq!(quiet, fits.iter().filter(|t| t.quiet()).count() as u64);
            prop_assert!(lately.tallies.iter().all(|t| t.quiet <= t.ran && t.ran > 0));
            prop_assert!(lately.tallies.windows(2).all(|pair| pair[0].kind < pair[1].kind));
            prop_assert_eq!(lately.ticks.len(), fits.len().min(max));
            prop_assert!(lately.ticks.iter().zip(&fits).all(|(a, b)| a == *b), "the newest, in order");
        }
    }
}
