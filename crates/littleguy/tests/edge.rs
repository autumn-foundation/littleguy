//! The edge of `lg serve`: what a caller with no token reaches.
//!
//! The tests of `web` build their own app, so they do not see a guard that
//! the binary leaves out. This test runs the real binary with `[hooks]` and
//! sends raw requests to its socket (ADR 0015).

use std::error::Error;
use std::io::{Read as _, Write as _};
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

/// A sentinel, never a real token.
const TOKEN: &str = "sentinel-0123456789abcdef-sentinel";

/// The longest wait for the server to start or to answer.
const WAIT: Duration = Duration::from_secs(60);

/// A running `lg serve`, killed when the test ends.
struct Running {
    child: Child,
    port: u16,
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Starts `lg serve` with its hooks on `ip` and waits until they serve. The
/// model is the offline one. Port 0 picks a free port, and the log names it.
fn serve(dir: &Path, ip: &str) -> TestResult<Running> {
    serve_as(Command::new(env!("CARGO_BIN_EXE_lg")), dir, ip)
}

/// [`serve`], with `command` as the command that runs `lg`.
fn serve_as(mut command: Command, dir: &Path, ip: &str) -> TestResult<Running> {
    let config = dir.join("lg.toml");
    std::fs::write(
        &config,
        format!(
            "owner = \"mark\"\n[memory]\nbackend = \"sqlite\"\n[hooks]\nbind = \"{ip}:0\"\n\
             owner_token_env = \"LG_OWNER_TOKEN\"\n"
        ),
    )?;
    let log = dir.join("log");
    let child = command
        .arg("--socket")
        .arg(dir.join("lg.sock"))
        .args(["serve", "--model", "offline", "--config"])
        .arg(&config)
        .arg("--db")
        .arg(dir.join("lg.db"))
        .env("LG_LOG", "info")
        .env("NO_COLOR", "1")
        .env("LG_HOOK_TOKEN", TOKEN)
        .env("LG_OWNER_TOKEN", TOKEN.to_uppercase())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(std::fs::File::create(&log)?)
        .spawn()?;
    let mut running = Running { child, port: 0 };
    let start = Instant::now();
    while start.elapsed() < WAIT {
        if let Some(status) = running.child.try_wait()? {
            return Err(format!("the server ended with {status}").into());
        }
        let text = std::fs::read_to_string(&log)?;
        let bound = text
            .split_once("bound=")
            .and_then(|(_, rest)| rest.split_once('\n'));
        if let Some((addr, _)) = bound {
            running.port = addr.trim().parse::<SocketAddr>()?.port();
            // A hook answers 503 until the daemon serves.
            let bearer = format!("Authorization: Bearer {TOKEN}\r\n");
            if status(&running, "POST", "/hooks/tick", &bearer)? == 200 {
                return Ok(running);
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Err("the hooks did not serve in time".into())
}

/// The status of `method target`, sent with the extra header lines `headers`.
/// The target goes out as it is, so no client cleans it first.
fn status(server: &Running, method: &str, target: &str, headers: &str) -> TestResult<u16> {
    let mut stream = TcpStream::connect(("127.0.0.1", server.port))?;
    stream.set_read_timeout(Some(WAIT))?;
    write!(
        stream,
        "{method} {target} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\
         Content-Length: 0\r\n{headers}\r\n",
        server.port
    )?;
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer)?;
    let answer = String::from_utf8_lossy(&answer);
    let code = answer.split(' ').nth(1).ok_or("no status line")?;
    Ok(code.parse()?)
}

/// The hook with no token, and with a wrong one.
fn hook_refuses_a_stranger(server: &Running) -> TestResult {
    let other = format!("Authorization: Bearer {}\r\n", TOKEN.to_uppercase());
    for headers in ["", other.as_str()] {
        assert_eq!(status(server, "POST", "/hooks/tick", headers)?, 401);
    }
    Ok(())
}

#[test]
fn the_real_public_bind_gives_a_stranger_only_the_probes() -> TestResult {
    let dir = tempfile::tempdir()?;
    let server = serve(dir.path(), "0.0.0.0")?;
    hook_refuses_a_stranger(&server)?;
    for probe in ["/health", "/live", "/ready", "/startup"] {
        assert_eq!(status(&server, "GET", probe, "")?, 200, "{probe}");
    }
    for target in [
        "/",
        "/login",
        "/approvals",
        "/_autumn/csrf",
        "/actuator",
        "/actuator/health",
        "/actuator/metrics",
        "/actuator/prometheus",
        "//actuator/metrics",
        "/hooks/../actuator/metrics",
        "/hooks/%2e%2e/actuator/metrics",
        "/health/../actuator/metrics",
        "http://lg.test/actuator/metrics",
    ] {
        assert_eq!(status(&server, "GET", target, "")?, 404, "{target}");
    }
    Ok(())
}

#[test]
fn the_real_loopback_bind_shows_no_telemetry() -> TestResult {
    let dir = tempfile::tempdir()?;
    let server = serve(dir.path(), "127.0.0.1")?;
    hook_refuses_a_stranger(&server)?;
    for target in [
        "/actuator",
        "/actuator/metrics",
        "/%61ctuator/metrics",
        "//Actuator/metrics",
    ] {
        assert_eq!(status(&server, "GET", target, "")?, 404, "{target}");
    }
    Ok(())
}

/// How long a stranger can hold a connection with a request that never
/// ends. The server gives a head 10 s, and the rest is for a slow machine.
const HELD: Duration = Duration::from_secs(25);

/// What the server sends to a caller who sends `part` of a request and then
/// nothing. An error says that the server still waits after [`HELD`].
fn after_part(server: &Running, part: &str) -> TestResult<String> {
    let mut stream = TcpStream::connect(("127.0.0.1", server.port))?;
    stream.set_read_timeout(Some(HELD))?;
    stream.write_all(part.as_bytes())?;
    let mut answer = Vec::new();
    match stream.read_to_end(&mut answer) {
        Err(error) if error.kind() != std::io::ErrorKind::ConnectionReset => {
            Err(format!("the server holds the connection: {error}").into())
        }
        _ => Ok(String::from_utf8_lossy(&answer).into_owned()),
    }
}

/// A caller with no token sends a part of a head and stops.
#[test]
fn a_stranger_with_half_a_head_loses_the_connection() -> TestResult {
    let dir = tempfile::tempdir()?;
    let server = serve(dir.path(), "0.0.0.0")?;
    let answer = after_part(&server, "POST /hooks/tick HTTP/1.1\r\nHost: lg.test\r\n")?;
    assert!(!answer.contains(" 200 "), "{answer}");
    Ok(())
}

/// A caller with no token names a body of 32 MB, the most that the app
/// takes, and stops before its end. The hook says no with none of it.
#[test]
fn a_stranger_with_half_a_body_is_refused_before_the_body() -> TestResult {
    let dir = tempfile::tempdir()?;
    let server = serve(dir.path(), "0.0.0.0")?;
    // This host has no slot in zerg, so it serves no handoff.
    for (path, status) in [
        ("/hooks/owner", 401),
        ("/hooks/wake", 401),
        ("/hooks/handoff", 404),
        ("/hooks/tick", 401),
        // autumn-web looks for its own tokens in the body of a form.
        ("/health", 405),
        ("/nothing", 404),
    ] {
        let part = format!(
            "POST {path} HTTP/1.1\r\nHost: lg.test\r\nConnection: close\r\n\
             Content-Type: application/x-www-form-urlencoded\r\n\
             Content-Length: 33554432\r\n\r\n{{"
        );
        let answer = after_part(&server, &part).map_err(|error| format!("{path}: {error}"))?;
        let line = format!("HTTP/1.1 {status} ");
        assert!(answer.starts_with(&line), "{path}: {answer}");
    }
    Ok(())
}

/// The files that the daemon can hold open in the test below. A process of
/// Linux gets 1024 by default.
#[cfg(unix)]
const FILES: usize = 512;

/// Strangers hold more connections than the daemon has files. The owner
/// still reaches the daemon over its socket.
#[cfg(unix)]
#[test]
fn strangers_who_hold_connections_do_not_lock_out_the_owner() -> TestResult {
    let dir = tempfile::tempdir()?;
    let mut shell = Command::new("sh");
    shell
        .arg("-c")
        .arg(format!("ulimit -n {FILES} && exec \"$0\" \"$@\""))
        .arg(env!("CARGO_BIN_EXE_lg"));
    let server = serve_as(shell, dir.path(), "0.0.0.0")?;
    let mut strangers = Vec::new();
    for _ in 0..FILES + 50 {
        let mut stream = TcpStream::connect(("127.0.0.1", server.port))?;
        stream.write_all(b"POST /hooks/tick HTTP/1.1\r\n")?;
        strangers.push(stream);
    }
    // The server takes the connections in its own time.
    std::thread::sleep(Duration::from_secs(2));
    let mut owner = Command::new(env!("CARGO_BIN_EXE_lg"))
        .arg("--socket")
        .arg(dir.path().join("lg.sock"))
        .arg("approvals")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .spawn()?;
    let start = Instant::now();
    let answered = loop {
        if let Some(status) = owner.try_wait()? {
            break status.success();
        }
        // A free slot after the head limit is no answer to the owner.
        if start.elapsed() > Duration::from_secs(5) {
            owner.kill()?;
            owner.wait()?;
            break false;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    drop(strangers);
    assert!(answered, "the daemon did not answer its owner");
    Ok(())
}
