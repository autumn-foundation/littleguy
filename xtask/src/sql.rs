//! `cargo xtask profile sql`: the SQL work of the owner reads of a long
//! history (ADR `sql-profiling`).
//!
//! The run starts a real `lg serve` with the offline model in a fresh home.
//! It sends turns through `lg chat` and starts a new conversation with
//! `lg new` after each one. The conversation lengths follow a fixed,
//! skewed sequence: most are short, a few are long. One message in four
//! comes from another source, as a chat service message does, so it is an
//! op and no turn. Then it reads the listing of the past conversations and
//! opens four of them: the oldest, the middle one, the newest past one and
//! the live one. Then it opens the conversation of the most turns alone,
//! and finds a phrase of every turn, of one turn and of none.
//!
//! Before the daemon starts, the run fills `memory.db` with the goals and
//! ideas of a long-lived agent, through the public calls of the store
//! (`littleguy-stores/examples/plans_fixture.rs`). Their count grows with
//! the turns. It also fills the kept news of an owner who reads the
//! replies on a chat service and never opens the web chat
//! (`littleguy-stores/examples/news_fixture.rs`): one row for each six
//! turns, up to the cap of the store. Each op reads and trims those rows.
//! Then it reads the plans once, as the plans page, the plans tool, a
//! recall and each heartbeat precheck do. After the daemon stops, it runs
//! the heartbeat precheck once on the same file. A recall runs
//! twice, and the run reports the second, which finds the mirror of the
//! plans level. The rhythm, the brief wait and the diary each run for the
//! default window and for one that is longer than the kept runs
//! (`sql/times.rs`). Last, the coach reads the last messages of the owner
//! (`sql/said.rs`).
//!
//! With `--skills`, the run profiles the skills listing alone, on a
//! library of that many kept skills with their drafts, vets and eval runs
//! (`littleguy-stores/examples/skills_fixture.rs`). Each view of the
//! goals, skills, patches and scripts tabs reads that listing.
//!
//! With `--scripts`, the run profiles the scripts listing alone, on a
//! library of that many kept scripts (`sql/scripts.rs`).
//!
//! With `--workspace`, the run profiles one view of each tab of the
//! workspace page over HTTP (`sql/workspace.rs`).
//!
//! With `--ticks`, the run profiles one heartbeat alone, on the tick log of
//! that many days (`sql/ticks.rs`).
//!
//! With `--threads`, the run profiles one minute of an open side thread
//! page over HTTP, beside that many side threads (`sql/threads.rs`).
//!
//! With `--logs`, the run profiles the reads of the fetch log and of the
//! gate log alone, on logs of that many days (`sql/logs.rs`).
//!
//! With `--council`, the run profiles the quiet ticks and the messages of a
//! daemon with a council, after that many days (`sql/council.rs`).
//!
//! With `--looks`, the run profiles the nightly look for real cases of each
//! kept skill, on the load log of that many days (`sql/looks.rs`).
//!
//! The daemon answers its SQL profile on the socket. The run takes one
//! snapshot before each phase and one after it, and reports the difference
//! per statement: runs, VM steps, full-scan steps, sorts and rows of an
//! automatic index. These counters come from SQLite and do not depend on
//! the load of the machine. The report also holds the query plan of each
//! statement and the hold of each call site.

use std::fmt::Write as _;
#[cfg(unix)]
use std::io::{BufRead as _, BufReader, Write as _};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Command as Process, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;
use smop::prelude::*;

use crate::profile::{Daemon, Tool, build_lg, out_dir, path_env, wait_for};

pub mod code_search;
mod council;
mod logs;
mod looks;
mod said;
mod scripts;
mod threads;
mod ticks;
mod times;
mod workspace;

/// Arguments of `cargo xtask profile sql`.
#[derive(Debug, Args)]
pub struct SqlArgs {
    /// How many turns the history holds. Each turn is one `lg chat`.
    #[arg(long, default_value_t = 400)]
    pub turns: u32,
    /// Write the report to this file too, such as a baseline in `docs/`.
    #[arg(long)]
    pub write: Option<std::path::PathBuf>,
    /// After the measured reads, list the past conversations, open each
    /// one, find each phrase of the find phase, read the plans, the chat
    /// thread, the unread count and each read of `sql/times.rs`, and write
    /// each answer to this file, so a change can show the same answers.
    #[arg(long)]
    pub answers: Option<std::path::PathBuf>,
    /// Profile the skills listing alone, with this many kept skills and no
    /// history. The engine takes at most 32.
    #[arg(long, conflicts_with_all = ["turns", "scripts", "ticks"])]
    pub skills: Option<u32>,
    /// Profile the scripts listing alone, with this many kept scripts and
    /// no history.
    #[arg(long, conflicts_with_all = ["turns", "ticks"])]
    pub scripts: Option<u32>,
    /// Profile one view of each tab of the workspace page, with this many
    /// kept skills, this many kept scripts and no history. The engine takes
    /// at most 32 skills.
    #[arg(long, conflicts_with_all = ["turns", "skills", "scripts", "ticks"])]
    pub workspace: Option<u32>,
    /// Profile one heartbeat alone, on the tick log of this many days and
    /// no history. It waits up to two minutes for the tick.
    #[arg(long, conflicts_with = "turns")]
    pub ticks: Option<u32>,
    /// Profile one minute of an open side thread page, beside this many
    /// side threads and no history.
    #[arg(long, conflicts_with_all = ["turns", "skills", "scripts", "workspace", "ticks"])]
    pub threads: Option<u32>,
    /// Profile the reads of the fetch log and of the gate log alone: the
    /// Sources page, the Shelf page and two views of `run_log`, on logs of
    /// this many days and no history.
    #[arg(long, conflicts_with_all = ["turns", "skills", "scripts", "workspace", "ticks", "threads"])]
    pub logs: Option<u32>,
    /// Profile the quiet ticks and the messages of a daemon with a council
    /// alone, on the proposals of this many days and no history.
    #[arg(long, conflicts_with_all = ["turns", "skills", "scripts", "workspace", "ticks", "threads", "logs"])]
    pub council: Option<u32>,
    /// Profile the nightly look for real cases of each kept skill alone, on
    /// the load log of this many days. It takes about a minute.
    #[arg(long, conflicts_with_all = ["turns", "skills", "scripts", "workspace", "ticks", "threads", "logs", "council"])]
    pub looks: Option<u32>,
}

/// The lengths of the conversations, in turns, in a fixed cycle. Most
/// conversations are short. A few are long, as a working session is.
const LENGTHS: [u32; 12] = [2, 5, 1, 9, 3, 40, 4, 2, 14, 1, 6, 90];

/// The ideas of the fixture for each 40 turns, and the turns for each goal.
const IDEAS_PER_40_TURNS: u32 = 3;
const TURNS_PER_GOAL: u32 = 100;

/// One message in this many comes from another source.
const OTHER_SOURCE_EVERY: u32 = 4;

/// The turns of the history for each kept news row. The store keeps 500
/// rows at most and drops the oldest.
const TURNS_PER_KEPT_NEWS: u32 = 6;

/// The counters that SQLite reports for each statement.
const COUNTERS: [&str; 4] = ["vm_steps", "fullscan_steps", "sorts", "autoindex_rows"];

/// One statement of a phase: the difference of two snapshots.
struct Row {
    db: String,
    sql: String,
    runs: u64,
    counters: [u64; 4],
    plan: Vec<String>,
}

/// Sends one request on the socket and reads its answer.
#[cfg(unix)]
fn ask(socket: &Path, request: &Value) -> Result<Value> {
    let mut stream = UnixStream::connect(socket).context("connecting to the daemon")?;
    let mut line = serde_json::to_vec(request)?;
    line.push(b'\n');
    stream.write_all(&line)?;
    let mut answer = String::new();
    BufReader::new(stream).read_line(&mut answer)?;
    serde_json::from_str(&answer).context("reading the answer of the daemon")
}

/// `lg` serves its socket on Unix only, so the profile does not run on
/// another system. The rest of xtask still builds there, for
/// `cargo xtask dist-acp`.
#[cfg(not(unix))]
fn ask(_socket: &Path, _request: &Value) -> Result<Value> {
    bail!("cargo xtask profile sql needs the Unix socket of lg")
}

/// The SQL profile of the daemon.
fn snapshot(socket: &Path) -> Result<Value> {
    let answer = ask(socket, &serde_json::json!({"kind": "sql_profile"}))?;
    answer
        .get("profile")
        .cloned()
        .context("the daemon answered no SQL profile")
}

fn number(value: &Value, key: &str) -> u64 {
    value.get(key).and_then(Value::as_u64).unwrap_or(0)
}

fn nanos(value: &Value) -> u64 {
    number(value, "secs") * 1_000_000_000 + number(value, "nanos")
}

/// The statements that ran between `before` and `after`.
fn rows(before: &Value, after: &Value) -> Vec<Row> {
    let empty = Vec::new();
    let list = |profile: &Value| {
        profile
            .get("statements")
            .and_then(Value::as_array)
            .unwrap_or(&empty)
            .clone()
    };
    let old = list(before);
    let mut rows = Vec::new();
    for stat in list(after) {
        let db = stat["db"].as_str().unwrap_or_default().to_owned();
        let sql = stat["sql"].as_str().unwrap_or_default().to_owned();
        let prior = old
            .iter()
            .find(|o| o["db"].as_str() == Some(&db) && o["sql"].as_str() == Some(&sql));
        let runs = number(&stat, "runs") - prior.map_or(0, |p| number(p, "runs"));
        if runs == 0 {
            continue;
        }
        let counters = COUNTERS.map(|key| {
            number(&stat["counters"], key) - prior.map_or(0, |p| number(&p["counters"], key))
        });
        let plan = stat["plan"]["lines"]
            .as_array()
            .map(|lines| {
                lines
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        rows.push(Row {
            db,
            sql,
            runs,
            counters,
            plan,
        });
    }
    rows.sort_by(|a, b| b.counters[0].cmp(&a.counters[0]).then(a.sql.cmp(&b.sql)));
    rows
}

/// The hold of each call site between `before` and `after`, in
/// microseconds. Hold is a time, so it is context and no gate.
fn holds(before: &Value, after: &Value) -> Vec<(String, u64, u64)> {
    let empty = Vec::new();
    let old = before["sites"].as_array().unwrap_or(&empty);
    let mut sites = Vec::new();
    for site in after["sites"].as_array().unwrap_or(&empty) {
        let name = format!(
            "{} {}",
            site["db"].as_str().unwrap_or_default(),
            site["site"].as_str().unwrap_or_default()
        );
        let prior = old
            .iter()
            .find(|o| o["db"] == site["db"] && o["site"] == site["site"]);
        let calls = number(site, "calls") - prior.map_or(0, |p| number(p, "calls"));
        if calls == 0 {
            continue;
        }
        let held = nanos(&site["held"]) - prior.map_or(0, |p| nanos(&p["held"]));
        sites.push((name, calls, held / 1000));
    }
    sites.sort();
    sites
}

fn percent(part: u64, whole: u64) -> String {
    if whole == 0 {
        return String::from("0.0%");
    }
    #[expect(
        clippy::cast_precision_loss,
        reason = "a share in a report needs one decimal, not every bit"
    )]
    let share = part as f64 * 100.0 / whole as f64;
    format!("{share:.1}%")
}

/// The report of one phase as Markdown.
fn phase(out: &mut String, title: &str, before: &Value, after: &Value) -> Result<()> {
    let rows = rows(before, after);
    let runs: u64 = rows.iter().map(|row| row.runs).sum();
    let totals: Vec<u64> = (0..4)
        .map(|i| rows.iter().map(|row| row.counters[i]).sum())
        .collect();
    writeln!(out, "## {title}\n")?;
    writeln!(
        out,
        "{runs} statements, {} VM steps, {} full-scan steps, {} sorts, {} automatic-index rows.\n",
        totals[0], totals[1], totals[2], totals[3]
    )?;
    writeln!(
        out,
        "| db | runs | share of runs | VM steps | share of VM steps | full-scan steps | sorts | autoindex rows | statement |"
    )?;
    writeln!(out, "|---|---:|---:|---:|---:|---:|---:|---:|---|")?;
    for row in &rows {
        let mut sql: String = row.sql.chars().take(120).collect();
        if sql.len() < row.sql.len() {
            sql.push_str("...");
        }
        writeln!(
            out,
            "| {} | {} | {} | {} | {} | {} | {} | {} | `{}` |",
            row.db,
            row.runs,
            percent(row.runs, runs),
            row.counters[0],
            percent(row.counters[0], totals[0]),
            row.counters[1],
            row.counters[2],
            row.counters[3],
            sql.replace('|', "\\|")
        )?;
    }
    writeln!(out, "\nHold per call site (microseconds, context only):\n")?;
    for (site, calls, held) in holds(before, after) {
        writeln!(out, "- `{site}`: {calls} calls, {held} us held")?;
    }
    writeln!(
        out,
        "\nPlans (EXPLAIN QUERY PLAN, each parameter bound as NULL):\n"
    )?;
    for row in rows.iter().filter(|row| !row.plan.is_empty()) {
        writeln!(out, "```text\n-- {}\n{}\n```", row.sql, row.plan.join("\n"))?;
    }
    writeln!(out)?;
    Ok(())
}

/// Sends one `lg` command to the daemon of `home`.
fn lg(lg: &Path, home: &Path, args: &[&str]) -> Result<()> {
    let output = Process::new(lg)
        .arg("--socket")
        .arg(home.join("lg.sock"))
        .args(args)
        // A clean environment: no variable of the caller, such as an old
        // `LG_TENANT`, changes the call.
        .env_clear()
        .envs(path_env())
        .env("HOME", home)
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("running lg {}", args.join(" ")))?;
    if !output.status.success() {
        bail!(
            "lg {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}

/// Fills the history with `turns` turns in skewed conversations.
fn seed(lg_bin: &Path, home: &Path, turns: u32) -> Result<u32> {
    let mut sent = 0;
    let mut message = 0;
    let mut conversations = 0;
    for length in LENGTHS.iter().cycle() {
        for _ in 0..*length {
            if sent == turns {
                return Ok(conversations);
            }
            message += 1;
            if message % OTHER_SOURCE_EVERY == 0 {
                // An op from another source: it is no turn of the history.
                // `lg chat --message-id` gives a turn key (issue #286), so
                // the request goes to the socket with the raw key.
                let answer = ask(
                    &home.join("lg.sock"),
                    &serde_json::json!({
                        "kind": "chat",
                        "message_id": format!("relay-{message}"),
                        "text": "A note from a chat service.",
                    }),
                )?;
                if answer.get("kind").and_then(Value::as_str) == Some("error") {
                    bail!("the relay message failed: {answer}");
                }
                continue;
            }
            let id = format!("seed-{message}");
            let text = format!(
                "Turn {sent}: remember that the Lisbon trip is in May, and book the hotel near Alfama."
            );
            lg(lg_bin, home, &["chat", &text, "--message-id", &id])?;
            sent += 1;
        }
        lg(lg_bin, home, &["new"])?;
        conversations += 1;
    }
    Ok(conversations)
}

/// The counts of ideas and goals of the fixture at `turns` turns.
const fn plan_counts(turns: u32) -> (u32, u32) {
    (turns * IDEAS_PER_40_TURNS / 40, turns / TURNS_PER_GOAL)
}

/// Fills `memory.db` of `home` with the goals and ideas of a long-lived
/// agent, through the public calls of the store.
fn seed_plans(root: &Path, home: &Path, turns: u32) -> Result<()> {
    let (ideas, goals) = plan_counts(turns);
    sh::cargo()
        .args([
            "run",
            "--quiet",
            "--profile",
            "profiling",
            "--locked",
            "-p",
            "littleguy-stores",
            "--features",
            "plans",
            "--example",
            "plans_fixture",
            "--",
        ])
        .arg(home.join("memory.db"))
        .arg(ideas.to_string())
        .arg(goals.to_string())
        .dir(root)
        .echo()
        .run()?;
    Ok(())
}

/// Fills `memory.db` of `home` with the kept news of an owner who does not
/// open the web chat, through the public calls of the store. Each op of
/// the send phase reads and trims these rows.
fn seed_news(root: &Path, home: &Path, turns: u32) -> Result<()> {
    sh::cargo()
        .args([
            "run",
            "--quiet",
            "--profile",
            "profiling",
            "--locked",
            "-p",
            "littleguy-stores",
            "--example",
            "news_fixture",
            "--",
        ])
        .arg(home.join("memory.db"))
        .arg((turns / TURNS_PER_KEPT_NEWS).to_string())
        .dir(root)
        .echo()
        .run()?;
    Ok(())
}

/// Fills `memory.db` and the skills folder of `home` with a library of
/// `skills` kept skills, through the public calls of the store.
fn seed_skills(root: &Path, home: &Path, skills: u32) -> Result<()> {
    sh::cargo()
        .args([
            "run",
            "--quiet",
            "--profile",
            "profiling",
            "--locked",
            "-p",
            "littleguy-stores",
            "--features",
            "skills",
            "--example",
            "skills_fixture",
            "--",
        ])
        .arg(home.join("memory.db"))
        .arg(home.join("skills"))
        .arg(skills.to_string())
        .dir(root)
        .echo()
        .run()?;
    Ok(())
}

/// Clears `home` of the last run.
fn fresh(home: &Path) -> Result<()> {
    if home.exists() {
        std::fs::remove_dir_all(home).context("clearing the last home")?;
    }
    fs::create_dir_all(home)?;
    Ok(())
}

/// Starts `lg serve` with the offline model in `home`, with `config` as
/// its config file.
fn serve(lg_bin: &Path, home: &Path, log: &Path, config_text: &str) -> Result<Daemon> {
    serve_with(lg_bin, home, log, config_text, &["--model", "offline"], &[])
}

/// Starts `lg serve` in `home`, with `config` as its config file, `model` as
/// the arguments that select its model and the variables `env`.
fn serve_with(
    lg_bin: &Path,
    home: &Path,
    log: &Path,
    config_text: &str,
    model: &[&str],
    env: &[(&str, String)],
) -> Result<Daemon> {
    let config = home.join("lg.toml");
    fs::write_string(&config, config_text)?;
    let socket = home.join("lg.sock");
    let mut serve = Process::new(lg_bin);
    serve
        .arg("--socket")
        .arg(&socket)
        .arg("serve")
        .args(model)
        .arg("--config")
        .arg(&config)
        .arg("--db")
        .arg(home.join("lg.db"))
        .env_clear()
        .envs(path_env())
        .envs(env.iter().map(|(name, value)| (name, value)))
        .env("HOME", home)
        .env("XDG_DATA_HOME", home.join("data"))
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("RUST_LOG", "warn")
        .stdin(Stdio::null())
        .stdout(std::fs::File::create(log)?)
        .stderr(std::fs::File::create(log)?.try_clone()?);
    let mut daemon = Daemon::spawn(&mut serve)?;
    wait_for(&socket, &mut daemon, Duration::from_secs(120))?;
    Ok(daemon)
}

/// The oldest, the middle, the newest past and the live conversation of
/// a listing that is newest first.
fn picks(ids: &[i64]) -> Vec<i64> {
    match ids {
        [] => Vec::new(),
        [only] => vec![*only],
        _ => {
            let mut picks = vec![ids[ids.len() - 1], ids[ids.len() / 2], ids[1], ids[0]];
            picks.dedup();
            picks
        }
    }
}

/// Lists the past conversations and opens the picks, and reports both
/// phases. It answers the ids of the listing.
fn reads(socket: &Path, report: &mut String) -> Result<Vec<i64>> {
    let before = snapshot(socket)?;
    let listing = ask(socket, &serde_json::json!({"kind": "conversations"}))?;
    let after_list = snapshot(socket)?;
    phase(report, "List the past conversations", &before, &after_list)?;
    let ids: Vec<i64> = listing["entries"]
        .as_array()
        .context("the listing holds no entries")?
        .iter()
        .filter_map(|entry| entry["id"].as_i64())
        .collect();
    let picks = picks(&ids);
    let mut turns = 0;
    for id in &picks {
        let answer = ask(
            socket,
            &serde_json::json!({"kind": "conversation", "id": id}),
        )?;
        let Some(shown) = answer["turns"].as_array() else {
            bail!("conversation {id} did not open: {answer}");
        };
        turns += shown.len();
    }
    let after_open = snapshot(socket)?;
    let title = format!(
        "Open {} conversations ({picks:?}, {turns} turns shown)",
        picks.len()
    );
    phase(report, &title, &after_list, &after_open)?;
    longest(socket, &listing, report)?;
    Ok(ids)
}

/// Opens the conversation of the most turns alone, and reports it. Its
/// statement count shows whether one open grows with its turns.
fn longest(socket: &Path, listing: &Value, report: &mut String) -> Result<()> {
    let Some((id, count)) = listing["entries"]
        .as_array()
        .context("the listing holds no entries")?
        .iter()
        .filter_map(|entry| Some((entry["id"].as_i64()?, entry["turns"].as_i64()?)))
        .max_by_key(|&(id, count)| (count, id))
    else {
        return Ok(());
    };
    let before = snapshot(socket)?;
    let answer = ask(
        socket,
        &serde_json::json!({"kind": "conversation", "id": id}),
    )?;
    let Some(shown) = answer["turns"].as_array() else {
        bail!("conversation {id} did not open: {answer}");
    };
    let after = snapshot(socket)?;
    let title = format!(
        "Open the longest conversation ({id}, {count} turns of the person, {} turns shown)",
        shown.len()
    );
    phase(report, &title, &before, &after)
}

/// The other owner reads of the web pages and the CLI, each once.
const PAGES: [&str; 8] = [
    r#"{"kind": "history"}"#,
    r#"{"kind": "unread"}"#,
    r#"{"kind": "approvals"}"#,
    r#"{"kind": "notes"}"#,
    r#"{"kind": "memory_left"}"#,
    r#"{"kind": "spend", "since_ms": 0}"#,
    r#"{"kind": "lately", "hours": 168}"#,
    r#"{"kind": "ahead", "hours": 168}"#,
];

/// Asks each of [`PAGES`] once, and reports them as one phase.
fn pages(socket: &Path, report: &mut String) -> Result<()> {
    let before = snapshot(socket)?;
    for page in PAGES {
        let request: Value = serde_json::from_str(page)?;
        let answer = ask(socket, &request)?;
        if answer["kind"] == "error" {
            bail!("{page} failed: {answer}");
        }
    }
    let after = snapshot(socket)?;
    phase(
        report,
        "Read the other owner pages once each",
        &before,
        &after,
    )
}

/// Reads the goals and ideas once, and reports it.
fn plans(socket: &Path, turns: u32, report: &mut String) -> Result<()> {
    let before = snapshot(socket)?;
    let answer = ask(socket, &serde_json::json!({"kind": "plans"}))?;
    let count = |key: &str| answer[key].as_array().map_or(0, Vec::len);
    if answer["kind"] != "plans" {
        bail!("the plans read failed: {answer}");
    }
    let after = snapshot(socket)?;
    let (ideas, goals) = plan_counts(turns);
    let title = format!(
        "Read the plans ({ideas} ideas and {goals} goals filed; {} goals, {} open and {} answered ideas shown)",
        count("goals"),
        count("ideas"),
        count("answered")
    );
    phase(report, &title, &before, &after)
}

/// The query of the recall phase.
const RECALL: &str = "Lisbon trip";

/// Recalls twice, and reports the second recall. Each recall first
/// brings the mirror of the ideas, goals and scripts level with
/// `memory.db` (ADR 0050). The first recall fills the mirror. The second
/// finds it level, as each later recall of the owner or the assistant
/// does.
fn recall(socket: &Path, report: &mut String) -> Result<()> {
    let request = serde_json::json!({"kind": "recall", "query": RECALL});
    let first = ask(socket, &request)?;
    if first["kind"] == "error" {
        bail!("the first recall failed: {first}");
    }
    let before = snapshot(socket)?;
    let answer = ask(socket, &request)?;
    let Some(hits) = answer["hits"].as_array() else {
        bail!("the recall failed: {answer}");
    };
    let after = snapshot(socket)?;
    let title = format!(
        "Recall {RECALL:?} with the mirror level ({} hits)",
        hits.len()
    );
    phase(report, &title, &before, &after)
}

/// Runs the heartbeat precheck once on the `memory.db` of `home`, and
/// reports it. The daemon runs the precheck only when the engine fires a
/// heartbeat, so an example of the store runs it on the same file after
/// the daemon stops (`littleguy-stores/examples/heartbeat_precheck.rs`).
fn precheck(root: &Path, home: &Path, report: &mut String) -> Result<()> {
    let output = sh::cargo()
        .args([
            "run",
            "--quiet",
            "--profile",
            "profiling",
            "--locked",
            "-p",
            "littleguy-stores",
            "--features",
            "plans",
            "--example",
            "heartbeat_precheck",
            "--",
        ])
        .arg(home.join("memory.db"))
        .dir(root)
        .output()?;
    let answer: Value = serde_json::from_str(output.trim()).context("reading the precheck")?;
    let title = format!(
        "Run the heartbeat precheck between two goal checks (research on, work: {})",
        answer["work"]
    );
    phase(report, &title, &answer["before"], &answer["after"])
}

/// The finds of the harness: a phrase in every turn, a phrase in one
/// turn, and a phrase in none.
const FINDS: [&str; 3] = ["Lisbon trip", "Turn 7:", "dentist"];

/// Asks each of [`FINDS`] once, and reports them as one phase. A find
/// that fails stops the run.
fn finds(socket: &Path, report: &mut String) -> Result<()> {
    let before = snapshot(socket)?;
    let mut hits = Vec::with_capacity(FINDS.len());
    for words in FINDS {
        let answer = ask(
            socket,
            &serde_json::json!({"kind": "find_past", "words": words}),
        )?;
        let Some(found) = answer["hits"].as_array() else {
            bail!("the find of {words:?} failed: {answer}");
        };
        hits.push(found.len());
    }
    let after = snapshot(socket)?;
    phase(
        report,
        &format!("Find in the past conversations ({FINDS:?}, {hits:?} hits)"),
        &before,
        &after,
    )
}

/// The config lines of the skills run. The skills reach the assistant
/// through `[refine]`. The evals are off, so no trial changes the counts.
const SKILLS_CONFIG: &str = "\n[refine]\n\n[skills.evals]\non = false\n";

/// Reads the skills listing once on a library of `skills` kept skills, and
/// reports it.
fn skills_run(
    root: &Path,
    lg_bin: &Path,
    home: &Path,
    log: &Path,
    skills: u32,
    args: &SqlArgs,
) -> Result<()> {
    seed_skills(root, home, skills)?;
    let config = format!("{}{SKILLS_CONFIG}", crate::profile::DAEMON_CONFIG);
    let daemon = serve(lg_bin, home, log, &config)?;
    let socket = home.join("lg.sock");
    let request = serde_json::json!({"kind": "skills"});
    // The first listing opens the stores.
    ask(&socket, &request)?;
    let before = snapshot(&socket)?;
    let answer = ask(&socket, &request)?;
    let after = snapshot(&socket)?;
    daemon.stop()?;
    if answer["kind"] != "skills" {
        bail!("the skills listing failed: {answer}");
    }
    let count = |key: &str| answer[key].as_array().map_or(0, Vec::len);
    let mut report = String::new();
    writeln!(
        report,
        "# SQL profile: the skills listing of {skills} kept skills\n\n\
         `cargo xtask profile sql --skills {skills}`.\n"
    )?;
    phase(
        &mut report,
        &format!(
            "List the skills ({} kept, {} drafts wait, {} eval runs shown)",
            count("skills"),
            count("drafts"),
            count("eval_runs")
        ),
        &before,
        &after,
    )?;
    if let Some(path) = &args.answers {
        fs::write_string(root.join(path), &serde_json::to_string_pretty(&answer)?)?;
    }
    if let Some(write) = &args.write {
        fs::write_string(root.join(write), &report)?;
    }
    println!("{report}");
    Ok(())
}

/// Runs the profile that `args` asks for alone, with no history of turns.
/// `None` when it asks for the owner reads of a history.
fn alone(
    root: &Path,
    lg_bin: &Path,
    home: &Path,
    log: &Path,
    args: &SqlArgs,
) -> Option<Result<()>> {
    if let Some(skills) = args.skills {
        return Some(skills_run(root, lg_bin, home, log, skills, args));
    }
    if let Some(scripts) = args.scripts {
        return Some(scripts::run(root, lg_bin, home, log, scripts, args));
    }
    if let Some(size) = args.workspace {
        return Some(workspace::run(root, lg_bin, home, log, size, args));
    }
    if let Some(days) = args.ticks {
        return Some(ticks::run(root, lg_bin, home, log, days, args));
    }
    if let Some(threads) = args.threads {
        return Some(threads::run(root, lg_bin, home, log, threads, args));
    }
    if let Some(days) = args.logs {
        return Some(logs::run(root, lg_bin, home, log, days, args));
    }
    if let Some(days) = args.council {
        return Some(council::run(root, lg_bin, home, log, days, args));
    }
    if let Some(days) = args.looks {
        return Some(looks::run(root, lg_bin, home, log, days, args));
    }
    None
}

/// Runs the harness.
pub fn run(root: &Path, args: &SqlArgs) -> Result<()> {
    // The harness counts SQLite statements, not heap calls, so it runs the
    // build that an owner runs.
    let lg_bin = build_lg(root, Tool::Callgrind)?;
    let out = out_dir(root);
    let home = out.join("sql-home");
    let socket = home.join("lg.sock");
    let log = out.join("sql.stderr");
    fresh(&home)?;
    if let Some(ran) = alone(root, &lg_bin, &home, &log, args) {
        return ran;
    }
    seed_plans(root, &home, args.turns)?;
    seed_news(root, &home, args.turns)?;
    let config = format!("{}{}", crate::profile::DAEMON_CONFIG, times::BRIEF_CONFIG);
    let daemon = serve(&lg_bin, &home, &log, &config)?;

    let started = Instant::now();
    let before_seed = snapshot(&socket)?;
    let past = seed(&lg_bin, &home, args.turns)?;
    let after_seed = snapshot(&socket)?;
    println!(
        "{} turns in {past} past conversations after {:.1}s",
        args.turns,
        started.elapsed().as_secs_f64()
    );

    let mut report = String::new();
    writeln!(
        report,
        "# SQL profile: the owner reads a history of {} turns\n",
        args.turns
    )?;
    writeln!(
        report,
        "`cargo xtask profile sql --turns {}`. {past} past conversations of lengths in the cycle {LENGTHS:?}, \
         one message in {OTHER_SOURCE_EVERY} from another source, and the live conversation.\n",
        args.turns
    )?;
    let ids = reads(&socket, &mut report)?;
    finds(&socket, &mut report)?;
    plans(&socket, args.turns, &mut report)?;
    recall(&socket, &mut report)?;
    pages(&socket, &mut report)?;
    times::run(&socket, &mut report)?;
    phase(
        &mut report,
        &format!(
            "Send the turns ({} turns, {past} new conversations, the messages from another source)",
            args.turns
        ),
        &before_seed,
        &after_seed,
    )?;
    if let Some(path) = &args.answers {
        let mut all = Vec::with_capacity(ids.len() + 1);
        all.push(ask(&socket, &serde_json::json!({"kind": "conversations"}))?);
        for id in &ids {
            all.push(ask(
                &socket,
                &serde_json::json!({"kind": "conversation", "id": id}),
            )?);
        }
        for words in FINDS {
            all.push(ask(
                &socket,
                &serde_json::json!({"kind": "find_past", "words": words}),
            )?);
        }
        all.push(ask(&socket, &serde_json::json!({"kind": "plans"}))?);
        // The thread names each kept news row that left the window, and the
        // unread count reads the rows too. So a change to the kept news
        // shows the same rows.
        all.push(ask(&socket, &serde_json::json!({"kind": "thread"}))?);
        all.push(ask(&socket, &serde_json::json!({"kind": "unread"}))?);
        all.extend(times::answers(&socket)?);
        fs::write_string(root.join(path), &serde_json::to_string_pretty(&all)?)?;
        println!("{} answers: {}", all.len(), path.display());
    }
    daemon.stop()?;
    said::run(&lg_bin, &home, &log, args.turns, &mut report)?;
    precheck(root, &home, &mut report)?;

    let file = out.join(format!("sql.{}.md", args.turns));
    fs::write_string(&file, &report)?;
    if let Some(write) = &args.write {
        fs::write_string(root.join(write), &report)?;
    }
    println!("{report}\nreport: {}", file.display());
    Ok(())
}
