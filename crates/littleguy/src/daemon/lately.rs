//! The look-back list of the owner (ADR `the-owner-looks-back`).
//!
//! The daemon writes one row to the tick log for each tick that it saw
//! end. Only the assistant read the log, through the `wakes` view of
//! `run_log`. This read shows it to the owner: a tally of each kind of tick in a window, and
//! the newest ticks with their outcomes. It changes nothing.
//!
//! The log keeps the newest [`MAX_ROWS`] rows. When it is full and its
//! oldest row is still in the window, older ticks of the window are gone,
//! and the answer says so.

use anyhow::Result;
use littleguy_core::lately::{
    DEFAULT_HOURS, MAX_HOURS, MAX_TICKS, Tick, horizon_ms, in_window, look_back,
};
use littleguy_stores::SqliteStores;
use littleguy_stores::tick_log::MAX_TICKS as MAX_ROWS;

use crate::protocol::Response;

/// The look-back list for a window of `hours` before `now_ms`. A daemon
/// with no stores has no tick log, so its list is empty.
///
/// # Errors
///
/// Returns an error when the store fails.
pub(super) fn answer(
    stores: Option<&SqliteStores>,
    hours: Option<u32>,
    now_ms: i64,
) -> Result<Response> {
    let hours = hours.unwrap_or(DEFAULT_HOURS).clamp(1, MAX_HOURS);
    let horizon = horizon_ms(hours);
    let rows: Vec<Tick> = match stores {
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
    let full = i64::try_from(rows.len()).is_ok_and(|len| len >= MAX_ROWS);
    let partial = full
        && rows
            .last()
            .is_some_and(|oldest| in_window(oldest.seen_ms, now_ms, horizon));
    let lately = look_back(rows, now_ms, horizon, MAX_TICKS);
    Ok(Response::Lately {
        now_ms,
        hours,
        partial,
        tallies: lately.tallies,
        ticks: lately.ticks,
    })
}

#[cfg(test)]
mod tests {
    use littleguy_stores::tick_log::Tick as Row;

    use super::*;

    const HOUR: i64 = 3_600_000;

    /// 2026-11-09T06:00:00Z.
    const NOW: i64 = 1_794_204_000_000;

    fn row(kind: &str, seen_ms: i64, outcome: &str) -> Row {
        Row {
            kind: String::from(kind),
            due_ms: seen_ms - 120_000,
            seen_ms,
            outcome: String::from(outcome),
        }
    }

    fn parts(response: Response) -> (u32, bool, Vec<littleguy_core::lately::Tally>, Vec<Tick>) {
        match response {
            Response::Lately {
                hours,
                partial,
                tallies,
                ticks,
                ..
            } => (hours, partial, tallies, ticks),
            other => panic!("not lately: {other:?}"),
        }
    }

    #[test]
    fn the_list_tallies_the_ticks_of_the_window() {
        let stores = SqliteStores::open_in_memory().unwrap();
        let skipped = "skipped by the precheck: no goal due and no idea open; no model call";
        stores
            .record_tick(&row("heartbeat", NOW - 30 * HOUR, "ran"))
            .unwrap();
        stores
            .record_tick(&row("heartbeat", NOW - 3 * HOUR, skipped))
            .unwrap();
        stores
            .record_tick(&row("brief", NOW - 2 * HOUR, "ran"))
            .unwrap();
        stores
            .record_tick(&row("heartbeat", NOW - HOUR, "ran: 1 tool call"))
            .unwrap();
        let (hours, partial, tallies, ticks) = parts(answer(Some(&stores), None, NOW).unwrap());
        assert_eq!(hours, 24);
        assert!(!partial);
        assert_eq!(tallies.len(), 2);
        assert_eq!(
            (tallies[1].kind.as_str(), tallies[1].ran, tallies[1].quiet),
            ("heartbeat", 2, 1)
        );
        assert_eq!(tallies[1].longest_minutes, 2);
        assert_eq!(ticks.len(), 3, "the tick of 30 hours ago is out");
        assert_eq!(ticks[0].outcome, "ran: 1 tool call", "the newest first");
        let (hours, _, tallies, _) = parts(answer(Some(&stores), Some(48), NOW).unwrap());
        assert_eq!(hours, 48);
        assert_eq!(tallies[1].ran, 3);
    }

    #[test]
    fn the_window_stays_between_one_hour_and_seven_days() {
        let (hours, ..) = parts(answer(None, Some(0), NOW).unwrap());
        assert_eq!(hours, 1);
        let (hours, ..) = parts(answer(None, Some(10_000), NOW).unwrap());
        assert_eq!(hours, MAX_HOURS);
    }

    #[test]
    fn no_stores_means_no_ticks() {
        let (_, partial, tallies, ticks) = parts(answer(None, None, NOW).unwrap());
        assert!(!partial && tallies.is_empty() && ticks.is_empty());
    }

    #[test]
    fn a_full_log_that_reaches_into_the_window_says_so() {
        let stores = SqliteStores::open_in_memory().unwrap();
        for n in (0..MAX_ROWS).rev() {
            stores
                .record_tick(&row("heartbeat", NOW - n * 60_000, "ran"))
                .unwrap();
        }
        let (_, partial, tallies, ticks) = parts(answer(Some(&stores), Some(168), NOW).unwrap());
        assert!(partial, "older ticks of the week are gone");
        assert_eq!(tallies[0].ran, u64::try_from(MAX_ROWS).unwrap());
        assert_eq!(ticks.len(), MAX_TICKS);
        let (_, partial, ..) = parts(answer(Some(&stores), Some(1), NOW).unwrap());
        assert!(!partial, "the log covers the last hour");
    }
}
