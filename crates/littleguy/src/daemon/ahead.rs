//! The look-ahead list of the owner (ADR `the-owner-looks-ahead`).
//!
//! The assistant wakes on its own for five reasons, and each lives in its
//! own place: the booked wakes and the goals in the stores, the brief and
//! the heartbeat in the config and the wake plan, and the nightly memory
//! pass in an engine schedule. This read puts them on one list, the
//! soonest first, and changes nothing.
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
use autumn_harvest::schedule_plan::next_fire_after;
use jiff::Timestamp;
use littleguy_core::Config;
use littleguy_core::ahead::{
    DEFAULT_HOURS, Entry, MAX_ENTRIES, MAX_HOURS, Reason, beat_spends, horizon_ms, plan,
};
use littleguy_stores::SqliteStores;
use littleguy_stores::plans::GoalStatus;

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
    let mut entries = Vec::new();
    // The heartbeat precheck runs every tick when goals and ideas are off.
    let mut first_check = None;
    let mut ideas = false;
    let plans_on = config.tools.plans && stores.is_some();
    // The daemon arms a booked wake only with goals and ideas on.
    if let Some(stores) = stores.filter(|_| plans_on) {
        entries.extend(stores.pending_wakes()?.into_iter().map(|wake| Entry {
            at_ms: wake.at_ms,
            reason: Reason::Booked,
            id: Some(wake.id),
            about: wake.about,
            spends: None,
        }));
        {
            let plans = stores.plans()?;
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
                    about: goal.title,
                    spends: None,
                });
            }
        }
    }
    let until_ms = now_ms.saturating_add(horizon);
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
    // too. It shows, so the list explains each time of that timer.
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
    })
}

/// The slots of `schedule` in `timezone` after `now_ms` and no later than
/// `until_ms`, each with `reason`. A schedule that does not parse has
/// none: the daemon refuses it at start.
fn slots(schedule: &str, timezone: &str, reason: Reason, now_ms: i64, until_ms: i64) -> Vec<Entry> {
    let schedule = Schedule::CronInTimezone {
        expr: schedule.to_owned(),
        tz: timezone.to_owned(),
    };
    let Ok(mut at) = Timestamp::from_millisecond(now_ms) else {
        return Vec::new();
    };
    let mut slots = Vec::new();
    while slots.len() < MAX_SLOTS {
        let Some(next) = next_fire_after(&schedule, at) else {
            break;
        };
        if next.as_millisecond() > until_ms {
            break;
        }
        slots.push(Entry {
            at_ms: next.as_millisecond(),
            reason,
            id: None,
            about: String::new(),
            spends: None,
        });
        at = next;
    }
    slots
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
        let slots = slots("* * * * *", "UTC", Reason::Brief, NOW, NOW + 24 * HOUR);
        assert_eq!(slots.len(), MAX_SLOTS);
        assert_eq!(slots_of_brief("not cron", NOW, NOW + HOUR), []);
    }

    fn slots_of_brief(schedule: &str, now_ms: i64, until_ms: i64) -> Vec<Entry> {
        slots(schedule, "UTC", Reason::Brief, now_ms, until_ms)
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
}
