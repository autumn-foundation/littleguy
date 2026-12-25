//! The trim of the tick log reads none of the old briefs that it keeps
//! (ADR `sql-profiling`).
//!
//! The log keeps the newest ticks of any kind, and the briefs also when
//! they are older. Each tick trims the log. A trim that looks at each row
//! older than the newest ticks looks at every old brief, and a count of the
//! briefs from the newest one looks at each of them again. After a year,
//! those two reads were 64.7% of the VM steps of a heartbeat
//! (`docs/sql-profiles/tick-log-trim`).
//!
//! This file holds one test. It reads the counters of the global SQL
//! profiler, so no other read of this binary may run beside it.

use littleguy_stores::SqliteStores;
use littleguy_stores::sql_profile::{DbName, global};
use littleguy_stores::tick_log::{BRIEF, MAX_TICKS, Tick};

/// The most VM steps that the trim of one heartbeat may take, at any count
/// of old briefs.
const MAX_TRIM_VM_STEPS: u64 = 300;

fn tick(kind: &str, n: i64) -> Tick {
    Tick {
        kind: kind.to_owned(),
        due_ms: n,
        seen_ms: n + 1,
        outcome: format!("ran {n}"),
    }
}

/// The VM steps of the trim of one heartbeat, on a log with `briefs` old
/// briefs behind [`MAX_TICKS`] newer ticks of the other kinds.
fn trim_steps(briefs: i64) -> Result<u64, Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let stores = SqliteStores::open(dir.path().join("memory.db"))?;
    for n in 0..briefs {
        stores.record_tick(&tick(BRIEF, n))?;
    }
    for n in 0..MAX_TICKS {
        let kind = ["heartbeat", "follow-up", "heartbeat", "reflection"][usize::try_from(n % 4)?];
        stores.record_tick(&tick(kind, briefs + n))?;
    }
    global().reset();
    stores.record_tick(&tick("heartbeat", briefs + MAX_TICKS))?;
    let steps = global()
        .snapshot()
        .statements
        .iter()
        .filter(|stat| stat.db == DbName::Stores && stat.sql.starts_with("DELETE FROM tick_log"))
        .map(|stat| stat.counters.vm_steps)
        .sum();
    let kept = stores.recent_ticks(u32::MAX)?;
    assert_eq!(
        i64::try_from(kept.len())?,
        briefs + MAX_TICKS,
        "the oldest tick that is no brief went, and each brief stays"
    );
    Ok(steps)
}

#[test]
fn the_trim_of_the_tick_log_reads_no_old_brief() -> Result<(), Box<dyn std::error::Error>> {
    let steps = [10, 100, 400]
        .map(trim_steps)
        .into_iter()
        .collect::<Result<Vec<_>, _>>()?;
    assert!(
        steps.iter().all(|&steps| steps <= MAX_TRIM_VM_STEPS),
        "the trim of one heartbeat took {steps:?} VM steps at 10, 100 and 400 old briefs"
    );
    assert_eq!(
        steps[0], steps[2],
        "the trim does not grow with the old briefs"
    );
    Ok(())
}
