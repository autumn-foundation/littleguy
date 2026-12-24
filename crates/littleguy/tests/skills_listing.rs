//! The skills listing runs the same statements whatever the size of the
//! library (ADR `sql-profiling`).
//!
//! Each view of the goals, skills, patches and scripts tabs reads the
//! listing. A read of the vet, the drafts and the trials of each item on
//! its own runs a few statements per skill, per draft and per eval run.
//!
//! The test counts through the socket of a real `lg serve`, so the counts
//! are those of the page.

// The tests write each request on the Unix socket themselves.
#![cfg(unix)]
#![cfg(feature = "skills")]

use std::error::Error;
use std::io::{BufRead as _, BufReader, Write as _};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use littleguy_stores::SqliteStores;
use littleguy_stores::skill_drafts::{DraftEvals, DraftShape};
use littleguy_stores::skill_evals::{Arm, Ending, Trial};
use littleguy_stores::skill_vets::{NewVet, SKILL};
use serde_json::{Value, json};

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

const CONFIG: &str = "owner = \"tester\"\n[ui]\nbind = \"127.0.0.1:0\"\n[refine]\n\
                      [skills.evals]\non = false\n";

/// A merge of two skills, as a draft keeps it.
const MERGE: &str = r#"{"cluster":"c","sources":[{"name":"one","kept_mean":900},{"name":"two","kept_mean":null}],"case_sources":[0],"sections":[]}"#;

/// A running `lg serve`. A drop kills it.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        // The daemon may be gone already; then there is nothing to stop.
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Files a draft of `name` with its vet, runs its evals, and returns its
/// id and its body.
fn draft(stores: &SqliteStores, name: &str) -> TestResult<(i64, String)> {
    let body = format!("The steps of {name}.");
    let id = stores.add_shaped_skill_draft(
        name,
        name,
        "One skill of the library",
        &body,
        DraftEvals {
            null_hypothesis: "The agent asked for each step.",
            evals: r#"[{"task":"Do it.","checks":[{"contains":"done"}]}]"#,
        },
        DraftShape {
            merge_of: MERGE,
            ..DraftShape::NONE
        },
        1,
    )?;
    stores.add_vet(&NewVet {
        subject: SKILL,
        name,
        draft: Some(id),
        digest: "digest",
        verdict: "note",
        ops: "[]",
        note: None,
        prompt: "vet-1",
        model: "offline",
        usage: None,
        at_ms: 1,
    })?;
    let run = stores.next_eval_run()?.ok_or("the draft queued no run")?;
    stores.start_eval_run(run.id, 5, 200)?;
    for arm in [Arm::With, Arm::Without] {
        let trial = Trial {
            case_no: 0,
            arm,
            score: 900,
            status: 0,
            rounds: Some(1),
            tokens: None,
            ms: 1,
            started_ms: 1,
            skill_load: None,
        };
        stores.record_skill_trial(run.id, &trial, &[])?;
    }
    let ending = Ending {
        state: "gain",
        with_mean: Some(900),
        without_mean: Some(400),
        note: None,
    };
    stores.finish_eval_run(run.id, ending, 1)?;
    Ok((id, body))
}

/// Fills `home` with `count` kept skills of the assistant, each from a
/// merge, and `count` merges that wait.
fn library(home: &Path, count: usize) -> TestResult {
    let stores = SqliteStores::open(home.join("memory.db"))?;
    for n in 0..count {
        let name = format!("kept-{n}");
        let (id, body) = draft(&stores, &name)?;
        stores.accept_skill_draft(id, 1)?;
        let folder = home.join("skills").join(&name);
        std::fs::create_dir_all(&folder)?;
        std::fs::write(
            folder.join("SKILL.md"),
            format!(
                "---\nname: {name}\ndescription: \"One skill of the library\"\n\
                 author: littleguy\n---\n\n{body}\n"
            ),
        )?;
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

/// The listing of a library of `count` skills, and its statements.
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
    ask(&socket, &json!({"kind": "skills"}))?;
    let mut answer = Value::Null;
    let mut least = u64::MAX;
    // A poll of the daemon can land in one read, so the least one counts.
    for _ in 0..3 {
        let before = statements(&socket)?;
        answer = ask(&socket, &json!({"kind": "skills"}))?;
        least = least.min(statements(&socket)? - before);
    }
    Ok((answer, least))
}

#[test]
fn the_listing_runs_the_same_statements_for_a_large_library() -> TestResult {
    let (small, few) = listing(2)?;
    let (large, many) = listing(12)?;
    for (answer, count) in [(&small, 2), (&large, 12)] {
        for key in ["skills", "drafts"] {
            assert_eq!(
                answer[key].as_array().map(Vec::len),
                Some(count),
                "{key} of {answer}"
            );
        }
        assert_eq!(
            answer["consolidation"]["merges"].as_array().map(Vec::len),
            Some(count)
        );
        // Each item shows the parts that the batched reads bring.
        assert!(
            answer["skills"]
                .as_array()
                .into_iter()
                .flatten()
                .all(
                    |skill| skill["merged_from"].as_array().map(Vec::len) == Some(2)
                        && skill["vet"].is_object()
                )
        );
        assert!(
            answer["drafts"]
                .as_array()
                .into_iter()
                .flatten()
                .all(|draft| draft["evals"]["state"] == "gain")
        );
    }
    assert_eq!(
        few, many,
        "the listing of 12 skills and 12 drafts ran {many} statements, and that of 2 ran {few}"
    );
    Ok(())
}
