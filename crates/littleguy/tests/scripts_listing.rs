//! The scripts listing runs the same statements whatever the size of the
//! library (ADR `sql-profiling`).
//!
//! One view of a goals, skills, patches or scripts tab reads the listing
//! twice. A read of the draft, the vet and the exit codes of each script on
//! its own runs a few statements per script and one per waiting draft.
//!
//! The test counts through the socket of a real `lg serve`, so the counts
//! are those of the page.

// The tests write each request on the Unix socket themselves.
#![cfg(unix)]
#![cfg(all(feature = "scripts", feature = "skills"))]

use std::error::Error;
use std::io::{BufRead as _, BufReader, Write as _};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use littleguy_stores::SqliteStores;
use littleguy_stores::scripts::{NewScriptRun, Script, ScriptDraft};
use littleguy_stores::skill_vets::{NewVet, SCRIPT};
use serde_json::{Value, json};

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

const CONFIG: &str = "owner = \"tester\"\n[ui]\nbind = \"127.0.0.1:0\"\n\
                      [sandbox]\nbackend = \"process\"\n[scripts]\n";

/// A usage that names the exit code 0 alone.
const USAGE: &str = r#"{"args":[],"exits":[{"code":0,"meaning":"done"}]}"#;

/// A running `lg serve`. A drop kills it.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        // The daemon may be gone already; then there is nothing to stop.
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Files a draft of `name` and returns its id.
fn draft(stores: &SqliteStores, name: &str) -> TestResult<i64> {
    let draft = ScriptDraft {
        id: 0,
        name: name.to_owned(),
        runtime: String::from("sh"),
        description: String::from("One script of the library"),
        code: format!("echo {name}\n"),
        created_ms: 1,
        usage: USAGE.to_owned(),
        purpose: String::new(),
    };
    Ok(stores.add_script_draft(name, &draft, 1)?)
}

/// Fills `home` with `count` kept scripts of the assistant, each with a vet
/// and a run that its usage does not name, `count` adds of the owner, and
/// `count` drafts that wait.
fn library(home: &Path, count: usize) -> TestResult {
    let stores = SqliteStores::open(home.join("memory.db"))?;
    let folder = home.join("scripts");
    std::fs::create_dir_all(&folder)?;
    for n in 0..count {
        let name = format!("kept-{n}");
        let id = draft(&stores, &name)?;
        stores.add_vet(&NewVet {
            subject: SCRIPT,
            name: &name,
            draft: Some(id),
            digest: "any",
            verdict: "note",
            ops: "[]",
            note: None,
            prompt: "vet-1",
            model: "offline",
            usage: None,
            at_ms: 1,
        })?;
        let script = |name: &str, usage: &str| Script {
            name: name.to_owned(),
            runtime: String::from("sh"),
            description: String::from("One script of the library"),
            file: format!("{name}.sh"),
            sha256: String::from("0"),
            accepted_ms: 1,
            usage: usage.to_owned(),
        };
        stores.accept_script_draft(id, &script(&name, USAGE))?;
        std::fs::write(folder.join(format!("{name}.sh")), "echo\n")?;
        let run = NewScriptRun {
            key: &name,
            name: &name,
            args: &[],
            stdin: None,
            run_id: "r",
            outcome: "exited 7",
            duration_ms: 1,
            at_ms: 2,
        };
        stores.record_script_run(&run)?;
        let added = format!("added-{n}");
        stores.put_owner_script(&script(&added, ""))?;
        std::fs::write(folder.join(format!("{added}.sh")), "echo\n")?;
        draft(&stores, &format!("waiting-{n}"))?;
    }
    Ok(())
}

fn ask(socket: &Path, request: &Value) -> TestResult<Value> {
    let mut stream = UnixStream::connect(socket)?;
    stream.write_all(format!("{request}\n").as_bytes())?;
    let mut answer = String::new();
    BufReader::new(stream).read_line(&mut answer)?;
    Ok(serde_json::from_str(&answer)?)
}

/// The statements that the daemon ran on its stores so far.
fn statements(socket: &Path) -> TestResult<u64> {
    let answer = ask(socket, &json!({"kind": "sql_profile"}))?;
    Ok(answer["profile"]["statements"]
        .as_array()
        .ok_or("no profile")?
        .iter()
        .filter(|stat| stat["db"] == "stores")
        .filter_map(|stat| stat["runs"].as_u64())
        .sum())
}

/// The listing of a library of `count` scripts of each kind, and its
/// statements.
fn listing(count: usize) -> TestResult<(Value, u64)> {
    let home = tempfile::tempdir()?;
    library(home.path(), count)?;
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
    // The first listing opens the stores.
    ask(&socket, &json!({"kind": "scripts"}))?;
    let mut answer = Value::Null;
    let mut least = u64::MAX;
    // A poll of the daemon can land in one read, so the least one counts.
    for _ in 0..3 {
        let before = statements(&socket)?;
        answer = ask(&socket, &json!({"kind": "scripts"}))?;
        least = least.min(statements(&socket)? - before);
    }
    Ok((answer, least))
}

#[test]
fn the_listing_runs_the_same_statements_for_a_large_library() -> TestResult {
    let (small, few) = listing(2)?;
    let (large, many) = listing(12)?;
    for (answer, count) in [(&small, 2), (&large, 12)] {
        let scripts = answer["scripts"].as_array().ok_or("no scripts")?;
        assert_eq!(scripts.len(), 2 * count, "{answer}");
        assert_eq!(answer["drafts"].as_array().map(Vec::len), Some(count));
        // Each script shows the parts that the batched reads bring.
        for script in scripts {
            let kept = script["name"]
                .as_str()
                .is_some_and(|name| name.starts_with("kept-"));
            assert_eq!(script["vet"].is_object(), kept, "{script}");
            let codes = if kept { json!([7]) } else { Value::Null };
            let shown = script.get("unnamed_exits").cloned().unwrap_or_default();
            assert!(shown == codes || (!kept && shown == json!([])), "{script}");
        }
    }
    assert_eq!(
        few, many,
        "the listing of 24 scripts and 12 drafts ran {many} statements, and that of 4 and 2 ran \
         {few}"
    );
    Ok(())
}
