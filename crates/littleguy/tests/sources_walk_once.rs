//! The Sources read walks the window of the fetch log once, with no sort
//! (ADR `sql-profiling`).
//!
//! It once ran four statements over the same rows: the pages of each host,
//! the totals, the reasons, and the hosts with the most thin pages, which it
//! did not use.
//!
//! The test counts through the socket of a real `lg serve`, so the counts
//! are those of the page.

// The test writes each request on the Unix socket itself.
#![cfg(unix)]
#![cfg(feature = "sources")]

use std::error::Error;
use std::io::{BufRead as _, BufReader, Write as _};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use littleguy_stores::SqliteStores;
use littleguy_stores::fetch_log::Fetch;
use serde_json::{Value, json};

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

/// The pages of the test, one each minute up to now.
const PAGES: i64 = 300;

/// The end of a statement that walks a window of the fetch log.
const WALK: &str = "FROM fetch_log WHERE at_ms >= ?1";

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

/// The walks of the fetch log so far, and the sorts of them.
fn walks(socket: &Path) -> TestResult<(u64, u64)> {
    let answer = ask(socket, &json!({"kind": "sql_profile"}))?;
    let read = answer["profile"]["statements"]
        .as_array()
        .ok_or("no profile")?
        .iter()
        .filter(|stat| stat["sql"].as_str().is_some_and(|sql| sql.contains(WALK)))
        .fold((0, 0), |(runs, sorts), stat| {
            let count = |value: &Value| value.as_u64().unwrap_or_default();
            (
                runs + count(&stat["runs"]),
                sorts + count(&stat["counters"]["sorts"]),
            )
        });
    Ok(read)
}

/// Fills the fetch log of `home`: one page in ten came back thin.
fn fill(home: &Path) -> TestResult {
    let stores = SqliteStores::open(home.join("memory.db"))?;
    let now = i64::try_from(SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis())?;
    for n in 0..PAGES {
        stores.record_fetch(&Fetch {
            at_ms: now - (PAGES - n) * 60_000,
            host: format!("host-{}.example", n % 7),
            thin: (n % 10 == 0).then(|| String::from("js_notice")),
        })?;
    }
    Ok(())
}

#[test]
fn the_sources_walk_the_window_once() -> TestResult {
    let home = tempfile::tempdir()?;
    let config = home.path().join("lg.toml");
    std::fs::write(
        &config,
        "owner = \"tester\"\n[ui]\nbind = \"127.0.0.1:0\"\n[memory]\nenabled = true\n",
    )?;
    fill(home.path())?;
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
    let before = walks(&socket)?;
    let answer = ask(&socket, &json!({"kind": "sources"}))?;
    let after = walks(&socket)?;
    let sources = &answer["sources"];
    assert_eq!(sources["pages"], PAGES, "{answer}");
    assert_eq!(sources["reasons"], json!([["js_notice", 30]]), "{answer}");
    assert_eq!(sources["hosts"].as_array().map(Vec::len), Some(7));
    assert_eq!((after.0 - before.0, after.1 - before.1), (1, 0));
    Ok(())
}
