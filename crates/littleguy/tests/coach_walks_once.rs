//! The coach reads the last messages of the owner in one walk of the
//! history (ADR `sql-profiling`).
//!
//! The owner writes on the web, in the CLI and in zerg, and the messages
//! of each place have their own key prefix. A walk for each prefix never
//! stops early for a prefix that the owner does not use, so it reads the
//! whole history and finds nothing.
//!
//! The test counts through the socket of a real `lg serve`, so the counts
//! are those of the request.

// The test writes each request on the Unix socket itself.
#![cfg(unix)]
#![cfg(feature = "coach")]

use std::error::Error;
use std::io::{BufRead as _, BufReader, Write as _};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

/// The coach asks the model of the refine loop.
const CONFIG: &str = "owner = \"tester\"\n[ui]\nbind = \"127.0.0.1:0\"\n\
                      [refine]\n\n[skills.evals]\non = false\n";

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

#[test]
fn the_last_messages_take_one_walk_of_the_history() -> TestResult {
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
    // The key of a message says where it comes from. One of a chat service
    // is not the message of the owner here.
    for (key, text) in [
        ("cli-1", "Make it shorter."),
        ("zerg-2", "Too long again."),
        ("slack:3", "hello"),
        ("cli-4", "Shorter, please."),
    ] {
        let chat = json!({"kind": "chat", "message_id": key, "text": text});
        let answer = ask(&socket, &chat)?;
        assert_eq!(answer["kind"], "reply", "{answer}");
    }

    let before = walks(&socket)?;
    let answer = ask(
        &socket,
        &json!({"kind": "coach_repeats", "text": "Be kind."}),
    )?;
    let walked = walks(&socket)? - before;
    assert_eq!(answer["read"], 3, "{answer}");
    assert_eq!(walked, 1, "one walk finds the messages of each prefix");
    Ok(())
}
