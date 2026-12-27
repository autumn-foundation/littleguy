//! A look at one side thread reads one row, not the list (ADR
//! `sql-profiling`).
//!
//! The page of a thread whose turn works asks each 2 seconds whether the
//! turn ended. It once read every thread for that, so the work grew with
//! the threads that the owner ever opened.
//!
//! The test gets the pages of a real `lg serve` over HTTP, and counts the
//! statements through its socket.

// The test writes each request on the Unix socket itself.
#![cfg(unix)]
#![cfg(all(feature = "subthreads", feature = "web"))]

use std::error::Error;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

/// The threads of the test.
const THREADS: u32 = 12;

/// The end of the statement that lists every thread.
const LISTING: &str = "FROM subthreads ORDER BY active_ms DESC, id DESC";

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

/// The answer to `GET path`. HTTP/1.0 gives it whole, with no chunks.
fn get(address: &str, path: &str, cookie: &str) -> TestResult<String> {
    let mut stream = TcpStream::connect(address)?;
    write!(
        stream,
        "GET {path} HTTP/1.0\r\nHost: {address}\r\nCookie: {cookie}\r\n\r\n"
    )?;
    let mut answer = String::new();
    stream.read_to_string(&mut answer)?;
    Ok(answer)
}

/// The address of the pages, and the cookie of a session of the owner.
fn sign_in(socket: &Path) -> TestResult<(String, String)> {
    let answer = ask(socket, &json!({"kind": "ui_link"}))?;
    let link = answer["link"].as_str().ok_or("no sign-in link")?;
    let rest = link.strip_prefix("http://").ok_or("not http")?;
    let (address, path) = rest.split_at(rest.find('/').ok_or("no path")?);
    let head = get(address, path, "")?;
    let cookie = head
        .lines()
        .filter_map(|line| line.split_once(':'))
        .filter(|(name, _)| name.eq_ignore_ascii_case("set-cookie"))
        .filter_map(|(_, value)| value.split(';').next())
        .map(str::trim)
        .collect::<Vec<_>>()
        .join("; ");
    Ok((address.to_owned(), cookie))
}

/// How often the daemon listed every thread so far.
fn listings(socket: &Path) -> TestResult<u64> {
    let answer = ask(socket, &json!({"kind": "sql_profile"}))?;
    Ok(answer["profile"]["statements"]
        .as_array()
        .ok_or("no profile")?
        .iter()
        .filter(|stat| {
            stat["sql"]
                .as_str()
                .is_some_and(|sql| sql.ends_with(LISTING))
        })
        .filter_map(|stat| stat["runs"].as_u64())
        .sum())
}

#[test]
fn a_look_at_one_thread_lists_no_other() -> TestResult {
    let home = tempfile::tempdir()?;
    let file = home.path().join("lg.toml");
    // A sign-in link names the port of the config, so the port is free now
    // and not 0.
    let bind = TcpListener::bind("127.0.0.1:0")?.local_addr()?;
    std::fs::write(
        &file,
        format!("owner = \"tester\"\n[ui]\nbind = \"{bind}\"\n"),
    )?;
    let socket = home.path().join("lg.sock");
    let _daemon = Running(
        Command::new(env!("CARGO_BIN_EXE_lg"))
            .arg("--socket")
            .arg(&socket)
            .args(["serve", "--model", "offline", "--config"])
            .arg(&file)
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
    let (address, cookie) = sign_in(&socket)?;
    for n in 1..=THREADS {
        let open = json!({"kind": "subthread_open", "key": format!("k-{n}")});
        let answer = ask(&socket, &open)?;
        assert_eq!(answer["kind"], "subthread", "{answer}");
    }
    let view = |path: &str, status: &str| -> TestResult<u64> {
        let before = listings(&socket)?;
        let answer = get(&address, path, &cookie)?;
        let head = answer.lines().next().unwrap_or_default();
        assert!(head.contains(status), "{path}: {head}");
        Ok(listings(&socket)? - before)
    };
    assert_eq!(view("/threads", "200")?, 1, "the list lists them");
    assert_eq!(view("/threads/3/ended?before=0&key=", "200")?, 0, "a look");
    assert_eq!(view("/threads/99", "404")?, 0, "a thread that is not there");
    // The list beside the chat and the approvals of the threads.
    assert_eq!(view("/threads/3", "200")?, 2, "the page");
    Ok(())
}
