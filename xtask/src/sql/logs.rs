//! `cargo xtask profile sql --logs`: the SQL work of the reads of the fetch
//! log and of the gate log.
//!
//! The run fills `memory.db` with both logs of an agent that worked for that
//! many days (`littleguy-stores/examples/logs_fixture.rs`). Then it starts a
//! real `lg serve`, signs in with a link of the owner, and gets the Sources
//! page and the Shelf page over HTTP, each for its default window and for the
//! widest one.
//!
//! The assistant reads both logs too, with its `run_log` tool. The offline
//! model calls no tool, so the fixture makes the two store calls of that tool
//! on the same file, before the daemon starts.

use std::fmt::Write as _;
use std::path::Path;

use serde_json::{Value, json};
use smop::prelude::*;

use super::workspace::{get, paged_config, sign_in};
use super::{SqlArgs, ask, phase, rows, serve, snapshot};

/// The kept skills beside the logs. The shelf names each one.
const SKILLS: u32 = 32;

/// The windows of `/sources` and of `/shelf`, in days: the default, and the
/// widest one.
const PAGES: [&str; 4] = [
    "/sources?days=14",
    "/sources?days=90",
    "/shelf?days=28",
    "/shelf?days=90",
];

/// The requests whose answers a change must keep.
const ANSWERS: [&str; 7] = [
    r#"{"kind": "sources", "days": 1}"#,
    r#"{"kind": "sources"}"#,
    r#"{"kind": "sources", "days": 30}"#,
    r#"{"kind": "sources", "days": 90}"#,
    r#"{"kind": "shelf", "days": 1}"#,
    r#"{"kind": "shelf"}"#,
    r#"{"kind": "shelf", "days": 90}"#,
];

/// The config of the run: the pages, `web_fetch`, which keeps the fetch log,
/// and the skills with no evals.
fn config() -> Result<String> {
    Ok(format!(
        "{}{}",
        paged_config()?.replace("web_fetch = false", "web_fetch = true"),
        super::SKILLS_CONFIG
    ))
}

/// Fills both logs of `home` with `days` days. Returns what the fixture
/// printed: the two reads of `run_log`, and the SQL profile around them.
fn seed(root: &Path, home: &Path, days: u32) -> Result<Value> {
    let printed = sh::cargo()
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
            "logs_fixture",
            "--",
        ])
        .arg(home.join("memory.db"))
        .arg(days.to_string())
        .dir(root)
        .output()?;
    serde_json::from_str(printed.trim()).context("reading the answer of the fixture")
}

/// Adds the read `read` between two snapshots: one line to `table`, and its
/// statements to `phases`.
fn add(
    table: &mut String,
    phases: &mut String,
    read: &str,
    [before, after]: [&Value; 2],
) -> Result<()> {
    let ran = rows(before, after);
    let runs: u64 = ran.iter().map(|row| row.runs).sum();
    let [steps, scans, sorts, auto] =
        std::array::from_fn(|n| ran.iter().map(|row| row.counters[n]).sum::<u64>());
    writeln!(
        table,
        "| `{read}` | {runs} | {steps} | {scans} | {sorts} | {auto} |"
    )?;
    phase(phases, &format!("Read `{read}`"), before, after)
}

/// Replaces each time in `value` with its age at `now_ms` in whole hours.
/// The fixture ends one hour before its run, so two runs hold the same ages.
fn ages(value: &mut Value, now_ms: i64) {
    match value {
        Value::Object(fields) => {
            fields.remove("now_ms");
            for (key, field) in fields.iter_mut() {
                match field.as_i64() {
                    Some(at) if key.ends_with("_ms") => {
                        *field = json!(format!("{} h ago", (now_ms - at) / 3_600_000));
                    }
                    _ => ages(field, now_ms),
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|item| ages(item, now_ms)),
        _ => {}
    }
}

/// The answer to each of [`ANSWERS`], with ages in place of times.
fn answers(socket: &Path) -> Result<Vec<Value>> {
    ANSWERS
        .iter()
        .map(|request| {
            let request: Value = serde_json::from_str(request)?;
            let mut answer = ask(socket, &request)?;
            let Some(now_ms) = answer["now_ms"].as_i64() else {
                bail!("{request} failed: {answer}");
            };
            ages(&mut answer, now_ms);
            Ok(answer)
        })
        .collect()
}

/// Profiles each read of the logs of `days` days once.
pub(super) fn run(
    root: &Path,
    lg_bin: &Path,
    home: &Path,
    log: &Path,
    days: u32,
    args: &SqlArgs,
) -> Result<()> {
    super::seed_skills(root, home, SKILLS)?;
    let seeded = seed(root, home, days)?;
    let daemon = serve(lg_bin, home, log, &config()?)?;
    let socket = home.join("lg.sock");
    let (address, cookie) = sign_in(&socket)?;
    // The first view of a session opens what each later one reuses.
    get(&address, PAGES[0], Some(&cookie))?;

    let mut report = String::new();
    writeln!(
        report,
        "# SQL profile: the reads of the fetch log and the gate log after {days} days\n\n\
         `cargo xtask profile sql --logs {days}`. Each page is one `GET` over HTTP. The \
         last line is the `fetches` and the `loads` view of the `run_log` tool.\n\n\
         | read | statements | VM steps | full-scan steps | sorts | autoindex rows |\n\
         |---|---:|---:|---:|---:|---:|"
    )?;
    let mut phases = String::new();
    for read in PAGES {
        let before = snapshot(&socket)?;
        let (head, body) = get(&address, read, Some(&cookie))?;
        if !head.contains(" 200 ") || !body.contains("aria-current=\"page\"") {
            bail!("{read} shows no window: {head}");
        }
        let after = snapshot(&socket)?;
        add(&mut report, &mut phases, read, [&before, &after])?;
    }
    let around = [&seeded["before"], &seeded["after"]];
    add(&mut report, &mut phases, "run_log", around)?;
    write!(report, "\n{phases}")?;
    if let Some(path) = &args.answers {
        let mut all = answers(&socket)?;
        all.push(seeded["reads"].clone());
        fs::write_string(root.join(path), &serde_json::to_string_pretty(&all)?)?;
    }
    daemon.stop()?;
    if let Some(write) = &args.write {
        fs::write_string(root.join(write), &report)?;
    }
    println!("{report}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_time_becomes_its_age_in_hours() {
        let mut answer = json!({
            "now_ms": 10_000_000,
            "sources": {"hosts": [{"host": "a.example", "last_ms": 2_000_000, "pages": 3}]},
        });
        ages(&mut answer, 10_000_000);
        assert_eq!(
            answer,
            json!({"sources": {"hosts": [{"host": "a.example", "last_ms": "2 h ago", "pages": 3}]}})
        );
    }
}
