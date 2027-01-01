//! Fills `memory.db` with the reflex log of a long-lived agent, for
//! `cargo xtask profile sql --reflexes` (ADR `sql-profiling`).
//!
//! `cargo run -p littleguy-stores --features reflexes --example
//! reflexes_fixture -- <memory.db> <days>`
//!
//! The version of a reflex is a hash of its rule, which only the daemon
//! knows. So the daemon runs one op first, and the fixture takes the
//! versions from the rows of that op. It records each text through the store,
//! as the daemon does, so the log is trimmed as an owner has it. Then it
//! prints the count of rows of each reflex and version. The shape is fixed:
//!
//! - Each day has 20 ops that the reflex `index` meets. One in five of them
//!   also meets `notes-first`.
//! - One op in four is held back. One in three gets a second text.
//! - The needless thing came later in two of five ops that got the text, and
//!   in four of five that were held back. So both reflexes work.
//! - The first tenth of the days ran an older version of each rule.
//! - The newest row is two hours old, so each one is settled.

use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use littleguy_stores::SqliteStores;
use littleguy_stores::reflex_log::Said;

type Outcome<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// One minute and one day.
const MINUTE_MS: i64 = 60_000;
const DAY_MS: i64 = 1_440 * MINUTE_MS;

/// The ops of one day that search the code.
const OPS: i64 = 20;

/// The reflex whose `expect` should come. The other one expects that a thing
/// stays away.
const WANTS_IT: &str = "notes-first";

/// The version of an older rule.
const OLD_VERSION: u32 = 1;

/// The reflexes of the log, each with its newest version.
fn known(db: &str) -> Outcome<Vec<(String, u32)>> {
    let conn = rusqlite::Connection::open(db)?;
    let mut statement = conn.prepare(
        "SELECT DISTINCT reflex, version FROM reflex_log WHERE version != ?1 ORDER BY reflex",
    )?;
    let rows = statement.query_map([OLD_VERSION], |row| Ok((row.get(0)?, row.get(1)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn fill(db: &str, days: i64) -> Outcome {
    let reflexes = known(db)?;
    let stores = SqliteStores::open(db)?;
    let now_ms = i64::try_from(SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis())?;
    let first_ms = now_ms - 120 * MINUTE_MS - days * DAY_MS;
    for n in 0..days * OPS {
        let (day, of_day) = (n / OPS, n % OPS);
        let run = format!("fixture-{n}");
        let at_ms = first_ms + day * DAY_MS + of_day * 45 * MINUTE_MS;
        for (reflex, version) in &reflexes {
            let wants_it = reflex == WANTS_IT;
            if wants_it && n % 5 != 0 {
                continue;
            }
            // The hash of a real op mixes the arms. These factors share no
            // divisor with the cycles of the days.
            let held = (n * 7 + n / 20) % 4 == 0;
            let said = Said {
                at_ms,
                reflex,
                version: if day < days / 10 {
                    OLD_VERSION
                } else {
                    *version
                },
                run: &run,
                held,
                chars: if held { 0 } else { 96 },
            };
            stores.record_reflex(&said)?;
            if n % 3 == 0 {
                stores.record_reflex(&said)?;
            }
            let came = (n * 3 + n / 20) % 5 < if held == wants_it { 2 } else { 4 };
            if came {
                stores.reflex_came_later(reflex, &run)?;
            }
        }
    }
    drop(stores);
    let conn = rusqlite::Connection::open(db)?;
    let mut statement = conn.prepare(
        "SELECT reflex, version = ?1, count(*) FROM reflex_log GROUP BY reflex, version = ?1",
    )?;
    let mut rows = statement.query([OLD_VERSION])?;
    while let Some(row) = rows.next()? {
        let (reflex, old, count): (String, bool, i64) = (row.get(0)?, row.get(1)?, row.get(2)?);
        let version = if old { "older" } else { "newest" };
        println!("{reflex}, {version} version: {count} rows");
    }
    Ok(())
}

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let (Some(db), Some(days)) = (args.next(), args.next().and_then(|days| days.parse().ok()))
    else {
        eprintln!("usage: reflexes_fixture <memory.db> <days>");
        return ExitCode::FAILURE;
    };
    match fill(&db, days) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("reflexes_fixture: {error}");
            ExitCode::FAILURE
        }
    }
}
