//! `cargo xtask profile sql --council`: the SQL work of a daemon with a
//! council that waits for the owner.
//!
//! The run fills `memory.db` with the proposals of an agent that ran for
//! that many days (`littleguy-stores/examples/council_fixture.rs`). Four
//! of them wait for the owner. Then it starts a real `lg serve` with a
//! `[council]`, and reports two phases: the quiet ticks of the daemon,
//! which come each second, and the messages of the owner. The daemon marks
//! the new proposals at the end of each tick and of each message.

use std::fmt::Write as _;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use smop::prelude::*;

use super::{SqlArgs, ask, number, phase, serve, snapshot};

/// The config lines of the run.
const CONFIG: &str = "\n[council]\n";

/// The quiet ticks of the first phase, and the messages of the second.
const TICKS: u64 = 30;
const MESSAGES: u32 = 20;

/// The last of the three marks of a tick.
const LAST_MARK: &str = "SELECT 'script', id,";

/// Runs `council_fixture` with `args` on the `memory.db` of `home`, and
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
            "council,scripts",
            "--example",
            "council_fixture",
            "--",
        ])
        .arg(home.join("memory.db"))
        .args(args)
        .dir(root)
        .output()?;
    Ok(printed)
}

/// How often the daemon of `profile` marked the proposals.
fn marked(profile: &Value) -> u64 {
    profile["statements"].as_array().map_or(0, |statements| {
        statements
            .iter()
            .filter(|stat| {
                stat["sql"].as_str().is_some_and(|sql| {
                    sql.starts_with("INSERT INTO council_marks") && sql.contains(LAST_MARK)
                })
            })
            .map(|stat| number(stat, "runs"))
            .sum()
    })
}

/// The profile once the daemon marked the proposals `times` times, between
/// two ticks.
fn after_marks(socket: &Path, times: u64) -> Result<Value> {
    let deadline = Instant::now() + Duration::from_secs(60 + 2 * times);
    while marked(&snapshot(socket)?) < times {
        if Instant::now() > deadline {
            bail!("the daemon did not mark the proposals {times} times");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    // The tick ends soon after its marks, and the next one is a second away.
    std::thread::sleep(Duration::from_millis(300));
    snapshot(socket)
}

/// Profiles the quiet ticks and the messages after `days` days.
pub(super) fn run(
    root: &Path,
    lg_bin: &Path,
    home: &Path,
    log: &Path,
    days: u32,
    args: &SqlArgs,
) -> Result<()> {
    fixture(root, home, &["fill", &days.to_string()])?;
    let config = format!("{}{CONFIG}", crate::profile::DAEMON_CONFIG);
    let daemon = serve(lg_bin, home, log, &config)?;
    let socket = home.join("lg.sock");
    let send = |n: u32| -> Result<()> {
        let answer = ask(
            &socket,
            &json!({"kind": "chat", "message_id": format!("cli-{n}"), "text": "Is the hotel booked?"}),
        )?;
        if answer["kind"] == "error" {
            bail!("the message failed: {answer}");
        }
        Ok(())
    };
    // The first message starts the run of the assistant, and the first
    // marks take the goal that has none.
    send(0)?;
    let ready = marked(&snapshot(&socket)?) + 3;
    let quiet = after_marks(&socket, ready)?;
    let ticked = after_marks(&socket, marked(&quiet) + TICKS)?;
    for n in 1..=MESSAGES {
        send(n)?;
    }
    let answered = snapshot(&socket)?;
    daemon.stop()?;

    let mut report = String::new();
    writeln!(
        report,
        "# SQL profile: a daemon with a council after {days} days\n\n\
         `cargo xtask profile sql --council {days}`. The file holds {} proposals, and 4 of \
         them wait for the owner.\n",
        days + 4
    )?;
    let ticks = marked(&ticked) - marked(&quiet);
    phase(
        &mut report,
        &format!("Wait for {ticks} quiet ticks, one each second"),
        &quiet,
        &ticked,
    )?;
    phase(
        &mut report,
        &format!("Send {MESSAGES} messages"),
        &ticked,
        &answered,
    )?;
    if let Some(path) = &args.answers {
        fs::write_string(root.join(path), &fixture(root, home, &["marks"])?)?;
    }
    if let Some(write) = &args.write {
        fs::write_string(root.join(write), &report)?;
    }
    println!("{report}");
    Ok(())
}
