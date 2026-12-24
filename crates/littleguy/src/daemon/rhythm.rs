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
    let agent = super::history::agent(assistant);
    let found = times::since(db, agent, since_ms)?;
    let mut dates = BTreeSet::new();
    let moments: Vec<(usize, usize)> = found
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
        partial: super::runs::lost(since_ms, now_ms, config.runs.keep_days, || {
            times::reaches(db, agent, since_ms)
        })?,
        rhythm: tally(&moments, written),
        heartbeat: config.heartbeat.as_ref().map(|beat| Heartbeat {
            quiet: beat.quiet.map(line),
            zone: beat.timezone.clone(),
        }),
    })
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
