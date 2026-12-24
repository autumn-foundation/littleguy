//! The look-ahead kernel (ADR `the-owner-looks-ahead`): what wakes the
//! assistant next, and whether a heartbeat will spend a model call.
//!
//! The assistant wakes on its own for four reasons: a wake that it booked
//! with `wake`, a slot of the morning brief, the nightly memory pass and
//! the heartbeat. A goal check comes due between them. The next heartbeat
//! runs it. Each lives in its own store or config
//! section. The owner sees them on one list here, the soonest first.
//!
//! The heartbeat precheck skips a tick with no model call when no goal is
//! due and no idea waits for research. So the list also says, for the next
//! heartbeat, whether it will spend a model call. That is a forecast: a
//! goal or an idea that comes before the tick changes it.
//!
//! `formal/verus/src/ahead.rs` proves [`minutes_until`], [`in_window`] and
//! [`beat_spends`]. Each body between the mirror markers matches the proof.
//! `verus_mirror` fails when they drift.

use serde::{Deserialize, Serialize};

/// The milliseconds of one minute.
pub const MINUTE_MS: i64 = 60_000;

/// The default window of the list, in hours: two days.
pub const DEFAULT_HOURS: u32 = 48;

/// The widest window of the list, in hours: seven days, as far as a
/// booked wake may be.
pub const MAX_HOURS: u32 = 7 * 24;

/// The most entries that the list holds.
pub const MAX_ENTRIES: usize = 50;

/// Why the assistant wakes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    /// A wake that the assistant booked with `wake`.
    Booked,
    /// The time when the check of an active goal comes due. It wakes
    /// nothing itself: the next heartbeat at or after it runs the check.
    Goal,
    /// A slot of the morning brief.
    Brief,
    /// A run of the nightly memory pass (`[memory] consolidate`).
    Memory,
    /// A heartbeat tick.
    Heartbeat,
}

impl Reason {
    /// The name of the reason on the wire.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Booked => "booked",
            Self::Goal => "goal",
            Self::Brief => "brief",
            Self::Memory => "memory",
            Self::Heartbeat => "heartbeat",
        }
    }

    /// The name of the reason for the owner.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Booked => "booked wake",
            Self::Goal => "goal due",
            Self::Brief => "morning brief",
            Self::Memory => "memory pass",
            Self::Heartbeat => "heartbeat",
        }
    }
}

/// One time when the assistant wakes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// When, in epoch milliseconds.
    pub at_ms: i64,
    /// Why.
    pub reason: Reason,
    /// The number of the wake or the goal, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<i64>,
    /// For a slot of the brief or the memory pass: its local day, such as
    /// `20261109`. A later slot of that day adds its place, as in
    /// `20261109-2`. A calendar keeps the event of a slot by this name, so
    /// a new time of the day moves the event (issue 353).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot: Option<String>,
    /// What it is about: the text of the wake or the title of the goal.
    pub about: String,
    /// For a heartbeat: whether its precheck lets it spend a model call.
    /// `None` for any other reason, which always runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spends: Option<bool>,
}

impl Entry {
    /// What the forecast says, for the owner, or `None` for a wake that
    /// always runs.
    #[must_use]
    pub const fn forecast(&self) -> Option<&'static str> {
        match (self.reason, self.spends) {
            (_, Some(true)) => Some("spends a model call"),
            (_, Some(false)) => Some("skips, with no model call"),
            // A goal check wakes nothing itself.
            (Reason::Goal, None) => Some("checked at the next heartbeat"),
            (_, None) => None,
        }
    }
}

/// How long until `at_ms`, for the owner: `due`, `in 5 min`, `in 3 h 20
/// min` or `in 2 d 4 h`.
#[must_use]
pub fn until(at_ms: i64, now_ms: i64) -> String {
    let minutes = minutes_until(at_ms, now_ms);
    match minutes {
        0 => String::from("due"),
        1..60 => format!("in {minutes} min"),
        60..1_440 if minutes.is_multiple_of(60) => format!("in {} h", minutes / 60),
        60..1_440 => format!("in {} h {} min", minutes / 60, minutes % 60),
        _ if minutes % 1_440 / 60 == 0 => format!("in {} d", minutes / 1_440),
        _ => format!("in {} d {} h", minutes / 1_440, minutes % 1_440 / 60),
    }
}

/// The whole minutes from `now_ms` to `at_ms`, rounded up. A time that has
/// come is 0.
#[must_use]
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the gap is positive and at most 2^64 - 1, so its minutes fit a u64"
)]
pub const fn minutes_until(at_ms: i64, now_ms: i64) -> u64 {
    // The difference runs in `i128`, so it never overflows.
    // mirror-begin minutes_until
    let gap = at_ms as i128 - now_ms as i128;
    if gap <= 0 {
        0
    } else {
        ((gap + 59_999) / 60_000) as u64
    }
    // mirror-end minutes_until
}

/// Whether `at_ms` comes no later than `horizon_ms` after `now_ms`. A time
/// that has come is in the window: it waits for its tick.
#[must_use]
pub const fn in_window(at_ms: i64, now_ms: i64, horizon_ms: i64) -> bool {
    // mirror-begin in_window
    horizon_ms >= 0 && (at_ms as i128) <= now_ms as i128 + horizon_ms as i128
    // mirror-end in_window
}

/// Whether a heartbeat at `beat_ms` spends a model call.
///
/// It decides as the precheck does. `first_check_ms` is the earliest check
/// of an active goal. `ideas` says whether an open idea waits, and
/// `research` whether the heartbeat researches ideas.
#[must_use]
pub const fn beat_spends(
    beat_ms: i64,
    first_check_ms: Option<i64>,
    ideas: bool,
    research: bool,
) -> bool {
    // mirror-begin beat_spends
    let due = match first_check_ms {
        Some(check) => check <= beat_ms,
        None => false,
    };
    due || (research && ideas)
    // mirror-end beat_spends
}

/// The list of `entries` that the owner sees: each entry no later than
/// `horizon_ms` after `now_ms`, the soonest first, at most `max`. Two
/// entries at one time keep the order of [`Reason`], then of their ids.
#[must_use]
pub fn plan(mut entries: Vec<Entry>, now_ms: i64, horizon_ms: i64, max: usize) -> Vec<Entry> {
    entries.retain(|entry| in_window(entry.at_ms, now_ms, horizon_ms));
    entries.sort_by_key(|entry| (entry.at_ms, entry.reason, entry.id));
    entries.truncate(max);
    entries
}

/// The window of `hours` in milliseconds, within [`MAX_HOURS`].
#[must_use]
pub fn horizon_ms(hours: u32) -> i64 {
    i64::from(hours.min(MAX_HOURS)) * 60 * MINUTE_MS
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn entry(at_ms: i64, reason: Reason, id: Option<i64>) -> Entry {
        Entry {
            at_ms,
            reason,
            id,
            slot: None,
            about: String::new(),
            spends: None,
        }
    }

    #[test]
    fn minutes_round_up_and_stop_at_zero() {
        assert_eq!(minutes_until(0, 0), 0);
        assert_eq!(minutes_until(-5, 0), 0, "a time that has come");
        assert_eq!(minutes_until(1, 0), 1);
        assert_eq!(minutes_until(60_000, 0), 1);
        assert_eq!(minutes_until(60_001, 0), 2);
        assert_eq!(
            minutes_until(i64::MAX, i64::MIN),
            u64::MAX / 60_000 + 1,
            "the widest gap does not overflow"
        );
    }

    #[test]
    fn the_window_holds_what_is_due_and_what_comes_soon() {
        assert!(in_window(-1, 0, 10), "due");
        assert!(in_window(10, 0, 10), "at the edge");
        assert!(!in_window(11, 0, 10));
        assert!(!in_window(0, 0, -1), "a negative window holds nothing");
        assert!(in_window(i64::MAX, i64::MAX, i64::MAX), "no overflow");
    }

    #[test]
    fn a_heartbeat_spends_a_call_when_a_goal_is_due_or_an_idea_waits() {
        assert!(beat_spends(100, Some(100), false, false), "a goal is due");
        assert!(!beat_spends(99, Some(100), false, false), "not yet");
        assert!(!beat_spends(100, None, false, true), "no idea waits");
        assert!(beat_spends(100, None, true, true), "an idea waits");
        assert!(
            !beat_spends(100, None, true, false),
            "the heartbeat does not research"
        );
    }

    #[test]
    fn the_plan_sorts_trims_and_caps() {
        let entries = vec![
            entry(300, Reason::Heartbeat, None),
            entry(100, Reason::Goal, Some(2)),
            entry(100, Reason::Booked, Some(9)),
            entry(5_000, Reason::Brief, None),
            entry(100, Reason::Goal, Some(1)),
        ];
        let planned = plan(entries, 0, 1_000, 3);
        let keys: Vec<_> = planned.iter().map(|e| (e.at_ms, e.reason, e.id)).collect();
        assert_eq!(
            keys,
            [
                (100, Reason::Booked, Some(9)),
                (100, Reason::Goal, Some(1)),
                (100, Reason::Goal, Some(2)),
            ]
        );
    }

    #[test]
    fn the_wait_reads_in_minutes_hours_and_days() {
        assert_eq!(until(0, 0), "due");
        assert_eq!(until(-1, 0), "due");
        assert_eq!(until(1, 0), "in 1 min");
        assert_eq!(until(60 * MINUTE_MS, 0), "in 1 h");
        assert_eq!(until(200 * MINUTE_MS, 0), "in 3 h 20 min");
        assert_eq!(until(2 * 1_440 * MINUTE_MS, 0), "in 2 d");
        assert_eq!(until((2 * 1_440 + 250) * MINUTE_MS, 0), "in 2 d 4 h");
    }

    #[test]
    fn a_heartbeat_and_a_goal_have_a_forecast() {
        let mut beat = entry(0, Reason::Heartbeat, None);
        beat.spends = Some(false);
        assert_eq!(beat.forecast(), Some("skips, with no model call"));
        beat.spends = Some(true);
        assert_eq!(beat.forecast(), Some("spends a model call"));
        assert_eq!(
            entry(0, Reason::Goal, Some(1)).forecast(),
            Some("checked at the next heartbeat")
        );
        assert_eq!(entry(0, Reason::Booked, Some(1)).forecast(), None);
    }

    /// Issue 237: the nightly memory pass is on the list, so the list
    /// explains each time of the engine timer.
    #[test]
    fn the_memory_pass_has_a_name_and_no_forecast() {
        assert_eq!(Reason::Memory.as_str(), "memory");
        assert_eq!(Reason::Memory.label(), "memory pass");
        assert_eq!(entry(0, Reason::Memory, None).forecast(), None);
        let json = serde_json::to_value(entry(5, Reason::Memory, None)).unwrap();
        assert_eq!(json["reason"], "memory");
    }

    #[test]
    fn the_window_never_passes_seven_days() {
        assert_eq!(horizon_ms(1), 3_600_000);
        assert_eq!(horizon_ms(u32::MAX), horizon_ms(MAX_HOURS));
    }

    #[test]
    fn an_entry_keeps_its_shape_on_the_wire() {
        let json = serde_json::to_value(entry(5, Reason::Booked, Some(3))).unwrap();
        assert_eq!(
            json,
            serde_json::json!({"at_ms": 5, "reason": "booked", "id": 3, "about": ""})
        );
    }

    proptest! {
        #[test]
        fn the_plan_is_sorted_bounded_and_loses_nothing_it_has_room_for(
            raw in proptest::collection::vec((-1_000i64..1_000, 0u8..5, proptest::option::of(0i64..5)), 0..40),
            horizon in -10i64..1_200,
            max in 0usize..60,
        ) {
            let reasons = [
                Reason::Booked,
                Reason::Goal,
                Reason::Brief,
                Reason::Memory,
                Reason::Heartbeat,
            ];
            let entries: Vec<Entry> = raw
                .iter()
                .map(|(at, reason, id)| entry(*at, reasons[usize::from(*reason)], *id))
                .collect();
            let planned = plan(entries.clone(), 0, horizon, max);
            prop_assert!(planned.len() <= max);
            prop_assert!(planned.iter().all(|e| in_window(e.at_ms, 0, horizon)));
            prop_assert!(planned.windows(2).all(|pair| pair[0].at_ms <= pair[1].at_ms));
            let fits = entries.iter().filter(|e| in_window(e.at_ms, 0, horizon)).count();
            prop_assert_eq!(planned.len(), fits.min(max));
        }
    }
}
