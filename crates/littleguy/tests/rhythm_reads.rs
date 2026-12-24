//! The default window of the rhythm and of the brief wait reads the
//! history once (ADR `sql-profiling`).
//!
//! The window starts inside the days that `[runs] keep_days` keeps, so no
//! purge took a turn of it. The search for an older op is then a second
//! walk of the history for an answer that is known.
//!
//! The test counts through the socket of a real `lg serve`, so the counts
//! are those of the pages.

// The test writes each request on the Unix socket itself.
#![cfg(unix)]
#![cfg(feature = "brief-wait")]

use std::error::Error;
use std::io::{BufRead as _, BufReader, Write as _};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

/// The brief never runs here: its slot is a leap day.
const CONFIG: &str = "owner = \"tester\"\n[ui]\nbind = \"127.0.0.1:0\"\n\
                      [brief]\nschedule = \"0 7 29 2 *\"\n";

/// A running `lg serve`. A drop kills it.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        // The daemon may be gone already; then there is nothing to stop.
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn ask(socket: &Path, request: &Value) -> TestResult<Value> {
    let mut stream = UnixStream::connect(socket)?;
    stream.write_all(format!("{request}\n").as_bytes())?;
    let mut answer = String::new();
    BufReader::new(stream).read_line(&mut answer)?;
    Ok(serde_json::from_str(&answer)?)
}

/// How many statements walked the ops of the history so far. Only the
/// reads of the owner run on this connection.
fn walks(socket: &Path) -> TestResult<u64> {
    let answer = ask(socket, &json!({"kind": "sql_profile"}))?;
    Ok(answer["profile"]["statements"]
        .as_array()
        .ok_or("no profile")?
        .iter()
        .filter(|stat| stat["db"] == "runtime")
        .filter(|stat| {
            stat["sql"]
                .as_str()
                .is_some_and(|sql| sql.contains("harvest_signals"))
        })
        .filter_map(|stat| stat["runs"].as_u64())
        .sum())
}

/// The answer to `request`, and the walks of the history that it took.
fn counted(socket: &Path, request: &Value) -> TestResult<(Value, u64)> {
    let before = walks(socket)?;
    let answer = ask(socket, request)?;
    Ok((answer, walks(socket)? - before))
}

#[test]
fn a_window_of_kept_days_walks_the_history_once() -> TestResult {
    let home = tempfile::tempdir()?;
    let config = home.path().join("lg.toml");
    std::fs::write(&config, CONFIG)?;
    let socket = home.path().join("lg.sock");
    let _daemon = Running(
        Command::new(env!("CARGO_BIN_EXE_lg"))
            .arg("--socket")
            .arg(&socket)
            .args(["serve", "--model", "offline", "--config"])
            .arg(&config)
            .arg("--db")
            .arg(home.path().join("lg.db"))
            .env("HOME", home.path())
            .env("LG_LOG", "warn")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn()?,
    );
    let deadline = Instant::now() + Duration::from_secs(30);
    while UnixStream::connect(&socket).is_err() {
        if Instant::now() > deadline {
            return Err("lg serve did not start".into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let said = Command::new(env!("CARGO_BIN_EXE_lg"))
        .arg("--socket")
        .arg(&socket)
        .args(["chat", "good morning"])
        .env("HOME", home.path())
        .stdin(Stdio::null())
        .output()?;
    assert!(said.status.success(), "{said:?}");

    let (rhythm, walked) = counted(&socket, &json!({"kind": "rhythm"}))?;
    assert_eq!(rhythm["rhythm"]["turns"], 1, "{rhythm}");
    assert_eq!(rhythm.get("partial"), None, "{rhythm}");
    assert_eq!(walked, 1, "the rhythm of 28 days");
    let (wait, walked) = counted(&socket, &json!({"kind": "brief_wait"}))?;
    assert_eq!(wait["kind"], "brief_wait", "{wait}");
    assert_eq!(wait.get("partial"), None, "{wait}");
    assert_eq!(walked, 1, "the brief wait of 28 days");

    // The window of 90 days is longer than the 30 kept days, and no op is
    // older than it. So the answer still says that turns may be gone.
    for kind in ["rhythm", "brief_wait"] {
        let (long, _) = counted(&socket, &json!({"kind": kind, "days": 90}))?;
        assert_eq!(long["partial"], true, "{long}");
    }
    Ok(())
}
