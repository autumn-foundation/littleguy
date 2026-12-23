//! The look-ahead list of the owner (ADR `the-owner-looks-ahead`).
//!
//! The assistant wakes on its own for four reasons, and a goal check comes
//! due between them. Each lives in its own place. The stores hold the
//! booked wakes and the goals. The config and the wake plan hold the brief
//! and the heartbeat. An engine schedule holds the nightly memory pass.
//! This read puts them on one list, the soonest first, and changes nothing.
//!
//! A goal check wakes nothing itself. The list shows the time that it
//! comes due, and the next heartbeat after that time runs it. With no
//! heartbeat, nothing runs it, so the list leaves it out. A booked wake
//! shows only with goals and ideas on, as the daemon arms it only then.
//!
//! The heartbeat shows only when the engine timer aims at it. Each other
//! wake that runs arms the heartbeat again, so a later beat has no fixed
//! time yet. The entry also says whether its precheck lets it spend a
//! model call: the kernel [`beat_spends`] decides as the precheck does.

use anyhow::Result;
use autumn_harvest::policy::Schedule;
use autumn_harvest::schedule_plan::SlotWalker;
use jiff::Timestamp;
use jiff::tz::TimeZone;
use littleguy_core::Config;
use littleguy_core::ahead::{
    DEFAULT_HOURS, Entry, MAX_ENTRIES, MAX_HOURS, Reason, beat_spends, horizon_ms, plan,
};
use littleguy_stores::SqliteStores;
use littleguy_stores::plans::GoalStatus;
use littleguy_stores::wakes::PendingWake;

use crate::protocol::{AheadBeat, Response};

/// The most slots of one schedule that the list holds. A brief of every
/// minute would fill the list otherwise.
const MAX_SLOTS: usize = 14;

/// The timers of the runtime when the view was published.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Timers {
    /// When the engine timer fires next.
    pub engine_ms: Option<i64>,
    /// When the armed heartbeat fires, when the timer aims at one.
    pub beat_ms: Option<i64>,
}

/// The look-ahead list for a window of `hours` from `now_ms`.
///
/// # Errors
///
/// Returns an error when a store fails.
pub(super) fn answer(
    config: &Config,
    stores: Option<&SqliteStores>,
    timers: Timers,
    hours: Option<u32>,
    now_ms: i64,
) -> Result<Response> {
    let hours = hours.unwrap_or(DEFAULT_HOURS).clamp(1, MAX_HOURS);
    let horizon = horizon_ms(hours);
    let until_ms = now_ms.saturating_add(horizon);
    let mut entries = Vec::new();
    let mut cancelled = Vec::new();
    // The heartbeat precheck runs every tick when goals and ideas are off.
    let mut first_check = None;
    let mut ideas = false;
    let plans_on = config.tools.plans && stores.is_some();
    // A calendar may hold a wake from an earlier file. So the cancelled
    // wakes do not depend on goals and ideas. With these off, no pending
    // wake runs, so each one is off the calendar too.
    if let Some(stores) = stores {
        let mut gone = stores.cancelled_wakes(now_ms, until_ms, MAX_ENTRIES)?;
        if !plans_on {
            let ahead = |wake: &PendingWake| wake.at_ms > now_ms && wake.at_ms <= until_ms;
            gone.extend(stores.pending_wakes()?.into_iter().filter(ahead));
        }
        cancelled.extend(gone.into_iter().map(booked));
    }
    // The daemon arms a booked wake only with goals and ideas on.
    if let Some(stores) = stores.filter(|_| plans_on) {
        entries.extend(stores.pending_wakes()?.into_iter().map(booked));
        {
            let plans = stores.current_plans()?;
            ideas = !plans.ideas.is_empty();
            for goal in plans.goals {
                let (GoalStatus::Active, Some(at_ms)) = (goal.status, goal.next_check_ms) else {
                    continue;
                };
                first_check = Some(first_check.map_or(at_ms, |first: i64| first.min(at_ms)));
                // A goal check wakes nothing itself: the next heartbeat at
                // or after it runs the check. With no heartbeat, nothing
                // runs it.
                if config.heartbeat.is_none() {
                    continue;
                }
                entries.push(Entry {
                    at_ms,
                    reason: Reason::Goal,
                    id: Some(goal.id),
                    slot: None,
                    about: goal.title,
                    spends: None,
                });
            }
        }
    }
    if let Some(brief) = &config.brief {
        entries.extend(slots(
            &brief.schedule,
            &brief.timezone,
            Reason::Brief,
            now_ms,
            until_ms,
        ));
    }
    // The memory pass is an engine schedule, so it sets the engine timer
    // too. The list shows it, so each time of that timer has an entry.
    if config.memory.enabled {
        entries.extend(slots(
            &config.memory.consolidate,
            &config.memory.timezone,
            Reason::Memory,
            now_ms,
            until_ms,
        ));
    }
    let heartbeat = config.heartbeat.as_ref().map(|beat| AheadBeat {
        every_minutes: beat.every_minutes,
        quiet: beat.quiet.map(|quiet| {
            format!(
                "{:02}:{:02}-{:02}:{:02}",
                quiet.start / 60,
                quiet.start % 60,
                quiet.end / 60,
                quiet.end % 60
            )
        }),
        timezone: beat.timezone.clone(),
        research: beat.research,
    });
    if let (Some(beat), Some(at_ms)) = (&heartbeat, timers.beat_ms) {
        // With goals and ideas off, the precheck has no store and runs.
        let spends = !plans_on || beat_spends(at_ms, first_check, ideas, beat.research);
        entries.push(Entry {
            at_ms,
            reason: Reason::Heartbeat,
            id: None,
            slot: None,
            about: String::new(),
            spends: Some(spends),
        });
    }
    Ok(Response::Ahead {
        now_ms,
        hours,
        timer_ms: timers.engine_ms,
        heartbeat,
        entries: plan(entries, now_ms, horizon, MAX_ENTRIES),
        cancelled,
        calendar: stores.map(SqliteStores::calendar_id).transpose()?,
    })
}

/// The entry of a booked `wake`.
fn booked(wake: PendingWake) -> Entry {
    Entry {
        at_ms: wake.at_ms,
        reason: Reason::Booked,
        id: Some(wake.id),
        slot: None,
        about: wake.about,
        spends: None,
    }
}

/// The slots of `schedule` in `timezone` after `now_ms` and no later than
/// `until_ms`, each with `reason`. A schedule that does not parse has
/// none: the daemon refuses it at start.
///
/// Each slot has the name of its place in its local day. So the walk starts
/// with the day: the slot at 18:00 stays the second one after the slot at
/// 08:00 ran.
fn slots(schedule: &str, timezone: &str, reason: Reason, now_ms: i64, until_ms: i64) -> Vec<Entry> {
    // The walker parses the schedule once, not once for each slot.
    let walker = SlotWalker::new(&Schedule::CronInTimezone {
        expr: schedule.to_owned(),
        tz: timezone.to_owned(),
    });
    let Some((tz, mut at)) = day_start(timezone, now_ms) else {
        return Vec::new();
    };
    let mut slots = Vec::new();
    let mut day = None;
    let mut place = 0_u32;
    while slots.len() < MAX_SLOTS {
        let Some(next) = walker.next_after(at) else {
            break;
        };
        let at_ms = next.as_millisecond();
        if at_ms > until_ms {
            break;
        }
        at = next;
        let date = next.to_zoned_datetime(tz.clone()).date();
        place = if day == Some(date) { place + 1 } else { 1 };
        day = Some(date);
        if at_ms <= now_ms {
            continue;
        }
        let mut slot = date.strftime("%Y%m%d").to_string();
        if place > 1 {
            slot = format!("{slot}-{place}");
        }
        slots.push(Entry {
            at_ms,
            reason,
            id: None,
            slot: Some(slot),
            about: String::new(),
            spends: None,
        });
    }
    slots
}

/// The zone `timezone`, and the last millisecond before the local day of
/// `now_ms` in it. A zone may skip midnight, so the zone says where the
/// day starts.
fn day_start(timezone: &str, now_ms: i64) -> Option<(TimeZone, Timestamp)> {
    let tz = TimeZone::get(timezone).ok()?;
    let now = Timestamp::from_millisecond(now_ms).ok()?;
    let start = now
        .to_zoned_datetime(tz.clone())
        .start_of_day()
        .ok()?
        .timestamp()
        .as_millisecond();
    Some((tz, Timestamp::from_millisecond(start - 1).ok()?))
}

#[cfg(test)]
mod tests {
    use littleguy_core::config::{DEFAULT_BRIEF_PROMPT, DEFAULT_HEARTBEAT_PROMPT};
    use littleguy_core::{BriefConfig, HeartbeatConfig, HeartbeatDelivery, QuietHours};

    use super::*;

    const HOUR: i64 = 3_600_000;

    /// 2026-11-09T06:00:00Z, a Monday.
    const NOW: i64 = 1_794_204_000_000;

    fn stores() -> SqliteStores {
        SqliteStores::open_in_memory().unwrap()
    }

    fn config(plans: bool) -> Config {
        let mut config = Config::for_owner(littleguy_core::OwnerName::new("mark").unwrap());
        config.tools.plans = plans;
        // Each test of the memory pass turns it on.
        config.memory.enabled = false;
        config
    }

    fn beat(research: bool) -> HeartbeatConfig {
        HeartbeatConfig {
            every_minutes: 60,
            quiet: Some(QuietHours {
                start: 22 * 60,
                end: 8 * 60,
            }),
            timezone: String::from("UTC"),
            research,
            deliver: HeartbeatDelivery::Web,
            prompt: String::from(DEFAULT_HEARTBEAT_PROMPT),
        }
    }

    fn entries(answer: &Response) -> Vec<(Reason, i64, Option<bool>)> {
        let Response::Ahead { entries, .. } = answer else {
            panic!("not a list: {answer:?}");
        };
        entries
            .iter()
            .map(|entry| (entry.reason, entry.at_ms - NOW, entry.spends))
            .collect()
    }

    #[test]
    fn the_list_puts_every_reason_in_order() {
        let stores = stores();
        stores
            .add_wake("k1", NOW + 3 * HOUR, "the deploy", NOW)
            .unwrap();
        let goal = stores
            .propose_goal("g", "Fix links", "Dead ends.", Some(2 * 3_600), None, NOW)
            .unwrap();
        assert!(stores.accept_goal(goal, NOW).unwrap());
        let mut config = config(true);
        config.brief = Some(BriefConfig {
            schedule: String::from("0 8 * * 1-5"),
            timezone: String::from("UTC"),
            prompt: String::from(DEFAULT_BRIEF_PROMPT),
            to: None,
        });
        config.heartbeat = Some(beat(true));
        let timers = Timers {
            engine_ms: Some(NOW + HOUR),
            beat_ms: Some(NOW + HOUR),
        };
        let answer = answer(&config, Some(&stores), timers, Some(12), NOW).unwrap();
        assert_eq!(
            entries(&answer),
            [
                (Reason::Heartbeat, HOUR, Some(false)),
                (Reason::Goal, 2 * HOUR, None),
                (Reason::Brief, 2 * HOUR, None),
                (Reason::Booked, 3 * HOUR, None),
            ],
            "the beat comes before the goal is due, and no idea waits"
        );
        let Response::Ahead {
            hours,
            timer_ms,
            heartbeat,
            ..
        } = answer
        else {
            panic!("not a list");
        };
        assert_eq!(hours, 12);
        assert_eq!(timer_ms, Some(NOW + HOUR));
        assert_eq!(heartbeat.unwrap().quiet.as_deref(), Some("22:00-08:00"));
    }

    #[test]
    fn a_heartbeat_spends_a_call_once_a_goal_is_due() {
        let stores = stores();
        let goal = stores
            .propose_goal("g", "Fix links", "Dead ends.", Some(3_600), None, NOW)
            .unwrap();
        assert!(stores.accept_goal(goal, NOW).unwrap());
        let mut config = config(true);
        config.heartbeat = Some(beat(false));
        let timers = Timers {
            engine_ms: None,
            beat_ms: Some(NOW + 2 * HOUR),
        };
        let answer = answer(&config, Some(&stores), timers, None, NOW).unwrap();
        assert_eq!(
            entries(&answer),
            [
                (Reason::Goal, HOUR, None),
                (Reason::Heartbeat, 2 * HOUR, Some(true)),
            ]
        );
    }

    #[test]
    fn a_heartbeat_spends_a_call_when_an_idea_waits_for_research() {
        let stores = stores();
        stores
            .add_idea("i", "Cache pages", "They load twice.", NOW)
            .unwrap();
        let timers = Timers {
            engine_ms: None,
            beat_ms: Some(NOW + HOUR),
        };
        for (research, spends) in [(true, true), (false, false)] {
            let mut config = config(true);
            config.heartbeat = Some(beat(research));
            let answer = answer(&config, Some(&stores), timers, None, NOW).unwrap();
            assert_eq!(
                entries(&answer),
                [(Reason::Heartbeat, HOUR, Some(spends))],
                "research {research}"
            );
        }
    }

    #[test]
    fn with_goals_off_every_heartbeat_spends_a_call() {
        let stores = stores();
        let mut config = config(false);
        config.heartbeat = Some(beat(true));
        let timers = Timers {
            engine_ms: None,
            beat_ms: Some(NOW + HOUR),
        };
        let answer = answer(&config, Some(&stores), timers, None, NOW).unwrap();
        assert_eq!(entries(&answer), [(Reason::Heartbeat, HOUR, Some(true))]);
    }

    #[test]
    fn a_goal_with_no_heartbeat_is_left_out() {
        let stores = stores();
        let goal = stores
            .propose_goal("g", "Fix links", "Dead ends.", Some(3_600), None, NOW)
            .unwrap();
        assert!(stores.accept_goal(goal, NOW).unwrap());
        let answer = answer(&config(true), Some(&stores), Timers::default(), None, NOW).unwrap();
        assert_eq!(entries(&answer), [], "no heartbeat runs the check");
    }

    #[test]
    fn a_booked_wake_with_goals_off_is_left_out() {
        let stores = stores();
        stores
            .add_wake("k1", NOW + HOUR, "the deploy", NOW)
            .unwrap();
        let off = answer(&config(false), Some(&stores), Timers::default(), None, NOW).unwrap();
        assert_eq!(entries(&off), [], "the daemon does not arm it");
        let on = answer(&config(true), Some(&stores), Timers::default(), None, NOW).unwrap();
        assert_eq!(entries(&on), [(Reason::Booked, HOUR, None)]);
    }

    #[test]
    fn the_window_leaves_out_what_comes_later() {
        let stores = stores();
        stores.add_wake("k1", NOW + 5 * HOUR, "later", NOW).unwrap();
        let early = answer(
            &config(true),
            Some(&stores),
            Timers::default(),
            Some(4),
            NOW,
        )
        .unwrap();
        assert_eq!(entries(&early), []);
        let least = answer(
            &config(true),
            Some(&stores),
            Timers::default(),
            Some(0),
            NOW,
        )
        .unwrap();
        let Response::Ahead { hours, .. } = least else {
            panic!("not a list");
        };
        assert_eq!(hours, 1, "a window is one hour at least");
    }

    #[test]
    fn a_daemon_with_no_stores_lists_the_brief_only() {
        let mut config = config(true);
        config.brief = Some(BriefConfig {
            schedule: String::from("0 8 * * *"),
            timezone: String::from("UTC"),
            prompt: String::from(DEFAULT_BRIEF_PROMPT),
            to: None,
        });
        let answer = answer(&config, None, Timers::default(), Some(MAX_HOURS), NOW).unwrap();
        assert_eq!(entries(&answer).len(), 7, "one slot a day for seven days");
    }

    #[test]
    fn a_brief_of_every_minute_fills_no_more_than_its_share() {
        let filled = slots("* * * * *", "UTC", Reason::Brief, NOW, NOW + 24 * HOUR);
        assert_eq!(filled.len(), MAX_SLOTS);
        assert_eq!(slots("not cron", "UTC", Reason::Brief, NOW, NOW + HOUR), []);
        // Late in the day the walk passes each slot that ran.
        let late = slots(
            "* * * * *",
            "UTC",
            Reason::Brief,
            NOW + 17 * HOUR,
            NOW + 24 * HOUR,
        );
        assert_eq!(late[0].slot.as_deref(), Some("20261109-1382"));
    }

    /// Issue 237: the engine timer aims at the nightly memory pass, so the
    /// list shows it in its own zone. With memory off, it is left out.
    #[test]
    fn the_memory_pass_is_on_the_list_in_its_zone() {
        let mut config = config(false);
        config.memory.enabled = true;
        config.memory.consolidate = String::from("0 3 * * *");
        config.memory.timezone = String::from("America/New_York");
        let on = answer(&config, None, Timers::default(), None, NOW).unwrap();
        assert_eq!(
            entries(&on),
            [
                (Reason::Memory, 2 * HOUR, None),
                (Reason::Memory, 26 * HOUR, None)
            ],
            "03:00 in New York is 08:00 UTC in November"
        );
        config.memory.enabled = false;
        let off = answer(&config, None, Timers::default(), None, NOW).unwrap();
        assert_eq!(entries(&off), []);
    }

    /// The names of the slots of `schedule` in New York for two days.
    fn names(schedule: &str, now_ms: i64) -> Vec<String> {
        slots(
            schedule,
            "America/New_York",
            Reason::Brief,
            now_ms,
            now_ms + 48 * HOUR,
        )
        .into_iter()
        .filter_map(|entry| entry.slot)
        .collect()
    }

    /// Issue 353: a slot has the name of its local day, so a new time of
    /// the day keeps the name. A slot that ran does not rename the next.
    #[test]
    fn a_slot_has_the_name_of_its_place_in_its_local_day() {
        // `NOW` is 01:00 in New York. 23:00 there is the next day in UTC.
        assert_eq!(names("0 23 * * *", NOW), ["20261109", "20261110"]);
        assert_eq!(names("0 8 * * *", NOW), names("0 23 * * *", NOW));
        assert_eq!(
            names("0 8,18 * * *", NOW),
            ["20261109", "20261109-2", "20261110", "20261110-2"]
        );
        // At 13:00 the slot of 08:00 ran.
        assert_eq!(
            names("0 8,18 * * *", NOW + 12 * HOUR),
            ["20261109-2", "20261110", "20261110-2", "20261111"]
        );
        // A slot at midnight is the first of its day.
        assert_eq!(
            names("0 0,8 * * *", NOW),
            ["20261109-2", "20261110", "20261110-2", "20261111"]
        );
    }

    /// Issue 353: the answer names the cancelled wakes of the window apart
    /// from the list, and the id of the calendar.
    #[test]
    fn a_cancelled_wake_is_off_the_list_and_named_for_a_calendar() {
        let stores = stores();
        let near = stores.add_wake("k1", NOW + HOUR, "near", NOW).unwrap();
        let far = stores.add_wake("k2", NOW + 9 * HOUR, "far", NOW).unwrap();
        for id in [near, far] {
            assert!(stores.cancel_wake(id, NOW).unwrap());
        }
        let on = answer(
            &config(true),
            Some(&stores),
            Timers::default(),
            Some(4),
            NOW,
        )
        .unwrap();
        assert_eq!(entries(&on), []);
        let Response::Ahead {
            cancelled,
            calendar,
            ..
        } = on
        else {
            panic!("not a list");
        };
        let ids: Vec<_> = cancelled.iter().map(|entry| entry.id).collect();
        assert_eq!(ids, [Some(near)], "the window bounds them");
        assert_eq!(calendar, Some(stores.calendar_id().unwrap()));
    }

    /// Issue 353: with goals and ideas off, no wake runs. So a calendar
    /// drops the pending wakes, and still drops the cancelled ones.
    #[test]
    fn with_goals_off_a_calendar_drops_every_wake() {
        let stores = stores();
        let gone = stores.add_wake("k1", NOW + HOUR, "gone", NOW).unwrap();
        assert!(stores.cancel_wake(gone, NOW).unwrap());
        let held = stores.add_wake("k2", NOW + HOUR, "held", NOW).unwrap();
        stores.add_wake("k3", NOW + 9 * HOUR, "far", NOW).unwrap();
        let off = answer(
            &config(false),
            Some(&stores),
            Timers::default(),
            Some(4),
            NOW,
        )
        .unwrap();
        assert_eq!(entries(&off), []);
        let Response::Ahead { cancelled, .. } = off else {
            panic!("not a list");
        };
        let ids: Vec<_> = cancelled.iter().map(|entry| entry.id).collect();
        assert_eq!(ids, [Some(gone), Some(held)]);
    }
}
