//! `cargo xtask profile sql --looks`: the SQL work of the nightly look for
//! real cases of each kept skill.
//!
//! The run fills `memory.db` with the load log and the kept skills of an
//! agent that worked for that many days
//! (`littleguy-stores/examples/looks_fixture.rs`). Then it starts a real `lg
//! serve` with the refine loop, and sends it the newest messages of the log.
//! It asks for the look as the end of a nightly reflection does, and waits
//! for the eval task, which looks for work each 20 seconds. The offline
//! model names no message and drafts no case, so the look makes each read
//! and joins nothing.

use std::fmt::Write as _;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use smop::prelude::*;

use super::{SqlArgs, ask, number, phase, serve, snapshot};

/// The config lines of the run: the refine loop, so the skills load. The
/// evals are on by default, and the look is part of them.
const CONFIG: &str = "\n[refine]\n";

/// The messages of the history: ten days of the log.
const MESSAGES: u32 = 400;

/// The last read of each pass of the eval task, after the look.
const PASS: &str = "FROM skill_eval_runs WHERE state = 'queued' ORDER BY id LIMIT 1";

/// Runs `looks_fixture` with `args` on the `memory.db` of `home`, and
/// answers what it prints.
fn fixture(root: &Path, home: &Path, args: &[&str]) -> Result<String> {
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
            "session-cases",
            "--example",
            "looks_fixture",
            "--",
        ])
        .arg(home.join("memory.db"))
        .args(args)
        .dir(root)
        .output()?;
    Ok(printed)
}

/// How many passes of the eval task ended.
fn passes(profile: &Value) -> u64 {
    profile["statements"].as_array().map_or(0, |statements| {
        statements
            .iter()
            .filter(|stat| stat["sql"].as_str().is_some_and(|sql| sql.contains(PASS)))
            .map(|stat| number(stat, "runs"))
            .sum()
    })
}

/// The profile once one more pass of the eval task ended.
fn after_pass(socket: &Path) -> Result<Value> {
    let ended = passes(&snapshot(socket)?);
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        let now = snapshot(socket)?;
        if passes(&now) > ended {
            return Ok(now);
        }
        if Instant::now() > deadline {
            bail!("the eval task made no pass in two minutes");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Profiles one nightly look after `days` days.
pub(super) fn run(
    root: &Path,
    lg_bin: &Path,
    home: &Path,
    log: &Path,
    days: u32,
    args: &SqlArgs,
) -> Result<()> {
    let skills = home.join("skills");
    let Some(skills) = skills.to_str() else {
        bail!("the path of the home is no text");
    };
    let messages = MESSAGES.to_string();
    fixture(root, home, &["fill", skills, &days.to_string(), &messages])?;
    let config = format!("{}{CONFIG}", crate::profile::DAEMON_CONFIG);
    let daemon = serve(lg_bin, home, log, &config)?;
    let socket = home.join("lg.sock");
    for n in 1..=MESSAGES {
        let answer = ask(
            &socket,
            &json!({"kind": "chat", "message_id": format!("cli-{n}"), "text": format!("Do task {n}.")}),
        )?;
        if answer["kind"] == "error" {
            bail!("message {n} failed: {answer}");
        }
    }
    // A pass just ended, so the request lands well before the next one.
    let before = after_pass(&socket)?;
    fixture(root, home, &["due"])?;
    let after = after_pass(&socket)?;
    daemon.stop()?;

    let mut report = String::new();
    writeln!(
        report,
        "# SQL profile: the nightly look for real cases after {days} days\n\n\
         `cargo xtask profile sql --looks {days}`. 32 kept skills, and {MESSAGES} messages in \
         the history. The phase holds the idle ticks of the daemon up to the look too.\n"
    )?;
    phase(
        &mut report,
        "Look for real cases of each skill",
        &before,
        &after,
    )?;
    if let Some(path) = &args.answers {
        fs::write_string(root.join(path), &fixture(root, home, &["looks"])?)?;
    }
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
    fn a_pass_counts_by_its_last_read() {
        let profile = json!({"statements": [
            {"sql": format!("SELECT id {PASS}"), "runs": 3},
            {"sql": "SELECT at_ms FROM session_looks", "runs": 32},
        ]});
        assert_eq!(passes(&profile), 3);
        assert_eq!(passes(&json!({})), 0);
    }
}
