//! `cargo xtask profile sql --ticks`: the SQL work of one heartbeat tick.
//!
//! The run fills `memory.db` with the tick log of an agent that ran for
//! that many days (`littleguy-stores/examples/ticks_fixture.rs`), and with
//! the goals and ideas of the same time. Then it starts a real `lg serve`
//! with a heartbeat each minute, waits for one tick, and reports every
//! statement from the start of the wait to the row of the tick. So the
//! phase also holds the quiet seconds of the daemon before the tick, which
//! vary with the clock. The statements of the tick itself do not.

use std::fmt::Write as _;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::Value;
use smop::prelude::*;

use super::{SqlArgs, number, phase, plan_counts, seed_plans, serve, snapshot};

/// The config lines of the run: a heartbeat each minute, the shortest time
/// between two ticks.
const CONFIG: &str = "\n[heartbeat]\nevery_minutes = 1\n";

/// The write that ends a tick.
const ROW: &str = "INSERT INTO tick_log";

/// The turns of an owner in one day, for the count of goals and ideas.
const TURNS_PER_DAY: u32 = 4;

/// Fills the tick log of `home` with `days` days, and answers the rows
/// that the log keeps, one JSON line for each.
fn seed(root: &Path, home: &Path, days: u32) -> Result<String> {
    let rows = sh::cargo()
        .args([
            "run",
            "--quiet",
            "--profile",
            "profiling",
            "--locked",
            "-p",
            "littleguy-stores",
            "--features",
            "self-debug",
            "--example",
            "ticks_fixture",
            "--",
        ])
        .arg(home.join("memory.db"))
        .arg(days.to_string())
        .dir(root)
        .output()?;
    Ok(rows)
}

/// How many ticks the daemon of `profile` logged.
fn logged(profile: &Value) -> u64 {
    profile["statements"].as_array().map_or(0, |statements| {
        statements
            .iter()
            .filter(|stat| stat["sql"].as_str().is_some_and(|sql| sql.starts_with(ROW)))
            .map(|stat| number(stat, "runs"))
            .sum()
    })
}

/// Waits for one tick of the daemon, and reports it.
pub(super) fn run(
    root: &Path,
    lg_bin: &Path,
    home: &Path,
    log: &Path,
    days: u32,
    args: &SqlArgs,
) -> Result<()> {
    let turns = days * TURNS_PER_DAY;
    let rows = seed(root, home, days)?;
    seed_plans(root, home, turns)?;
    let config = format!("{}{CONFIG}", crate::profile::DAEMON_CONFIG);
    let daemon = serve(lg_bin, home, log, &config)?;
    let socket = home.join("lg.sock");
    let before = snapshot(&socket)?;
    let deadline = Instant::now() + Duration::from_secs(150);
    let after = loop {
        let now = snapshot(&socket)?;
        if logged(&now) > logged(&before) {
            break now;
        }
        if Instant::now() > deadline {
            bail!("no heartbeat ran in 150 seconds");
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    daemon.stop()?;
    let kept = rows.trim().lines().count();
    let briefs = rows
        .lines()
        .filter(|line| line.starts_with("[\"brief\""))
        .count();
    let (ideas, goals) = plan_counts(turns);
    let mut report = String::new();
    writeln!(
        report,
        "# SQL profile: one heartbeat after {days} days\n\n\
         `cargo xtask profile sql --ticks {days}`.\n"
    )?;
    phase(
        &mut report,
        &format!(
            "Run one heartbeat ({kept} ticks kept, {briefs} of them briefs, {ideas} ideas and \
             {goals} goals filed)"
        ),
        &before,
        &after,
    )?;
    if let Some(path) = &args.answers {
        fs::write_string(root.join(path), &rows)?;
    }
    if let Some(write) = &args.write {
        fs::write_string(root.join(write), &report)?;
    }
    println!("{report}");
    Ok(())
}
