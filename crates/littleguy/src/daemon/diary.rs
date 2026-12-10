//! The diary of the owner (ADR `the-owner-reads-the-diary`).
//!
//! The cost ledger and the tick log never met. `lg spend` sums the ledger
//! by model, and `lg lately` reads the tick log by kind. The diary puts
//! both on the calendar of the owner: for each local day, what the model
//! calls cost, and how many ticks ran on their own, with a model call or
//! with none. It changes nothing.
//!
//! The days are local to `[memory] timezone`, so a day starts at the
//! midnight of the owner, and a day of a clock change has 23 or 25 hours.
//! The ledger comes in slots of a quarter hour, which never cross a
//! midnight. The tick log keeps its newest [`MAX_ROWS`] rows. When it is
//! full and its oldest row falls in the diary, older ticks are gone, and
//! the answer says so.

use anyhow::{Context, Result};
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan, ZonedDateTime};
use littleguy_core::diary::{DEFAULT_DAYS, Day, MAX_DAYS, SLOT_MS, Slot, fill};
use littleguy_core::lately::Tick;
use littleguy_stores::SqliteStores;
use littleguy_stores::runlog::RunLog;
use littleguy_stores::tick_log::MAX_TICKS as MAX_ROWS;

use crate::protocol::Response;

/// The diary of the last `days` local days in the zone `zone` at `now`,
/// today first. A daemon with no stores has no tick log, so its days hold
/// no ticks.
///
/// # Errors
///
/// Returns an error when the ledger or the tick log cannot be read.
pub(super) async fn answer(
    runtime: &std::path::Path,
    stores: Option<&SqliteStores>,
    zone: &str,
    days: Option<u32>,
    now: Timestamp,
) -> Result<Response> {
    let count = days.unwrap_or(DEFAULT_DAYS).clamp(1, MAX_DAYS);
    let tz = TimeZone::get(zone).unwrap_or(TimeZone::UTC);
    let zone = tz.iana_name().unwrap_or("UTC").to_owned();
    let mut days = calendar(&now.to_zoned_datetime(tz), count)?;
    let since_ms = days.last().map_or(0, |day| day.start_ms);
    let slots = if runtime.exists() {
        let log = RunLog::new(runtime);
        tokio::task::spawn_blocking(move || log.slots(since_ms, SLOT_MS))
            .await
            .context("the ledger read stopped")?
            .map_err(|error| anyhow::anyhow!("{error}"))?
    } else {
        Vec::new()
    };
    let slots: Vec<Slot> = slots
        .into_iter()
        .map(|row| {
            let count = |n: i64| u64::try_from(n).unwrap_or(0);
            Slot {
                start_ms: row.start_ms,
                calls: count(row.calls),
                cost_usd_micros: count(row.cost_usd_micros),
                unpriced_calls: count(row.unpriced),
            }
        })
        .collect();
    let ticks: Vec<Tick> = match stores {
        Some(stores) => stores
            .recent_ticks(u32::try_from(MAX_ROWS).unwrap_or(u32::MAX))?
            .into_iter()
            .map(|row| Tick {
                kind: row.kind,
                due_ms: row.due_ms,
                seen_ms: row.seen_ms,
                outcome: row.outcome,
            })
            .collect(),
        None => Vec::new(),
    };
    let full = i64::try_from(ticks.len()).is_ok_and(|len| len >= MAX_ROWS);
    let partial = full
        && ticks
            .last()
            .is_some_and(|oldest| oldest.seen_ms >= since_ms);
    fill(&mut days, &slots, &ticks);
    Ok(Response::Diary {
        now_ms: now.as_millisecond(),
        zone,
        partial,
        days,
    })
}

/// The `count` local days that end with the day of `now`, today first,
/// each from its midnight to the next.
fn calendar(now: &ZonedDateTime, count: u32) -> Result<Vec<Day>> {
    let today = now.start_of_day().context("the start of today")?;
    let mut end = today.tomorrow().context("the end of today")?;
    let mut start = today;
    let mut days = Vec::new();
    for _ in 0..count {
        days.push(Day::new(
            start.strftime("%a %Y-%m-%d").to_string(),
            start.timestamp().as_millisecond(),
            end.timestamp().as_millisecond(),
        ));
        end = start.clone();
        start = start
            .checked_sub(1.day())
            .context("a day before the diary")?
            .start_of_day()
            .context("the start of a day")?;
    }
    Ok(days)
}

#[cfg(test)]
mod tests {
    use littleguy_stores::tick_log::Tick as Row;

    use super::*;

    const HOUR: i64 = 3_600_000;

    fn at(text: &str) -> Timestamp {
        text.parse().unwrap()
    }

    fn parts(response: Response) -> (String, bool, Vec<Day>) {
        match response {
            Response::Diary {
                zone,
                partial,
                days,
                ..
            } => (zone, partial, days),
            other => panic!("not a diary: {other:?}"),
        }
    }

    #[test]
    fn a_day_of_a_clock_change_has_its_own_hours() {
        // Sunday 2026-11-01 is 25 hours long in New York.
        let now = at("2026-11-02T15:00:00Z")
            .to_zoned_datetime(TimeZone::get("America/New_York").unwrap());
        let days = calendar(&now, 3).unwrap();
        let labels: Vec<&str> = days.iter().map(|day| day.label.as_str()).collect();
        assert_eq!(
            labels,
            ["Mon 2026-11-02", "Sun 2026-11-01", "Sat 2026-10-31"]
        );
        let hours: Vec<i64> = days
            .iter()
            .map(|day| (day.end_ms - day.start_ms) / HOUR)
            .collect();
        assert_eq!(hours, [24, 25, 24]);
        // Each day starts where the one after it ends.
        assert!(
            days.windows(2)
                .all(|pair| pair[1].end_ms == pair[0].start_ms)
        );
        assert_eq!(
            days[0].start_ms,
            at("2026-11-02T05:00:00Z").as_millisecond()
        );
    }

    #[tokio::test]
    async fn the_ticks_of_each_day_come_from_the_tick_log() {
        let dir = tempfile::tempdir().unwrap();
        let stores = SqliteStores::open_in_memory().unwrap();
        let now = at("2026-12-10T12:00:00Z");
        let row = |seen: &str, outcome: &str| Row {
            kind: String::from("heartbeat"),
            due_ms: at(seen).as_millisecond() - 60_000,
            seen_ms: at(seen).as_millisecond(),
            outcome: String::from(outcome),
        };
        for tick in [
            row("2026-12-09T23:30:00Z", "ran"),
            row(
                "2026-12-10T00:30:00Z",
                "skipped by the precheck; no model call",
            ),
            row("2026-12-10T01:30:00Z", "ran"),
        ] {
            stores.record_tick(&tick).unwrap();
        }
        let missing = dir.path().join("lg.db");
        let (zone, partial, days) = parts(
            answer(&missing, Some(&stores), "UTC", Some(2), now)
                .await
                .unwrap(),
        );
        assert_eq!(zone, "UTC");
        assert!(!partial);
        assert_eq!(days.len(), 2);
        assert_eq!((days[0].ticks, days[0].quiet_ticks), (2, 1));
        assert_eq!((days[1].ticks, days[1].quiet_ticks), (1, 0));
        // In Tokyo, all three ticks fall on the 10th.
        let (zone, _, days) = parts(
            answer(&missing, Some(&stores), "Asia/Tokyo", Some(2), now)
                .await
                .unwrap(),
        );
        assert_eq!(zone, "Asia/Tokyo");
        assert_eq!(
            (days[0].label.as_str(), days[0].ticks),
            ("Thu 2026-12-10", 3)
        );
    }

    #[tokio::test]
    async fn the_days_stay_in_bounds_and_a_bad_zone_reads_utc() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("lg.db");
        let now = at("2026-12-10T12:00:00Z");
        let (zone, _, days) = parts(
            answer(&missing, None, "Nowhere/Else", Some(0), now)
                .await
                .unwrap(),
        );
        assert_eq!((zone.as_str(), days.len()), ("UTC", 1));
        let (_, _, days) = parts(answer(&missing, None, "UTC", Some(400), now).await.unwrap());
        assert_eq!(days.len(), 30);
        let (_, _, days) = parts(answer(&missing, None, "UTC", None, now).await.unwrap());
        assert_eq!(days.len(), 7);
        assert!(days.iter().all(|day| day.calls == 0 && day.ticks == 0));
    }

    #[tokio::test]
    async fn a_full_tick_log_that_reaches_into_the_diary_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let stores = SqliteStores::open_in_memory().unwrap();
        let now = at("2026-12-10T12:00:00Z");
        for n in 0..MAX_ROWS {
            stores
                .record_tick(&Row {
                    kind: String::from("heartbeat"),
                    due_ms: now.as_millisecond() - n * 60_000,
                    seen_ms: now.as_millisecond() - n * 60_000,
                    outcome: String::from("ran"),
                })
                .unwrap();
        }
        let missing = dir.path().join("lg.db");
        let (_, partial, _) = parts(
            answer(&missing, Some(&stores), "UTC", Some(1), now)
                .await
                .unwrap(),
        );
        assert!(partial);
    }
}
