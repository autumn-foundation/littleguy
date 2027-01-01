//! A reflex counts its log only when a verdict decides (ADR
//! `sql-profiling`).
//!
//! The verdict of a reflex reads each op that it ever met. It once read them
//! at each call that a rule looks for, also when the op had its three texts
//! already. So the work of one search grew with the age of the log.
//!
//! The test runs one op of a real `lg serve` with a model on a loopback
//! port, and counts the statements through the socket.

// The test writes each request on the Unix socket itself.
#![cfg(unix)]
#![cfg(all(feature = "reflexes", feature = "openai", feature = "grep-files"))]

use std::error::Error;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

/// The searches of the op, each for another name.
const SEARCHES: usize = 8;

/// The texts that reach one op, and the two reads of the verdict for each:
/// one before the call, and one when its text joins the result.
const TEXTS: u64 = 3;
const READS: u64 = 2;

/// The end of the statement that counts the ops of a reflex.
const COUNT: &str = "GROUP BY held, settled";

const CONFIG: &str = r#"owner = "tester"
[memory]
enabled = true
[[reflex]]
name = "index"
when = { move = "searches", symbol = true }
then = { say = "Ask the index first." }
expect_none = { move = "searches", symbol = true }
"#;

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

/// Answers one call of the model: the next search, or the end of the op.
fn answer(stream: &mut TcpStream) -> TestResult {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut length = 0;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line)?;
        let Some((name, value)) = line.trim().split_once(':') else {
            // The request line has no colon before its path, and the empty
            // line ends the head.
            if line.trim().is_empty() {
                break;
            }
            continue;
        };
        if name.eq_ignore_ascii_case("content-length") {
            length = value.trim().parse()?;
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    let request: Value = serde_json::from_slice(&body)?;
    let messages = request["messages"].as_array().ok_or("no messages")?;
    let done = messages.iter().filter(|one| one["role"] == "tool").count();
    let (delta, finish) = if done < SEARCHES {
        let input = json!({"pattern": format!("start_booking_{done}")}).to_string();
        let call = json!({"index": 0, "id": format!("call_{done}"), "type": "function",
            "function": {"name": "grep_files", "arguments": input}});
        (json!({ "tool_calls": [call] }), "tool_calls")
    } else {
        (json!({"content": "Done."}), "stop")
    };
    let chunk = json!({"id": "c", "object": "chat.completion.chunk",
        "choices": [{"index": 0, "delta": delta, "finish_reason": finish}]});
    write!(
        stream,
        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n\
         data: {chunk}\n\ndata: [DONE]\n\n"
    )?;
    Ok(())
}

/// How often the daemon counted the ops of a reflex so far.
fn counts(socket: &Path) -> TestResult<u64> {
    let answer = ask(socket, &json!({"kind": "sql_profile"}))?;
    Ok(answer["profile"]["statements"]
        .as_array()
        .ok_or("no profile")?
        .iter()
        .filter(|stat| stat["sql"].as_str().is_some_and(|sql| sql.ends_with(COUNT)))
        .filter_map(|stat| stat["runs"].as_u64())
        .sum())
}

#[test]
fn an_op_with_its_three_texts_counts_no_log() -> TestResult {
    let home = tempfile::tempdir()?;
    let file = home.path().join("lg.toml");
    std::fs::write(&file, CONFIG)?;
    let model = TcpListener::bind("127.0.0.1:0")?;
    let at = model.local_addr()?;
    std::thread::spawn(move || {
        for mut stream in model.incoming().flatten() {
            if let Err(error) = answer(&mut stream) {
                eprintln!("the model failed: {error}");
            }
        }
    });
    let socket = home.path().join("lg.sock");
    let _daemon = Running(
        Command::new(env!("CARGO_BIN_EXE_lg"))
            .arg("--socket")
            .arg(&socket)
            .args(["serve", "--model", "openai", "--model-name", "gpt-5"])
            .arg("--config")
            .arg(&file)
            .arg("--db")
            .arg(home.path().join("lg.db"))
            .env("HOME", home.path())
            .env("LG_LOG", "warn")
            .env("OPENAI_API_KEY", "none")
            .env("LG_BASE_URL", format!("http://{at}/v1"))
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
    let message = json!({"kind": "chat", "message_id": "cli-1", "text": "Find the booking."});
    let answer = ask(&socket, &message)?;
    assert_ne!(answer["kind"], "error", "{answer}");
    // Each later search meets the rule too, and is what the rule expects to
    // stop.
    assert_eq!(counts(&socket)?, TEXTS * READS);
    Ok(())
}
