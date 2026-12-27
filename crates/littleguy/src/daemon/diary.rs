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
    log: RunLog,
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
    let slots = if log.exists() {
        tokio::task::spawn_blocking(move || log.slots(since_ms, SLOT_MS))
            .await
            .context("the ledger read stopped")?
            .map_err(|error| anyhow::anyhow!("{error}"))?
    } else {
        Vec::new()
    };
    let mut slots: Vec<Slot> = slots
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
    slots.extend(trial_slots(stores, since_ms)?);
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

/// The model calls since `since_ms` that the cost ledger does not hold,
/// in slots. A trial runs on its own temporary database, and a vet or a
/// task skill calls the model outside a run. The stores keep these calls,
/// and the spend adds the same stores.
fn trial_slots(stores: Option<&SqliteStores>, since_ms: i64) -> Result<Vec<Slot>> {
    let Some(stores) = stores else {
        return Ok(Vec::new());
    };
    Ok(stores
        .off_ledger_slots(littleguy_stores::off_ledger::ALL, since_ms, SLOT_MS)?
        .into_iter()
        .map(|(start_ms, calls, cost_usd_micros, unpriced_calls)| Slot {
            start_ms,
            calls,
            cost_usd_micros,
            unpriced_calls,
        })
        .collect())
}

/// The `count` local days that end with the day of `now`, today first,
/// each from its midnight to the next.
fn calendar(now: &ZonedDateTime, count: u32) -> Result<Vec<Day>> {
    let today = now.start_of_day().context("the start of today")?;
    // A zone may skip its midnight, so tomorrow starts at its own start of
    // day, not at the time of the start of today.
    let mut end = today
        .tomorrow()
        .context("the end of today")?
        .start_of_day()
        .context("the start of tomorrow")?;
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

    #[test]
    fn a_zone_that_skips_its_midnight_ends_today_at_the_next_start() {
        // Santiago skips from 00:00 to 01:00 on Sunday 2026-09-06, so that
        // day starts at 01:00 and Monday starts at 00:00 again.
        let zone = TimeZone::get("America/Santiago").unwrap();
        let now = at("2026-09-06T15:00:00Z").to_zoned_datetime(zone);
        let days = calendar(&now, 2).unwrap();
        let monday = at("2026-09-07T00:00:00-03:00").as_millisecond();
        assert_eq!(days[0].label, "Sun 2026-09-06");
        assert_eq!(days[0].end_ms, monday);
        assert_eq!((days[0].end_ms - days[0].start_ms) / HOUR, 23);
        assert_eq!(days[1].end_ms, days[0].start_ms);
        assert_eq!((days[1].end_ms - days[1].start_ms) / HOUR, 24);
    }

    #[cfg(feature = "skills")]
    #[tokio::test]
    async fn the_calls_of_skill_trials_count_on_their_day() {
        use littleguy_stores::skill_drafts::DraftEvals;
        use littleguy_stores::skill_evals::{Arm, Trial, TrialUsage};

        let stores = SqliteStores::open_in_memory().unwrap();
        let evals = DraftEvals {
            null_hypothesis: "I searched by hand.",
            evals: r#"[{"task":"t","checks":[{"contains":"x"}]}]"#,
        };
        stores
            .add_skill_draft("k", "deploy", "Ship.", "1. Build.", evals, 10)
            .unwrap();
        let run = stores.next_eval_run().unwrap().unwrap();
        assert!(stores.start_eval_run(run.id, 5, 200).unwrap());
        let now = at("2026-12-10T12:00:00Z");
        let trial = Trial {
            case_no: 0,
            arm: Arm::With,
            score: 1000,
            status: 0,
            rounds: Some(2),
            tokens: Some(100),
            ms: 50,
            started_ms: now.as_millisecond() - HOUR,
            skill_load: None,
        };
        let used = TrialUsage {
            model: String::from("m"),
            calls: 2,
            input_tokens: 10,
            output_tokens: 5,
            cost_usd_micros: 300,
            unpriced: 0,
        };
        stores
            .record_skill_trial(run.id, &trial, std::slice::from_ref(&used))
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("lg.db");
        let (_, _, days) = parts(
            answer(RunLog::new(&missing), Some(&stores), "UTC", Some(2), now)
                .await
                .unwrap(),
        );
        assert_eq!((days[0].calls, days[0].cost_usd_micros), (2, 300));
        assert_eq!(days[0].bar, 100);
        assert_eq!(days[1].calls, 0);
    }

    /// A vet and a task skill each make one call that the ledger does not
    /// hold. The spend shows them, so the day shows them too.
    #[cfg(feature = "skills")]
    #[tokio::test]
    async fn the_calls_of_vets_and_task_skills_count_on_their_day() {
        use littleguy_stores::skill_vets::{NewVet, SKILL, VetUsage};
        use littleguy_stores::task_skills::{FROM_GATE, NewTaskSkill, WriteUsage};

        let stores = SqliteStores::open_in_memory().unwrap();
        let now = at("2026-12-10T12:00:00Z");
        stores
            .add_vet(&NewVet {
                subject: SKILL,
                name: "deploy",
                draft: Some(1),
                digest: "d",
                verdict: "clear",
                ops: "[]",
                note: None,
                prompt: "vet-1",
                model: "m",
                usage: Some(VetUsage {
                    input_tokens: 10,
                    output_tokens: 2,
                    cost_usd_micros: Some(70),
                }),
                at_ms: now.as_millisecond() - HOUR,
            })
            .unwrap();
        stores
            .add_task_skill(&NewTaskSkill {
                key: "k",
                source: FROM_GATE,
                task_digest: "t",
                metaskill: "m",
                text: "1. Do.",
                model: "m",
                usage: Some(WriteUsage {
                    input_tokens: 10,
                    output_tokens: 2,
                    cost_usd_micros: None,
                }),
                at_ms: now.as_millisecond() - 25 * HOUR,
            })
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("lg.db");
        let (_, _, days) = parts(
            answer(RunLog::new(&missing), Some(&stores), "UTC", Some(2), now)
                .await
                .unwrap(),
        );
        assert_eq!(
            (
                days[0].calls,
                days[0].cost_usd_micros,
                days[0].unpriced_calls
            ),
            (1, 70, 0)
        );
        assert_eq!((days[1].calls, days[1].unpriced_calls), (1, 1));
    }

    /// The trials of the prompt optimizer run on their own database too.
    #[cfg(feature = "prompt-optimizer")]
    #[tokio::test]
    async fn the_calls_of_prompt_trials_count_on_their_day() {
        use littleguy_stores::prompt_evals::{NewRun, OPTIMIZE, PromptTrial, TrialUsage};

        let stores = SqliteStores::open_in_memory().unwrap();
        let now = at("2026-12-10T12:00:00Z");
        let run = NewRun {
            kind: OPTIMIZE,
            skill: None,
            reason: "owner",
            trials: 5,
            margin: 100,
            k: 3,
            key: None,
            report: "{}",
        };
        let id = stores.queue_prompt_run(&run, 10).unwrap().unwrap();
        let trial = PromptTrial {
            case_id: String::from("a"),
            skill_load: None,
            arm: String::from("base"),
            side: String::from("train"),
            round: 0,
            score: 1000,
            status: 0,
            rounds: Some(2),
            tokens: Some(100),
            ms: 50,
            started_ms: now.as_millisecond() - HOUR,
            answer: None,
            trajectory: None,
        };
        let used = TrialUsage {
            model: String::from("m"),
            calls: 3,
            input_tokens: 10,
            output_tokens: 5,
            cost_usd_micros: 400,
            unpriced: 0,
        };
        assert!(
            stores
                .record_prompt_trial(id, &trial, std::slice::from_ref(&used))
                .unwrap()
        );
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("lg.db");
        let (_, _, days) = parts(
            answer(RunLog::new(&missing), Some(&stores), "UTC", Some(2), now)
                .await
                .unwrap(),
        );
        assert_eq!((days[0].calls, days[0].cost_usd_micros), (3, 400));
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
            answer(RunLog::new(&missing), Some(&stores), "UTC", Some(2), now)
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
            answer(
                RunLog::new(&missing),
                Some(&stores),
                "Asia/Tokyo",
                Some(2),
                now,
            )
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
            answer(RunLog::new(&missing), None, "Nowhere/Else", Some(0), now)
                .await
                .unwrap(),
        );
        assert_eq!((zone.as_str(), days.len()), ("UTC", 1));
        let (_, _, days) = parts(
            answer(RunLog::new(&missing), None, "UTC", Some(400), now)
                .await
                .unwrap(),
        );
        assert_eq!(days.len(), 30);
        let (_, _, days) = parts(
            answer(RunLog::new(&missing), None, "UTC", None, now)
                .await
                .unwrap(),
        );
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
            answer(RunLog::new(&missing), Some(&stores), "UTC", Some(1), now)
                .await
                .unwrap(),
        );
        assert!(partial);
    }
}
