//! Fills `memory.db` with the fetch log and the gate log of a busy agent,
//! for `cargo xtask profile sql --logs` (ADR `sql-profiling`).
//!
//! `cargo run -p littleguy-stores --features self-debug --example logs_fixture
//! -- <memory.db> <days>`
//!
//! The fixture records each row through the calls of the daemon, so each log
//! is trimmed as an owner has it. The rows end one hour before the run, since
//! the pages read a window that ends now. The shape is fixed, so two runs
//! make the same rows at the same ages:
//!
//! - The assistant reads 60 pages a day. A few hosts give most of them: host
//!   `n` gets a share near `1/n`, and the tail holds some 300 hosts.
//! - One page in seven came back thin, most of them from the hosts that
//!   build their pages with a script, one host in 11.
//! - The assistant answers 40 messages a day. Each op names or loads two
//!   skills and four tools of the gate log.
//!
//! Then it makes the two reads of the `run_log` tool, `fetches` and `loads`,
//! and prints one JSON line: what they gave, and the SQL profile around them.

use std::process::ExitCode;

use littleguy_stores::SqliteStores;
use littleguy_stores::fetch_log::Fetch;
use littleguy_stores::gate_log::Load;
use littleguy_stores::sql_profile::global;

/// The pages and the ops of one day.
const PAGES: u32 = 60;
const OPS: u32 = 40;

/// The skills and the tools that the ops load, in turn.
const SKILLS: u32 = 32;
const TOOLS: u32 = 24;

/// One hour and one day.
const HOUR_MS: i64 = 3_600_000;
const DAY_MS: i64 = 24 * HOUR_MS;

/// The windows and the row limits that `run_log` reads with no arguments.
const FETCH_DAYS: i64 = 14;
const TOP_HOSTS: u32 = 10;
const LOAD_DAYS: i64 = 7;
const LOAD_ROWS: u32 = 10;

/// The reasons of a thin page, as `web_fetch` names them.
const REASONS: [&str; 3] = ["empty_root", "js_notice", "little_text"];

/// The arguments: the file and the count of days.
fn arguments() -> Option<(String, u32)> {
    let mut args = std::env::args().skip(1);
    let db = args.next()?;
    let days = args.next()?.parse().ok()?;
    Some((db, days))
}

/// A fixed number for `n` with no pattern that a reader sees.
const fn mixed(n: u32) -> u32 {
    let n = (n ^ (n >> 15)).wrapping_mul(0x2c1b_3c6d);
    let n = (n ^ (n >> 12)).wrapping_mul(0x297a_2d39);
    n ^ (n >> 15)
}

/// The page `n` of the fixture, read at `at_ms`.
fn page(n: u32, at_ms: i64) -> Fetch {
    // `1000 / part` has the skew of `1/n`: half of the parts give host 1.
    let host = 1_000 / (1 + mixed(n) % 1_000);
    // The tail: one page in four comes from a host of its own week.
    let host = if n.is_multiple_of(4) {
        10 + mixed(n / 7) % 300
    } else {
        host
    };
    let script = host % 11 == 2;
    let thin = if script {
        !n.is_multiple_of(5)
    } else {
        n.is_multiple_of(37)
    };
    Fetch {
        at_ms,
        host: format!("www.host-{host}.example"),
        thin: thin.then(|| REASONS[(host % 3) as usize].to_owned()),
    }
}

/// The rows of op `n`, which ended at `at_ms`.
fn op(n: u32, at_ms: i64) -> Vec<Load> {
    let piece = |kind: &str, name: String, loaded: bool| Load {
        at_ms,
        fingerprint: String::from("off"),
        kind: kind.to_owned(),
        name,
        p: None,
        routed: !loaded,
        loaded,
        message: None,
    };
    let mut rows: Vec<Load> = (0..2)
        .map(|k| {
            let skill = mixed(n * 2 + k) % SKILLS;
            piece(
                "skill",
                format!("skill-{skill:02}"),
                !skill.is_multiple_of(5),
            )
        })
        .collect();
    rows.extend((0..4).map(|k| {
        let tool = mixed(n * 4 + k + 7) % TOOLS;
        piece("tool", format!("tool_{tool:02}"), true)
    }));
    rows
}

/// The time of item `n` of `count` that spread over `days` days and end at
/// `end_ms`.
fn at(n: u32, count: u32, days: u32, end_ms: i64) -> i64 {
    let back = i64::from(count - 1 - n) * i64::from(days) * DAY_MS / i64::from(count);
    end_ms - back
}

fn fill(db: &str, days: u32) -> Result<(), Box<dyn std::error::Error>> {
    let stores = SqliteStores::open(db)?;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?;
    let end_ms = i64::try_from(now.as_millis())? - HOUR_MS;
    let (pages, ops) = (PAGES * days, OPS * days);
    for n in 0..pages {
        stores.record_fetch(&page(n, at(n, pages, days, end_ms)))?;
    }
    for n in 0..ops {
        stores.record_loads(&op(n, at(n, ops, days, end_ms)))?;
    }
    // Half an hour after the last row, so no row sits on the edge.
    let now_ms = end_ms + HOUR_MS / 2;
    let before = global().snapshot();
    let fetches = stores.fetch_stats(now_ms - FETCH_DAYS * DAY_MS, TOP_HOSTS)?;
    let loads = stores.load_stats(now_ms - LOAD_DAYS * DAY_MS, LOAD_ROWS)?;
    let after = global().snapshot();
    println!(
        "{}",
        serde_json::json!({
            "reads": [format!("{fetches:?}"), format!("{loads:?}")],
            "before": before,
            "after": after,
        })
    );
    Ok(())
}

fn main() -> ExitCode {
    let Some((db, days)) = arguments() else {
        eprintln!("usage: logs_fixture <memory.db> <days>");
        return ExitCode::FAILURE;
    };
    match fill(&db, days) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("logs_fixture: {error}");
            ExitCode::FAILURE
        }
    }
}
