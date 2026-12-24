//! The restart proof, with real processes.
//!
//! `lg serve` runs as a child process. `lg chat` talks to it. The test kills
//! the daemon with SIGKILL, starts a new one on the same database, and counts
//! the offline model calls across both lives. Two more tests sign in to the
//! web pages, and stop the daemon with SIGTERM.

use std::collections::BTreeSet;
use std::error::Error;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

const LG: &str = env!("CARGO_BIN_EXE_lg");

struct Paths {
    _dir: tempfile::TempDir,
    db: PathBuf,
    socket: PathBuf,
    calls: PathBuf,
    config: PathBuf,
    port: u16,
}

/// A port that was free a moment ago, and that no other test of this
/// process got. Tests run in parallel, so each daemon needs its own port.
///
/// The probe frees its port at once, so the kernel can hand the same port
/// to a second probe before the first daemon binds it. Then one daemon
/// fails to bind, and its test talks to the daemon of another test. So
/// each port goes out once per process.
fn free_port() -> TestResult<u16> {
    static ISSUED: Mutex<BTreeSet<u16>> = Mutex::new(BTreeSet::new());
    for _ in 0..100 {
        let port = TcpListener::bind("127.0.0.1:0")?.local_addr()?.port();
        let mut issued = ISSUED
            .lock()
            .map_err(|_| "a test panicked while it held a port")?;
        if issued.insert(port) {
            return Ok(port);
        }
    }
    Err("no port that this process has not issued".into())
}

fn paths() -> TestResult<Paths> {
    let dir = tempfile::tempdir()?;
    let config = dir.path().join("lg.toml");
    let port = free_port()?;
    std::fs::write(
        &config,
        format!("owner = \"tester\"\n[ui]\nbind = \"127.0.0.1:{port}\"\n"),
    )?;
    Ok(Paths {
        db: dir.path().join("lg.db"),
        socket: dir.path().join("lg.sock"),
        calls: dir.path().join("calls.log"),
        config,
        port,
        _dir: dir,
    })
}

fn serve_command(paths: &Paths, socket: &Path) -> Command {
    let mut command = Command::new(LG);
    command
        .arg("--socket")
        .arg(socket)
        .arg("serve")
        .arg("--config")
        .arg(&paths.config)
        .arg("--db")
        .arg(&paths.db)
        .env("LG_OFFLINE_CALL_LOG", &paths.calls)
        .env("LG_LOG", "warn");
    command
}

/// A running `lg serve`. It is killed when the test ends, also when an
/// assertion fails, so a failed test leaves no daemon on its port and no
/// daemon that outlives its folder.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        // The daemon may be gone already; then there is nothing to stop.
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl std::ops::Deref for Running {
    type Target = Child;

    fn deref(&self) -> &Child {
        &self.0
    }
}

impl std::ops::DerefMut for Running {
    fn deref_mut(&mut self) -> &mut Child {
        &mut self.0
    }
}

/// Whether a daemon answers on `socket`.
#[cfg(unix)]
fn answers(socket: &Path) -> bool {
    std::os::unix::net::UnixStream::connect(socket).is_ok()
}

/// Whether a daemon answers on `socket`. Windows has a named pipe there,
/// whose name `lg` knows. So `lg` itself asks.
#[cfg(windows)]
fn answers(socket: &Path) -> bool {
    Command::new(LG)
        .arg("--socket")
        .arg(socket)
        .arg("pairs")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// Waits until the daemon answers on `socket`.
fn wait_for(socket: &Path) -> TestResult {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !answers(socket) {
        if Instant::now() > deadline {
            return Err("lg serve did not start".into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}

/// Starts `lg serve` and waits until its socket answers.
fn serve(paths: &Paths) -> TestResult<Running> {
    let child = Running(
        serve_command(paths, &paths.socket)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()?,
    );
    wait_for(&paths.socket)?;
    Ok(child)
}

fn chat(socket: &Path, id: &str, text: &str) -> TestResult<Output> {
    Ok(Command::new(LG)
        .arg("--socket")
        .arg(socket)
        .args(["chat", "--message-id", id, text])
        .env("LG_LOG", "warn")
        .output()?)
}

/// The trimmed stdout of a successful `lg chat`.
fn answer(output: &Output) -> TestResult<String> {
    if !output.status.success() {
        return Err(format!("lg chat failed: {output:?}").into());
    }
    Ok(String::from_utf8(output.stdout.clone())?.trim().to_owned())
}

fn calls(paths: &Paths) -> usize {
    std::fs::read_to_string(&paths.calls).map_or(0, |log| log.lines().count())
}

fn kill(mut child: Running) -> TestResult {
    // `Child::kill` sends SIGKILL: the daemon gets no chance to clean up.
    child.kill()?;
    child.wait()?;
    Ok(())
}

#[test]
fn chat_answers_and_a_killed_daemon_resumes_without_paying_twice() -> TestResult {
    let paths = paths()?;
    let first = serve(&paths)?;
    let hello = chat(&paths.socket, "m-1", "hello")?;
    assert_eq!(answer(&hello)?, "littleguy (offline): you said 'hello'");
    assert_eq!(calls(&paths), 1);
    kill(first)?;

    let second = serve(&paths)?;
    // The same id after the restart is a duplicate. Nothing runs again.
    let again = chat(&paths.socket, "m-1", "hello")?;
    assert_eq!(
        answer(&again)?,
        "(already delivered) littleguy (offline): you said 'hello'"
    );
    assert_eq!(calls(&paths), 1, "a recorded turn was paid again");

    let next = chat(&paths.socket, "m-2", "and again")?;
    assert_eq!(answer(&next)?, "littleguy (offline): you said 'and again'");
    assert_eq!(calls(&paths), 2);
    kill(second)
}

/// Issue 344: `lg chat | head` closes the pipe before `lg` prints. The
/// command ends as one that SIGPIPE stops does, with no panic text.
#[test]
fn a_reader_that_goes_ends_the_command_quietly() -> TestResult {
    let paths = paths()?;
    let daemon = serve(&paths)?;
    for words in [&["chat", "hello"][..], &["scripts"]] {
        let (reader, writer) = std::io::pipe()?;
        drop(reader);
        let output = Command::new(LG)
            .arg("--socket")
            .arg(&paths.socket)
            .args(words)
            .env("LG_LOG", "warn")
            .stdout(writer)
            .stderr(Stdio::piped())
            .spawn()?
            .wait_with_output()?;
        assert_eq!(String::from_utf8(output.stderr)?, "", "{words:?}");
        assert_eq!(output.status.code(), Some(141), "{words:?}");
    }
    kill(daemon)
}

/// The trimmed stdout of `lg history` with `args`.
#[cfg(feature = "history")]
fn history(socket: &Path, args: &[&str]) -> TestResult<String> {
    let output = Command::new(LG)
        .arg("--socket")
        .arg(socket)
        .arg("history")
        .args(args)
        .env("LG_LOG", "warn")
        .output()?;
    if !output.status.success() {
        return Err(format!("lg history failed: {output:?}").into());
    }
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

/// Issue #286: a message with `--message-id` is a turn of the history.
/// The list counts it, the find finds it and the view shows it.
#[cfg(feature = "history")]
#[test]
fn a_named_message_is_a_turn_of_the_history() -> TestResult {
    let paths = paths()?;
    let daemon = serve(&paths)?;
    let fresh = |text: &str| -> TestResult<Output> {
        Ok(Command::new(LG)
            .arg("--socket")
            .arg(&paths.socket)
            .args(["chat", text])
            .env("LG_LOG", "warn")
            .output()?)
    };
    answer(&fresh("alpha turn")?)?;
    answer(&chat(&paths.socket, "task-7", "quokka turn")?)?;
    answer(&fresh("omega turn")?)?;
    // A retry with the same id still delivers the message once.
    let again = answer(&chat(&paths.socket, "task-7", "quokka turn")?)?;
    assert!(again.starts_with("(already delivered)"), "{again}");

    let listed = history(&paths.socket, &[])?;
    assert!(listed.contains(" 3 turns: alpha turn"), "{listed}");
    let id = listed
        .lines()
        .find_map(|line| line.strip_prefix('#'))
        .and_then(|rest| rest.split_whitespace().next())
        .ok_or("no conversation id")?;
    let shown = history(&paths.socket, &[id])?;
    assert_eq!(shown.matches("quokka").count(), 2, "{shown}");
    #[cfg(feature = "history-find")]
    {
        let found = history(&paths.socket, &["--find", "quokka"])?;
        assert!(found.contains("[quokka]"), "{found}");
        assert!(found.contains(&format!("#{id}")), "{found}");
    }
    kill(daemon)
}

/// The client checks a named id before it connects (issue #286).
#[test]
fn chat_refuses_a_long_message_id_before_the_socket() -> TestResult {
    let paths = paths()?;
    let output = chat(&paths.socket, &"a".repeat(122), "hello")?;
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let text = String::from_utf8(output.stderr)?;
    assert!(
        text.contains("--message-id is longer than 121 bytes"),
        "{text}"
    );
    assert!(!text.contains("lg.sock"), "{text}");
    Ok(())
}

#[test]
fn chat_without_a_daemon_fails_and_names_the_socket() -> TestResult {
    let paths = paths()?;
    let output = chat(&paths.socket, "m-1", "hello")?;
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8(output.stderr)?;
    assert!(stderr.contains("lg.sock"), "{stderr}");
    Ok(())
}

#[test]
fn a_second_daemon_on_the_same_database_refuses_to_start() -> TestResult {
    let paths = paths()?;
    let first = serve(&paths)?;
    let other_socket = paths.socket.with_extension("other");
    let output = serve_command(&paths, &other_socket).output()?;
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8(output.stderr)?;
    assert!(stderr.contains("lock"), "{stderr}");
    kill(first)
}

#[test]
fn a_second_daemon_on_the_same_socket_leaves_the_first_one_its_socket() -> TestResult {
    let mine = paths()?;
    let first = serve(&mine)?;
    // Another database and another port, on the socket of the first.
    let other = paths()?;
    let output = serve_command(&other, &mine.socket).output()?;
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8(output.stderr)?;
    assert!(stderr.contains("already answers"), "{stderr}");
    // Windows has a pipe in place of the file.
    #[cfg(unix)]
    assert!(mine.socket.exists(), "the failed start removed the socket");
    let reply = chat(&mine.socket, "m-1", "hello")?;
    assert!(reply.status.success(), "the first daemon answers");
    kill(first)
}

/// One HTTP/1.1 GET to the pages, with `cookie`. Returns the head and the
/// body.
fn get(port: u16, path: &str, cookie: Option<&str>) -> TestResult<(String, String)> {
    let cookie = cookie
        .map(|c| format!("Cookie: {c}\r\n"))
        .unwrap_or_default();
    request(port, "GET", path, &cookie)
}

/// Sends one HTTP/1.1 request with the header lines `extra`, each ending
/// in CRLF. Returns the head and the body of the answer.
fn request(port: u16, method: &str, path: &str, extra: &str) -> TestResult<(String, String)> {
    send(port, method, path, extra, "")
}

/// Sends one request with `body`, and returns its head and its body.
fn send(
    port: u16,
    method: &str,
    path: &str,
    extra: &str,
    body: &str,
) -> TestResult<(String, String)> {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let mut stream = loop {
            match TcpStream::connect(("127.0.0.1", port)) {
                Ok(stream) => break stream,
                Err(_) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(error) => return Err(error.into()),
            }
        };
        write!(
            stream,
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )?;
        let mut text = String::new();
        // The startup barrier answers 503 and closes, maybe before it reads
        // the whole request. The kernel then resets the connection, so a
        // reset before the deadline means the same as the 503: go again.
        match stream.read_to_string(&mut text) {
            Ok(_) => {}
            Err(error)
                if error.kind() == std::io::ErrorKind::ConnectionReset
                    && Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
            Err(error) => return Err(error.into()),
        }
        let (head, answer) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
        // A cold start of autumn-web accepts at once, and answers 503 until
        // its startup hooks finish. The barrier refuses before any handler,
        // so the request can go again.
        // lg answers each hook with `lg is starting` until its daemons
        // serve, as during a move of the memory.
        let lg_starting = answer.starts_with(LG_STARTING) && head.starts_with("HTTP/1.1 503");
        if (answer == STARTING || lg_starting) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
            continue;
        }
        return Ok((head.to_owned(), answer.to_owned()));
    }
}

/// The body of the startup barrier of autumn-web.
const STARTING: &str = "Service is still starting up";

/// The start of the body of a hook before the daemons of lg serve.
const LG_STARTING: &str = "lg is starting";

/// The `name=value` of the `Set-Cookie` line of `name` in `head`.
fn cookie_of(head: &str, name: &str) -> Option<String> {
    head.lines()
        .filter_map(|line| line.strip_prefix("set-cookie: "))
        .filter_map(|value| value.split(';').next())
        .find(|pair| pair.starts_with(&format!("{name}=")))
        .map(str::to_owned)
}

#[test]
fn a_link_from_lg_ui_signs_a_browser_in() -> TestResult {
    let paths = paths()?;
    let daemon = serve(&paths)?;
    let (head, _) = get(paths.port, "/", None)?;
    assert!(head.starts_with("HTTP/1.1 401"), "{head}");
    let output = Command::new(LG)
        .arg("--socket")
        .arg(&paths.socket)
        .arg("ui")
        .env("LG_LOG", "warn")
        .output()?;
    let printed = answer(&output)?;
    let link = printed.lines().last().unwrap_or_default();
    let base = format!("http://127.0.0.1:{}", paths.port);
    let path = link
        .strip_prefix(&base)
        .ok_or("the link names another address")?;
    let (head, _) = get(paths.port, path, None)?;
    assert!(head.starts_with("HTTP/1.1 303"), "{head}");
    let session = cookie_of(&head, "lg.sid").ok_or("no session cookie")?;
    let (head, body) = get(paths.port, "/", Some(&session))?;
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    assert!(
        body.contains("id=\"composer\""),
        "the home page is the chat"
    );
    let (head, body) = get(paths.port, "/manage", Some(&session))?;
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    assert!(
        body.contains("Approvals"),
        "the manage page lists the approvals"
    );
    let (again, _) = get(paths.port, path, None)?;
    assert!(again.starts_with("HTTP/1.1 403"), "a link works once");
    kill(daemon)
}

/// Asks `daemon` to stop, as a service manager does.
#[cfg(unix)]
fn ask_to_stop(daemon: &Running, _paths: &Paths) -> TestResult {
    let status = Command::new("kill")
        .args(["-TERM", &daemon.id().to_string()])
        .status()?;
    assert!(status.success());
    Ok(())
}

/// Asks `daemon` to stop. Windows has no `SIGTERM`, so autumn-web waits for
/// a file there. The same clean stop follows Ctrl-C.
#[cfg(windows)]
fn ask_to_stop(_daemon: &Running, paths: &Paths) -> TestResult {
    std::fs::write(paths.db.with_file_name("stop"), "")?;
    Ok(())
}

#[test]
fn a_stop_request_stops_the_daemon_cleanly() -> TestResult {
    let paths = paths()?;
    let mut daemon = Running(
        serve_command(&paths, &paths.socket)
            .env(
                "AUTUMN_SHUTDOWN_SIGNAL_FILE",
                paths.db.with_file_name("stop"),
            )
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()?,
    );
    wait_for(&paths.socket)?;
    let hello = chat(&paths.socket, "m-1", "hello")?;
    assert_eq!(answer(&hello)?, "littleguy (offline): you said 'hello'");
    ask_to_stop(&daemon, &paths)?;
    let deadline = Instant::now() + Duration::from_secs(30);
    let code = loop {
        if let Some(code) = daemon.try_wait()? {
            break code;
        }
        if Instant::now() > deadline {
            daemon.kill()?;
            return Err("lg serve did not stop when asked".into());
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(code.success(), "{code:?}");
    assert!(!paths.socket.exists(), "a clean stop removes the socket");
    // The runtime closed, so a new daemon opens the database at once.
    let next = serve(&paths)?;
    let again = chat(&paths.socket, "m-1", "hello")?;
    assert_eq!(
        answer(&again)?,
        "(already delivered) littleguy (offline): you said 'hello'"
    );
    kill(next)
}

/// A hook token for the tests.
const HOOK_TOKEN: &str = "0123456789abcdef0123456789abcdef";

/// Paths whose config adds `[hooks]` on all addresses at a free port.
fn hooked_paths() -> TestResult<Paths> {
    let paths = paths()?;
    let config = std::fs::read_to_string(&paths.config)?;
    std::fs::write(
        &paths.config,
        format!("{config}[hooks]\nbind = \"0.0.0.0:{}\"\n", paths.port),
    )?;
    Ok(paths)
}

#[test]
fn a_public_hook_ticks_the_daemon_with_its_token() -> TestResult {
    let paths = hooked_paths()?;
    let child = Running(
        serve_command(&paths, &paths.socket)
            .env("LG_HOOK_TOKEN", HOOK_TOKEN)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()?,
    );
    let (head, _) = request(paths.port, "POST", "/hooks/tick", "")?;
    assert!(
        head.starts_with("HTTP/1.1 401"),
        "a hook needs its token: {head}"
    );
    let bearer = format!("Authorization: Bearer {HOOK_TOKEN}\r\n");
    let (head, body) = request(paths.port, "POST", "/hooks/tick", &bearer)?;
    assert!(head.starts_with("HTTP/1.1 200"), "the tick answers 200");
    assert!(body.contains("ticked"), "the tick says it ticked");
    let (head, _) = get(paths.port, "/", None)?;
    assert!(
        head.starts_with("HTTP/1.1 404"),
        "a public address serves no pages"
    );
    let output = Command::new(LG)
        .arg("--socket")
        .arg(&paths.socket)
        .arg("ui")
        .env("LG_LOG", "warn")
        .output()?;
    assert!(!output.status.success(), "lg ui refuses without the pages");
    kill(child)
}

#[test]
fn hooks_without_a_token_stop_the_daemon_at_start() -> TestResult {
    let paths = hooked_paths()?;
    let output = serve_command(&paths, &paths.socket)
        .env_remove("LG_HOOK_TOKEN")
        .stdin(Stdio::null())
        .output()?;
    assert!(!output.status.success(), "lg serve fails");
    let stderr = String::from_utf8(output.stderr)?;
    assert!(
        stderr.contains("LG_HOOK_TOKEN"),
        "the error names the variable"
    );
    assert!(!paths.db.exists(), "the database is not opened");
    Ok(())
}

/// A ring key of 32 bytes in base64. Tests only.
#[cfg(feature = "sealed-keys")]
const RING_KEY: &str = "BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc=";

/// Runs `lg keys <words>` on `paths` with `stdin` and the ring key.
#[cfg(feature = "sealed-keys")]
fn keys(paths: &Paths, words: &[&str], stdin: &str) -> TestResult<Output> {
    let mut child = Command::new(LG)
        .arg("keys")
        .arg("--db")
        .arg(&paths.db)
        .args(words)
        .env("LG_SAN_MATEO_KEY", RING_KEY)
        .env_remove("LG_SAN_MATEO_KEY_ID")
        .env_remove("LG_SAN_MATEO_KEY_RETIRED")
        .env("LG_LOG", "warn")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    child
        .stdin
        .take()
        .ok_or("no stdin")?
        .write_all(stdin.as_bytes())?;
    Ok(child.wait_with_output()?)
}

/// The owner seals the hook token, unsets it, and the daemon reads it
/// from the sealed file with one secret in its environment (ADR 0040).
#[cfg(feature = "sealed-keys")]
#[test]
fn a_sealed_hook_token_reaches_lg_serve() -> TestResult {
    let paths = hooked_paths()?;
    let sealed = keys(
        &paths,
        &["set", "LG_HOOK_TOKEN"],
        &format!("{HOOK_TOKEN}\n"),
    )?;
    assert!(sealed.status.success(), "{sealed:?}");
    let listed = keys(&paths, &["list"], "")?;
    assert_eq!(
        String::from_utf8(listed.stdout)?.trim(),
        "LG_HOOK_TOKEN\tk1"
    );
    let file = std::fs::read_to_string(paths.db.with_file_name("house-keys.json"))?;
    assert!(!file.contains(HOOK_TOKEN), "the file holds no plaintext");

    // Without the ring key, the sealed file stops the start.
    let refused = serve_command(&paths, &paths.socket)
        .env_remove("LG_HOOK_TOKEN")
        .env_remove("LG_SAN_MATEO_KEY")
        .stdin(Stdio::null())
        .output()?;
    assert!(!refused.status.success(), "lg serve fails");
    assert!(String::from_utf8(refused.stderr)?.contains("LG_SAN_MATEO_KEY"));
    assert!(!paths.db.exists(), "the database is not opened");

    let child = Running(
        serve_command(&paths, &paths.socket)
            .env_remove("LG_HOOK_TOKEN")
            .env("LG_SAN_MATEO_KEY", RING_KEY)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()?,
    );
    let bearer = format!("Authorization: Bearer {HOOK_TOKEN}\r\n");
    let (head, body) = request(paths.port, "POST", "/hooks/tick", &bearer)?;
    assert!(
        head.starts_with("HTTP/1.1 200"),
        "the sealed token opens: {head}"
    );
    assert!(body.contains("ticked"));
    // The start made the data key of the workspace.
    let listed = keys(&paths, &["list"], "")?;
    assert_eq!(
        String::from_utf8(listed.stdout)?.trim(),
        "LG_HOOK_TOKEN\tk1\nworkspace-key\tk1"
    );
    kill(child)
}

/// The signing secret of the Slack tests.
#[cfg(feature = "slack")]
const SLACK_SECRET: &str = "8f742231b10e8888abcd99yyyzzz85a5";

#[cfg(feature = "slack")]
#[test]
fn slack_over_the_events_api_answers_through_lg_serve() -> TestResult {
    let paths = hooked_paths()?;
    let child = Running(
        serve_command(&paths, &paths.socket)
            .arg("--slack-api")
            .arg("http://127.0.0.1:9/api")
            .env("LG_HOOK_TOKEN", HOOK_TOKEN)
            .env("SLACK_BOT_TOKEN", "xoxb-test")
            .env("SLACK_SIGNING_SECRET", SLACK_SECRET)
            .env_remove("SLACK_APP_TOKEN")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()?,
    );
    let body = r#"{"type":"url_verification","challenge":"c-42"}"#;
    let (head, _) = send(paths.port, "POST", "/hooks/slack/events", "", body)?;
    assert!(head.starts_with("HTTP/1.1 401"), "Slack signs each request");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs();
    let [(ts_name, ts), (sig_name, sig)] =
        autumn_plugin_slack::testing::signed_headers(SLACK_SECRET, now, body.as_bytes());
    let signed = format!("{ts_name}: {ts}\r\n{sig_name}: {sig}\r\n");
    let (head, answer) = send(paths.port, "POST", "/hooks/slack/events", &signed, body)?;
    assert!(
        head.starts_with("HTTP/1.1 200"),
        "a signed challenge answers 200"
    );
    assert!(answer.contains("c-42"), "the answer holds the challenge");
    kill(child)
}

#[cfg(feature = "slack")]
#[test]
fn two_slack_modes_stop_the_daemon_at_start() -> TestResult {
    let paths = hooked_paths()?;
    let output = serve_command(&paths, &paths.socket)
        .env("LG_HOOK_TOKEN", HOOK_TOKEN)
        .env("SLACK_BOT_TOKEN", "xoxb-test")
        .env("SLACK_APP_TOKEN", "xapp-test")
        .env("SLACK_SIGNING_SECRET", SLACK_SECRET)
        .stdin(Stdio::null())
        .output()?;
    assert!(!output.status.success(), "lg serve fails");
    let stderr = String::from_utf8(output.stderr)?;
    assert!(
        stderr.contains("not both"),
        "the error says to pick one mode"
    );
    assert!(!paths.db.exists(), "the database is not opened");
    Ok(())
}

#[test]
fn lg_serve_runs_on_the_config_in_its_environment() -> TestResult {
    let paths = paths()?;
    let text = std::fs::read_to_string(&paths.config)?;
    let data = paths.db.with_file_name("data");
    let start = |config: &str| {
        let mut command = Command::new(LG);
        command
            .arg("--socket")
            .arg(&paths.socket)
            .arg("serve")
            .arg("--db")
            .arg(&paths.db)
            .env_remove("LG_CONFIG")
            .env("LG_CONFIG_TOML", config)
            .env("XDG_DATA_HOME", &data)
            .env("LG_OFFLINE_CALL_LOG", &paths.calls)
            .env("LG_LOG", "warn")
            .stdin(Stdio::null());
        command
    };

    // A config that does not parse stops the start, and names the variable.
    let output = start("owner = [").output()?;
    assert!(!output.status.success(), "lg serve fails");
    assert!(String::from_utf8(output.stderr)?.contains("LG_CONFIG_TOML"));
    assert!(!paths.db.exists(), "the database is not opened");

    let child = Running(
        start(&text)
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()?,
    );
    wait_for(&paths.socket)?;
    let written = std::fs::read_to_string(paths.db.with_extension("env.toml"))?;
    assert_eq!(written, text, "the file beside the database holds the text");
    let (head, _) = get(paths.port, "/", None)?;
    assert!(
        !head.is_empty(),
        "the pages serve on the bind of the config text"
    );
    kill(child)
}

/// Issue 123: an `lg.toml` that names no owner starts with `$USER` as the
/// owner, and reloads. With no `$USER`, the start fails and gives the fix.
/// The start log names the owner.
#[test]
fn a_config_without_owner_serves_as_the_user() -> TestResult {
    let paths = paths()?;
    std::fs::write(
        &paths.config,
        format!(
            "system = \"hi\"\n[ui]\nbind = \"127.0.0.1:{}\"\n",
            paths.port
        ),
    )?;
    let user = if cfg!(windows) { "USERNAME" } else { "USER" };
    let mut failed = Running(
        serve_command(&paths, &paths.socket)
            .env_remove(user)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()?,
    );
    let deadline = Instant::now() + Duration::from_secs(30);
    let code = loop {
        if let Some(code) = failed.try_wait()? {
            break code;
        }
        if Instant::now() > deadline {
            return Err("lg serve started with no owner and no USER".into());
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(code.code(), Some(2));
    let mut stderr = String::new();
    if let Some(pipe) = failed.0.stderr.as_mut() {
        pipe.read_to_string(&mut stderr)?;
    }
    assert!(stderr.contains("there is no owner"), "{stderr}");
    assert!(!paths.db.exists(), "the database is not opened");

    let log = paths.db.with_file_name("serve.log");
    let child = Running(
        serve_command(&paths, &paths.socket)
            .env(user, "snag")
            .env("LG_LOG", "info")
            .env("NO_COLOR", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::from(std::fs::File::create(&log)?))
            .spawn()?,
    );
    wait_for(&paths.socket)?;
    let started = std::fs::read_to_string(&log)?;
    let line = started
        .lines()
        .find(|line| line.contains("lg serve starts for this owner"));
    assert!(line.is_some_and(|line| line.contains("snag")), "{started}");
    let hello = chat(&paths.socket, "m-1", "hello")?;
    assert_eq!(answer(&hello)?, "littleguy (offline): you said 'hello'");
    let reload = Command::new(LG)
        .arg("--socket")
        .arg(&paths.socket)
        .arg("reload")
        .env("LG_LOG", "warn")
        .output()?;
    assert!(reload.status.success(), "{reload:?}");
    kill(child)
}

/// An `lg` call with `text` in `LG_CONFIG_TOML`, on the socket `socket`.
/// Its data home is the folder `data` beside the database of `paths`.
fn text_lg(paths: &Paths, text: &str, socket: &Path) -> Command {
    let mut command = Command::new(LG);
    command
        .arg("--socket")
        .arg(socket)
        .env_remove("LG_CONFIG")
        .env_remove("LG_DB")
        .env_remove("LG_HOOK_TOKEN")
        .env("LG_CONFIG_TOML", text)
        .env("XDG_DATA_HOME", paths.db.with_file_name("data"))
        .env("LG_OFFLINE_CALL_LOG", &paths.calls)
        .env("LG_LOG", "warn")
        .stdin(Stdio::null());
    command
}

/// `lg serve` on `db` with `text` in `LG_CONFIG_TOML`.
fn text_serve(paths: &Paths, text: &str, db: &Path, socket: &Path) -> Command {
    let mut command = text_lg(paths, text, socket);
    command.arg("serve").arg("--db").arg(db);
    command
}

/// Starts [`text_serve`] and waits until its socket answers.
fn start_text_serve(paths: &Paths, text: &str, db: &Path, socket: &Path) -> TestResult<Running> {
    let child = Running(
        text_serve(paths, text, db, socket)
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()?,
    );
    wait_for(socket)?;
    Ok(child)
}

/// Only the daemon that holds the database writes the file of its
/// `LG_CONFIG_TOML` (issue #163). A failed start and `lg keys import` do
/// not change it, so the running daemon does not reload a config of
/// another process.
#[test]
fn a_failed_start_or_lg_keys_leaves_the_config_text_of_the_daemon() -> TestResult {
    let paths = paths()?;
    let ours = std::fs::read_to_string(&paths.config)?;
    let file = paths.db.with_extension("env.toml");
    // The path that each call wrote before issue #163.
    let shared = paths.db.with_file_name("data").join("littleguy");
    let untouched = || -> TestResult<bool> {
        Ok(std::fs::read_to_string(&file)? == ours && !shared.join("lg.env.toml").exists())
    };
    let _child = start_text_serve(&paths, &ours, &paths.db, &paths.socket)?;
    assert!(
        untouched()?,
        "the daemon writes its text beside its database"
    );

    // 1. A second start on the same database fails on the lock.
    // Put the top-level key before the `[ui]` table of `ours`.
    let theirs = format!("window = 9\n{ours}");
    let other_socket = paths.db.with_file_name("other.sock");
    let output = text_serve(&paths, &theirs, &paths.db, &other_socket).output()?;
    assert!(!output.status.success(), "the second start fails");
    assert!(
        String::from_utf8(output.stderr)?.contains("holds the lock"),
        "the second start fails on the lock"
    );
    assert!(untouched()?, "a failed start writes no file");

    // 2. A start that the features check refuses.
    #[cfg(not(feature = "durability"))]
    {
        let refused = format!("{ours}[durability.replica]\npath = \"/tmp/replica\"\n");
        let output = text_serve(&paths, &refused, &paths.db, &other_socket).output()?;
        assert!(
            !output.status.success(),
            "the features check fails the start"
        );
        assert!(String::from_utf8(output.stderr)?.contains("needs the `durability` feature"));
        assert!(untouched()?, "a refused start writes no file");
    }

    // 3. `lg keys import` reads the text in memory.
    #[cfg(feature = "sealed-keys")]
    {
        let output = text_lg(&paths, &theirs, &other_socket)
            .args(["keys", "--db"])
            .arg(&paths.db)
            .arg("import")
            .env("LG_SAN_MATEO_KEY", RING_KEY)
            .env_remove("LG_SAN_MATEO_KEY_ID")
            .env_remove("LG_SAN_MATEO_KEY_RETIRED")
            .output()?;
        assert!(output.status.success(), "{output:?}");
        assert!(untouched()?, "lg keys import writes no file");
    }

    // 4. A start on a free database that fails before the database opens.
    // The hook token is read after the lock check and before the open.
    let hooked = format!("{ours}[hooks]\nbind = \"0.0.0.0:{}\"\n", free_port()?);
    let third = paths.db.with_file_name("third").join("lg.db");
    let output = text_serve(&paths, &hooked, &third, &other_socket).output()?;
    assert!(
        !output.status.success(),
        "a start without its hook token fails"
    );
    assert!(String::from_utf8(output.stderr)?.contains("LG_HOOK_TOKEN"));
    assert!(
        !third.with_extension("env.toml").exists(),
        "a start writes nothing before it opens the database"
    );
    assert!(untouched()?);
    Ok(())
}

/// Each database has its own file for `LG_CONFIG_TOML` (issue #163). So
/// two agents on one host do not change the config of each other.
#[test]
fn each_database_has_its_own_config_text_file() -> TestResult {
    let paths = paths()?;
    let ours = std::fs::read_to_string(&paths.config)?;
    let file = paths.db.with_extension("env.toml");
    let _first = start_text_serve(&paths, &ours, &paths.db, &paths.socket)?;

    // The second agent has its own folder, so its memory is its own too.
    let port = free_port()?;
    let second = format!("owner = \"tester\"\n[ui]\nbind = \"127.0.0.1:{port}\"\n");
    let second_db = paths.db.with_file_name("second").join("lg.db");
    let second_socket = paths.db.with_file_name("second.sock");
    let _second = start_text_serve(&paths, &second, &second_db, &second_socket)?;
    assert_eq!(
        std::fs::read_to_string(second_db.with_extension("env.toml"))?,
        second
    );
    assert_eq!(
        std::fs::read_to_string(&file)?,
        ours,
        "each agent has its own file"
    );
    let shared = paths.db.with_file_name("data").join("littleguy");
    assert!(
        !shared.join("lg.env.toml").exists(),
        "no agent with --db writes the file of the data folder"
    );
    Ok(())
}

/// The variables that a template can leave empty. An empty one counts as
/// unset (ADR 0056, issue #164). The offline model reads no model name,
/// so `LG_MODEL_NAME` only shows that an empty one does no harm.
const EMPTY: [&str; 7] = [
    "LG_CONFIG",
    "LG_DB",
    "LG_SOCKET",
    "LG_MODEL",
    "LG_MODEL_NAME",
    "LG_REASONING",
    "LG_PREFIX_CACHE_TTL",
];

/// An `lg` command with each variable of [`EMPTY`] set to "". Its data
/// home is the `data` folder beside `paths.db`.
fn empty_lg(paths: &Paths) -> Command {
    let mut command = Command::new(LG);
    for name in EMPTY {
        command.env(name, "");
    }
    command
        .env_remove("LG_BASE_URL")
        .env_remove("LG_CLAUDE_ENDPOINT")
        .env("XDG_DATA_HOME", paths.db.with_file_name("data"))
        .env("LG_OFFLINE_CALL_LOG", &paths.calls)
        .env("LG_LOG", "warn")
        .stdin(Stdio::null());
    command
}

/// Waits until `child` answers on `socket`. A child that stops fails the
/// wait at once, with its exit status.
fn wait_for_child(child: &mut Running, socket: &Path) -> TestResult {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !answers(socket) {
        if let Some(status) = child.try_wait()? {
            return Err(format!("lg serve stopped: {status}").into());
        }
        if Instant::now() > deadline {
            return Err("lg serve did not start".into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}

/// An empty variable counts as unset (ADR 0056, issue #164). So `lg
/// serve` and `lg chat` use the defaults: the offline model, and the
/// database and the socket of the data home. Without the rule, clap
/// refuses each empty path with "a value is required". The start log
/// names the database, the socket and the model, so a default is easy
/// to see.
#[test]
fn an_empty_variable_counts_as_unset() -> TestResult {
    let paths = paths()?;
    let text = std::fs::read_to_string(&paths.config)?;
    let log = paths.db.with_file_name("serve.log");
    let mut child = Running(
        empty_lg(&paths)
            .arg("serve")
            .env("LG_CONFIG_TOML", &text)
            .env("LG_LOG", "info")
            .env("NO_COLOR", "1")
            .stdout(Stdio::null())
            .stderr(Stdio::from(std::fs::File::create(&log)?))
            .spawn()?,
    );
    let home = paths.db.with_file_name("data").join("littleguy");
    wait_for_child(&mut child, &home.join("lg.sock"))?;
    assert!(home.join("lg.db").exists(), "the default database opens");
    let started = std::fs::read_to_string(&log)?;
    let line = started
        .lines()
        .find(|line| line.contains("lg serve uses this database"))
        .ok_or_else(|| format!("no start line: {started}"))?;
    assert!(
        line.contains(&*home.join("lg.db").to_string_lossy()),
        "{line}"
    );
    assert!(
        line.contains(&*home.join("lg.sock").to_string_lossy()),
        "{line}"
    );
    assert!(line.contains("offline"), "{line}");
    let hello = empty_lg(&paths)
        .args(["chat", "--message-id", "m-1", "hello"])
        .output()?;
    assert_eq!(answer(&hello)?, "littleguy (offline): you said 'hello'");
    kill(child)
}

/// An empty key route stops the start (issue #164). A default host
/// would get the key variable, and zerg puts its relay token there.
#[test]
fn an_empty_key_route_stops_the_start() -> TestResult {
    let paths = paths()?;
    let text = std::fs::read_to_string(&paths.config)?;
    for route in ["LG_BASE_URL", "LG_CLAUDE_ENDPOINT"] {
        let mut child = Running(
            empty_lg(&paths)
                .arg("serve")
                .env("LG_CONFIG_TOML", &text)
                .env(route, "")
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn()?,
        );
        let deadline = Instant::now() + Duration::from_secs(30);
        let code = loop {
            if let Some(code) = child.try_wait()? {
                break code;
            }
            if Instant::now() > deadline {
                return Err(format!("lg serve started with an empty {route}").into());
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        assert_eq!(code.code(), Some(2), "{route}");
        let mut stderr = String::new();
        if let Some(pipe) = child.0.stderr.as_mut() {
            pipe.read_to_string(&mut stderr)?;
        }
        assert!(stderr.contains("an empty URL"), "{route}: {stderr}");
        let home = paths.db.with_file_name("data").join("littleguy");
        assert!(!home.join("lg.db").exists(), "{route}: no database opens");
    }
    Ok(())
}

/// An editor on a new `lg acp`, as an editor that starts again has.
#[cfg(feature = "acp-load")]
struct Editor {
    _bridge: Running,
    write: std::process::ChildStdin,
    lines: std::io::Lines<std::io::BufReader<std::process::ChildStdout>>,
    asked: u64,
}

#[cfg(feature = "acp-load")]
impl Editor {
    fn open(paths: &Paths) -> TestResult<Self> {
        use std::io::BufRead;
        let mut bridge = Running(
            Command::new(LG)
                .arg("--socket")
                .arg(&paths.socket)
                .arg("acp")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()?,
        );
        let write = bridge.stdin.take().ok_or("no stdin")?;
        let read = bridge.stdout.take().ok_or("no stdout")?;
        Ok(Self {
            _bridge: bridge,
            write,
            lines: std::io::BufReader::new(read).lines(),
            asked: 0,
        })
    }

    /// Sends one request. Gives its answer, and the text of each update
    /// before it.
    fn ask(
        &mut self,
        method: &str,
        params: &serde_json::Value,
    ) -> TestResult<(serde_json::Value, Vec<String>)> {
        self.asked += 1;
        let id = self.asked;
        let request =
            serde_json::json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        writeln!(self.write, "{request}")?;
        let mut texts = Vec::new();
        loop {
            let line = self.lines.next().ok_or("lg acp ended")??;
            let message: serde_json::Value = serde_json::from_str(&line)?;
            if message.get("method").is_none() && message["id"] == id {
                return Ok((message, texts));
            }
            if let Some(text) = message["params"]["update"]["content"]["text"].as_str() {
                texts.push(text.to_owned());
            }
        }
    }

    /// Opens a thread and types `words` in it. Gives the id of the thread.
    fn thread(&mut self, words: &[&str]) -> TestResult<String> {
        let folder = serde_json::json!({"cwd": "/w", "mcpServers": []});
        let (made, _) = self.ask("session/new", &folder)?;
        let session = made["result"]["sessionId"].as_str().ok_or("no session")?;
        for word in words {
            self.prompt(session, word)?;
        }
        Ok(session.to_owned())
    }

    fn prompt(&mut self, session: &str, word: &str) -> TestResult<String> {
        let prompt = serde_json::json!({"sessionId": session,
            "prompt": [{"type": "text", "text": word}]});
        let (done, texts) = self.ask("session/prompt", &prompt)?;
        assert_eq!(done["result"]["stopReason"], "end_turn", "{done}");
        Ok(texts.concat())
    }

    /// Reopens the thread `session`: its turns, or the error.
    fn load(&mut self, session: &str) -> TestResult<Result<Vec<String>, String>> {
        let thread = serde_json::json!({"sessionId": session, "cwd": "/w", "mcpServers": []});
        let (loaded, turns) = self.ask("session/load", &thread)?;
        Ok(loaded["error"]["message"]
            .as_str()
            .map_or(Ok(turns), |error| Err(error.to_owned())))
    }
}

/// Issues #516 and #517: a thread of the editor reopens after a restart of
/// the bridge and the daemon when its last message is in the conversation
/// that goes on, whatever its id names.
#[cfg(feature = "acp-load")]
#[test]
fn an_editor_thread_reopens_after_its_own_new_conversation() -> TestResult {
    let paths = paths()?;
    let daemon = serve(&paths)?;
    // The first thread of a fresh database names no conversation.
    let first = Editor::open(&paths)?.thread(&["a"])?;
    let turns = Editor::open(&paths)?.load(&first)?;
    assert_eq!(turns.as_ref().map(Vec::len), Ok(2), "{turns:?}");
    let left = Editor::open(&paths)?.thread(&["c"])?;
    let moved = Editor::open(&paths)?.thread(&["/new", "b"])?;

    kill(daemon)?;
    let _daemon = serve(&paths)?;
    let mut editor = Editor::open(&paths)?;
    let turns = editor.load(&moved)??;
    assert_eq!(turns.first().map(String::as_str), Some("b"), "{turns:?}");
    assert_eq!(turns.len(), 2, "{turns:?}");
    assert!(editor.prompt(&moved, "go on")?.contains("go on"));
    // The reopened thread has a new key for its messages. It reopens again.
    let again = Editor::open(&paths)?.load(&moved)??;
    assert_eq!(again.len(), 4, "{again:?}");
    // The threads that the `/new` left behind stay closed.
    for session in [&first, &left] {
        let refused = editor.load(session)?;
        assert!(
            matches!(&refused, Err(error) if error.contains("lg history")),
            "{refused:?}"
        );
    }
    Ok(())
}

/// Issue #590: a thread that is longer than `window` reopens with each
/// of its turns. Before, it began where the window began, and it did not
/// say so.
#[cfg(feature = "acp-load")]
#[test]
fn a_thread_longer_than_the_window_reopens_with_each_turn() -> TestResult {
    let paths = paths()?;
    let config = std::fs::read_to_string(&paths.config)?;
    std::fs::write(&paths.config, format!("window = 4\n{config}"))?;
    let _daemon = serve(&paths)?;
    let thread = Editor::open(&paths)?.thread(&["m0", "m1", "m2"])?;
    let turns = Editor::open(&paths)?.load(&thread)??;
    assert_eq!(turns.len(), 6, "{turns:?}");
    assert_eq!(turns.first().map(String::as_str), Some("m0"), "{turns:?}");
    assert_eq!(turns.get(4).map(String::as_str), Some("m2"), "{turns:?}");
    Ok(())
}
