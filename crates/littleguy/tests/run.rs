//! `lg run`, with real processes (ADR `one-task-from-the-command-line`).
//!
//! Each test starts `lg run` as a child, with its own home, data, config
//! and temp folders, so it never touches a real file. A small HTTP server
//! plays an OpenAI-compatible provider where a test needs a model that
//! calls tools, fails or stalls.

use std::error::Error;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

const LG: &str = env!("CARGO_BIN_EXE_lg");

/// The folders of one test: a home, a temp folder and a work folder.
struct Place {
    dir: tempfile::TempDir,
}

impl Place {
    fn new() -> TestResult<Self> {
        let place = Self {
            dir: tempfile::tempdir()?,
        };
        for name in ["home", "tmp", "work", "config", "data"] {
            std::fs::create_dir(place.path(name))?;
        }
        Ok(place)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    /// `lg run` with this place as its whole world.
    fn lg(&self) -> Command {
        let mut command = self.command(LG);
        command.arg("run");
        command
    }

    /// `program` with this place as its whole world. Each `LG_*` variable
    /// of the test process goes, so an outer setting cannot leak in.
    fn command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        for (name, _) in std::env::vars_os() {
            let text = name.to_string_lossy();
            if (text.starts_with("LG_") && text != "LG_SQL_STRICT") || text.starts_with("XDG_") {
                command.env_remove(&name);
            }
        }
        command
            .env("HOME", self.path("home"))
            .env("XDG_CONFIG_HOME", self.path("config"))
            .env("XDG_DATA_HOME", self.path("data"))
            .env("TMPDIR", self.path("tmp"))
            .env("USER", "tester")
            .env("OPENAI_API_KEY", "dummy")
            .env("LG_LOG", "warn")
            .stdin(Stdio::null());
        command
    }

    /// Writes `text` as a config file and returns its path.
    fn config(&self, text: &str) -> TestResult<PathBuf> {
        let path = self.path("lg.toml");
        std::fs::write(&path, text)?;
        Ok(path)
    }

    /// What `lg run` left in the temp folder.
    fn leftovers(&self) -> TestResult<Vec<String>> {
        Ok(std::fs::read_dir(self.path("tmp"))?
            .map(|entry| entry.map(|entry| entry.file_name().to_string_lossy().into_owned()))
            .collect::<Result<_, _>>()?)
    }
}

fn stdout(output: &Output) -> TestResult<String> {
    Ok(String::from_utf8(output.stdout.clone())?.trim().to_owned())
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn a_task_on_the_offline_model_prints_its_answer_and_leaves_nothing() -> TestResult {
    let place = Place::new()?;
    let output = place.lg().arg("hello").output()?;
    assert!(output.status.success(), "{output:?}");
    assert_eq!(stdout(&output)?, "littleguy (offline): you said 'hello'");
    // The last line of stderr sums the op up.
    assert!(stderr(&output).contains("lg run: completed"), "{output:?}");
    assert_eq!(place.leftovers()?, Vec::<String>::new());
    // lg run binds no socket and writes no data of its own.
    assert_eq!(std::fs::read_dir(place.path("data"))?.count(), 0);
    Ok(())
}

#[test]
fn a_dash_reads_the_task_from_stdin() -> TestResult {
    let place = Place::new()?;
    let mut child = place
        .lg()
        .arg("-")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    child
        .stdin
        .take()
        .ok_or("no stdin")?
        .write_all(b"hello from stdin\n")?;
    let output = child.wait_with_output()?;
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        stdout(&output)?,
        "littleguy (offline): you said 'hello from stdin'"
    );
    Ok(())
}

/// A task over the cap of one message fails the start, in words that name
/// the size and the way out (issue #578).
#[test]
fn a_task_too_long_for_one_message_fails_the_start() -> TestResult {
    let place = Place::new()?;
    let mut child = place
        .lg()
        .arg("-")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    child
        .stdin
        .take()
        .ok_or("no stdin")?
        .write_all("a".repeat(300_000).as_bytes())?;
    let output = child.wait_with_output()?;
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let text = stderr(&output);
    assert!(text.contains("too long"), "{text}");
    assert!(text.contains("262144"), "{text}");
    assert!(text.contains("file"), "{text}");
    assert!(!text.contains("signal_payload"), "{text}");
    assert_eq!(place.leftovers()?, Vec::<String>::new());
    Ok(())
}

#[test]
fn a_task_runs_with_no_home_and_no_user() -> TestResult {
    let place = Place::new()?;
    let output = place
        .lg()
        .env_remove("HOME")
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("XDG_DATA_HOME")
        .env_remove("USER")
        .arg("hello")
        .output()?;
    assert!(output.status.success(), "{output:?}");
    assert_eq!(stdout(&output)?, "littleguy (offline): you said 'hello'");
    Ok(())
}

#[test]
fn a_bad_message_id_fails_the_start() -> TestResult {
    let place = Place::new()?;
    let output = place.lg().args(["--message-id", "", "hello"]).output()?;
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(stderr(&output).contains("--message-id"), "{output:?}");
    assert_eq!(place.leftovers()?, Vec::<String>::new());
    Ok(())
}

/// The key of a named task is `cli-id-` and the id (issue #286). So the
/// id takes at most 121 bytes, and a longer id fails the start.
#[test]
fn a_long_message_id_fails_the_start() -> TestResult {
    let place = Place::new()?;
    let id = "a".repeat(122);
    let output = place.lg().args(["--message-id", &id, "hello"]).output()?;
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(
        stderr(&output).contains("--message-id is longer than 121 bytes"),
        "{output:?}"
    );
    assert_eq!(place.leftovers()?, Vec::<String>::new());
    Ok(())
}

/// A second task with the same named id on one database runs nothing.
/// Both tasks send the same key `cli-id-task-7` (issue #286).
#[test]
fn a_named_task_runs_once_on_one_database() -> TestResult {
    let place = Place::new()?;
    let db = place.path("kept.db");
    let task = || {
        let mut command = place.lg();
        command
            .arg("--db")
            .arg(&db)
            .args(["--message-id", "task-7", "hello"]);
        command
    };
    let first = task().output()?;
    assert!(first.status.success(), "{first:?}");
    assert_eq!(stdout(&first)?, "littleguy (offline): you said 'hello'");
    let second = task().output()?;
    assert_eq!(second.status.code(), Some(1), "{second:?}");
    assert!(
        stderr(&second).contains("this --message-id ran before on this database"),
        "{second:?}"
    );
    Ok(())
}

#[test]
fn an_explicit_database_stays() -> TestResult {
    let place = Place::new()?;
    let db = place.path("kept.db");
    let output = place.lg().arg("--db").arg(&db).arg("hello").output()?;
    assert!(output.status.success(), "{output:?}");
    assert!(db.exists());
    Ok(())
}

#[test]
fn a_section_that_lg_run_does_not_start_is_refused() -> TestResult {
    let place = Place::new()?;
    let config = place.config("owner = \"tester\"\n[hooks]\ntoken_env = \"LG_HOOK_TOKEN\"\n")?;
    let output = place
        .lg()
        .arg("--config")
        .arg(&config)
        .arg("hello")
        .output()?;
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(stderr(&output).contains("[hooks]"), "{output:?}");
    assert_eq!(stdout(&output)?, "");
    assert_eq!(place.leftovers()?, Vec::<String>::new());
    Ok(())
}

#[test]
fn a_database_that_another_lg_holds_fails_the_start() -> TestResult {
    let place = Place::new()?;
    let db = place.path("held.db");
    std::fs::write(&db, b"")?;
    let lock = autumn_harvest_sqlite::FileWriterLock::acquire(&db)?;
    let output = place.lg().arg("--db").arg(&db).arg("hello").output()?;
    drop(lock);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(
        stderr(&output).contains("another lg serve or lg run holds the lock"),
        "{output:?}"
    );
    assert_eq!(stdout(&output)?, "");
    Ok(())
}

#[test]
fn the_database_of_lg_db_is_not_read() -> TestResult {
    // `LG_DB` names the database of `lg serve`. A task without `--db`
    // starts fresh, so it never reads or writes the database of the owner.
    let place = Place::new()?;
    let owned = place.path("owner.db");
    let output = place.lg().env("LG_DB", &owned).arg("hello").output()?;
    assert!(output.status.success(), "{output:?}");
    assert!(!owned.exists(), "the task opened the database of LG_DB");
    assert_eq!(place.leftovers()?, Vec::<String>::new());
    Ok(())
}

// Only Linux has `/dev/full`.
#[cfg(target_os = "linux")]
#[test]
fn an_answer_that_cannot_be_written_fails_the_task() -> TestResult {
    let place = Place::new()?;
    let full = std::fs::OpenOptions::new().write(true).open("/dev/full")?;
    let output = place
        .lg()
        .arg("hello")
        .stdout(Stdio::from(full))
        .stderr(Stdio::piped())
        .output()?;
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let text = stderr(&output);
    assert!(text.contains("the answer"), "{text}");
    assert!(!text.contains("panicked"), "{text}");
    assert_eq!(place.leftovers()?, Vec::<String>::new());
    Ok(())
}

/// Whether the process `pid` runs: it is in the table and no zombie.
#[cfg(unix)]
fn runs(pid: i32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
        stat.rsplit(')')
            .next()
            .and_then(|rest| rest.split_whitespace().next())
            .is_some_and(|state| state != "Z")
    })
}

#[cfg(unix)]
#[test]
fn a_process_that_a_wrapper_started_before_lg_lives_on() -> TestResult {
    // A wrapper starts a service, then becomes lg with `exec`. The service
    // is a child of lg from the start, but lg did not start it.
    let place = Place::new()?;
    let file = place.path("work/service.pid");
    let output = place
        .command("sh")
        .arg("-c")
        .arg("sleep 300 </dev/null >/dev/null 2>&1 & echo $! > \"$1\"; exec \"$0\" run hello")
        .arg(LG)
        .arg(&file)
        .output()?;
    let pid: i32 = std::fs::read_to_string(&file)?.trim().parse()?;
    let alive = runs(pid);
    if let Some(service) = rustix::process::Pid::from_raw(pid) {
        let _ = rustix::process::kill_process(service, rustix::process::Signal::KILL);
    }
    assert!(output.status.success(), "{output:?}");
    assert_eq!(stdout(&output)?, "littleguy (offline): you said 'hello'");
    assert!(alive, "lg killed the service of its wrapper");
    Ok(())
}

/// The tasks on a fake OpenAI-compatible provider. A coding task runs its
/// code on the host.
#[cfg(all(feature = "openai", feature = "host-code"))]
mod on_a_provider {
    use std::io::{BufRead, BufReader, Read};
    use std::net::{TcpListener, TcpStream};
    use std::path::Path;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use serde_json::{Value, json};

    use super::*;

    /// What the fake provider answers to one request.
    #[derive(Debug, Clone)]
    enum Canned {
        /// A call of `run_code` with these arguments.
        Code(Value),
        /// The text, and beside it a call of `run_code` with the arguments.
        #[cfg_attr(
            windows,
            expect(dead_code, reason = "only the tests that run code use it")
        )]
        Said(&'static str, Value),
        /// A plain answer.
        Text(&'static str),
        /// An HTTP error.
        Status(u16),
        /// No answer for a long time.
        Stall,
    }

    /// A server that plays an OpenAI-compatible provider. It answers each
    /// request with the next canned answer, and the last one after that. It
    /// keeps the JSON body of each request.
    struct Provider {
        base: String,
        seen: Arc<Mutex<Vec<Value>>>,
    }

    impl Provider {
        fn start(script: Vec<Canned>) -> TestResult<Self> {
            let listener = TcpListener::bind("127.0.0.1:0")?;
            let base = format!("http://{}/v1", listener.local_addr()?);
            let seen = Arc::new(Mutex::new(Vec::new()));
            let log = Arc::clone(&seen);
            std::thread::spawn(move || {
                let mut n = 0;
                for stream in listener.incoming() {
                    let Ok(mut stream) = stream else { continue };
                    let Some(body) = read(&stream) else {
                        continue;
                    };
                    let streams = body["stream"].as_bool().unwrap_or(false);
                    if let Ok(mut seen) = log.lock() {
                        seen.push(body);
                    }
                    let canned = script
                        .get(n)
                        .or_else(|| script.last())
                        .cloned()
                        .unwrap_or(Canned::Status(500));
                    n += 1;
                    answer(&mut stream, &canned, n, streams);
                }
            });
            Ok(Self { base, seen })
        }

        fn requests(&self) -> TestResult<Vec<Value>> {
            Ok(self
                .seen
                .lock()
                .map_err(|_| "the server thread panicked")?
                .clone())
        }
    }

    /// Reads one request and returns its JSON body.
    fn read(stream: &TcpStream) -> Option<Value> {
        let mut reader = BufReader::new(stream.try_clone().ok()?);
        let mut length = 0_usize;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).ok()? == 0 {
                return None;
            }
            let line = line.trim_end();
            if line.is_empty() {
                break;
            }
            if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                length = value.trim().parse().ok()?;
            }
        }
        let mut body = vec![0_u8; length];
        reader.read_exact(&mut body).ok()?;
        serde_json::from_slice(&body).ok()
    }

    /// The message and finish reason of `canned`, as one choice.
    fn choice(canned: &Canned, n: usize) -> (Value, &'static str) {
        match canned {
            Canned::Said(text, arguments) => {
                let (mut message, finish) = choice(&Canned::Code(arguments.clone()), n);
                message["content"] = json!(text);
                (message, finish)
            }
            Canned::Code(arguments) => (
                json!({"role": "assistant", "content": null, "tool_calls": [{
                    "index": 0,
                    "id": format!("call_{n}"),
                    "type": "function",
                    "function": {"name": "run_code", "arguments": arguments.to_string()},
                }]}),
                "tool_calls",
            ),
            Canned::Text(text) => (json!({"role": "assistant", "content": text}), "stop"),
            Canned::Status(_) | Canned::Stall => (Value::Null, "stop"),
        }
    }

    fn answer(stream: &mut TcpStream, canned: &Canned, n: usize, streams: bool) {
        let usage = json!({"prompt_tokens": 7, "completion_tokens": 2});
        let (status, kind, body) = match canned {
            Canned::Stall => {
                std::thread::sleep(Duration::from_secs(60));
                return;
            }
            Canned::Status(status) => (
                *status,
                "application/json",
                json!({"error": {"message": format!("canned {status}")}}).to_string(),
            ),
            canned if streams => {
                let (message, finish) = choice(canned, n);
                let chunk =
                    json!({"choices": [{"index": 0, "delta": message, "finish_reason": finish}]});
                let tail = json!({"choices": [], "usage": usage});
                (
                    200,
                    "text/event-stream",
                    format!("data: {chunk}\n\ndata: {tail}\n\ndata: [DONE]\n\n"),
                )
            }
            canned => {
                let (message, finish) = choice(canned, n);
                let body = json!({
                    "choices": [{"index": 0, "message": message, "finish_reason": finish}],
                    "usage": usage,
                });
                (200, "application/json", body.to_string())
            }
        };
        let reply = format!(
            "HTTP/1.1 {status} X\r\ncontent-type: {kind}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(reply.as_bytes());
        let _ = stream.flush();
    }

    /// A config for the fake provider: code runs on the host in `work`, at
    /// once, and the memory is off.
    #[cfg(unix)]
    fn coding_config(work: &Path) -> String {
        format!(
            "owner = \"tester\"\n\
             system = \"Work in the folder of the task. Finish with a short summary.\"\n\
             max_steps = 8\n\
             [memory]\nenabled = false\n\
             [tools]\nfiles = false\n\
             [sandbox]\nbackend = \"host\"\nwork_dir = \"{}\"\nnetwork = true\napprove = \"dangerous\"\n",
            work.display()
        )
    }

    /// `lg run` on the fake provider at `base`.
    fn on_provider(place: &Place, base: &str, config: &Path) -> Command {
        let mut command = place.lg();
        command
            .arg("--config")
            .arg(config)
            .args(["--model", "openai", "--model-name", "fake-coder"])
            .args(["--base-url", base]);
        command
    }

    // The host backend does not run on Windows.
    #[cfg(unix)]
    #[test]
    fn a_coding_task_runs_code_on_the_host_and_answers() -> TestResult {
        let place = Place::new()?;
        let provider = Provider::start(vec![
            Canned::Code(json!({"runtime": "sh", "code": "echo hi > made.txt && cat made.txt"})),
            Canned::Text("Made made.txt."),
        ])?;
        let config = place.config(&coding_config(&place.path("work")))?;
        let trajectory = place.path("logs/agent/trajectory.json");
        let mut command = on_provider(&place, &provider.base, &config);
        #[cfg(feature = "trajectory")]
        command.arg("--trajectory").arg(&trajectory);
        let output = command
            .args(["--message-id", "task-1", "make the file"])
            .output()?;
        assert!(output.status.success(), "{output:?}");
        assert_eq!(stdout(&output)?, "Made made.txt.");
        assert_eq!(
            std::fs::read_to_string(place.path("work/made.txt"))?,
            "hi\n"
        );
        let requests = provider.requests()?;
        assert_eq!(requests.len(), 2, "{requests:?}");
        let result = requests[1]["messages"]
            .as_array()
            .ok_or("no messages")?
            .iter()
            .find(|message| message["role"] == "tool")
            .ok_or("no tool result in the second request")?;
        assert_eq!(result["tool_call_id"], "call_1");
        assert!(result["content"].to_string().contains("hi"), "{result}");
        assert_eq!(place.leftovers()?, Vec::<String>::new());
        #[cfg(feature = "trajectory")]
        check_trajectory(&trajectory)?;
        #[cfg(not(feature = "trajectory"))]
        assert!(!trajectory.exists());
        Ok(())
    }

    /// A config that turns each part off leaves one tool. No editor can
    /// connect to `lg run`, so no editor tool reaches a request (ADR
    /// `a-harness-that-decides-less`).
    // The host backend does not run on Windows.
    #[cfg(unix)]
    #[test]
    fn a_bare_config_sends_run_code_alone() -> TestResult {
        let place = Place::new()?;
        let provider = Provider::start(vec![Canned::Text("Done.")])?;
        let bare = include_str!("../../../docs/harness-ablations/freehand/bare.toml");
        let config = place.config(bare)?;
        let output = on_provider(&place, &provider.base, &config)
            .arg("say done")
            .output()?;
        assert!(output.status.success(), "{output:?}");
        let requests = provider.requests()?;
        let tools: Vec<&str> = requests[0]["tools"]
            .as_array()
            .ok_or("no tools")?
            .iter()
            .filter_map(|tool| tool["function"]["name"].as_str())
            .collect();
        assert_eq!(tools, ["run_code"]);
        Ok(())
    }

    /// A task that used its rounds names the flag that gives more. Its
    /// fresh database goes, so there is nothing to go on from. A `--db`
    /// that stays can go on (issue #578).
    // The host backend does not run on Windows.
    #[cfg(unix)]
    #[test]
    fn a_task_out_of_rounds_names_the_flag_and_only_a_kept_db_goes_on() -> TestResult {
        let place = Place::new()?;
        let provider = Provider::start(vec![Canned::Code(
            json!({"runtime": "sh", "code": "echo hi"}),
        )])?;
        let config = place.config(&coding_config(&place.path("work")))?;
        let task = || {
            let mut command = on_provider(&place, &provider.base, &config);
            command.args(["--max-steps", "1", "make the file"]);
            command
        };
        let fresh = task().output()?;
        assert_eq!(fresh.status.code(), Some(1), "{fresh:?}");
        let text = stderr(&fresh);
        assert!(text.contains("--max-steps"), "{text}");
        assert!(!text.contains("go on"), "{text}");
        assert!(!stdout(&fresh)?.contains("go on"), "{fresh:?}");

        let kept = task().arg("--db").arg(place.path("kept.db")).output()?;
        assert_eq!(kept.status.code(), Some(1), "{kept:?}");
        let text = stderr(&kept);
        assert!(text.contains("--max-steps"), "{text}");
        assert!(text.contains("on the same --db to go on"), "{text}");
        assert!(!text.contains("Ask me"), "{text}");
        Ok(())
    }

    /// An eval trial of a skill changes nothing (ADR
    /// `a-skill-proves-its-gain`): the model asks to run code, the call is
    /// denied, and the model reads the denial. A section that `lg run`
    /// does not start is dropped, not refused.
    #[test]
    // The host backend does not run on Windows.
    #[cfg(unix)]
    fn a_trial_only_reads_and_drops_the_sections_that_lg_run_does_not_start() -> TestResult {
        let place = Place::new()?;
        let provider = Provider::start(vec![
            Canned::Code(json!({"runtime": "sh", "code": "echo hi > made.txt"})),
            Canned::Text("Could not make it."),
        ])?;
        let text = format!(
            "{}[hooks]\ntoken_env = \"LG_HOOK_TOKEN\"\n",
            coding_config(&place.path("work"))
        );
        let config = place.config(&text)?;
        let skills = place.path("skills");
        std::fs::create_dir(&skills)?;
        let output = on_provider(&place, &provider.base, &config)
            .arg("--trial")
            .arg("--skills-dir")
            .arg(&skills)
            .arg("make the file")
            .output()?;
        assert!(output.status.success(), "{output:?}");
        assert_eq!(stdout(&output)?, "Could not make it.");
        assert!(!place.path("work/made.txt").exists(), "a trial ran code");
        let requests = provider.requests()?;
        let result = requests[1]["messages"]
            .as_array()
            .ok_or("no messages")?
            .iter()
            .find(|message| message["role"] == "tool")
            .ok_or("no tool result in the second request")?;
        assert!(!result["content"].to_string().contains("hi\\n"), "{result}");
        assert!(stderr(&output).contains("1 rounds"), "{output:?}");
        assert_eq!(place.leftovers()?, Vec::<String>::new());
        Ok(())
    }

    /// The trajectory of the coding task holds the `run_code` call and its
    /// result, and its steps follow the ATIF rules that Harbor checks.
    #[cfg(feature = "trajectory")]
    #[cfg(unix)]
    fn check_trajectory(path: &Path) -> TestResult {
        let trajectory: Value = serde_json::from_str(&std::fs::read_to_string(path)?)?;
        assert_eq!(trajectory["session_id"], "task-1");
        assert_eq!(trajectory["agent"]["name"], "littleguy");
        assert_eq!(trajectory["agent"]["model_name"], "openai:fake-coder");
        assert_eq!(trajectory["agent"]["extra"]["command"], "lg run");
        let steps = trajectory["steps"].as_array().ok_or("no steps")?;
        for (at, step) in steps.iter().enumerate() {
            assert_eq!(step["step_id"].as_u64(), Some(u64::try_from(at)? + 1));
        }
        let sources: Vec<&str> = steps
            .iter()
            .filter_map(|step| step["source"].as_str())
            .collect();
        assert_eq!(
            sources,
            ["system", "user", "agent", "agent"],
            "{trajectory}"
        );
        let call = &steps[2]["tool_calls"][0];
        assert_eq!(call["function_name"], "run_code");
        assert_eq!(call["tool_call_id"], "call_1");
        assert_eq!(call["arguments"]["runtime"], "sh");
        let result = &steps[2]["observation"]["results"][0];
        assert_eq!(result["source_call_id"], "call_1");
        assert!(
            result["content"]
                .as_str()
                .is_some_and(|text| text.contains("hi")),
            "{result}"
        );
        assert_eq!(steps[3]["message"], "Made made.txt.");
        Ok(())
    }

    /// A second task on a shared `--db` runs no op while a call of the
    /// first one waits. Its trajectory file would name the op of the first
    /// task under its own session, so it writes none.
    #[cfg(feature = "trajectory")]
    #[test]
    // The host backend does not run on Windows.
    #[cfg(unix)]
    fn a_task_that_runs_no_op_writes_no_trajectory_of_an_earlier_task() -> TestResult {
        let place = Place::new()?;
        let provider = Provider::start(vec![
            Canned::Code(json!({"runtime": "sh", "code": "echo hi"})),
            Canned::Text("Done."),
        ])?;
        let text = coding_config(&place.path("work"))
            .replace("approve = \"dangerous\"", "approve = \"always\"");
        let config = place.config(&text)?;
        let db = place.path("shared.db");
        let task = |id: &str, file: &Path| {
            let mut command = on_provider(&place, &provider.base, &config);
            command
                .arg("--db")
                .arg(&db)
                .arg("--trajectory")
                .arg(file)
                .args(["--message-id", id, "make the file"]);
            command
        };
        let first = place.path("a.json");
        let output = task("task-a", &first).output()?;
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert!(stderr(&output).contains("waits"), "{output:?}");
        let written: Value = serde_json::from_str(&std::fs::read_to_string(&first)?)?;
        assert_eq!(written["session_id"], "task-a");

        let second = place.path("b.json");
        let output = task("task-b", &second).output()?;
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        let text = stderr(&output);
        assert!(text.contains("earlier op"), "{text}");
        assert!(
            !second.exists(),
            "the second task wrote the trajectory of the first: {}",
            std::fs::read_to_string(&second)?
        );
        assert!(text.contains("no trajectory"), "{text}");
        assert_eq!(provider.requests()?.len(), 1, "the second task ran no op");
        Ok(())
    }

    /// The last line of the log of `output`, which sums the op up.
    fn summary(output: &Output) -> String {
        let text = stderr(output);
        text.lines()
            .rfind(|line| line.starts_with("lg run: "))
            .unwrap_or_default()
            .to_owned()
    }

    /// `lg run` of `task` as the message `id`, on the shared `db`.
    fn on_shared(
        place: &Place,
        provider: &Provider,
        config: &Path,
        id: &str,
        task: &str,
    ) -> Command {
        let mut command = on_provider(place, &provider.base, config);
        command
            .arg("--db")
            .arg(place.path("shared.db"))
            .args(["--message-id", id, task]);
        command
    }

    /// A failed op keeps the answer and the stop of the op before it in the
    /// state of the assistant. The trajectory of the failed task holds
    /// neither (issue #576).
    #[cfg(feature = "trajectory")]
    #[test]
    fn a_failed_task_does_not_take_the_answer_of_an_earlier_task() -> TestResult {
        let place = Place::new()?;
        let config = place.config("owner = \"tester\"\n[memory]\nenabled = false\n")?;
        let provider = Provider::start(vec![Canned::Text("First answer."), Canned::Status(400)])?;
        let output = on_shared(&place, &provider, &config, "task-a", "first").output()?;
        assert!(output.status.success(), "{output:?}");

        let file = place.path("b.json");
        let output = on_shared(&place, &provider, &config, "task-b", "second")
            .arg("--trajectory")
            .arg(&file)
            .output()?;
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert!(
            summary(&output).starts_with("lg run: failed, "),
            "{output:?}"
        );
        let written: Value = serde_json::from_str(&std::fs::read_to_string(&file)?)?;
        assert_eq!(written["session_id"], "task-b");
        assert!(written["extra"]["run_id"].is_string(), "{written:#}");
        assert!(
            written["extra"].get("final_answer").is_none(),
            "{written:#}"
        );
        assert!(written["extra"].get("stop").is_none(), "{written:#}");
        Ok(())
    }

    /// The last line of the log names how this task ended, never how an
    /// earlier task on the same database stopped (issue #576).
    // The host backend does not run on Windows.
    #[cfg(unix)]
    #[test]
    fn the_summary_does_not_take_the_stop_of_an_earlier_task() -> TestResult {
        let place = Place::new()?;
        let config = place.config(&coding_config(&place.path("work")))?;
        let code = Provider::start(vec![Canned::Code(
            json!({"runtime": "sh", "code": "echo hi"}),
        )])?;
        let output = on_shared(&place, &code, &config, "task-a", "first")
            .args(["--max-steps", "1"])
            .output()?;
        // The task that the cap ended keeps its own stop.
        assert!(
            summary(&output).starts_with("lg run: steps_exhausted, "),
            "{output:?}"
        );

        let refuses = Provider::start(vec![Canned::Status(400)])?;
        let output = on_shared(&place, &refuses, &config, "task-b", "second").output()?;
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert!(
            summary(&output).starts_with("lg run: failed, "),
            "{output:?}"
        );

        let output = on_shared(&place, &refuses, &config, "task-a", "first").output()?;
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert!(
            summary(&output).starts_with("lg run: duplicate, "),
            "{output:?}"
        );
        Ok(())
    }

    /// The config lines that keep `triage-inbox` in the skill listing. The
    /// skill catalog lists only the core skills (ADR
    /// `skills-behind-a-catalog`). A build without it lists each skill and
    /// refuses the key.
    #[cfg(feature = "skills")]
    const fn core_skill() -> &'static str {
        if cfg!(feature = "skill-catalog") {
            "[skills]\ncatalog_keep = [\"triage-inbox\"]\n"
        } else {
            ""
        }
    }

    /// The skills folder beside the config file reaches the assistant as
    /// under `lg serve`, though `lg run` never ticks: the first request
    /// lists the skill. The task changes no file beside the config.
    #[cfg(feature = "skills")]
    #[test]
    fn a_skill_beside_the_config_file_reaches_the_first_request() -> TestResult {
        let place = Place::new()?;
        let provider = Provider::start(vec![Canned::Text("Done.")])?;
        let config = place.config(&format!(
            "owner = \"tester\"\n[memory]\nenabled = false\n[refine]\n{}",
            core_skill()
        ))?;
        let skill = place.path("skills/triage-inbox/SKILL.md");
        std::fs::create_dir_all(skill.parent().ok_or("no folder")?)?;
        std::fs::write(
            &skill,
            "---\nname: triage-inbox\ndescription: \"How the owner sorts mail.\"\n---\n\n1. Subjects first.\n",
        )?;
        let before = std::fs::read_to_string(&config)?;
        let output = on_provider(&place, &provider.base, &config)
            .arg("sort the mail")
            .output()?;
        assert!(output.status.success(), "{output:?}");
        assert_eq!(stdout(&output)?, "Done.");
        let requests = provider.requests()?;
        let system = requests
            .first()
            .and_then(|request| request["messages"].as_array())
            .and_then(|messages| messages.first())
            .ok_or("no first message")?;
        assert_eq!(system["role"], "system");
        assert!(
            system["content"].to_string().contains("triage-inbox"),
            "the first request lists no skill"
        );
        assert_eq!(std::fs::read_to_string(&config)?, before);
        let mut beside: Vec<String> = std::fs::read_dir(place.dir.path())?
            .map(|entry| entry.map(|entry| entry.file_name().to_string_lossy().into_owned()))
            .collect::<Result<_, _>>()?;
        beside.sort();
        assert_eq!(
            beside,
            ["config", "data", "home", "lg.toml", "skills", "tmp", "work"]
        );
        Ok(())
    }

    /// `[skills] dir = "~/notes/skills"` from the README reaches the first
    /// request, and the task makes no folder `~` (issue #121).
    #[cfg(feature = "skills")]
    #[test]
    fn a_skills_folder_in_the_home_folder_reaches_the_first_request() -> TestResult {
        let place = Place::new()?;
        let provider = Provider::start(vec![Canned::Text("Done.")])?;
        let keep = if cfg!(feature = "skill-catalog") {
            "catalog_keep = [\"triage-inbox\"]\n"
        } else {
            ""
        };
        let config = place.config(&format!(
            "owner = \"tester\"\n[memory]\nenabled = false\n[refine]\n\
             [skills]\ndir = \"~/notes/skills\"\n{keep}"
        ))?;
        let skill = place.path("home/notes/skills/triage-inbox/SKILL.md");
        std::fs::create_dir_all(skill.parent().ok_or("no folder")?)?;
        std::fs::write(
            &skill,
            "---\nname: triage-inbox\ndescription: \"How the owner sorts mail.\"\n---\n\n1. Subjects first.\n",
        )?;
        let work = place.path("work");
        let output = on_provider(&place, &provider.base, &config)
            .current_dir(&work)
            .arg("sort the mail")
            .output()?;
        assert!(output.status.success(), "{output:?}");
        let requests = provider.requests()?;
        let system = requests
            .first()
            .and_then(|request| request["messages"].as_array())
            .and_then(|messages| messages.first())
            .ok_or("no first message")?;
        assert!(
            system["content"].to_string().contains("triage-inbox"),
            "the first request lists no skill"
        );
        assert!(!work.join("~").exists(), "the task made a folder `~`");
        assert!(!place.path("~").exists(), "the task made a folder `~`");
        Ok(())
    }

    /// With `LG_CONFIG_TOML`, the skills folder is in the data folder, as
    /// under `lg serve`, which writes the text there. The task writes no
    /// file there.
    #[cfg(feature = "skills")]
    #[test]
    fn a_skill_in_the_data_folder_reaches_a_task_of_the_config_text() -> TestResult {
        let place = Place::new()?;
        let provider = Provider::start(vec![Canned::Text("Done.")])?;
        let skill = place.path("data/littleguy/skills/triage-inbox/SKILL.md");
        std::fs::create_dir_all(skill.parent().ok_or("no folder")?)?;
        std::fs::write(
            &skill,
            "---\nname: triage-inbox\ndescription: \"How the owner sorts mail.\"\n---\n\n1. Subjects first.\n",
        )?;
        let output = place
            .lg()
            .env(
                "LG_CONFIG_TOML",
                format!(
                    "owner = \"tester\"\n[memory]\nenabled = false\n[refine]\n{}",
                    core_skill()
                ),
            )
            .args(["--model", "openai", "--model-name", "fake-coder"])
            .args(["--base-url", &provider.base])
            .arg("sort the mail")
            .output()?;
        assert!(output.status.success(), "{output:?}");
        assert_eq!(stdout(&output)?, "Done.");
        let requests = provider.requests()?;
        let system = requests
            .first()
            .and_then(|request| request["messages"].as_array())
            .and_then(|messages| messages.first())
            .ok_or("no first message")?;
        assert!(
            system["content"].to_string().contains("triage-inbox"),
            "the first request lists no skill"
        );
        let data: Vec<String> = std::fs::read_dir(place.path("data/littleguy"))?
            .map(|entry| entry.map(|entry| entry.file_name().to_string_lossy().into_owned()))
            .collect::<Result<_, _>>()?;
        assert_eq!(data, ["skills"]);
        Ok(())
    }

    #[test]
    fn a_model_call_that_fails_once_is_retried_and_the_op_finishes() -> TestResult {
        let place = Place::new()?;
        let provider = Provider::start(vec![Canned::Status(503), Canned::Text("Done.")])?;
        let config = place.config("owner = \"tester\"\n[memory]\nenabled = false\n")?;
        let output = on_provider(&place, &provider.base, &config)
            .arg("go")
            .output()?;
        assert!(output.status.success(), "{output:?}");
        assert_eq!(stdout(&output)?, "Done.");
        assert_eq!(provider.requests()?.len(), 2);
        Ok(())
    }

    /// A call of `run_code` that prints `n`, so no two calls repeat.
    #[cfg(unix)]
    fn echo(n: usize) -> Value {
        json!({"runtime": "sh", "code": format!("echo {n}")})
    }

    // The host backend does not run on Windows.
    #[cfg(unix)]
    #[test]
    fn a_task_past_its_tool_rounds_prints_the_part_of_its_answer() -> TestResult {
        let place = Place::new()?;
        let provider = Provider::start(vec![
            Canned::Said("A first look.", echo(1)),
            Canned::Said("Half of the answer.", echo(2)),
            // This turn meets the cap, so its call never runs.
            Canned::Said("All tests pass now.", echo(3)),
        ])?;
        let work = place.path("work");
        std::fs::create_dir_all(&work)?;
        let config = place.config(&coding_config(&work))?;
        let output = on_provider(&place, &provider.base, &config)
            .args(["--max-steps", "2", "go"])
            .output()?;
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        let answer = stdout(&output)?;
        assert!(answer.starts_with("Half of the answer."), "{output:?}");
        assert!(answer.contains("I stopped early"), "{output:?}");
        assert!(!answer.contains("All tests pass"), "{output:?}");
        // The database is gone, so there is nothing to go on from (#578).
        assert!(!answer.contains("go on"), "{output:?}");
        let log = stderr(&output);
        assert!(log.contains("Raise --max-steps"), "{log}");
        assert!(log.contains("lg run: steps_exhausted, 2 rounds"), "{log}");
        assert_eq!(provider.requests()?.len(), 3);
        Ok(())
    }

    // The host backend does not run on Windows.
    #[cfg(unix)]
    #[test]
    fn a_task_that_fails_never_prints_the_part_of_an_earlier_task() -> TestResult {
        let place = Place::new()?;
        let provider = Provider::start(vec![
            Canned::Said("Half of the answer.", echo(1)),
            Canned::Said("More to do.", echo(2)),
            Canned::Status(400),
        ])?;
        let work = place.path("work");
        std::fs::create_dir_all(&work)?;
        let config = place.config(&coding_config(&work))?;
        let db = place.path("kept.db");
        let task = || {
            on_provider(&place, &provider.base, &config)
                .arg("--db")
                .arg(&db)
                .args(["--max-steps", "1", "go"])
                .output()
        };
        let first = task()?;
        assert!(stdout(&first)?.starts_with("Half of"), "{first:?}");
        let second = task()?;
        assert_eq!(second.status.code(), Some(1), "{second:?}");
        assert_eq!(stdout(&second)?, "", "{second:?}");
        assert_eq!(provider.requests()?.len(), 3);
        Ok(())
    }

    #[test]
    fn a_model_that_refuses_each_call_fails_the_task() -> TestResult {
        let place = Place::new()?;
        let provider = Provider::start(vec![Canned::Status(400)])?;
        let config = place.config("owner = \"tester\"\n[memory]\nenabled = false\n")?;
        let trajectory = place.path("trajectory.json");
        let mut command = on_provider(&place, &provider.base, &config);
        #[cfg(feature = "trajectory")]
        command.arg("--trajectory").arg(&trajectory);
        let output = command.arg("go").output()?;
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert!(stderr(&output).contains("400"), "{output:?}");
        assert_eq!(stdout(&output)?, "");
        assert_eq!(provider.requests()?.len(), 1, "a 400 does not retry");
        #[cfg(feature = "trajectory")]
        {
            let written: Value = serde_json::from_str(&std::fs::read_to_string(&trajectory)?)?;
            assert!(
                written["steps"]
                    .as_array()
                    .is_some_and(|steps| !steps.is_empty())
            );
        }
        #[cfg(not(feature = "trajectory"))]
        let _ = trajectory;
        assert_eq!(place.leftovers()?, Vec::<String>::new());
        Ok(())
    }

    #[test]
    fn a_task_past_its_timeout_stops() -> TestResult {
        let place = Place::new()?;
        let provider = Provider::start(vec![Canned::Stall])?;
        let config = place.config("owner = \"tester\"\n[memory]\nenabled = false\n")?;
        let trajectory = place.path("trajectory.json");
        let started = Instant::now();
        let mut command = on_provider(&place, &provider.base, &config);
        #[cfg(feature = "trajectory")]
        command.arg("--trajectory").arg(&trajectory);
        let output = command.args(["--timeout", "1", "go"]).output()?;
        assert!(
            started.elapsed() < Duration::from_secs(15),
            "{:?}",
            started.elapsed()
        );
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert!(stderr(&output).contains("--timeout"), "{output:?}");
        assert_eq!(place.leftovers()?, Vec::<String>::new());
        // The op that the cap cut is in the trajectory, with the task.
        #[cfg(feature = "trajectory")]
        {
            let written: Value = serde_json::from_str(&std::fs::read_to_string(&trajectory)?)?;
            let steps = written["steps"].as_array().ok_or("no steps")?;
            assert!(
                steps.iter().any(|step| step["source"] == "user"
                    && step["message"]
                        .as_str()
                        .is_some_and(|text| text.contains("go"))),
                "{written}"
            );
        }
        #[cfg(not(feature = "trajectory"))]
        let _ = trajectory;
        Ok(())
    }

    /// Whether the process whose pid is in the file `pid` is gone, or a zombie
    /// that no longer runs. It waits up to two seconds for the end.
    #[cfg(unix)]
    fn is_dead(pid: &std::path::Path) -> TestResult<bool> {
        let pid = std::fs::read_to_string(pid)?;
        let stat = format!("/proc/{}/stat", pid.trim());
        for _ in 0..200 {
            let dead = std::fs::read_to_string(&stat).map_or(true, |stat| {
                stat.rsplit(')')
                    .next()
                    .and_then(|rest| rest.split_whitespace().next())
                    == Some("Z")
            });
            if dead {
                return Ok(true);
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        Ok(false)
    }

    /// Code that writes the pid of its main process and of a background
    /// child to the work folder, then waits for the child.
    #[cfg(unix)]
    const STAYS: &str = "echo $$ > main.pid; (sleep 300) & echo $! > child.pid; wait";

    /// Waits until the code of [`STAYS`] wrote both pids in `work`.
    #[cfg(unix)]
    fn wait_for_pids(work: &Path) -> TestResult {
        let started = Instant::now();
        while !(work.join("main.pid").exists() && work.join("child.pid").exists()) {
            if started.elapsed() > Duration::from_secs(20) {
                return Err("the code never ran".into());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Ok(())
    }

    // The host backend does not run on Windows.
    #[cfg(unix)]
    #[test]
    fn a_task_past_its_timeout_kills_its_code_and_leaves_nothing() -> TestResult {
        let place = Place::new()?;
        let provider = Provider::start(vec![
            Canned::Code(json!({"runtime": "sh", "code": STAYS})),
            Canned::Text("Done."),
        ])?;
        let config = place.config(&coding_config(&place.path("work")))?;
        let output = on_provider(&place, &provider.base, &config)
            .args(["--timeout", "2", "go"])
            .output()?;
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert!(stderr(&output).contains("--timeout"), "{output:?}");
        for pid in ["main.pid", "child.pid"] {
            assert!(is_dead(&place.path("work").join(pid))?, "{pid} still runs");
        }
        // The scratch folder of the call goes with the temp database.
        assert_eq!(place.leftovers()?, Vec::<String>::new());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn a_signal_stops_the_task_and_cleans_up() -> TestResult {
        for (signal, status) in [
            (rustix::process::Signal::TERM, 143),
            (rustix::process::Signal::INT, 130),
        ] {
            let place = Place::new()?;
            let provider = Provider::start(vec![
                Canned::Code(json!({"runtime": "sh", "code": STAYS})),
                Canned::Text("Done."),
            ])?;
            let config = place.config(&coding_config(&place.path("work")))?;
            let trajectory = place.path("trajectory.json");
            let mut command = on_provider(&place, &provider.base, &config);
            #[cfg(feature = "trajectory")]
            command.arg("--trajectory").arg(&trajectory);
            let child = command
                .arg("go")
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()?;
            wait_for_pids(&place.path("work"))?;
            let pid = rustix::process::Pid::from_raw(i32::try_from(child.id())?).ok_or("no pid")?;
            rustix::process::kill_process(pid, signal)?;
            let output = child.wait_with_output()?;
            assert_eq!(output.status.code(), Some(status), "{output:?}");
            assert!(stderr(&output).contains("signal"), "{output:?}");
            for pid in ["main.pid", "child.pid"] {
                assert!(is_dead(&place.path("work").join(pid))?, "{pid} still runs");
            }
            assert_eq!(place.leftovers()?, Vec::<String>::new());
            #[cfg(feature = "trajectory")]
            {
                let written: Value = serde_json::from_str(&std::fs::read_to_string(&trajectory)?)?;
                assert!(
                    written["steps"]
                        .as_array()
                        .is_some_and(|steps| steps.iter().any(|step| step["source"] == "user")),
                    "{written}"
                );
            }
            #[cfg(not(feature = "trajectory"))]
            let _ = trajectory;
        }
        Ok(())
    }
}

/// A task whose telemetry goes to a collector that takes each connection
/// and never answers.
#[cfg(all(feature = "otel", unix))]
mod with_a_silent_collector {
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::time::{Duration, Instant};

    use super::*;

    /// Starts the collector and returns a config that sends to it.
    fn silent_config(place: &Place) -> TestResult<PathBuf> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let endpoint = format!("http://{}", listener.local_addr()?);
        std::thread::spawn(move || {
            // Each connection stays open, so each export waits for its
            // own timeout.
            let held: Vec<_> = listener.incoming().collect();
            drop(held);
        });
        place.config(&format!(
            "owner = \"tester\"\n[memory]\nenabled = false\n[telemetry]\nendpoint = \"{endpoint}\"\n"
        ))
    }

    #[test]
    fn a_task_that_answers_waits_for_its_telemetry_within_the_bound() -> TestResult {
        let place = Place::new()?;
        let config = silent_config(&place)?;
        let started = Instant::now();
        let output = place
            .lg()
            .arg("--config")
            .arg(&config)
            .arg("hello")
            .output()?;
        let took = started.elapsed();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(stdout(&output)?, "littleguy (offline): you said 'hello'");
        assert!(
            stderr(&output).contains("the telemetry did not go out within 5 s"),
            "{output:?}"
        );
        assert!(took < Duration::from_secs(12), "{took:?}");
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn a_signal_while_the_telemetry_goes_out_stops_the_task() -> TestResult {
        let place = Place::new()?;
        let config = silent_config(&place)?;
        let mut child = place
            .lg()
            .arg("--config")
            .arg(&config)
            .arg("hello")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        // The answer comes before the telemetry goes out.
        let mut line = String::new();
        BufReader::new(child.stdout.take().ok_or("no stdout")?).read_line(&mut line)?;
        assert_eq!(line.trim(), "littleguy (offline): you said 'hello'");
        let pid = rustix::process::Pid::from_raw(i32::try_from(child.id())?).ok_or("no pid")?;
        let sent = Instant::now();
        rustix::process::kill_process(pid, rustix::process::Signal::TERM)?;
        let output = child.wait_with_output()?;
        let took = sent.elapsed();
        assert_eq!(output.status.code(), Some(143), "{output:?}");
        assert!(stderr(&output).contains("SIGTERM"), "{output:?}");
        assert!(took < Duration::from_secs(3), "{took:?}");
        Ok(())
    }
}

/// Issue 507: `lg run` on a database whose memory moves from `memory.db`
/// fills the vectors and links the entities, so a search finds it.
#[cfg(feature = "entity-graph")]
#[tokio::test(flavor = "multi_thread")]
async fn a_memory_that_moves_under_lg_run_is_searchable() -> TestResult {
    use autumn_harvest_agent::memory::{EditKey, MemoryOp, MemoryScope, MemoryStore};
    use littleguy_stores::aletheia::AletheiaStores;
    let place = Place::new()?;
    let db = place.path("work/lg.db");
    {
        let old = littleguy_stores::SqliteStores::open(place.path("work/memory.db"))?;
        let op = MemoryOp::Add {
            block: String::from("memory"),
            text: String::from("bob | knows | carol"),
        };
        let scope = MemoryScope::new("agent:assistant/tester");
        old.apply(&scope, op, &EditKey::new("k1")).await?;
    }
    let output = place.lg().arg("--db").arg(&db).arg("hello").output()?;
    assert!(output.status.success(), "{output:?}");
    let embedder = std::sync::Arc::new(littleguy_core::embed::HashingEmbedder::default());
    let stores = AletheiaStores::open(place.path("work/memory.aletheia"), embedder, 0).await?;
    // Nothing waits: the task did both passes.
    assert_eq!(stores.link_entities().await?, 0);
    let settings = littleguy_stores::aletheia::reembed::Settings::default();
    assert_eq!(stores.fill(&settings).await?, 0);
    assert!(
        stores
            .health()
            .await?
            .labels
            .iter()
            .any(|label| label.label == "Entity")
    );
    Ok(())
}
