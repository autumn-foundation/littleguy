//! `cargo xtask profile reflexes`: the SQL work of the ops of an
//! assistant that searches the code.
//!
//! The config holds two `[[reflex]]` rules. A model server on a loopback
//! port calls the tools: twelve searches for a name, three searches for a
//! text and one search of the notes in each op. The first op gives each rule
//! a row in the reflex log. Then the daemon stops, and the run fills the log
//! with the ops of that many days
//! (`littleguy-stores/examples/reflexes_fixture.rs`). The report holds the
//! ops after that.

use std::fmt::Write as _;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use smop::prelude::*;

use super::{ask, fresh, phase, serve_with, snapshot};
use crate::profile::pushes::{self, reply};
use crate::profile::{Tool, build_lg, out_dir};

/// The rules of the run. The first one is the index reflex of a control
/// plane, with a fixed text in the place of its `ask`.
const RULES: &str = r#"
[[reflex]]
name = "index"
when = { move = "searches", symbol = true }
then = { say = "The shared index knows where each name is defined and used. Ask it before the next search." }
expect_none = { move = "searches", symbol = true }

[[reflex]]
name = "notes-first"
when = { move = "searches", symbol = false }
then = { say = "An earlier task may have a note on this. Look with search_notes." }
expect = { move = "calls", tool = "search_notes" }
"#;

/// The ops of the report.
const OPS: u32 = 5;

/// The calls of one op: a search for a text, those for a name, the other ones
/// for a text, and the one of the notes.
const NAMES: usize = 12;
const TEXTS: usize = 3;
const CALLS: usize = NAMES + TEXTS + 1;

/// The start of each message, which the model looks for.
const MESSAGE: &str = "Find where the booking starts";

/// The call `done` of an op, or `None` after the last one.
fn call(done: usize) -> Option<(&'static str, Value)> {
    if done == CALLS {
        return None;
    }
    if done + 1 == CALLS {
        return Some(("search_notes", json!({"query": "booking"})));
    }
    // A text comes first, so each rule gets a text before the op has three.
    let pattern = if (1..=NAMES).contains(&done) {
        format!("start_booking_{done}")
    } else {
        format!("booking number {done} of the trip")
    };
    Some(("grep_files", json!({ "pattern": pattern })))
}

/// How many results the model got since the last message of the owner.
fn done(body: &[u8]) -> Option<usize> {
    let request: Value = serde_json::from_slice(body).ok()?;
    let messages = request["messages"].as_array()?;
    let last = messages
        .iter()
        .rposition(|one| one["role"] == "user" && one["content"].to_string().contains(MESSAGE))?;
    let results = messages[last..].iter().filter(|one| one["role"] == "tool");
    Some(results.count())
}

/// Starts the model. Its thread ends with the process.
fn model() -> Result<SocketAddr> {
    pushes::serve(|request, stream| {
        use std::io::Write as _;
        let at = done(&request.body);
        let next = at.and_then(call);
        stream
            .write_all(&reply(next, at.unwrap_or_default()))
            .map_err(Into::into)
    })
}

/// Sends op `n`.
fn send(socket: &Path, n: u32) -> Result<()> {
    let answer = ask(
        socket,
        &json!({"kind": "chat", "message_id": format!("cli-{n}"), "text": format!("{MESSAGE} ({n}).")}),
    )?;
    if answer["kind"] == "error" {
        bail!("the op failed: {answer}");
    }
    Ok(())
}

/// Fills the log of `home` with the ops of `days` days, and answers what the
/// fixture prints.
fn fixture(root: &Path, home: &Path, days: u32) -> Result<String> {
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
            "reflexes",
            "--example",
            "reflexes_fixture",
            "--",
        ])
        .arg(home.join("memory.db"))
        .arg(days.to_string())
        .dir(root)
        .output()?;
    Ok(printed)
}

/// Arguments of `cargo xtask profile reflexes`.
#[derive(Debug, Args)]
pub struct ReflexesArgs {
    /// How many days of ops the reflex log holds.
    #[arg(long, default_value_t = 365)]
    days: u32,
    /// Write the report to this file too, such as a baseline in `docs/`.
    #[arg(long)]
    write: Option<PathBuf>,
}

/// Profiles [`OPS`] ops beside the reflex log of the days of `args`.
pub fn run(root: &Path, args: &ReflexesArgs) -> Result<()> {
    let days = args.days;
    let lg_bin = build_lg(root, Tool::Callgrind)?;
    let out = out_dir(root);
    let home = out.join("sql-home");
    let log = out.join("sql.stderr");
    fresh(&home)?;
    let at = model()?;
    let wire = crate::profile::answers::Wire::Openai;
    let config = format!("max_steps = 50\n{}{RULES}", crate::profile::DAEMON_CONFIG);
    let start = || serve_with(&lg_bin, &home, &log, &config, &wire.args(), &wire.env(at));
    let socket = home.join("lg.sock");
    let daemon = start()?;
    send(&socket, 0)?;
    daemon.stop()?;
    let rows = fixture(root, &home, days)?;
    if !["index, newest", "notes-first, newest"]
        .iter()
        .all(|rule| rows.contains(rule))
    {
        bail!("the first op did not meet both rules:\n{rows}");
    }

    let daemon = start()?;
    // The first op of a daemon opens what each later one reuses.
    send(&socket, 1)?;
    let before = snapshot(&socket)?;
    for n in 0..OPS {
        send(&socket, 2 + n)?;
    }
    let after = snapshot(&socket)?;
    daemon.stop()?;

    let mut report = String::new();
    writeln!(
        report,
        "# SQL profile: an assistant that searches the code, after {days} days\n\n\
         `cargo xtask profile reflexes --days {days}`. Each op makes {CALLS} calls. Two reflexes \
         meet them. The reflex log holds:\n"
    )?;
    for line in rows.lines() {
        writeln!(report, "- {line}")?;
    }
    writeln!(report)?;
    phase(&mut report, &format!("Run {OPS} ops"), &before, &after)?;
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
    fn the_model_makes_each_call_once_and_then_ends() {
        let tools: Vec<&str> = (0..).map_while(call).map(|(tool, _)| tool).collect();
        assert_eq!(tools.len(), CALLS);
        assert_eq!(tools.last(), Some(&"search_notes"));
        let user = json!({"role": "user", "content": format!("{MESSAGE} (1).")});
        let tool = json!({"role": "tool", "content": "{}"});
        let body = json!({"messages": [user, tool, user, tool, tool]}).to_string();
        assert_eq!(
            done(body.as_bytes()),
            Some(2),
            "an earlier op does not count"
        );
        assert_eq!(done(b"{}"), None);
    }
}
