//! Runs the heartbeat precheck once on a `memory.db` and prints its SQL
//! profile, for `cargo xtask profile sql` (ADR `sql-profiling`).
//!
//! `cargo run -p littleguy-stores --features plans --example
//! heartbeat_precheck -- <memory.db>`
//!
//! The precheck runs at a moment between two checks of the goals: one
//! millisecond before the first goal is due. So no goal is due, and the
//! open ideas decide, as at most ticks of an idle daemon. A small fixture
//! may hold no goal with a check, so no goal is ever due: then the
//! precheck runs at the current time. Research is on, as it is by default.
//!
//! It prints one JSON object: the profile before the precheck and after
//! it, the moment and the answer. The profile has the shape that the daemon
//! answers on its socket, so the harness reports it as a phase.

use std::process::ExitCode;

use littleguy_stores::SqliteStores;
use littleguy_stores::sql_profile::global;

fn main() -> ExitCode {
    let Some(db) = std::env::args().nth(1) else {
        eprintln!("usage: heartbeat_precheck <memory.db>");
        return ExitCode::FAILURE;
    };
    let run = || -> Result<String, Box<dyn std::error::Error>> {
        let stores = SqliteStores::open(&db)?;
        let first_check = stores
            .plans()?
            .goals
            .iter()
            .filter_map(|goal| goal.next_check_ms)
            .min();
        let between = match first_check {
            Some(check) => check - 1,
            None => i64::try_from(
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)?
                    .as_millis(),
            )?,
        };
        global().reset();
        let before = serde_json::to_value(global().snapshot())?;
        let work = stores.heartbeat_has_work(between, true);
        let after = serde_json::to_value(global().snapshot())?;
        Ok(serde_json::json!({
            "before": before,
            "after": after,
            "now_ms": between,
            "work": work,
        })
        .to_string())
    };
    match run() {
        Ok(line) => {
            println!("{line}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("heartbeat_precheck: {error}");
            ExitCode::FAILURE
        }
    }
}
