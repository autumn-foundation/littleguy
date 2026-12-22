//! The rhythm of the owner (ADR `the-owner-sees-when-they-write`).
//!
//! The history knows when each turn of the owner arrived. The heartbeat
//! has quiet hours that the owner sets by guess. The rhythm puts the
//! turns of the web and the CLI on a grid of local weekdays by hours, and
//! names the longest stretch of hours when the owner never wrote. When a
//! heartbeat runs, it names the `quiet` line that keeps it still then. It
//! changes nothing: the owner decides, edits `lg.toml` and reloads.
//!
//! The weekdays and the hours are local to `[memory] timezone`. A
//! purge of old runs takes their turns, and the answer says when the
//! window may have lost some.

use std::collections::BTreeSet;

use anyhow::Result;
use autumn_harvest_agent::AgentId;
use jiff::Timestamp;
use jiff::tz::TimeZone;
use littleguy_core::rhythm::{DEFAULT_DAYS, Heartbeat, MAX_DAYS, tally};
use littleguy_core::{Config, QuietHours};
use littleguy_stores::conversations::times;
use littleguy_stores::runtime_reads::RuntimeReads;

use crate::protocol::Response;

/// The milliseconds of one day.
const DAY_MS: i64 = 86_400_000;

/// The rhythm of the last `days` days at `now`, read from the runtime
/// database `db`.
///
/// # Errors
///
/// Returns an error when the file cannot be read.
pub(super) fn answer(
    config: &Config,
    db: &RuntimeReads,
    assistant: &AgentId,
    days: Option<u32>,
    now: Timestamp,
) -> Result<Response> {
    let days = days.unwrap_or(DEFAULT_DAYS).clamp(1, MAX_DAYS);
    let tz = TimeZone::get(&config.memory.timezone).unwrap_or(TimeZone::UTC);
    let zone = tz.iana_name().unwrap_or("UTC").to_owned();
    let now_ms = now.as_millisecond();
    let since_ms = now_ms.saturating_sub(i64::from(days).saturating_mul(DAY_MS));
    let found = times::since(db, super::history::agent(assistant), since_ms)?;
    let mut dates = BTreeSet::new();
    let moments: Vec<(usize, usize)> = found
        .at_ms
        .iter()
        .filter_map(|&at_ms| {
            let local = Timestamp::from_millisecond(at_ms)
                .ok()?
                .to_zoned_datetime(tz.clone());
            let weekday = usize::try_from(local.weekday().to_monday_zero_offset()).ok()?;
            let hour = usize::try_from(local.hour()).ok()?;
            dates.insert(local.date());
            Some((weekday, hour))
        })
        .collect();
    let written = u64::try_from(dates.len()).unwrap_or(u64::MAX);
    Ok(Response::Rhythm {
        now_ms,
        zone,
        days,
        partial: lost(since_ms, now_ms, config.runs.keep_days, found.first_ms),
        rhythm: tally(&moments, written),
        heartbeat: config.heartbeat.as_ref().map(|beat| Heartbeat {
            quiet: beat.quiet.map(line),
            zone: beat.timezone.clone(),
        }),
    })
}

/// Whether turns of the window from `since_ms` may be gone at `now_ms`.
/// The purge deletes the runs that ended more than `keep_days` before
/// now, so a window that starts inside the kept days lost nothing. An
/// older window lost turns when the oldest op that is left came after its
/// start, or when no op is left. A clear of the transcript leaves no mark
/// of a purge, so the read never asks the transcript.
pub(super) fn lost(since_ms: i64, now_ms: i64, keep_days: u32, first_ms: Option<i64>) -> bool {
    let horizon_ms = now_ms.saturating_sub(i64::from(keep_days).saturating_mul(DAY_MS));
    since_ms < horizon_ms && first_ms.is_none_or(|first| first > since_ms)
}

/// Quiet hours as `lg.toml` writes them, such as `23:00-07:00`.
fn line(quiet: QuietHours) -> String {
    let clock = |minutes: u16| format!("{:02}:{:02}", minutes / 60, minutes % 60);
    format!("{}-{}", clock(quiet.start), clock(quiet.end))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_past_the_kept_days_is_partial_unless_older_ops_remain() {
        let now = 100 * DAY_MS;
        let since = now - 60 * DAY_MS;
        // The oldest op came after the start: a purge took the rest, also
        // when the oldest run began after a clear of the transcript.
        assert!(lost(since, now, 30, Some(now - 29 * DAY_MS)));
        assert!(lost(since, now, 30, None));
        // An op older than the window is left, so nothing of it is gone.
        assert!(!lost(since, now, 30, Some(since - 1)));
        assert!(!lost(since, now, 30, Some(since)));
        // A window inside the kept days lost nothing.
        assert!(!lost(now - 28 * DAY_MS, now, 30, Some(now - DAY_MS)));
        assert!(!lost(now - 28 * DAY_MS, now, 30, None));
    }

    #[test]
    fn quiet_hours_read_as_the_config_writes_them() {
        assert_eq!(
            line(QuietHours {
                start: 22 * 60 + 30,
                end: 7 * 60
            }),
            "22:30-07:00"
        );
    }
}
