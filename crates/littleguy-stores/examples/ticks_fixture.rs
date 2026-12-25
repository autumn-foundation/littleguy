//! Fills `memory.db` with the tick log of a long-lived agent, for
//! `cargo xtask profile sql --ticks` (ADR `sql-profiling`).
//!
//! `cargo run -p littleguy-stores --features self-debug --example ticks_fixture
//! -- <memory.db> <days>`
//!
//! The fixture records each tick through `record_tick`, as the daemon does,
//! so the log is trimmed as an owner has it: the newest ticks of any kind,
//! and the older briefs. Then it prints every row that the log keeps, one
//! JSON line for each, so a change of the trim can show the same rows. The
//! shape is fixed, so two runs make the same file:
//!
//! - Each day has one brief at 07:30 and a heartbeat at each half hour from
//!   08:00 to 21:30, as `quiet = "22:00-08:00"` leaves them.
//! - Most heartbeats end in the precheck with a short outcome. One in nine
//!   ran, and its outcome holds the start of an answer.
//! - Each fifth day has a booked wake, and each night has a reflection.

use std::process::ExitCode;

use littleguy_stores::SqliteStores;
use littleguy_stores::tick_log::{BRIEF, Tick};

/// The first midnight of the fixture: 2025-12-13, a year before its reads.
const START_MS: i64 = 1_765_584_000_000;

/// One minute and one day.
const MINUTE_MS: i64 = 60_000;
const DAY_MS: i64 = 1_440 * MINUTE_MS;

/// The heartbeats of one day.
const HEARTBEATS: i64 = 28;

/// The outcome of a heartbeat that the precheck skipped.
const SKIPPED: &str = "skipped by the precheck: no goal due and no idea open; no model call";

/// The arguments: the file and the count of days.
fn arguments() -> Option<(String, i64)> {
    let mut args = std::env::args().skip(1);
    let db = args.next()?;
    let days = args.next()?.parse().ok()?;
    Some((db, days))
}

/// The tick of `kind` that was due at `minute` of `day`.
fn tick(day: i64, minute: i64, kind: &str, outcome: String) -> Tick {
    let due_ms = START_MS + day * DAY_MS + minute * MINUTE_MS;
    Tick {
        kind: kind.to_owned(),
        due_ms,
        seen_ms: due_ms + 900,
        outcome,
    }
}

/// The ticks of `day`, in the order that they ran.
fn day_of(day: i64) -> Vec<Tick> {
    let ran = |what: &str| format!("ran; called list_plans; answered: {what} of day {day}");
    let mut ticks = vec![
        tick(day, 185, "reflection", ran("The notes")),
        tick(day, 450, BRIEF, ran("The brief")),
    ];
    for n in 0..HEARTBEATS {
        let outcome = if (day * HEARTBEATS + n) % 9 == 0 {
            ran("The fare to Lisbon moved. The news")
        } else {
            SKIPPED.to_owned()
        };
        ticks.push(tick(day, 480 + n * 30, "heartbeat", outcome));
        if day % 5 == 0 && n == 11 {
            ticks.push(tick(day, 821, "follow-up", ran("The booked look")));
        }
    }
    ticks
}

fn fill(db: &str, days: i64) -> Result<(), Box<dyn std::error::Error>> {
    let stores = SqliteStores::open(db)?;
    for row in (0..days).flat_map(day_of) {
        stores.record_tick(&row)?;
    }
    for row in stores.recent_ticks(u32::MAX)? {
        println!(
            "{}",
            serde_json::json!([row.kind, row.due_ms, row.seen_ms, row.outcome])
        );
    }
    Ok(())
}

fn main() -> ExitCode {
    let Some((db, days)) = arguments() else {
        eprintln!("usage: ticks_fixture <memory.db> <days>");
        return ExitCode::FAILURE;
    };
    match fill(&db, days) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("ticks_fixture: {error}");
            ExitCode::FAILURE
        }
    }
}
