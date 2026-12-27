//! The edge of `lg-brain`: what a caller with no token reaches.
//!
//! The Sprite of the Elder Brain has a public address, and the warehouse
//! holds the memory of each assistant of the owner. So the test runs the
//! real binary and sends raw requests to its socket. A test of the routes
//! alone does not see a guard that the binary leaves out.

use std::error::Error;
use std::io::{Read as _, Write as _};
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use littleguy_brain::web::{MIN_TOKEN_BYTES, TOKEN_HEADER, routes};

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

/// A sentinel, never a real token.
const TOKEN: &str = "sentinel-0123456789abcdef-sentinel";

/// The longest wait for the server to start, to stop or to answer.
const WAIT: Duration = Duration::from_secs(30);

/// A running `lg-brain serve`, killed when the test ends.
struct Running {
    child: Child,
    addr: SocketAddr,
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// `lg-brain serve` with its data in `dir`. Port 0 picks a free port.
fn command(dir: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_lg-brain"));
    command
        .args(["serve", "--listen", "127.0.0.1:0", "--data-dir"])
        .arg(dir.join("data"))
        .env_remove("LG_BRAIN_TOKEN")
        .env("LG_LOG", "info")
        .env("NO_COLOR", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null());
    command
}

/// Starts the server and reads its address from its log.
fn serve(dir: &Path) -> TestResult<Running> {
    let log = dir.join("log");
    let child = command(dir)
        .env("LG_BRAIN_TOKEN", TOKEN)
        .stderr(std::fs::File::create(&log)?)
        .spawn()?;
    let mut running = Running {
        child,
        addr: SocketAddr::from(([127, 0, 0, 1], 0)),
    };
    let start = Instant::now();
    while start.elapsed() < WAIT {
        let text = std::fs::read_to_string(&log)?;
        let bound = text
            .split_once("bound=")
            .and_then(|(_, rest)| rest.split_once('\n'));
        if let Some((addr, _)) = bound {
            running.addr = addr.trim().parse()?;
            return Ok(running);
        }
        if let Some(status) = running.child.try_wait()? {
            return Err(format!("the server ended with {status}").into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Err("the server did not listen in time".into())
}

/// The status of `method target`, sent with the extra header lines `headers`.
/// The target goes out as it is, so no client cleans it first.
fn status(addr: SocketAddr, method: &str, target: &str, headers: &str) -> TestResult<u16> {
    let mut stream = TcpStream::connect(addr)?;
    stream.set_read_timeout(Some(WAIT))?;
    write!(
        stream,
        "{method} {target} HTTP/1.1\r\nHost: brain.test\r\nConnection: close\r\n\
         Content-Length: 0\r\n{headers}\r\n"
    )?;
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer)?;
    let answer = String::from_utf8_lossy(&answer);
    let code = answer.split(' ').nth(1).ok_or("no status line")?;
    Ok(code.parse()?)
}

#[test]
fn the_real_server_gives_a_caller_with_no_token_only_the_probe() -> TestResult {
    let dir = tempfile::tempdir()?;
    let server = serve(dir.path())?;
    let ask =
        |method: &str, target: &str, headers: &str| status(server.addr, method, target, headers);

    // The guard lets the owner of the token in, so a 401 below is its word.
    let known = format!("{TOKEN_HEADER}: {TOKEN}\r\n");
    assert_eq!(ask("GET", "/status", &known)?, 200);
    assert_eq!(ask("GET", "/health", "")?, 200);

    let other = format!("{TOKEN_HEADER}: {}\r\n", TOKEN.to_uppercase());
    let bearer = format!("Authorization: Bearer {TOKEN}\r\n");
    let strangers = ["", other.as_str(), bearer.as_str()];
    let routes = routes();
    assert!(!routes.is_empty());
    for route in &routes {
        for headers in strangers {
            let got = ask(route.method.as_str(), route.path, headers)?;
            assert_eq!(got, 401, "{} {}", route.method, route.path);
        }
    }
    // The paths of the framework, and the ways to dress a path as the probe.
    for target in [
        "/",
        "/live",
        "/ready",
        "/startup",
        "/actuator",
        "/actuator/env",
        "/actuator/health",
        "/actuator/metrics",
        "/actuator/prometheus",
        "/static/x",
        "/nothing",
        "/health/",
        "//health",
        "/health/../status",
        "/health%2f..%2fstatus",
        "/status?/health",
        "/status;/health",
        "http://brain.test/status",
    ] {
        for headers in strangers {
            assert_eq!(ask("GET", target, headers)?, 401, "GET {target}");
        }
    }
    // A header that renames the path for some servers does not do so here.
    assert_eq!(ask("GET", "/status", "X-Original-URL: /health\r\n")?, 401);
    Ok(())
}

#[test]
fn the_real_server_does_not_start_without_a_long_token() -> TestResult {
    let short = "x".repeat(MIN_TOKEN_BYTES - 1);
    for token in [None, Some(""), Some(short.as_str())] {
        let dir = tempfile::tempdir()?;
        let mut command = command(dir.path());
        if let Some(token) = token {
            command.env("LG_BRAIN_TOKEN", token);
        }
        let mut child = command.stderr(Stdio::null()).spawn()?;
        let start = Instant::now();
        let ended = loop {
            if let Some(status) = child.try_wait()? {
                break Some(status);
            }
            if start.elapsed() > WAIT {
                break None;
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        if ended.is_none() {
            child.kill()?;
            child.wait()?;
        }
        let bytes = token.map(str::len);
        assert!(
            ended.is_some_and(|s| !s.success()),
            "a token of {bytes:?} bytes"
        );
        assert!(!dir.path().join("data").exists(), "it opened the warehouse");
    }
    Ok(())
}

/// A caller with no token sends a part of a head and stops. The server ends
/// the connection, so strangers cannot use up its files (ADR 0015).
#[test]
fn a_stranger_with_half_a_head_loses_the_connection() -> TestResult {
    let dir = tempfile::tempdir()?;
    let server = serve(dir.path())?;
    let mut stream = TcpStream::connect(server.addr)?;
    // The server gives a head 10 s. The rest is for a slow machine.
    stream.set_read_timeout(Some(Duration::from_secs(25)))?;
    stream.write_all(b"POST /query HTTP/1.1\r\nHost: brain.test\r\n")?;
    let mut answer = Vec::new();
    match stream.read_to_end(&mut answer) {
        Err(error) if error.kind() != std::io::ErrorKind::ConnectionReset => {
            Err(format!("the server holds the connection: {error}").into())
        }
        _ => Ok(()),
    }
}
