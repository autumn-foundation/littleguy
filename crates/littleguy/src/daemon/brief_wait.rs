//! How long the brief waits for the owner (ADR `the-brief-meets-the-owner`).
//!
//! The tick log knows when each morning brief ran. The history knows when
//! each turn of the owner arrived. This read takes the briefs of a window,
//! the first of each local day in the zone of the brief, and sets each
//! beside the first turn of the owner that morning. A day with no brief has
//! no row, so a day with the daemon off is not a silent morning. The
//! `[brief]` schedule only tells which briefs ran at another time than it
//! has now: they keep their rows and do not count in the advice.
//! It names the median wait, and the schedule that would have the brief
//! ready a quarter hour before the owner. It changes nothing: the owner
//! decides, edits `lg.toml` and reloads.
//!
//! The rhythm reads the same turns, so this read shares its purge check.

use std::collections::BTreeMap;

use anyhow::Result;
use autumn_harvest::policy::Schedule;
use autumn_harvest::schedule_plan::next_fire_after;
use autumn_harvest_agent::AgentId;
use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use littleguy_core::Config;
use littleguy_core::brief_wait::{Brief, DEFAULT_DAYS, Day, MAX_DAYS, tally};
use littleguy_stores::SqliteStores;
use littleguy_stores::conversations::times;
use littleguy_stores::runtime_reads::RuntimeReads;
use littleguy_stores::tick_log::MAX_BRIEFS;

use crate::protocol::Response;

/// The milliseconds of one day.
const DAY_MS: i64 = 86_400_000;

/// The brief wait of the last `days` days at `now`, read from the runtime
/// database `db` and the tick log of `stores`. A daemon with no stores has
/// no tick log, so it has no mornings.
///
/// # Errors
///
/// Returns an error when the file or the tick log cannot be read.
pub(super) fn answer(
    config: &Config,
    db: &RuntimeReads,
    stores: Option<&SqliteStores>,
    assistant: &AgentId,
    days: Option<u32>,
    now: Timestamp,
) -> Result<Response> {
    let days = days.unwrap_or(DEFAULT_DAYS).clamp(1, MAX_DAYS);
    let now_ms = now.as_millisecond();
    let since_ms = now_ms.saturating_sub(i64::from(days).saturating_mul(DAY_MS));
    let Some(brief) = &config.brief else {
        return Ok(Response::BriefWait {
            now_ms,
            days,
            partial: false,
            brief: None,
            wait: tally(&[]),
        });
    };
    let tz = TimeZone::get(&brief.timezone).unwrap_or(TimeZone::UTC);
    let zone = tz.iana_name().unwrap_or("UTC").to_owned();
    let due = stores.map_or_else(|| Ok(Vec::new()), SqliteStores::briefs_due)?;
    let briefs = first_briefs(&due, since_ms, &tz);
    // The window may start between 04:00 and the first brief it keeps,
    // so the read takes the turns of one more day. A turn of that day
    // counts only on the date of a kept brief.
    let turns_ms = since_ms.saturating_sub(DAY_MS);
    // The slots also start a day early, so the first date has its first slot.
    let slots = first_slots(&brief.schedule, &zone, &tz, turns_ms, now);
    let agent = super::history::agent(assistant);
    let found = times::since(db, agent, turns_ms)?;
    let mornings = mornings(briefs, &slots, &found, &tz);
    let today = now.to_zoned_datetime(tz).date();
    let wait = tally(&mornings).on(&today.to_string());
    Ok(Response::BriefWait {
        now_ms,
        days,
        // The read reaches back to `turns_ms`, so a purge of that day counts too.
        partial: trimmed(&due, since_ms)
            || super::runs::lost(turns_ms, now_ms, config.runs.keep_days, || {
                times::reaches(db, agent, turns_ms)
            })?,
        brief: Some(Brief {
            schedule: brief.schedule.clone(),
            zone,
        }),
        wait,
    })
}

/// Whether the log trimmed briefs of the window from `since_ms`: it is full
/// of the briefs `due`, newest first, and the oldest is in the window.
fn trimmed(due: &[i64], since_ms: i64) -> bool {
    i64::try_from(due.len()).is_ok_and(|len| len >= MAX_BRIEFS)
        && due.last().is_some_and(|&oldest| oldest >= since_ms)
}

/// The first brief that ran on each local day in `tz`, from the times `due`
/// of the briefs in the log. A day counts when its first brief came at or
/// after `since_ms`.
fn first_briefs(due: &[i64], since_ms: i64, tz: &TimeZone) -> BTreeMap<Date, u32> {
    let mut sorted = due.to_vec();
    sorted.sort_unstable();
    let mut first: BTreeMap<Date, (i64, u32)> = BTreeMap::new();
    for at_ms in sorted {
        if let Some((date, minute)) = local(at_ms, tz) {
            first.entry(date).or_insert((at_ms, minute));
        }
    }
    first
        .into_iter()
        .filter(|(_, (at_ms, _))| *at_ms >= since_ms)
        .map(|(date, (_, minute))| (date, minute))
        .collect()
}

/// The mornings of the `briefs` that ran, each with the turns at `at_ms` on
/// its local date in `tz`. A turn on a date with no brief counts nowhere. A
/// brief at another minute than the slot of its date in `slots` has moved.
fn mornings(
    briefs: BTreeMap<Date, u32>,
    slots: &BTreeMap<Date, u32>,
    at_ms: &[i64],
    tz: &TimeZone,
) -> Vec<Day> {
    let mut turns: BTreeMap<Date, Vec<u32>> = BTreeMap::new();
    for &at_ms in at_ms {
        if let Some((date, minute)) = local(at_ms, tz) {
            turns.entry(date).or_default().push(minute);
        }
    }
    briefs
        .into_iter()
        .map(|(date, minute)| Day {
            date: date.to_string(),
            brief: minute,
            moved: slots.get(&date) != Some(&minute),
            turns: turns.remove(&date).unwrap_or_default(),
        })
        .collect()
}

/// The local date and the minute of the day of `at_ms` in `tz`.
fn local(at_ms: i64, tz: &TimeZone) -> Option<(Date, u32)> {
    let local = Timestamp::from_millisecond(at_ms)
        .ok()?
        .to_zoned_datetime(tz.clone());
    let minute = u32::try_from(local.hour()).ok()? * 60 + u32::try_from(local.minute()).ok()?;
    Some((local.date(), minute))
}

/// The first slot of each local day of the brief `schedule` in `tz`,
/// after `since_ms` and no later than `now`. After the first slot of a
/// day, the walk jumps to the next day, so a brief of every minute takes
/// one step a day. A schedule that does not parse has none: the daemon
/// refuses it at start.
fn first_slots(
    schedule: &str,
    zone: &str,
    tz: &TimeZone,
    since_ms: i64,
    now: Timestamp,
) -> BTreeMap<Date, u32> {
    let schedule = Schedule::CronInTimezone {
        expr: schedule.to_owned(),
        tz: zone.to_owned(),
    };
    let mut slots = BTreeMap::new();
    let Ok(mut at) = Timestamp::from_millisecond(since_ms) else {
        return slots;
    };
    while let Some(next) = next_fire_after(&schedule, at) {
        if next > now {
            break;
        }
        let Some((date, minute)) = local(next.as_millisecond(), tz) else {
            break;
        };
        slots.entry(date).or_insert(minute);
        // A zone may skip midnight, so the next day starts where it says.
        let Some(tomorrow) = next
            .to_zoned_datetime(tz.clone())
            .tomorrow()
            .and_then(|day| day.start_of_day())
            .ok()
            .and_then(|start| {
                Timestamp::from_millisecond(start.timestamp().as_millisecond() - 1).ok()
            })
        else {
            break;
        };
        at = tomorrow;
    }
    slots
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-11-09T06:00:00Z, a Monday.
    const NOW: i64 = 1_794_204_000_000;

    fn at(ms: i64) -> Timestamp {
        Timestamp::from_millisecond(ms).unwrap()
    }

    #[test]
    fn each_day_keeps_its_first_slot_only() {
        let tz = TimeZone::UTC;
        // Every minute: one slot a day, at midnight after the first day.
        let slots = first_slots("* * * * *", "UTC", &tz, NOW - 3 * DAY_MS, at(NOW));
        assert_eq!(
            slots.len(),
            4,
            "three whole days and the morning of the fourth"
        );
        let minutes: Vec<u32> = slots.values().copied().collect();
        assert_eq!(minutes, [6 * 60 + 1, 0, 0, 0]);
        // Weekdays at 07:30: Tue to Fri of the week before, then no slot
        // on the weekend, and Monday 07:30 is after now.
        let slots = first_slots("30 7 * * 1-5", "UTC", &tz, NOW - 6 * DAY_MS, at(NOW));
        let dates: Vec<String> = slots.keys().map(ToString::to_string).collect();
        assert_eq!(
            dates,
            ["2026-11-03", "2026-11-04", "2026-11-05", "2026-11-06"]
        );
        assert!(slots.values().all(|&minute| minute == 7 * 60 + 30));
        assert_eq!(
            first_slots("not cron", "UTC", &tz, NOW - DAY_MS, at(NOW)),
            BTreeMap::new()
        );
    }

    #[test]
    fn a_turn_before_the_window_still_opens_its_first_morning() {
        use littleguy_core::brief_wait::tally;
        let tz = TimeZone::UTC;
        // A one-day window read at 06:00 keeps the brief of 07:30 the day
        // before. The turn at 05:00 that day is older than the window, and
        // it is still the first turn of that morning.
        let since = NOW - DAY_MS;
        let briefs = first_briefs(&[since + 90 * 60_000], since, &tz);
        assert_eq!(briefs.len(), 1);
        let turn = since - 3_600_000;
        let wait = tally(&mornings(
            briefs,
            &BTreeMap::new(),
            &[turn, NOW - 60_000],
            &tz,
        ));
        assert_eq!(wait.mornings[0].first, Some(5 * 60));
        assert_eq!((wait.after, wait.before, wait.silent), (0, 1, 0));
    }

    #[test]
    fn a_turn_lands_on_its_local_date_and_minute() {
        let paris = TimeZone::get("Europe/Paris").unwrap();
        // 06:00Z is 07:00 in Paris in November.
        assert_eq!(
            local(NOW, &paris).map(|(date, minute)| (date.to_string(), minute)),
            Some((String::from("2026-11-09"), 7 * 60))
        );
        // 23:30Z on the Sunday is 00:30 on the Monday in Paris.
        assert_eq!(
            local(NOW - 6 * 3_600_000 - 30 * 60_000, &paris).map(|(d, m)| (d.to_string(), m)),
            Some((String::from("2026-11-09"), 30))
        );
    }

    /// The answer at `NOW` for the `schedule`, with a brief due at each of
    /// `due` in the tick log.
    fn read(schedule: &str, due: &[i64]) -> (bool, littleguy_core::brief_wait::BriefWait) {
        use littleguy_stores::tick_log::Tick;
        let dir = tempfile::tempdir().unwrap();
        let config = Config::parse(&format!(
            "owner = \"mark\"\n[brief]\nschedule = \"{schedule}\"\ntimezone = \"UTC\"\n"
        ))
        .unwrap();
        let stores = SqliteStores::open_in_memory().unwrap();
        for &due_ms in due {
            stores
                .record_tick(&Tick {
                    kind: crate::wake::Kind::Brief.label().to_owned(),
                    due_ms,
                    seen_ms: due_ms + 60_000,
                    outcome: String::from("ran"),
                })
                .unwrap();
        }
        let assistant = AgentId::new("littleguy", "assistant").unwrap();
        match answer(
            &config,
            &RuntimeReads::new(dir.path().join("lg.db")),
            Some(&stores),
            &assistant,
            Some(3),
            at(NOW),
        )
        .unwrap()
        {
            Response::BriefWait { partial, wait, .. } => (partial, wait),
            other => panic!("not a brief wait: {other:?}"),
        }
    }

    #[test]
    fn a_moved_schedule_leaves_the_past_briefs_where_they_ran() {
        // The brief ran at 07:15 the day before, and the schedule is 06:00 now.
        let ran = NOW - DAY_MS + 75 * 60_000;
        for (schedule, moved) in [("15 7 * * *", false), ("0 6 * * *", true)] {
            let (partial, wait) = read(schedule, &[ran]);
            assert!(!partial);
            assert_eq!(wait.mornings.len(), 1, "only the day that had a brief");
            let morning = &wait.mornings[0];
            assert_eq!(
                (morning.date.as_str(), morning.brief, morning.moved),
                ("2026-11-08", 7 * 60 + 15, moved)
            );
        }
    }

    #[test]
    fn a_daemon_that_ran_no_brief_has_no_silent_mornings() {
        let (partial, wait) = read("30 7 * * *", &[]);
        assert!(!partial);
        assert_eq!(wait, tally(&[]));
    }

    #[test]
    fn a_brief_of_today_with_no_turn_is_not_a_silent_morning() {
        // The brief ran at 05:00 on both days, and it is 06:00 today.
        let today = NOW - 3_600_000;
        let (_, wait) = read("0 5 * * *", &[today - DAY_MS, today]);
        assert_eq!((wait.mornings.len(), wait.silent), (2, 1));
        assert_eq!(wait.open.as_deref(), Some("2026-11-09"));
    }

    #[test]
    fn a_day_of_several_briefs_counts_its_first_only_when_the_window_holds_it() {
        // Briefs at 05:00 and 19:00. The window starts at 06:00 three days
        // back, so the 19:00 brief of that day is not its morning.
        let start = NOW - 3 * DAY_MS;
        let hour = 3_600_000;
        let due = [
            start - hour,
            start + 13 * hour,
            start + 23 * hour,
            start + 37 * hour,
        ];
        let (_, wait) = read("0 5,19 * * *", &due);
        assert_eq!(wait.mornings.len(), 1);
        assert_eq!(
            (wait.mornings[0].brief, wait.mornings[0].moved),
            (300, false)
        );
    }

    #[test]
    fn a_full_log_that_starts_in_the_window_is_partial() {
        let full: Vec<i64> = (0..MAX_BRIEFS).map(|n| NOW - n * 60_000).collect();
        assert!(trimmed(&full, NOW - DAY_MS));
        assert!(
            !trimmed(&full, NOW - 60_000),
            "the log reaches further back"
        );
        assert!(!trimmed(&full[1..], NOW - DAY_MS), "nothing went yet");
    }
}
