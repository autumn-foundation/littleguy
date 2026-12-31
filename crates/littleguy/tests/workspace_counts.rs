//! A view of a workspace tab reads the listing of that tab alone (ADR
//! `sql-profiling`).
//!
//! The tabs show how much waits on each one. The page once read the whole
//! listing of the goals, the skills, the patches and the scripts for those
//! four numbers, on each tab.
//!
//! The test gets the pages of a real `lg serve` over HTTP, and counts the
//! statements through its socket.

// The test writes each request on the Unix socket itself.
#![cfg(unix)]
#![cfg(all(feature = "skills", feature = "plans", feature = "notes"))]

use std::error::Error;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

const TOKEN: &str = "workspace-test-0123456789abcdef-test";

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

/// The skills reach the assistant through `[refine]`, so the config has it.
/// A sign-in link names the port of the config, so the port is free now and
/// not 0.
fn config() -> TestResult<String> {
    let bind = TcpListener::bind("127.0.0.1:0")?.local_addr()?;
    Ok(format!(
        "owner = \"tester\"\n[hooks]\nbind = \"{bind}\"\n[refine]\n[skills.evals]\non = false\n"
    ))
}

/// The most statements on the stores for a tab that lists little: the
/// counts, the listing of the tab and the unread count.
const FEW: u64 = 16;

/// The views of a tab that [`quietest`] takes.
const VIEWS: usize = 5;

/// The fewest runs of [`VIEWS`] views, each count on its own.
///
/// The clock of the daemon turns each second and shares the counts of the
/// profile. A turn during one view adds its statements to that view. It never
/// takes one away, and a statement of the page itself is in every view.
fn quietest(mut view: impl FnMut() -> TestResult<(u64, u64)>) -> TestResult<(u64, u64)> {
    let mut fewest = view()?;
    for _ in 1..VIEWS {
        let (all, listing) = view()?;
        fewest = (fewest.0.min(all), fewest.1.min(listing));
    }
    Ok(fewest)
}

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

/// The runs of the statements on the stores so far, and those of them that
/// read a table that only the skills listing reads.
fn runs(socket: &Path) -> TestResult<(u64, u64)> {
    let answer = ask(socket, &json!({"kind": "sql_profile"}))?;
    let statements = answer["profile"]["statements"]
        .as_array()
        .ok_or("no profile")?
        .clone();
    let sum = |keep: &dyn Fn(&str) -> bool| {
        statements
            .iter()
            .filter(|stat| stat["db"] == "stores")
            .filter(|stat| stat["sql"].as_str().is_some_and(keep))
            .filter_map(|stat| stat["runs"].as_u64())
            .sum::<u64>()
    };
    Ok((sum(&|_| true), sum(&|sql| sql.contains("skill_evals_meta"))))
}

#[test]
fn a_clock_turn_during_one_view_does_not_count() -> TestResult {
    let mut views = [(22, 1), (10, 0), (10, 0), (24, 1), (11, 0)].into_iter();
    let fewest = quietest(|| views.next().ok_or_else(|| "no view".into()))?;
    assert_eq!(fewest, (10, 0));
    // A listing that the page itself reads is in every view.
    assert_eq!(quietest(|| Ok((22, 1)))?, (22, 1));
    Ok(())
}

#[test]
fn a_tab_reads_no_listing_of_another_tab() -> TestResult {
    let home = tempfile::tempdir()?;
    let file = home.path().join("lg.toml");
    std::fs::write(&file, config()?)?;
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
            .env("LG_HOOK_TOKEN", TOKEN)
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
    // The socket can answer before the first maintenance tick. Run one
    // through the same daemon loop before sampling the global SQL counts.
    let mut stream = TcpStream::connect(&address)?;
    write!(
        stream,
        "POST /hooks/tick HTTP/1.0\r\nHost: {address}\r\nAuthorization: Bearer {TOKEN}\r\nContent-Length: 0\r\n\r\n"
    )?;
    let mut answer = String::new();
    stream.read_to_string(&mut answer)?;
    assert!(answer.ends_with("\r\n\r\nticked\n"), "{answer}");
    let view = |tab: &str| -> TestResult<(u64, u64)> {
        let before = runs(&socket)?;
        let page = get(&address, &format!("/workspace?tab={tab}"), &cookie)?;
        assert!(page.contains("aria-label=\"Workspace\""), "{tab}: {page}");
        let after = runs(&socket)?;
        Ok((after.0 - before.0, after.1 - before.1))
    };
    for tab in ["files", "notes", "goals", "ideas"] {
        let (all, listing) = quietest(|| view(tab))?;
        assert_eq!(listing, 0, "the {tab} tab read the skills listing");
        assert!(all <= FEW, "the {tab} tab ran {all} statements");
    }
    // The skills tab reads its own listing, once.
    let (_, listing) = quietest(|| view("skills"))?;
    assert_eq!(listing, 1, "the skills tab");
    Ok(())
}
