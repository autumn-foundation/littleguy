//! The tools of a project Sprite against a fake zerg: an HTTP server in
//! this process that keeps the work tree of the project Sprite in a
//! folder, and runs real git and real code there.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
#[cfg(feature = "subthreads")]
use std::time::Duration;

use autumn_harvest_agent::{ErrorKind, RunId, Tool, ToolContext, ToolEffect};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use super::super::tests::{Rig, rig_with, sh_git};
use super::super::zerg::{RunLines, Zerg};
use super::{CHECKPOINT_HEADS, SpriteCode};
use crate::projects::Projects;
use crate::projects::code::ProjectCode;
use crate::ticks::Attended;

pub const TOKEN: &str = "zmcp.mark.0123456789abcdef";

/// `run_code` with the place of [`SpriteCode`], and no sandbox.
fn code_of(projects: &Arc<Projects>) -> ProjectCode {
    let place = SpriteCode::new(Arc::clone(projects));
    ProjectCode::new(None, Arc::clone(projects), vec![Box::new(place)])
}

/// What the fake zerg keeps.
#[derive(Debug, Default)]
pub struct State {
    /// The work tree of the project Sprite of `app`.
    tree: PathBuf,
    /// The folder of the checkpoints.
    saved: PathBuf,
    /// The checkpoints, oldest first: id and comment.
    checkpoints: Vec<(String, String)>,
    /// The finished runs: key, exit and log.
    runs: BTreeMap<String, (i32, String)>,
    /// The keys that still run.
    running: BTreeSet<String>,
    /// Each op or sync that came, as `op` or `sync discard=<b>`.
    seen: Vec<String>,
    /// Whether each sync bundle that came needs a commit of the Sprite.
    needs_base: Vec<bool>,
    /// Each run key that came.
    keys: Vec<String>,
    /// The answers of the polls of a job, in order. The last one stays.
    polls: VecDeque<Value>,
    /// How many calls of each op fail before one passes.
    failing: BTreeMap<String, u32>,
    /// The side thread whose Sprite this is, or `None` for the shared one. A
    /// call for another one gets the 404 of zerg.
    thread: Option<String>,
    /// Whether zerg removed the Sprite.
    gone: bool,
    /// Whether `read` and `list` fail as a Sprite that does not answer.
    down: bool,
    /// Whether `start` answers 400, once its failures are over.
    refuses_start: bool,
    /// A sync notes whether the checkout of the thread with this number is
    /// held while it runs.
    #[cfg(feature = "subthreads")]
    watch: Option<(Arc<crate::subthreads::holds::Holds>, u64)>,
    /// Whether a job runs its code, and the folder that comes first on its
    /// `PATH`. Without it, a poll answers from `polls`.
    #[cfg(feature = "mutants")]
    pub real: Option<PathBuf>,
    /// The process and the end of each job that ran its code.
    #[cfg(feature = "mutants")]
    pub jobs: BTreeMap<String, (u32, Option<(i32, String)>)>,
}

#[cfg(all(feature = "mutants", target_os = "linux"))]
impl State {
    /// Makes the next `times` calls of the op `op` fail.
    pub fn fail(&mut self, op: &str, times: u32) {
        self.failing.insert(op.to_owned(), times);
    }
}

/// A fake zerg with the project Sprite of `app`.
#[derive(Clone)]
pub struct Fake {
    pub base: String,
    pub state: Arc<Mutex<State>>,
}

impl Fake {
    pub async fn start(root: &Path) -> Self {
        let tree = root.join("sprite/project");
        let saved = root.join("sprite/saved");
        std::fs::create_dir_all(&tree).unwrap();
        std::fs::create_dir_all(&saved).unwrap();
        let state = Arc::new(Mutex::new(State {
            tree,
            saved,
            ..State::default()
        }));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let shared = Arc::clone(&state);
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                let state = Arc::clone(&shared);
                tokio::spawn(async move { serve(socket, &state).await });
            }
        });
        Self { base, state }
    }

    pub fn tree(&self) -> PathBuf {
        self.state.lock().unwrap().tree.clone()
    }

    fn seen(&self) -> Vec<String> {
        self.state.lock().unwrap().seen.clone()
    }

    fn needs_base(&self) -> Vec<bool> {
        self.state.lock().unwrap().needs_base.clone()
    }
}

/// Reads one request: its first line, its headers and its body, plain or
/// chunked.
async fn request(socket: &mut TcpStream) -> Option<(String, BTreeMap<String, String>, Vec<u8>)> {
    let mut bytes = Vec::new();
    let mut buf = vec![0_u8; 65_536];
    let head_end = loop {
        if let Some(at) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
            break at;
        }
        let n = socket.read(&mut buf).await.ok()?;
        if n == 0 {
            return None;
        }
        bytes.extend_from_slice(&buf[..n]);
    };
    let head = String::from_utf8_lossy(&bytes[..head_end]).into_owned();
    let mut rest = bytes[head_end + 4..].to_vec();
    let mut lines = head.split("\r\n");
    let first = lines.next()?.to_owned();
    let headers: BTreeMap<String, String> = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_owned()))
        .collect();
    let body = if headers
        .get("transfer-encoding")
        .is_some_and(|v| v == "chunked")
    {
        let mut body = Vec::new();
        loop {
            while !rest.windows(2).any(|w| w == b"\r\n") {
                let n = socket.read(&mut buf).await.ok()?;
                rest.extend_from_slice(&buf[..n]);
            }
            let at = rest.windows(2).position(|w| w == b"\r\n")?;
            let size =
                usize::from_str_radix(String::from_utf8_lossy(&rest[..at]).trim(), 16).ok()?;
            rest.drain(..at + 2);
            while rest.len() < size + 2 {
                let n = socket.read(&mut buf).await.ok()?;
                rest.extend_from_slice(&buf[..n]);
            }
            if size == 0 {
                break body;
            }
            body.extend_from_slice(&rest[..size]);
            rest.drain(..size + 2);
        }
    } else {
        let length: usize = headers
            .get("content-length")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        while rest.len() < length {
            let n = socket.read(&mut buf).await.ok()?;
            if n == 0 {
                break;
            }
            rest.extend_from_slice(&buf[..n]);
        }
        rest
    };
    Some((first, headers, body))
}

async fn answer(socket: &mut TcpStream, status: u16, kind: &str, body: &[u8]) {
    let head = format!(
        "HTTP/1.1 {status} X\r\ncontent-type: {kind}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        body.len()
    );
    socket.write_all(head.as_bytes()).await.ok();
    socket.write_all(body).await.ok();
    socket.shutdown().await.ok();
}

async fn json_answer(socket: &mut TcpStream, status: u16, value: &Value) {
    answer(
        socket,
        status,
        "application/json",
        value.to_string().as_bytes(),
    )
    .await;
}

/// Plain git in `dir`, with its status, stdout and stderr.
///
/// From version 2.47, a fetch leaves a clean-up of the packs behind in the
/// background. It writes in `.git` while a restore removes the tree, so
/// the restore fails with "Directory not empty". The clean-up is off here.
fn git(dir: &Path, args: &[&str]) -> (bool, Vec<u8>, String) {
    let output = std::process::Command::new("git")
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.symlinks=false",
            "-c",
            "maintenance.auto=false",
        ])
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    (
        output.status.success(),
        output.stdout,
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

/// Whether the contract takes `path`.
fn path_ok(path: &str, empty: bool) -> bool {
    if path.is_empty() {
        return empty;
    }
    path.len() <= 4096
        && path.split('/').all(|part| {
            !part.is_empty()
                && part != "."
                && part != ".."
                && !part.contains('\0')
                && !part.eq_ignore_ascii_case(".git")
        })
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

async fn serve(mut socket: TcpStream, state: &Arc<Mutex<State>>) {
    let Some((first, headers, body)) = request(&mut socket).await else {
        return;
    };
    let target = first
        .split_whitespace()
        .nth(1)
        .unwrap_or_default()
        .to_owned();
    if headers.get("authorization").map(String::as_str) != Some(&format!("Bearer {TOKEN}")) {
        return json_answer(&mut socket, 401, &json!({"error": "a bad token"})).await;
    }
    let (path, query) = target.split_once('?').unwrap_or((&target, ""));
    let Some(rest) = path.strip_prefix("/projects/") else {
        return json_answer(&mut socket, 404, &json!({"error": "no route"})).await;
    };
    let (project, route) = rest.split_once('/').unwrap_or((rest, ""));
    if project != "app" {
        return json_answer(&mut socket, 404, &json!({"error": "no project Sprite"})).await;
    }
    let query: BTreeMap<&str, &str> = query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .collect();
    let reached = {
        let state = state.lock().unwrap();
        !state.gone && state.thread.as_deref() == query.get("thread").copied()
    };
    if !reached {
        return json_answer(&mut socket, 404, &json!({"error": "no project Sprite"})).await;
    }
    if route == "sync" {
        #[cfg(feature = "subthreads")]
        look_at_checkout(state, "sync").await;
        if fails(state, "sync") {
            return json_answer(&mut socket, 502, &json!({"error": "a script failed"})).await;
        }
        let (status, value) = sync(state, query["commit"], query["discard"] == "true", &body);
        return json_answer(&mut socket, status, &value).await;
    }
    let Ok(op) = serde_json::from_slice::<Value>(&body) else {
        return json_answer(&mut socket, 400, &json!({"error": "a bad body"})).await;
    };
    let name = op["op"].as_str().unwrap_or_default().to_owned();
    state.lock().unwrap().seen.push(name.clone());
    #[cfg(feature = "subthreads")]
    if matches!(name.as_str(), "checkpoint" | "restore") {
        look_at_checkout(state, &name).await;
    }
    if name == "run" {
        #[cfg(feature = "subthreads")]
        {
            let watch = state.lock().unwrap().watch.clone();
            if let Some((holds, seat)) = watch {
                let pinned = holds.runs_own_job("app", seat);
                let word = format!("run pinned={pinned}");
                state.lock().unwrap().seen.push(word);
            }
        }
        let (status, kind, bytes) = run(state, &op);
        return answer(&mut socket, status, kind, &bytes).await;
    }
    if matches!(name.as_str(), "start" | "poll" | "stop") {
        let (status, value) = job(state, &name, &op);
        return json_answer(&mut socket, status, &value).await;
    }
    if fails(state, &name) {
        return json_answer(&mut socket, 502, &json!({"error": "a script failed"})).await;
    }
    if state.lock().unwrap().down && (name == "read" || name == "list") {
        return json_answer(
            &mut socket,
            502,
            &json!({"error": "the Sprite did not answer"}),
        )
        .await;
    }
    let (status, value) = ops(state, &name, &op);
    json_answer(&mut socket, status, &value).await;
}

/// Notes whether the checkout that a test watches is held during `call`.
#[cfg(feature = "subthreads")]
async fn look_at_checkout(state: &Arc<Mutex<State>>, call: &str) {
    let watch = state.lock().unwrap().watch.clone();
    if let Some((holds, seat)) = watch {
        let turn = holds.checkout("app", seat);
        let held = tokio::time::timeout(Duration::from_millis(20), turn)
            .await
            .is_err();
        let word = format!("{call} held={held}");
        state.lock().unwrap().seen.push(word);
    }
}

/// Whether the next call of the op `name` fails. It counts the failure.
fn fails(state: &Arc<Mutex<State>>, name: &str) -> bool {
    let failing = &mut state.lock().unwrap().failing;
    let left = failing.get_mut(name).filter(|left| **left > 0);
    left.is_some_and(|left| {
        *left -= 1;
        true
    })
}

fn sync(state: &Arc<Mutex<State>>, commit: &str, discard: bool, bundle: &[u8]) -> (u16, Value) {
    let tree = {
        let mut state = state.lock().unwrap();
        state.seen.push(format!("sync discard={discard}"));
        // The header names each commit that the bundle needs after a `-`,
        // and an empty line ends it.
        let needs = bundle
            .split(|byte| *byte == b'\n')
            .take_while(|line| !line.is_empty())
            .any(|line| line.starts_with(b"-"));
        state.needs_base.push(needs);
        state.tree.clone()
    };
    if !tree.join(".git").is_dir() {
        git(&tree, &["init", "-q"]);
    }
    let (_, status, _) = git(&tree, &["status", "--porcelain"]);
    if !discard && git(&tree, &["rev-parse", "-q", "--verify", "HEAD"]).0 && !status.is_empty() {
        return (
            409,
            json!({"error": "the work tree has changes", "dirty": true}),
        );
    }
    let file = tree.parent().unwrap().join("sync.bundle");
    std::fs::write(&file, bundle).unwrap();
    let (ok, _, why) = git(
        &tree,
        &[
            "fetch",
            "-q",
            file.to_str().unwrap(),
            "+refs/lg/sync:refs/lg/sync",
        ],
    );
    // zerg answers 400 for a bundle that the Sprite cannot fetch.
    if !ok {
        return (400, json!({"error": why}));
    }
    let (_, head, _) = git(&tree, &["rev-parse", "refs/lg/sync"]);
    if String::from_utf8_lossy(&head).trim() != commit {
        return (400, json!({"error": "the bundle holds another commit"}));
    }
    git(&tree, &["checkout", "-q", "--force", "--detach", commit]);
    git(&tree, &["reset", "-q", "--hard", commit]);
    git(&tree, &["clean", "-q", "-f", "-d"]);
    (200, json!({"head": commit}))
}

fn run(state: &Arc<Mutex<State>>, op: &Value) -> (u16, &'static str, Vec<u8>) {
    let key = op["key"].as_str().unwrap_or_default().to_owned();
    let (tree, done, running) = {
        let mut state = state.lock().unwrap();
        state.keys.push(key.clone());
        (
            state.tree.clone(),
            state.runs.get(&key).cloned(),
            state.running.contains(&key),
        )
    };
    if running {
        return (
            409,
            "application/json",
            br#"{"error":"the key runs"}"#.to_vec(),
        );
    }
    let hash: String = <sha2::Sha256 as sha2::Digest>::digest(key.as_bytes())
        .iter()
        .fold(String::new(), |mut out, byte| {
            write!(out, "{byte:02x}").unwrap();
            out
        });
    if let Some((exit, log)) = done {
        let lines = format!(
            "{}\n{}\n",
            json!({"stream": "stdout", "text": log}),
            json!({"exit": exit, "log": hash, "replayed": true})
        );
        return (200, "application/x-ndjson", lines.into_bytes());
    }
    let runtime = op["runtime"].as_str().unwrap_or_default();
    let output = std::process::Command::new(runtime)
        .arg("-c")
        .arg(op["code"].as_str().unwrap_or_default())
        .current_dir(&tree)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let exit = output.status.code().unwrap_or(1);
    state
        .lock()
        .unwrap()
        .runs
        .insert(key, (exit, format!("{stdout}{stderr}")));
    let lines = format!(
        "{}\n{}\n{}\n",
        json!({"stream": "stdout", "text": stdout}),
        json!({"stream": "stderr", "text": stderr}),
        json!({"exit": exit, "log": hash})
    );
    (200, "application/x-ndjson", lines.into_bytes())
}

/// The job ops: a start keeps its key, and each poll takes the next answer.
fn job(state: &Arc<Mutex<State>>, name: &str, op: &Value) -> (u16, Value) {
    #[cfg(feature = "mutants")]
    let real = state.lock().unwrap().real.clone();
    #[cfg(feature = "mutants")]
    if let Some(bin) = real {
        return real_job(state, &bin, name, op);
    }
    let mut state = state.lock().unwrap();
    if let Some(left) = state.failing.get_mut(name).filter(|left| **left > 0) {
        *left -= 1;
        return (502, json!({"error": "input/output error"}));
    }
    let key = op["key"].as_str().unwrap_or_default().to_owned();
    if name == "start" && state.refuses_start {
        return (400, json!({"error": "code is at most 1 MiB"}));
    }
    if name == "start" {
        state.keys.push(key);
        return (200, json!({"state": "running", "log": "ab"}));
    }
    if !state.keys.contains(&key) {
        return (400, json!({"error": "no run of this project has that key"}));
    }
    if name == "stop" {
        state.polls = VecDeque::from([seen_job(&json!(143), &json!("stopped"), "half\n")]);
        return (200, json!({"stopping": true}));
    }
    let next = if state.polls.len() > 1 {
        state.polls.pop_front()
    } else {
        state.polls.front().cloned()
    };
    (
        200,
        next.unwrap_or_else(|| seen_job(&Value::Null, &Value::Null, "so far\n")),
    )
}

/// The job ops on real code, with `bin` first on its `PATH`.
#[cfg(feature = "mutants")]
fn real_job(state: &Arc<Mutex<State>>, bin: &Path, name: &str, op: &Value) -> (u16, Value) {
    let key = op["key"].as_str().unwrap_or_default().to_owned();
    let mut held = state.lock().unwrap();
    if name == "start" {
        held.keys.push(key.clone());
        if held.jobs.contains_key(&key) {
            return (200, json!({"state": "running", "log": "ab"}));
        }
        let path = std::env::var("PATH").unwrap_or_default();
        let code = held
            .tree
            .parent()
            .unwrap()
            .join(format!("job{}", held.jobs.len()));
        std::fs::write(&code, op["code"].as_str().unwrap()).unwrap();
        let child = std::process::Command::new("bash")
            .arg(code)
            .current_dir(&held.tree)
            .env("PATH", format!("{}:{path}", bin.display()))
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        held.jobs.insert(key.clone(), (child.id(), None));
        drop(held);
        let state = Arc::clone(state);
        std::thread::spawn(move || {
            let output = child.wait_with_output().unwrap();
            let log = format!(
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            let end = (output.status.code().unwrap_or(143), log);
            if let Some(job) = state.lock().unwrap().jobs.get_mut(&key) {
                job.1 = Some(end);
            }
        });
        return (200, json!({"state": "running", "log": "ab"}));
    }
    let Some((pid, end)) = held.jobs.get(&key).cloned() else {
        return (400, json!({"error": "no run of this project has that key"}));
    };
    drop(held);
    if name == "stop" {
        std::process::Command::new("kill")
            .arg(pid.to_string())
            .status()
            .unwrap();
        return (200, json!({"stopping": true}));
    }
    let seen = end.map_or_else(
        || seen_job(&Value::Null, &Value::Null, ""),
        |(exit, log)| seen_job(&json!(exit), &json!("exited"), &log),
    );
    (200, seen)
}

/// The answer of a poll. A null `why` is a job that runs.
fn seen_job(exit: &Value, why: &Value, tail: &str) -> Value {
    let state = if why.is_null() { "running" } else { "ended" };
    json!({"state": state, "exit": exit, "why": why, "log": "ab", "size": tail.len(), "tail": tail})
}

fn ops(state: &Arc<Mutex<State>>, name: &str, op: &Value) -> (u16, Value) {
    let tree = state.lock().unwrap().tree.clone();
    let bad = |why: &str| (400, json!({"error": why}));
    match name {
        "list" => list(&tree, op),
        "read" => {
            let path = op["path"].as_str().unwrap_or_default();
            if !path_ok(path, false) {
                return bad("a bad path");
            }
            let Ok(bytes) = std::fs::read(tree.join(path)) else {
                return bad("not a file");
            };
            let offset = usize::try_from(op["offset"].as_u64().unwrap_or(0))
                .unwrap()
                .min(bytes.len());
            let end = (offset + 262_144).min(bytes.len());
            (
                200,
                json!({"size": bytes.len(), "offset": offset, "more": end < bytes.len(),
                       "base64": STANDARD.encode(&bytes[offset..end])}),
            )
        }
        "write" => {
            let files = op["files"].as_array().cloned().unwrap_or_default();
            for file in &files {
                let path = file["path"].as_str().unwrap_or_default();
                if !path_ok(path, false) {
                    return bad("a bad path");
                }
            }
            for file in &files {
                let full = tree.join(file["path"].as_str().unwrap_or_default());
                if file["delete"].as_bool().unwrap_or(false) {
                    std::fs::remove_file(full).ok();
                } else {
                    std::fs::create_dir_all(full.parent().unwrap()).unwrap();
                    let bytes = STANDARD.decode(file["base64"].as_str().unwrap()).unwrap();
                    std::fs::write(full, bytes).unwrap();
                }
            }
            (200, json!({"written": files.len()}))
        }
        "changes" => changes(&tree, op),
        "checkpoint" => {
            let count = state.lock().unwrap().checkpoints.len();
            let id = format!("v{}", count + 1);
            let saved = state.lock().unwrap().saved.join(&id);
            copy_dir(&tree, &saved);
            let comment = op["comment"].as_str().unwrap_or_default().to_owned();
            state
                .lock()
                .unwrap()
                .checkpoints
                .push((id.clone(), comment));
            (200, json!({"id": id}))
        }
        "checkpoints" => {
            let checkpoints = state.lock().unwrap().checkpoints.clone();
            let list: Vec<Value> = checkpoints
                .iter()
                .rev()
                .map(|(id, comment)| json!({"id": id, "created": "2026-12-17T00:00:00Z", "comment": comment}))
                .collect();
            (200, json!({"checkpoints": list}))
        }
        "restore" => {
            let id = op["id"].as_str().unwrap_or_default();
            let saved = state.lock().unwrap().saved.join(id);
            if !saved.is_dir() {
                return bad("no such checkpoint");
            }
            std::fs::remove_dir_all(&tree).unwrap();
            copy_dir(&saved, &tree);
            (200, json!({"restored": id}))
        }
        _ => bad("an unknown op"),
    }
}

/// The `list` op: the entries of one folder of the tree.
fn list(tree: &Path, op: &Value) -> (u16, Value) {
    let path = op["path"].as_str().unwrap_or_default();
    if !path_ok(path, true) {
        return (400, json!({"error": "a bad path"}));
    }
    let Ok(read) = std::fs::read_dir(tree.join(path)) else {
        return (400, json!({"error": "no such folder"}));
    };
    let mut entries: Vec<String> = read
        .filter_map(Result::ok)
        .filter(|e| e.file_name() != ".git")
        .map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            if e.file_type().unwrap().is_dir() {
                format!("{name}/")
            } else {
                name
            }
        })
        .collect();
    entries.sort();
    (200, json!({"entries": entries, "more": false}))
}

/// The `changes` op: the files of the tree that differ from `base`.
fn changes(tree: &Path, op: &Value) -> (u16, Value) {
    let base = op["base"].as_str().unwrap_or_default();
    let (ok, names, why) = git(tree, &["diff", "--name-status", "-z", "--no-renames", base]);
    if !ok {
        return (502, json!({"error": why}));
    }
    let mut files = Vec::new();
    let parts: Vec<String> = names
        .split(|b| *b == 0)
        .filter(|p| !p.is_empty())
        .map(|p| String::from_utf8_lossy(p).into_owned())
        .collect();
    let mut paths: Vec<(String, bool)> = parts
        .chunks(2)
        .map(|pair| (pair[1].clone(), pair[0].starts_with('D')))
        .collect();
    let (_, others, _) = git(tree, &["ls-files", "-o", "--exclude-standard", "-z"]);
    paths.extend(
        others
            .split(|b| *b == 0)
            .filter(|p| !p.is_empty())
            .map(|p| (String::from_utf8_lossy(p).into_owned(), false)),
    );
    for (path, deleted) in paths {
        if deleted {
            files.push(json!({"path": path, "deleted": true}));
        } else {
            let file = tree.join(&path);
            let bytes = std::fs::read(&file).unwrap();
            #[cfg(unix)]
            let mode = std::os::unix::fs::PermissionsExt::mode(
                &std::fs::metadata(&file).unwrap().permissions(),
            );
            #[cfg(windows)]
            let mode = 0;
            files.push(json!({
                "path": path,
                "base64": STANDARD.encode(bytes),
                "executable": mode & 0o111 != 0,
            }));
        }
    }
    (200, json!({"files": files, "cut": false}))
}

/// The rig of `app` on a project Sprite of the fake zerg, and a second
/// project `local` with its checkout here.
pub async fn sprite_rig(unattended: bool) -> (Rig, Fake) {
    let root = tempfile::tempdir().unwrap().keep();
    let fake = Fake::start(&root).await;
    let base = fake.base.clone();
    let rig = rig_with(
        unattended,
        &[("run.sh", "echo ran\n")],
        |mut config| {
            config.projects[0].sprite = true;
            let mut local = config.projects[0].clone();
            local.name = String::from("local");
            local.sprite = false;
            local.unattended = false;
            config.projects.push(local);
            config
        },
        |projects| projects.with_zerg(Zerg::at(&base, String::from(TOKEN)).unwrap()),
    );
    (rig, fake)
}

fn ctx_of(run: &str, call: &str) -> ToolContext {
    ToolContext::new(RunId::new(run), String::from(call))
}

#[tokio::test]
async fn a_sync_moves_the_project_sprite_and_keeps_only_the_git_folder_here() {
    let (rig, fake) = sprite_rig(false).await;
    let synced = rig.ok("project_sync", json!({"project": "app"})).await;
    assert_eq!(synced["moved_to"], "refs/remotes/origin/main");
    assert_eq!(synced["sprite"], true);
    // The project Sprite has the files, and lg has no checkout.
    assert_eq!(
        std::fs::read_to_string(fake.tree().join("src/lib.rs")).unwrap(),
        "fn a() {}\nfn b() {}\n"
    );
    assert!(!rig.checkout().exists());
    let head = sh_git(&rig.remote, &["rev-parse", "refs/heads/main"]);
    let mirror = rig.dir.join(".git/app");
    assert_eq!(sh_git(&mirror, &["rev-parse", "refs/lg/box"]), head);
    assert!(fake.seen().contains(&String::from("sync discard=false")));
}

/// Commits `text` as `src/lib.rs` on `main` of the remote.
fn push_to_main(rig: &Rig, text: &str) {
    let other = rig.dir.join("other");
    if !other.exists() {
        let remote = rig.remote.to_string_lossy().into_owned();
        sh_git(&rig.dir, &["clone", "-q", &remote, "other"]);
    }
    std::fs::write(other.join("src/lib.rs"), text).unwrap();
    sh_git(&other, &["commit", "-qam", text]);
    sh_git(&other, &["push", "-q", "origin", "HEAD:main"]);
}

#[tokio::test]
async fn a_later_sync_sends_only_what_the_sprite_lacks() {
    let (rig, fake) = sprite_rig(false).await;
    let sync = json!({"project": "app"});
    rig.ok("project_sync", sync.clone()).await;
    push_to_main(&rig, "fn c() {}\n");
    rig.ok("project_sync", sync.clone()).await;
    let lib = || std::fs::read_to_string(fake.tree().join("src/lib.rs")).unwrap();
    assert_eq!(lib(), "fn c() {}\n");
    // Nothing is new here, and a discard still resets the work tree.
    std::fs::write(fake.tree().join("src/lib.rs"), "changed\n").unwrap();
    rig.ok("project_sync", json!({"project": "app", "discard": true}))
        .await;
    assert_eq!(lib(), "fn c() {}\n");
    assert_eq!(fake.needs_base(), [false, true, true]);
}

#[tokio::test]
async fn a_sprite_that_lost_the_base_gets_the_whole_history() {
    let (rig, fake) = sprite_rig(false).await;
    let sync = json!({"project": "app"});
    rig.ok("project_sync", sync.clone()).await;
    push_to_main(&rig, "fn c() {}\n");
    // zerg made a new Sprite, so the work tree is empty.
    std::fs::remove_dir_all(fake.tree()).unwrap();
    std::fs::create_dir_all(fake.tree()).unwrap();
    rig.ok("project_sync", sync).await;
    assert_eq!(
        std::fs::read_to_string(fake.tree().join("src/lib.rs")).unwrap(),
        "fn c() {}\n"
    );
    assert_eq!(fake.needs_base(), [false, true, false]);
}

#[tokio::test]
async fn read_edit_status_and_branch_go_through_zerg() {
    let (rig, fake) = sprite_rig(false).await;
    rig.ok("project_sync", json!({"project": "app"})).await;
    let top = rig.ok("project_read", json!({"project": "app"})).await;
    assert!(top["entries"].as_array().unwrap().contains(&json!("src/")));
    let folder = rig
        .ok("project_read", json!({"project": "app", "path": "src"}))
        .await;
    assert_eq!(folder["entries"], json!(["lib.rs"]));
    let file = rig
        .ok(
            "project_read",
            json!({"project": "app", "path": "src/lib.rs"}),
        )
        .await;
    assert_eq!(file["text"], "fn a() {}\nfn b() {}\n");
    let edited = rig
        .ok(
            "project_edit",
            json!({"project": "app", "edits": [
                {"path": "src/lib.rs", "old": "fn b() {}", "new": "fn b() { a() }"},
                {"path": "src/new.rs", "create": "pub fn n() {}\n"},
            ]}),
        )
        .await;
    assert!(edited["diff"].as_str().unwrap().contains("+fn b() { a() }"));
    assert_eq!(
        std::fs::read_to_string(fake.tree().join("src/new.rs")).unwrap(),
        "pub fn n() {}\n"
    );
    // An edit of .github never reaches zerg.
    let refused = rig
        .refused(
            "project_edit",
            json!({"project": "app", "edits": [{"path": ".github/x.yml", "create": "x"}]}),
        )
        .await;
    assert!(refused.contains(".github"), "{refused}");
    // A run deletes a file and adds one, which the status sees.
    std::fs::remove_file(fake.tree().join("run.sh")).unwrap();
    let status = rig.ok("project_status", json!({"project": "app"})).await;
    let changed = status["changed"].as_array().unwrap();
    assert!(changed.contains(&json!("M\tsrc/lib.rs")), "{changed:?}");
    assert!(changed.contains(&json!("A\tsrc/new.rs")), "{changed:?}");
    assert!(changed.contains(&json!("D\trun.sh")), "{changed:?}");
    assert!(status["diff"].as_str().unwrap().contains("pub fn n()"));
    let pushed = rig
        .ok(
            "propose_branch",
            json!({"project": "app", "topic": "fix", "message": "Fix b"}),
        )
        .await;
    assert_eq!(pushed["branch"], "lg/mark/fix");
    assert_eq!(
        rig.remote_file("lg/mark/fix", "src/new.rs"),
        "pub fn n() {}\n"
    );
    assert_eq!(
        rig.remote_file("lg/mark/fix", "src/lib.rs"),
        "fn a() {}\nfn b() { a() }\n"
    );
    let tree = sh_git(
        &rig.remote,
        &["ls-tree", "--name-only", "-r", "lg/mark/fix"],
    );
    assert!(!tree.lines().any(|line| line == "run.sh"), "{tree}");
    // The status after the push shows no change past the pushed head.
    let after = rig.ok("project_status", json!({"project": "app"})).await;
    assert_eq!(after["changed"], json!([]));
    assert_eq!(after["commits_past_base"], 1);
    // A second push with one more change adds one commit.
    std::fs::write(fake.tree().join("more.txt"), "more\n").unwrap();
    let again = rig
        .ok(
            "propose_branch",
            json!({"project": "app", "topic": "fix", "message": "More"}),
        )
        .await;
    // The files count from the base, so the branch lists each.
    assert!(
        again["files"]
            .as_array()
            .unwrap()
            .contains(&json!("more.txt"))
    );
    assert_eq!(rig.remote_file("lg/mark/fix", "more.txt"), "more\n");
    let commits = sh_git(&rig.remote, &["rev-list", "--count", "main..lg/mark/fix"]);
    assert_eq!(commits.trim(), "2");
    assert_eq!(
        rig.remote_file("lg/mark/fix", "src/new.rs"),
        "pub fn n() {}\n"
    );
}

#[tokio::test]
async fn a_create_never_overwrites_a_file_that_zerg_could_not_list() {
    let (rig, fake) = sprite_rig(false).await;
    rig.ok("project_sync", json!({"project": "app"})).await;
    // The read and the list both fail, so lg cannot tell that the file
    // exists. The create is refused, and the file stays.
    fake.state.lock().unwrap().down = true;
    let refused = rig
        .refused(
            "project_edit",
            json!({"project": "app", "edits": [
                {"path": "src/lib.rs", "create": "pub fn gone() {}\n"},
            ]}),
        )
        .await;
    assert!(refused.contains("did not answer"), "{refused}");
    assert!(!fake.seen().contains(&String::from("write")));
    assert_eq!(
        std::fs::read_to_string(fake.tree().join("src/lib.rs")).unwrap(),
        "fn a() {}\nfn b() {}\n"
    );
    // A file in a folder that does not exist is new, as before.
    fake.state.lock().unwrap().down = false;
    rig.ok(
        "project_edit",
        json!({"project": "app", "edits": [
            {"path": "deep/new/file.rs", "create": "pub fn n() {}\n"},
        ]}),
    )
    .await;
    assert_eq!(
        std::fs::read_to_string(fake.tree().join("deep/new/file.rs")).unwrap(),
        "pub fn n() {}\n"
    );
}

#[tokio::test]
async fn status_calls_at_once_each_build_their_own_index() {
    let (rig, fake) = sprite_rig(false).await;
    rig.ok("project_sync", json!({"project": "app"})).await;
    std::fs::write(fake.tree().join("src/lib.rs"), "fn a() {}\n").unwrap();
    let status = || rig.ok("project_status", json!({"project": "app"}));
    let (a, b, c, d) = tokio::join!(status(), status(), status(), status());
    let sees_the_change = |one: &Value| {
        assert!(
            one["diff"].as_str().unwrap().contains("-fn b() {}"),
            "{one}"
        );
    };
    sees_the_change(&a);
    sees_the_change(&b);
    sees_the_change(&c);
    sees_the_change(&d);
    // Each build removed its index file.
    let left: Vec<String> = std::fs::read_dir(rig.dir.join(".git/app"))
        .unwrap()
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("lg-sprite-index"))
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

#[tokio::test]
async fn the_list_of_every_project_never_shows_a_sprite_as_clean() {
    let (rig, fake) = sprite_rig(false).await;
    rig.ok("project_sync", json!({"project": "app"})).await;
    std::fs::write(fake.tree().join("new.txt"), "new\n").unwrap();
    let all = rig.ok("project_status", json!({})).await;
    let app = all["projects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["project"] == "app")
        .unwrap()
        .clone();
    // Unknown, with a note that says where to look, and never empty.
    assert_eq!(app["changed"], Value::Null, "{app}");
    assert!(
        app["changed_note"]
            .as_str()
            .unwrap()
            .contains("project_status"),
        "{app}"
    );
    // The project itself lists the change, with no note.
    let one = rig.ok("project_status", json!({"project": "app"})).await;
    assert!(
        one["changed"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c.as_str().unwrap().contains("new.txt")),
        "{one}"
    );
    assert!(one.get("changed_note").is_none(), "{one}");
}

#[tokio::test]
async fn the_shell_mode_never_points_at_the_typed_tools() {
    let root = tempfile::tempdir().unwrap().keep();
    let fake = Fake::start(&root).await;
    let base = fake.base.clone();
    let rig = rig_with(
        false,
        &[("run.sh", "echo ran\n")],
        |mut config| {
            config.projects[0].sprite = true;
            config.tools = littleguy_core::ProjectTools::Shell;
            config
        },
        |projects| projects.with_zerg(Zerg::at(&base, String::from(TOKEN)).unwrap()),
    );
    rig.ok("project_sync", json!({"project": "app"})).await;
    let names: Vec<String> = crate::projects::tools(&rig.projects)
        .iter()
        .map(|tool| tool.name().to_owned())
        .collect();
    assert!(
        !names.iter().any(|name| name == "project_edit"),
        "{names:?}"
    );
    // A run with a file to write says to write it with the code.
    let code = code_of(&rig.projects);
    let refused = code
        .execute(
            json!({"project": "app", "runtime": "bash", "code": "true",
                   "files": [{"path": "a", "content": "b"}]}),
            &ctx_of("r1", "c1"),
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(refused.contains("with the code"), "{refused}");
    assert!(!refused.contains("project_edit"), "{refused}");
    // A branch that changes .github says to restore it with run_code.
    std::fs::write(fake.tree().join(".github/workflows/ci.yml"), "on: evil\n").unwrap();
    let refused = rig
        .refused(
            "propose_branch",
            json!({"project": "app", "topic": "x", "message": "m"}),
        )
        .await;
    assert!(refused.contains("run_code"), "{refused}");
    assert!(!refused.contains("project_edit"), "{refused}");
}

#[cfg(unix)]
#[tokio::test]
async fn a_branch_from_a_project_sprite_keeps_the_executable_bit_of_the_sprite() {
    let (rig, fake) = sprite_rig(false).await;
    rig.ok("project_sync", json!({"project": "app"})).await;
    let chmod = |path: &str, bits: u32| {
        let file = fake.tree().join(path);
        let mut mode = std::fs::metadata(&file).unwrap().permissions();
        std::os::unix::fs::PermissionsExt::set_mode(&mut mode, bits);
        std::fs::set_permissions(&file, mode).unwrap();
    };
    // A new script, and a script of the base that gains the bit alone.
    std::fs::write(fake.tree().join("tool.sh"), "#!/bin/sh\n").unwrap();
    chmod("tool.sh", 0o755);
    chmod("run.sh", 0o755);
    let status = rig.ok("project_status", json!({"project": "app"})).await;
    let changed = status["changed"].as_array().unwrap();
    assert!(changed.contains(&json!("M\trun.sh")), "{status}");
    assert!(changed.contains(&json!("A\ttool.sh")), "{status}");
    rig.ok(
        "propose_branch",
        json!({"project": "app", "topic": "modes", "message": "Modes"}),
    )
    .await;
    let mode_of = |path: &str| {
        sh_git(&rig.remote, &["ls-tree", "lg/mark/modes", path])
            .split(' ')
            .next()
            .unwrap_or_default()
            .to_owned()
    };
    assert_eq!(mode_of("tool.sh"), "100755");
    assert_eq!(mode_of("run.sh"), "100755");
    assert_eq!(mode_of("src/lib.rs"), "100644");
    // A script that loses the bit loses it on the branch too.
    chmod("run.sh", 0o644);
    rig.ok(
        "propose_branch",
        json!({"project": "app", "topic": "modes", "message": "Back"}),
    )
    .await;
    assert_eq!(mode_of("run.sh"), "100644");
}

#[tokio::test]
async fn a_branch_from_a_project_sprite_keeps_every_check() {
    let (rig, fake) = sprite_rig(false).await;
    rig.ok("project_sync", json!({"project": "app"})).await;
    // A run can write .github: the push refuses it.
    std::fs::write(fake.tree().join(".github/workflows/ci.yml"), "on: evil\n").unwrap();
    let refused = rig
        .refused(
            "propose_branch",
            json!({"project": "app", "topic": "x", "message": "m"}),
        )
        .await;
    assert!(refused.contains(".github"), "{refused}");
    std::fs::write(fake.tree().join(".github/workflows/ci.yml"), "on: push\n").unwrap();
    // Windows reads `.github.` as `.github`: the push refuses it too.
    // It also makes no folder of that name, so the fake Sprite needs Unix.
    #[cfg(unix)]
    {
        std::fs::create_dir_all(fake.tree().join(".github./workflows")).unwrap();
        std::fs::write(fake.tree().join(".github./workflows/x.yml"), "on: evil\n").unwrap();
        let refused = rig
            .refused(
                "propose_branch",
                json!({"project": "app", "topic": "x", "message": "m"}),
            )
            .await;
        assert!(refused.contains(".github./workflows/x.yml"), "{refused}");
        std::fs::remove_dir_all(fake.tree().join(".github.")).unwrap();
    }
    // A house key in a file is refused.
    std::fs::write(fake.tree().join("key.txt"), "sk-live-0123456789").unwrap();
    let refused = rig
        .refused(
            "propose_branch",
            json!({"project": "app", "topic": "x", "message": "m"}),
        )
        .await;
    assert!(refused.contains("house key"), "{refused}");
    std::fs::remove_file(fake.tree().join("key.txt")).unwrap();
    let refused = rig
        .refused(
            "propose_branch",
            json!({"project": "app", "topic": "x", "message": "m"}),
        )
        .await;
    assert!(refused.contains("nothing to push"), "{refused}");
}

#[tokio::test]
async fn a_sync_keeps_a_dirty_project_sprite_unless_it_discards() {
    let (rig, fake) = sprite_rig(false).await;
    rig.ok("project_sync", json!({"project": "app"})).await;
    std::fs::write(fake.tree().join("src/lib.rs"), "changed\n").unwrap();
    let kept = rig.ok("project_sync", json!({"project": "app"})).await;
    assert_eq!(kept["moved_to"], Value::Null);
    assert!(kept["note"].as_str().unwrap().contains("discard"));
    assert_eq!(
        std::fs::read_to_string(fake.tree().join("src/lib.rs")).unwrap(),
        "changed\n"
    );
    rig.ok("project_sync", json!({"project": "app", "discard": true}))
        .await;
    assert_eq!(
        std::fs::read_to_string(fake.tree().join("src/lib.rs")).unwrap(),
        "fn a() {}\nfn b() {}\n"
    );
}

// The fake Sprite runs the code in the shell of this machine.
#[cfg(unix)]
#[tokio::test]
async fn run_code_with_a_project_runs_on_its_project_sprite_with_the_key_of_the_call() {
    let (rig, fake) = sprite_rig(false).await;
    rig.ok("project_sync", json!({"project": "app"})).await;
    let code = code_of(&rig.projects);
    assert_eq!(code.name(), "run_code");
    assert!(code.input_schema()["properties"]["project"].is_object());
    let ctx = ctx_of("r1", "c1");
    let input =
        json!({"project": "app", "runtime": "bash", "code": "sh run.sh; echo oops >&2; exit 3"});
    let ran = code.execute(input.clone(), &ctx).await.unwrap();
    assert_eq!(ran["exit_code"], 3);
    assert_eq!(ran["stdout"], "ran\n");
    assert_eq!(ran["stderr"], "oops\n");
    assert!(
        ran["log"]
            .as_str()
            .unwrap()
            .starts_with("/home/sprite/.lg-runs/")
    );
    // A retry of the same call replays, and runs nothing again.
    let again = code.execute(input, &ctx).await.unwrap();
    assert_eq!(again["replayed"], true);
    let keys = fake.state.lock().unwrap().keys.clone();
    assert_eq!(keys, vec![ctx.effect_key(), ctx.effect_key()]);
    // A key that still runs says so.
    fake.state
        .lock()
        .unwrap()
        .running
        .insert(ctx_of("r1", "c2").effect_key());
    let busy = code
        .execute(
            json!({"project": "app", "runtime": "bash", "code": "true"}),
            &ctx_of("r1", "c2"),
        )
        .await
        .unwrap_err();
    assert!(busy.to_string().contains("still runs"), "{busy}");
    // The earlier run of the key may have changed something.
    assert_eq!(busy.kind(), ErrorKind::Tool);
    // What a project Sprite does not take is refused before a call.
    let too_long = if cfg!(feature = "jobs") { 281 } else { 3_601 };
    for bad in [
        json!({"project": "app", "runtime": "ruby", "code": "1"}),
        json!({"project": "app", "runtime": "bash", "code": "1", "files": [{"path": "a", "text": "b"}]}),
        json!({"project": "app", "runtime": "bash", "code": "1", "timeout_secs": 0}),
        json!({"project": "app", "runtime": "bash", "code": "1", "timeout_secs": too_long}),
        json!({"runtime": "bash", "code": "1"}),
    ] {
        let error = code.execute(bad, &ctx_of("r1", "c3")).await.unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Refused, "{error}");
    }
    // A project in a local checkout runs nothing with no `[sandbox]`.
    let local = code
        .execute(
            json!({"project": "local", "runtime": "bash", "code": "true"}),
            &ctx_of("r1", "c4"),
        )
        .await
        .unwrap_err();
    assert!(local.to_string().contains("[sandbox]"), "{local}");
    assert_eq!(local.kind(), ErrorKind::Refused);
    let gone = code
        .execute(
            json!({"project": "gone", "runtime": "bash", "code": "true"}),
            &ctx_of("r1", "c5"),
        )
        .await
        .unwrap_err();
    assert!(gone.to_string().contains("not a project"), "{gone}");
}

/// ADR `a-refused-call-holds-nothing`: a script of zerg that failed may
/// have changed the project Sprite, so the outcome is unknown.
#[tokio::test]
async fn a_failure_on_the_project_sprite_is_an_unknown_outcome() {
    let (rig, fake) = sprite_rig(false).await;
    let fail = |op: &str| {
        let failing = &mut fake.state.lock().unwrap().failing;
        failing.insert(String::from(op), 1);
    };
    let app = json!({"project": "app"});
    fail("sync");
    rig.unsure("project_sync", app.clone()).await;
    rig.ok("project_sync", app.clone()).await;
    fail("write");
    let edits = json!([{"path": "src/new.rs", "create": "x"}]);
    rig.unsure("project_edit", json!({"project": "app", "edits": edits}))
        .await;
    fail("checkpoint");
    rig.unsure("project_checkpoint", app.clone()).await;
    rig.ok("project_checkpoint", app).await;
    fail("restore");
    rig.unsure(
        "project_restore",
        json!({"project": "app", "checkpoint": "v1"}),
    )
    .await;
    // The changes are only read before a push, so nothing changed.
    fail("changes");
    rig.refused(
        "propose_branch",
        json!({"project": "app", "topic": "a", "message": "m"}),
    )
    .await;
}

#[tokio::test]
async fn a_checkpoint_and_a_restore_move_the_base_of_the_changes_back() {
    let (rig, fake) = sprite_rig(false).await;
    rig.ok("project_sync", json!({"project": "app"})).await;
    let made = rig
        .ok(
            "project_checkpoint",
            json!({"project": "app", "comment": "clean"}),
        )
        .await;
    assert_eq!(made["checkpoint"], "v1");
    std::fs::write(fake.tree().join("src/lib.rs"), "broken\n").unwrap();
    let list = rig
        .ok("project_checkpoints", json!({"project": "app"}))
        .await;
    assert_eq!(list["checkpoints"][0]["comment"], "clean");
    let restored = rig
        .ok(
            "project_restore",
            json!({"project": "app", "checkpoint": "v1"}),
        )
        .await;
    assert_eq!(restored["restored"], "v1");
    assert!(restored["note"].as_str().unwrap().contains("count from"));
    assert_eq!(
        std::fs::read_to_string(fake.tree().join("src/lib.rs")).unwrap(),
        "fn a() {}\nfn b() {}\n"
    );
    let long = "x".repeat(201);
    assert!(
        rig.call(
            "project_checkpoint",
            json!({"project": "app", "comment": long})
        )
        .await
        .is_err()
    );
    // A checkpoint tool on a project without a project Sprite is refused.
    let refused = rig
        .refused("project_checkpoint", json!({"project": "local"}))
        .await;
    assert!(refused.contains("sprite = true"), "{refused}");
    // An unknown checkpoint is a refusal of zerg.
    let refused = rig
        .refused(
            "project_restore",
            json!({"project": "app", "checkpoint": "v9"}),
        )
        .await;
    assert!(refused.contains("no such checkpoint"), "{refused}");
}

/// Commits `text` to `path` on the `main` of the remote, as an upstream
/// change, and returns the commit.
fn upstream(rig: &Rig, path: &str, text: &str) -> String {
    let clone = tempfile::tempdir().unwrap();
    let dir = clone.path();
    sh_git(dir, &["clone", "-q", rig.remote.to_str().unwrap(), "."]);
    sh_git(dir, &["checkout", "-q", "main"]);
    std::fs::write(dir.join(path), text).unwrap();
    sh_git(dir, &["add", "-A"]);
    sh_git(dir, &["commit", "-q", "-m", "upstream"]);
    sh_git(dir, &["push", "-q", "origin", "main"]);
    sh_git(dir, &["rev-parse", "HEAD"])
}

/// The files that `branch` of the remote changes from its fork of `main`.
fn branch_files(rig: &Rig, branch: &str) -> String {
    let range = format!("main...{branch}");
    sh_git(&rig.remote, &["diff", "--name-only", &range])
}

#[tokio::test]
async fn a_branch_after_a_restore_holds_only_the_edits_of_the_checkpoint() {
    let (rig, fake) = sprite_rig(false).await;
    rig.ok("project_sync", json!({"project": "app"})).await;
    let old = sh_git(&rig.remote, &["rev-parse", "main"]);
    std::fs::write(fake.tree().join("src/new.rs"), "pub fn n() {}\n").unwrap();
    rig.ok("project_checkpoint", json!({"project": "app"}))
        .await;
    // The branch cannot revert `.github/`, so a wrong parent is refused.
    let new = upstream(&rig, ".github/workflows/ci.yml", "on: pull_request\n");
    assert_ne!(old, new);
    rig.ok("project_sync", json!({"project": "app", "discard": true}))
        .await;
    let restored = rig
        .ok(
            "project_restore",
            json!({"project": "app", "checkpoint": "v1"}),
        )
        .await;
    assert!(restored["note"].as_str().unwrap().contains(old.trim()));
    let status = rig.ok("project_status", json!({"project": "app"})).await;
    assert_eq!(status["head"], old.trim());
    assert_eq!(status["changed"], json!(["A\tsrc/new.rs"]));
    let pushed = rig
        .ok(
            "propose_branch",
            json!({"project": "app", "topic": "x", "message": "Add n"}),
        )
        .await;
    assert_eq!(pushed["files"], json!(["src/new.rs"]));
    assert_eq!(
        sh_git(&rig.remote, &["rev-parse", "lg/mark/x^"]).trim(),
        old.trim()
    );
    assert_eq!(branch_files(&rig, "lg/mark/x").trim(), "src/new.rs");
}

#[tokio::test]
async fn a_restore_goes_back_to_the_branch_that_the_checkpoint_followed() {
    let (rig, fake) = sprite_rig(false).await;
    rig.ok("project_sync", json!({"project": "app"})).await;
    std::fs::write(fake.tree().join("src/one.rs"), "pub fn one() {}\n").unwrap();
    // `v1` comes before the push, `v2` after it.
    rig.ok("project_checkpoint", json!({"project": "app"}))
        .await;
    let topic = json!({"project": "app", "topic": "x", "message": "Add one"});
    let first = rig.ok("propose_branch", topic).await["commit"].clone();
    rig.ok("project_checkpoint", json!({"project": "app"}))
        .await;
    upstream(&rig, "src/lib.rs", "fn upstream() {}\n");
    rig.ok("project_sync", json!({"project": "app", "discard": true}))
        .await;
    rig.ok(
        "project_restore",
        json!({"project": "app", "checkpoint": "v2"}),
    )
    .await;
    std::fs::write(fake.tree().join("src/two.rs"), "pub fn two() {}\n").unwrap();
    let topic = json!({"project": "app", "topic": "x", "message": "Add two"});
    rig.ok("propose_branch", topic).await;
    // The new commit goes on the pushed one, and reverts nothing.
    assert_eq!(
        json!(sh_git(&rig.remote, &["rev-parse", "lg/mark/x^"]).trim()),
        first
    );
    assert_eq!(
        branch_files(&rig, "lg/mark/x").trim(),
        "src/one.rs\nsrc/two.rs"
    );
    // `v1` does not know the push, so its head is the synced commit.
    rig.ok(
        "project_restore",
        json!({"project": "app", "checkpoint": "v1"}),
    )
    .await;
    let status = rig.ok("project_status", json!({"project": "app"})).await;
    assert_eq!(status["commits_past_base"], 0);
    assert_eq!(status["changed"], json!(["A\tsrc/one.rs"]));
}

#[tokio::test]
async fn a_restore_of_a_checkpoint_with_no_kept_head_moves_head_to_its_base() {
    let (rig, _fake) = sprite_rig(false).await;
    rig.ok("project_sync", json!({"project": "app"})).await;
    let old = sh_git(&rig.remote, &["rev-parse", "main"]);
    rig.ok("project_checkpoint", json!({"project": "app"}))
        .await;
    // An older lg kept the synced commit only.
    let mirror = rig.dir.join(".git/app");
    let head_ref = format!("refs/lg/{CHECKPOINT_HEADS}v1");
    sh_git(&mirror, &["update-ref", "-d", &head_ref]);
    upstream(&rig, "src/lib.rs", "fn upstream() {}\n");
    rig.ok("project_sync", json!({"project": "app"})).await;
    rig.ok(
        "project_restore",
        json!({"project": "app", "checkpoint": "v1"}),
    )
    .await;
    assert_eq!(sh_git(&mirror, &["rev-parse", "HEAD"]), old);
    assert_eq!(sh_git(&mirror, &["rev-parse", "refs/lg/box"]), old);
}

#[tokio::test]
async fn a_restore_of_a_checkpoint_that_lg_did_not_make_needs_a_sync() {
    let (rig, fake) = sprite_rig(false).await;
    rig.ok("project_sync", json!({"project": "app"})).await;
    {
        let mut state = fake.state.lock().unwrap();
        let saved = state.saved.join("v7");
        copy_dir(&state.tree, &saved);
        state.checkpoints.push((String::from("v7"), String::new()));
    }
    let restored = rig
        .ok(
            "project_restore",
            json!({"project": "app", "checkpoint": "v7"}),
        )
        .await;
    assert!(restored["note"].as_str().unwrap().contains("project_sync"));
    let refused = rig
        .refused(
            "propose_branch",
            json!({"project": "app", "topic": "x", "message": "m"}),
        )
        .await;
    assert!(refused.contains("project_sync"), "{refused}");
    let status = rig.ok("project_status", json!({"project": "app"})).await;
    assert!(status["note"].as_str().unwrap().contains("project_sync"));
}

#[tokio::test]
async fn a_drop_removes_only_the_git_folder_and_says_where_the_files_stay() {
    let (rig, fake) = sprite_rig(false).await;
    rig.ok("project_sync", json!({"project": "app"})).await;
    let dropped = rig.ok("project_drop", json!({"project": "app"})).await;
    assert!(
        dropped["note"]
            .as_str()
            .unwrap()
            .contains("Projects page of zerg")
    );
    assert!(!rig.dir.join(".git/app").exists());
    assert!(fake.tree().join("src/lib.rs").is_file());
    let refused = rig
        .refused(
            "project_edit",
            json!({"project": "app", "edits": [{"path": "a", "create": "b"}]}),
        )
        .await;
    assert!(refused.contains("project_sync"), "{refused}");
}

#[tokio::test]
async fn an_unwatched_write_needs_the_switch_of_its_project() {
    let (rig, _fake) = sprite_rig(false).await;
    let attended = Arc::new(Attended::default());
    attended.name("op");
    let projects = Arc::new(
        rig.projects
            .as_ref()
            .clone()
            .with_attended(Arc::clone(&attended)),
    );
    let tools = super::super::tools(&projects);
    let find = |name: &str| tools.iter().find(|tool| tool.name() == name).unwrap();
    // The run of a person syncs.
    find("project_sync")
        .execute(json!({"project": "app"}), &ctx_of("op", "c"))
        .await
        .unwrap();
    // A tick may not write in a project that is off, but it may read.
    let refused = find("project_edit")
        .execute(
            json!({"project": "app", "edits": [{"path": "a", "create": "b"}]}),
            &ctx_of("tick", "c"),
        )
        .await
        .unwrap_err();
    assert!(
        refused.to_string().contains("unattended = true"),
        "{refused}"
    );
    let code = code_of(&projects);
    let refused = code
        .execute(
            json!({"project": "app", "runtime": "bash", "code": "true"}),
            &ctx_of("tick", "c"),
        )
        .await
        .unwrap_err();
    assert!(
        refused.to_string().contains("unattended = true"),
        "{refused}"
    );
    find("project_read")
        .execute(
            json!({"project": "app", "path": "src/lib.rs"}),
            &ctx_of("tick", "c"),
        )
        .await
        .unwrap();
}

#[cfg(feature = "subthreads")]
mod own_sprite {
    use autumn_harvest_agent::AgentError;
    use littleguy_core::SubthreadId;
    use littleguy_core::subthread::MAIN_SEAT;

    use super::super::super::{Projects, threads};
    use super::*;
    use crate::subthreads::holds::Holds;

    /// The project tools of one conversation, and the Sprite that it reaches.
    pub(super) struct Chat {
        pub(super) projects: Arc<Projects>,
        pub(super) fake: Fake,
    }

    impl Chat {
        async fn at(rig: &Rig, holds: &Arc<Holds>, seat: u64) -> Self {
            let root = tempfile::tempdir().unwrap().keep();
            let fake = Fake::start(&root).await;
            let own = (seat != MAIN_SEAT).then(|| String::from("app"));
            fake.state.lock().unwrap().thread = own.as_ref().map(|_| seat.to_string());
            let projects = rig
                .projects
                .as_ref()
                .clone()
                .with_zerg(Zerg::at(&fake.base, String::from(TOKEN)).unwrap())
                .with_seat(seat, Arc::clone(holds))
                .with_own_sprite(own);
            Self {
                projects: Arc::new(projects),
                fake,
            }
        }

        pub(super) async fn call(&self, name: &str, mut input: Value) -> Result<Value, AgentError> {
            input["project"] = json!("app");
            let tools = super::super::super::tools(&self.projects);
            let tool = tools.iter().find(|tool| tool.name() == name).unwrap();
            tool.execute(input, &ctx_of("r", "c")).await
        }

        pub(super) async fn ok(&self, name: &str, input: Value) -> Value {
            self.call(name, input)
                .await
                .unwrap_or_else(|e| panic!("{name}: {e}"))
        }

        async fn write(&self, path: &str) {
            let edits = json!({"edits": [{"path": path, "create": "pub fn n() {}\n"}]});
            self.ok("project_edit", edits).await;
        }
    }

    pub(super) async fn chats() -> (Rig, Arc<Holds>, Chat, Chat, Chat) {
        let (rig, _) = sprite_rig(false).await;
        let holds = Arc::new(Holds::default());
        let main = Chat::at(&rig, &holds, MAIN_SEAT).await;
        let third = Chat::at(&rig, &holds, 3).await;
        let fourth = Chat::at(&rig, &holds, 4).await;
        (rig, holds, main, third, fourth)
    }

    fn mark(rig: &Rig, name: &str) -> String {
        sh_git(
            &rig.dir.join(".git/app"),
            &["for-each-ref", "--format=%(objectname)", name],
        )
    }

    #[tokio::test]
    async fn threads_with_their_own_sprites_code_in_one_project_at_once() {
        let (rig, _holds, main, third, fourth) = chats().await;
        let first = sh_git(&rig.remote, &["rev-parse", "refs/heads/main"]);
        for chat in [&main, &third] {
            chat.ok("project_sync", json!({})).await;
        }
        // A later sync of one thread moves no base of another one.
        let second = upstream(&rig, "src/lib.rs", "fn upstream() {}\n");
        fourth.ok("project_sync", json!({})).await;
        assert_eq!(mark(&rig, "refs/lg/box"), first);
        assert_eq!(mark(&rig, "refs/lg/seat/3/box"), first);
        assert_eq!(mark(&rig, "refs/lg/seat/4/box"), second);
        // No turn ends here, and each conversation writes its own Sprite.
        main.write("main.rs").await;
        third.write("third.rs").await;
        fourth.write("fourth.rs").await;
        assert!(third.fake.tree().join("third.rs").exists());
        assert!(!third.fake.tree().join("main.rs").exists());
        assert!(!main.fake.tree().join("third.rs").exists());
        for (chat, topic, own) in [
            (&third, "three", "third.rs"),
            (&fourth, "four", "fourth.rs"),
        ] {
            let status = chat.ok("project_status", json!({})).await;
            assert_eq!(status["changed"], json!([format!("A\t{own}")]));
            let push = json!({"topic": topic, "message": "Add a file"});
            chat.ok("propose_branch", push).await;
            let branch = format!("lg/mark/{topic}");
            assert!(branch_files(&rig, &branch).contains(own));
        }
        assert!(!branch_files(&rig, "lg/mark/four").contains("third.rs"));
        // The push of a thread is on record for its CI.
        let pushed = threads::pushed_last(
            &rig.dir,
            &rig.projects.config,
            "mark",
            "acme/app",
            "lg/mark/three",
        );
        let pushed = pushed.await.unwrap();
        assert_eq!((pushed.thread.get(), pushed.topic.as_str()), (3, "three"));
        for (repo, branch) in [
            ("acme/app", "lg/mark/none"),
            ("acme/app", "lg/other/three"),
            ("acme/other", "lg/mark/three"),
            ("acme/app", "main"),
        ] {
            let config = &rig.projects.config;
            assert_eq!(
                threads::pushed_last(&rig.dir, config, "mark", repo, branch).await,
                None
            );
        }
    }

    /// The runner of the mutant gate knows only the shared Sprite.
    #[cfg(feature = "mutants")]
    #[tokio::test]
    async fn the_mutant_gate_measures_no_branch_of_a_thread_with_its_own_sprite() {
        use crate::projects::gate::Gate;

        let (rig, _holds, main, third, _fourth) = chats().await;
        let stores = Arc::new(littleguy_stores::SqliteStores::open_in_memory().unwrap());
        for (chat, topic) in [(main, "one"), (third, "three")] {
            let gate = Gate {
                stores: Arc::clone(&stores),
                wake: Arc::default(),
            };
            let chat = Chat {
                projects: Arc::new(Projects::clone(&chat.projects).with_gate(gate)),
                fake: chat.fake,
            };
            chat.ok("project_sync", json!({})).await;
            chat.write("tests/new.rs").await;
            let push = json!({"topic": topic, "message": "Add a test"});
            let pushed = chat.ok("propose_branch", push).await;
            let state = if topic == "one" { "measuring" } else { "off" };
            assert_eq!(pushed["mutant_gate"]["state"], state, "{pushed}");
            let pr = json!({"topic": topic, "title": "A test", "body": "Adds a test."});
            chat.ok("open_pr", pr).await;
        }
        let runs = stores.mutant_runs(None, 10).unwrap();
        let branches: Vec<_> = runs.iter().map(|run| run.branch.as_str()).collect();
        assert_eq!(branches, ["lg/mark/one"]);
        let calls = rig.api.calls.lock().unwrap().clone();
        let body: Value = serde_json::from_slice(&calls.last().unwrap().body).unwrap();
        let text = body["body"].as_str().unwrap();
        assert!(text.contains("a project Sprite of its own"), "{text}");
    }

    /// A drop from the main chat removes the git folder that the threads
    /// share. It takes the checkout of each thread first.
    #[tokio::test]
    async fn a_thread_holds_its_checkout_while_a_call_moves_its_marks() {
        let (_rig, holds, _main, third, _fourth) = chats().await;
        third.fake.state.lock().unwrap().watch = Some((Arc::clone(&holds), 3));
        third.ok("project_sync", json!({})).await;
        let made = third.ok("project_checkpoint", json!({})).await;
        let back = json!({"checkpoint": made["checkpoint"]});
        third.ok("project_restore", back).await;
        let seen = third.fake.seen();
        for call in ["sync", "checkpoint", "restore"] {
            assert!(seen.contains(&format!("{call} held=true")), "{seen:?}");
        }
        // The lock goes back with the answer.
        let turn = holds.checkout("app", 3);
        assert!(
            tokio::time::timeout(Duration::from_secs(5), turn)
                .await
                .is_ok()
        );
    }

    #[tokio::test]
    async fn a_command_on_the_sprite_of_a_thread_pins_its_checkout() {
        let (_rig, holds, _main, third, _fourth) = chats().await;
        third.ok("project_sync", json!({})).await;
        third.fake.state.lock().unwrap().watch = Some((Arc::clone(&holds), 3));
        let code = code_of(&third.projects);
        let input = json!({"project": "app", "runtime": "bash", "code": "true"});
        code.execute(input, &ctx_of("r", "c")).await.unwrap();
        let seen = third.fake.seen();
        assert!(seen.contains(&String::from("run pinned=true")), "{seen:?}");
        assert!(!holds.runs_own_job("app", 3), "the pin ends with the run");
    }

    #[tokio::test]
    async fn an_ended_thread_leaves_nothing_once_its_sprite_is_gone() {
        let (rig, holds, _main, third, _fourth) = chats().await;
        third.ok("project_sync", json!({})).await;
        third.write("third.rs").await;
        let mut config = rig.projects.config.clone();
        config.git_url = format!("{}/git", third.fake.base);
        let logins = crate::projects::login::Logins::from(String::from(TOKEN));
        let id = SubthreadId::new(3).unwrap();
        let tidy = || threads::tidy(&rig.dir, id, &holds, Some((&config, &logins)));
        let folder = rig.dir.join(".sprite/app_3");
        tidy().await;
        assert!(folder.is_dir(), "the Sprite holds a change");
        // lg does not know the commit of a checkpoint that it did not make.
        let made = third.ok("project_checkpoint", json!({})).await["checkpoint"].clone();
        for refs in ["checkpoints", "checkpoint-heads"] {
            let made = format!("refs/lg/seat/3/{refs}/{}", made.as_str().unwrap());
            sh_git(&rig.dir.join(".git/app"), &["update-ref", "-d", &made]);
        }
        let back = json!({"checkpoint": made});
        third.ok("project_restore", back).await;
        assert_eq!(mark(&rig, "refs/lg/seat/3/box"), "");
        tidy().await;
        assert!(folder.is_dir(), "the Sprite holds files of an unknown base");
        third.fake.state.lock().unwrap().gone = true;
        tidy().await;
        assert!(!folder.exists());
        assert!(!rig.dir.join(".git/app/worktrees/3").exists());
        assert_eq!(mark(&rig, "refs/lg/seat/3/"), "");
    }
}

#[cfg(feature = "jobs")]
mod jobs {
    use std::time::Duration;

    use super::super::super::sprite_jobs::{
        Background, Pace, run_code_at, runs_cargo, start_at, takes,
    };
    use super::*;
    use crate::jobs::{JobId, Jobs, Places, StartJob};

    const PACE: Pace = Pace {
        first: Duration::from_millis(5),
        most: Duration::from_millis(20),
        give_up: Duration::from_millis(200),
    };

    /// Jobs with no `[jobs]` section: they run on project Sprites only.
    fn registry() -> Arc<Jobs> {
        Arc::new(Jobs::new(None, 2, None, false))
    }

    fn cargo_test(input: &Value) -> StartJob {
        let mut whole = json!({"project": "app", "runtime": "bash", "code": "cargo test"});
        whole
            .as_object_mut()
            .unwrap()
            .extend(input.as_object().unwrap().clone());
        serde_json::from_value(whole).unwrap()
    }

    async fn begin(rig: &Rig, jobs: &Arc<Jobs>, call: &str) -> JobId {
        let job = cargo_test(&json!({}));
        start_at(jobs, &rig.projects, job, &ctx_of("r1", call), (PACE, None))
            .await
            .unwrap()
    }

    async fn end(jobs: &Jobs, id: &JobId) -> Value {
        let view = jobs.wait(id.as_str(), Duration::from_secs(20)).await;
        view.unwrap()
    }

    #[tokio::test]
    async fn a_job_shows_its_output_while_it_runs_and_ends_with_its_exit() {
        let (rig, fake) = sprite_rig(false).await;
        let jobs = registry();
        let id = begin(&rig, &jobs, "c1").await;
        let mut view = Value::Null;
        for _ in 0..200 {
            view = jobs.status(id.as_str()).unwrap();
            if view["output_so_far"] == "so far\n" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(view["state"], "running");
        assert_eq!(view["output_so_far"], "so far\n");
        assert_eq!(view["project"], "app");
        // A retry of the call starts nothing more.
        assert_eq!(begin(&rig, &jobs, "c1").await, id);
        assert_eq!(fake.state.lock().unwrap().keys.len(), 1);
        fake.state.lock().unwrap().polls =
            VecDeque::from([seen_job(&json!(101), &json!("exited"), "1 failed\n")]);
        let ended = end(&jobs, &id).await;
        assert_eq!(ended["outcome"], "exited 101");
        assert_eq!(ended["exit_code"], 101);
        assert_eq!(ended["stdout"], "1 failed\n");
        assert_eq!(ended["log"], "/home/sprite/.lg-runs/ab.log");
    }

    #[cfg(feature = "subthreads")]
    #[tokio::test]
    async fn a_job_keeps_other_conversations_out_until_it_ends() {
        let (rig, fake) = sprite_rig(false).await;
        let holds = Arc::new(crate::subthreads::holds::Holds::default());
        let projects = rig.projects.as_ref().clone();
        let projects = Arc::new(projects.with_seat(3, Arc::clone(&holds)));
        let jobs = registry();
        let job = cargo_test(&json!({}));
        let id = start_at(&jobs, &projects, job, &ctx_of("r1", "c1"), (PACE, None))
            .await
            .unwrap();
        // The turn that started it ends.
        holds.release(3);
        assert_eq!(holds.take("app", 0), Err(3));
        fake.state.lock().unwrap().polls =
            VecDeque::from([seen_job(&json!(0), &json!("exited"), "")]);
        end(&jobs, &id).await;
        holds.take("app", 0).unwrap();
        // A thread with a Sprite of its own keeps nobody out.
        let own = rig.projects.as_ref().clone();
        let own = own
            .with_seat(4, Arc::clone(&holds))
            .with_own_sprite(Some(String::from("app")));
        fake.state.lock().unwrap().thread = Some(String::from("4"));
        let job = cargo_test(&json!({}));
        let ctx = ctx_of("r2", "c2");
        let id = start_at(&jobs, &Arc::new(own), job, &ctx, (PACE, None))
            .await
            .unwrap();
        holds.take("app", 0).unwrap();
        end(&jobs, &id).await;
    }

    /// The job can write a change after the drop looks, and a change with no
    /// checkout never reaches a branch.
    #[cfg(feature = "subthreads")]
    #[tokio::test]
    async fn no_cleanup_takes_the_checkout_of_a_thread_whose_job_runs() {
        use super::own_sprite::chats;
        use crate::projects::threads;

        let (rig, holds, main, third, _fourth) = chats().await;
        for chat in [&main, &third] {
            chat.ok("project_sync", json!({})).await;
        }
        let jobs = registry();
        let job = cargo_test(&json!({}));
        let ctx = ctx_of("r1", "c1");
        let id = start_at(&jobs, &third.projects, job, &ctx, (PACE, None))
            .await
            .unwrap();
        holds.release(3);
        let folder = rig.dir.join(".sprite/app_3");
        let mut config = rig.projects.config.clone();
        config.git_url = format!("{}/git", third.fake.base);
        let logins = crate::projects::login::Logins::from(String::from(TOKEN));
        let three = littleguy_core::SubthreadId::new(3).unwrap();
        threads::tidy(&rig.dir, three, &holds, Some((&config, &logins))).await;
        assert!(folder.is_dir(), "an archive takes no checkout of a job");
        let refused = main.call("project_drop", json!({})).await.unwrap_err();
        assert!(refused.to_string().contains("a job of"), "{refused}");
        assert!(folder.is_dir());
        third.fake.state.lock().unwrap().polls =
            VecDeque::from([seen_job(&json!(0), &json!("exited"), "")]);
        end(&jobs, &id).await;
        threads::tidy(&rig.dir, three, &holds, Some((&config, &logins))).await;
        assert!(!folder.exists(), "the job is over and wrote nothing");
        // A Sprite that is gone has nothing to lose, also with a job on record.
        third.ok("project_sync", json!({})).await;
        let _job = holds.own_job("app", 3);
        threads::tidy(&rig.dir, three, &holds, Some((&config, &logins))).await;
        assert!(folder.is_dir());
        third.fake.state.lock().unwrap().gone = true;
        threads::tidy(&rig.dir, three, &holds, Some((&config, &logins))).await;
        assert!(!folder.exists());
    }

    #[tokio::test]
    async fn a_failure_of_the_sprite_loses_no_job() {
        let (rig, fake) = sprite_rig(false).await;
        {
            let mut state = fake.state.lock().unwrap();
            state.failing = BTreeMap::from([
                (String::from("start"), 2),
                (String::from("poll"), 3),
                (String::from("stop"), 1),
            ]);
        }
        let jobs = registry();
        let id = begin(&rig, &jobs, "c1").await;
        assert!(jobs.cancel(id.as_str()).unwrap());
        let ended = end(&jobs, &id).await;
        assert_eq!(ended["outcome"], "cancelled");
        assert_eq!(ended["stdout"], "half\n");
    }

    /// Two jobs of one project can run at once, so the project alone does
    /// not say which one a failed poll belongs to.
    #[tokio::test]
    async fn a_failed_poll_names_its_job_in_the_log() {
        let log = tempfile::NamedTempFile::new().unwrap();
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(std::sync::Mutex::new(log.reopen().unwrap()))
            .finish();
        // The jobs of this test run on its own thread.
        let _log = tracing::subscriber::set_default(subscriber);
        let (rig, fake) = sprite_rig(false).await;
        {
            let mut state = fake.state.lock().unwrap();
            state.failing = BTreeMap::from([(String::from("poll"), 1)]);
            state.polls = VecDeque::from([seen_job(&json!(0), &json!("exited"), "")]);
        }
        let jobs = registry();
        let id = begin(&rig, &jobs, "c1").await;
        end(&jobs, &id).await;
        let text = std::fs::read_to_string(log.path()).unwrap();
        let line = text
            .lines()
            .find(|line| line.contains("a poll of a job failed"))
            .unwrap();
        assert!(line.contains(&format!("job={id} ")), "{line}");
    }

    #[tokio::test]
    async fn a_job_that_zerg_never_starts_leaves_no_job() {
        let (rig, fake) = sprite_rig(false).await;
        fake.state.lock().unwrap().failing = BTreeMap::from([(String::from("start"), 9)]);
        let jobs = registry();
        let ctx = ctx_of("r1", "c1");
        let error = start_at(
            &jobs,
            &rig.projects,
            cargo_test(&json!({})),
            &ctx,
            (PACE, None),
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("input/output error"), "{error}");
        assert_eq!(error.kind(), ErrorKind::Tool, "the code may run");
        for _ in 0..200 {
            if jobs.list(None)["jobs"] == json!([]) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(jobs.list(None)["jobs"], json!([]));
    }

    #[tokio::test]
    async fn each_end_of_zerg_reads_as_what_happened() {
        for (exit, why, outcome) in [
            (124, "timeout", "timed out"),
            (-1, "lost", "failed: the project Sprite lost it"),
            (143, "unwatched", "failed: zerg ended it"),
        ] {
            let (rig, fake) = sprite_rig(false).await;
            fake.state.lock().unwrap().polls =
                VecDeque::from([seen_job(&json!(exit), &json!(why), "")]);
            let jobs = registry();
            let id = begin(&rig, &jobs, "c1").await;
            let ended = end(&jobs, &id).await;
            let said = ended["outcome"].as_str().unwrap();
            assert!(said.starts_with(outcome), "{said}");
            assert_eq!(ended["exit_code"], Value::Null);
        }
        // A Sprite that never answers again ends the job here.
        let (rig, fake) = sprite_rig(false).await;
        fake.state.lock().unwrap().failing = BTreeMap::from([(String::from("poll"), u32::MAX)]);
        let jobs = registry();
        let id = begin(&rig, &jobs, "c1").await;
        let ended = end(&jobs, &id).await;
        assert!(
            ended["outcome"]
                .as_str()
                .unwrap()
                .contains("input/output error"),
            "{ended}"
        );
    }

    #[tokio::test]
    async fn a_job_that_a_project_sprite_does_not_take_never_starts() {
        let (rig, fake) = sprite_rig(false).await;
        let jobs = registry();
        for (bad, why) in [
            (json!({"project": "local"}), "sprite = true"),
            (json!({"project": "gone"}), "not a project"),
            (json!({"args": ["-q"]}), "`args`"),
            (json!({"runtime": "ruby"}), "runtimes"),
            (json!({"code": " "}), "`code`"),
            (json!({"timeout_secs": 14_401}), "14400"),
            (json!({"timeout_secs": 0}), "14400"),
        ] {
            let ctx = ctx_of("r1", "c1");
            let error = start_at(&jobs, &rig.projects, cargo_test(&bad), &ctx, (PACE, None))
                .await
                .unwrap_err();
            assert!(error.to_string().contains(why), "{error}");
            assert_eq!(error.kind(), ErrorKind::Refused, "{error}");
        }
        assert_eq!(fake.state.lock().unwrap().keys, Vec::<String>::new());
        // A tick needs the switch of the project, as for run_code.
        let attended = Arc::new(Attended::default());
        let projects = Arc::new(rig.projects.as_ref().clone().with_attended(attended));
        let ctx = ctx_of("tick", "c");
        let error = start_at(&jobs, &projects, cargo_test(&json!({})), &ctx, (PACE, None))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("unattended = true"), "{error}");
    }

    /// A start whose first answer was lost may run, also when zerg refuses
    /// the next try.
    #[tokio::test]
    async fn a_refusal_after_a_lost_answer_is_an_unknown_outcome() {
        for (lost, kind) in [(0, ErrorKind::Refused), (1, ErrorKind::Tool)] {
            let (rig, fake) = sprite_rig(false).await;
            {
                let mut state = fake.state.lock().unwrap();
                state.failing.insert(String::from("start"), lost);
                state.refuses_start = true;
            }
            let (job, ctx) = (cargo_test(&json!({})), ctx_of("r1", "c1"));
            let error = start_at(&registry(), &rig.projects, job, &ctx, (PACE, None))
                .await
                .unwrap_err();
            assert!(error.to_string().contains("1 MiB"), "{error}");
            assert_eq!(error.kind(), kind, "{lost}: {error}");
        }
    }

    #[tokio::test]
    async fn start_job_offers_a_project_with_no_jobs_section() {
        let (rig, _fake) = sprite_rig(false).await;
        let jobs = registry();
        let places = Places {
            sandbox: false,
            alerts: false,
            projects: Some(Arc::clone(&rig.projects)),
            waker: None,
        };
        let tools = crate::jobs::tools(&jobs, &places);
        let start = &tools[0];
        let schema = start.input_schema();
        assert_eq!(schema["required"], json!(["project", "runtime", "code"]));
        assert_eq!(schema["properties"]["project"]["enum"], json!(["app"]));
        assert!(schema["properties"]["files"].is_null());
        assert_eq!(start.effect(), ToolEffect::External);
        assert!(!start.uses_workspace());
        let input = json!({"project": "app", "runtime": "bash", "code": "cargo test"});
        let started = start.execute(input, &ctx_of("r1", "c1")).await.unwrap();
        assert_eq!(started["state"], "running");
        let error = start
            .execute(
                json!({"runtime": "bash", "code": "ls"}),
                &ctx_of("r1", "c2"),
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains("project"), "{error}");
    }

    #[tokio::test]
    async fn a_long_run_points_at_start_job() {
        let (rig, _fake) = sprite_rig(false).await;
        let code = code_of(&rig.projects);
        let input =
            json!({"project": "app", "runtime": "bash", "code": "true", "timeout_secs": 1800});
        let error = code.execute(input, &ctx_of("r1", "c1")).await.unwrap_err();
        assert!(error.to_string().contains("start_job"), "{error}");
        assert!(code.description().contains("start_job"));
    }

    fn background(jobs: &Arc<Jobs>, alerts: bool) -> Background {
        Background {
            jobs: Arc::clone(jobs),
            alerts,
            waker: None,
        }
    }

    #[test]
    fn a_cargo_build_is_a_job_and_a_quick_command_is_not() {
        for slow in [
            "cargo test",
            "cd crates/a && cargo clippy --all-targets -- -D warnings",
            "RUST_LOG=x timeout 600 cargo +nightly --locked nextest run",
            "set -e\nif ! cargo build; then exit 1; fi",
            "out=$(cargo check 2>&1)",
            "cargo fmt --check && cargo xtask ci",
            "~/.cargo/bin/cargo --config a=b bench | tail -5",
            "cargo \\\n  test",
            "RUSTFLAGS=\"-D warnings\" cargo clippy",
            "RUSTFLAGS='-C opt-level=0 -D warnings' A=\"b\" cargo test",
            "CARGO_TARGET_DIR=\"$PWD\"/target cargo test",
            "A=\"a \\\" b\" B='c\\' cargo test",
        ] {
            assert!(runs_cargo(slow), "{slow}");
        }
        for quick in [
            "ls",
            "cargo fmt --all",
            "cargo --version",
            "cargo tree -i serde | head",
            "# cargo test",
            "grep -rn 'cargo test' docs",
            "cat Cargo.toml",
            "echo cargo test",
            "RUSTFLAGS=\"-D warnings\" cargo tree",
            "MSG=\"run cargo test\" ./notify",
        ] {
            assert!(!runs_cargo(quick), "{quick}");
        }
        let call = |runtime: &str, code: &str, secs: Option<u64>| {
            takes(
                &json!({"runtime": runtime, "code": code, "timeout_secs": secs}),
                280,
            )
        };
        assert!(call("sh", "cargo test", Some(60)));
        assert!(!call("python3", "cargo test", None));
        assert!(!call("bash", "npm test", Some(280)));
        assert!(call("bash", "npm test", Some(281)));
    }

    #[tokio::test]
    async fn a_cargo_run_that_ends_soon_answers_with_its_end() {
        let (rig, fake) = sprite_rig(false).await;
        fake.state.lock().unwrap().polls =
            VecDeque::from([seen_job(&json!(101), &json!("exited"), "1 failed\n")]);
        let input = json!({"project": "app", "runtime": "bash", "code": "cargo test"});
        let jobs = background(&registry(), true);
        let times = (PACE, Duration::from_secs(20));
        let ended = run_code_at(&jobs, &rig.projects, &input, &ctx_of("r1", "c1"), times)
            .await
            .unwrap();
        assert_eq!(ended["exit_code"], 101);
        assert_eq!(ended["stdout"], "1 failed\n");
        assert_eq!(ended["log"], "/home/sprite/.lg-runs/ab.log");
    }

    #[tokio::test]
    async fn a_long_cargo_run_leaves_the_turn_and_goes_on() {
        let (rig, fake) = sprite_rig(false).await;
        let jobs = registry();
        let input = json!({"project": "app", "runtime": "bash", "code": "cargo test"});
        for (alerts, next) in [(true, crate::jobs::ALERT), (false, "Call job_wait")] {
            let answer = run_code_at(
                &background(&jobs, alerts),
                &rig.projects,
                &input,
                &ctx_of("r1", "c1"),
                (PACE, Duration::from_millis(100)),
            )
            .await
            .unwrap();
            assert_eq!(answer["state"], "running");
            assert_eq!(answer["output_so_far"], "so far\n");
            let note = answer["note"].as_str().unwrap();
            assert!(note.starts_with(next), "{note}");
        }
        // The second call was a retry of the first.
        assert_eq!(fake.state.lock().unwrap().keys.len(), 1);
        // A field of the sandbox is refused as in each other run.
        let bad = json!({"project": "app", "runtime": "bash", "code": "cargo test", "args": ["x"]});
        let times = (PACE, Duration::ZERO);
        let background = background(&jobs, true);
        let error = run_code_at(&background, &rig.projects, &bad, &ctx_of("r1", "c2"), times)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("`args`"), "{error}");
        // Regression: a job dropped the wall clock of the engine limits, and
        // ran for the default hour. One above the bound shows that it counts.
        let long = json!({"project": "app", "runtime": "bash", "code": "cargo test",
                          "limits": {"wall_clock_ms": 14_400_001}});
        let error = run_code_at(
            &background,
            &rig.projects,
            &long,
            &ctx_of("r1", "c3"),
            times,
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("`timeout_secs`"), "{error}");
        assert_eq!(
            super::super::asked_secs(&json!({"limits": {"wall_clock_ms": 29_001}})),
            Some(30)
        );
    }

    #[tokio::test]
    async fn run_code_sends_only_long_code_to_a_job() {
        let (rig, fake) = sprite_rig(false).await;
        rig.ok("project_sync", json!({"project": "app"})).await;
        fake.state.lock().unwrap().polls =
            VecDeque::from([seen_job(&json!(0), &json!("exited"), "")]);
        let place = SpriteCode::new(Arc::clone(&rig.projects))
            .with_jobs(Some(background(&registry(), true)));
        let code = ProjectCode::new(None, Arc::clone(&rig.projects), vec![Box::new(place)]);
        assert_eq!(
            code.input_schema()["properties"]["timeout_secs"]["maximum"],
            14_400
        );
        assert!(code.description().contains("background job"));
        assert!(code.description().contains("bash -c"));
        assert!(code.description().contains("job_cancel"));
        let run = |call: &'static str, code_text: &str, secs: u64| {
            let input = json!({"project": "app", "runtime": "bash", "code": code_text,
                               "timeout_secs": secs});
            let code = &code;
            async move { code.execute(input, &ctx_of("r1", call)).await.unwrap() }
        };
        assert!(run("c1", "cargo build", 60).await["job"].is_string());
        assert!(run("c2", "true", 1_800).await["job"].is_string());
        assert!(run("c3", "true", 60).await["job"].is_null());
    }

    // Regression: an upgrade of `lg` during a build lost the job, and the
    // assistant never heard of its end.
    #[cfg(feature = "followups")]
    #[derive(Debug)]
    struct CheckBooking(crate::jobs::StoredWaker);

    #[cfg(feature = "followups")]
    impl crate::jobs::Waker for CheckBooking {
        fn book(&self, key: &str, job: &crate::jobs::JobId, about: &str) -> Option<i64> {
            assert_eq!(
                self.0.stores.job_result(job).unwrap().unwrap()["stdout"],
                "ok\n"
            );
            self.0.book(key, job, about)
        }

        fn cancel(&self, wake: i64) {
            self.0.cancel(wake);
        }
    }

    #[cfg(feature = "followups")]
    #[tokio::test]
    async fn a_restart_goes_on_with_a_job_and_wakes_at_its_end() {
        use super::super::super::sprite_jobs::{Starter, resume_at};

        let (rig, fake) = sprite_rig(false).await;
        let stores = Arc::new(littleguy_stores::SqliteStores::open_in_memory().unwrap());
        let registry = || {
            let waker = crate::jobs::StoredWaker {
                stores: Arc::clone(&stores),
                links: crate::plans::WakeLinks::default(),
            };
            let jobs = Jobs::new(None, 1, Some(Arc::new(CheckBooking(waker))), false);
            jobs.keep_in(Arc::clone(&stores));
            Arc::new(jobs)
        };
        // Each daemon has holds of its own.
        #[cfg(feature = "subthreads")]
        let seated = |seat| {
            let holds = Arc::new(crate::subthreads::holds::Holds::default());
            let projects = rig.projects.as_ref().clone();
            let projects = Arc::new(projects.with_seat(seat, Arc::clone(&holds)));
            (holds, projects)
        };
        #[cfg(feature = "subthreads")]
        let ((_, starter), (holds, projects)) = (seated(3), seated(0));
        #[cfg(not(feature = "subthreads"))]
        let (starter, projects) = (Arc::clone(&rig.projects), Arc::clone(&rig.projects));
        // The first daemon stops with its runtime while the job runs.
        let (first, ctx) = (registry(), ctx_of("r1", "c1"));
        let job = cargo_test(&json!({}));
        let never = Pace {
            first: Duration::from_secs(600),
            ..PACE
        };
        let id = start_at(&first, &starter, job, &ctx, (never, None))
            .await
            .unwrap();
        assert_eq!(stores.kept_jobs().unwrap().len(), 1);

        let running = stores.kept_jobs().unwrap().remove(0);
        let next = registry();
        resume_at(&next, Some(&projects), |_| Starter::default(), PACE);
        // A reload follows no job twice.
        resume_at(&next, Some(&projects), |_| Starter::default(), PACE);
        assert_eq!(next.list(None)["jobs"].as_array().unwrap().len(), 1);
        assert_eq!(next.status(id.as_str()).unwrap()["state"], "running");
        // It still holds the project for the thread that started it.
        #[cfg(feature = "subthreads")]
        assert_eq!(holds.take("app", 0), Err(3));
        fake.state.lock().unwrap().polls =
            VecDeque::from([seen_job(&json!(0), &json!("exited"), "ok\n")]);
        let mut wakes = Vec::new();
        for _ in 0..500 {
            wakes = stores.pending_wakes().unwrap();
            if !wakes.is_empty() && stores.kept_jobs().unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(stores.kept_jobs().unwrap(), Vec::new(), "the job ended");
        let about = &wakes[0].about;
        assert!(about.contains(id.as_str()), "{about}");
        assert!(about.contains("in app"), "{about}");
        assert!(about.contains("exited 0"), "{about}");
        assert!(about.contains(".lg-runs/ab.log"), "{about}");
        #[cfg(feature = "subthreads")]
        assert!(about.contains("side thread #3"), "{about}");

        // A restart after booking must not poll again or lose the output.
        let third = registry();
        resume_at(&third, Some(&projects), |_| Starter::default(), PACE);
        let view = third.status(id.as_str()).unwrap();
        assert_eq!(view["state"], "ended");
        assert_eq!(view["stdout"], "ok\n");
        assert_eq!(view["exit_code"], 0);
        assert_eq!(view["log"], "/home/sprite/.lg-runs/ab.log");
        assert_eq!(third.wait(id.as_str(), Duration::ZERO).await.unwrap(), view);

        assert_eq!(stores.pending_wakes().unwrap(), Vec::new());

        // A stop before booking leaves both rows and no wake.
        let mut running = running;
        running.call = littleguy_stores::kept_jobs::CallKey::new("new-call");
        running.project = "removed".to_owned();
        stores
            .save_job_result(&id, running.call.as_str(), &view)
            .unwrap();
        stores.keep_job(&running).unwrap();
        let fourth = registry();
        resume_at(&fourth, None, |_| Starter::default(), PACE);
        assert_eq!(stores.kept_jobs().unwrap(), Vec::new());
        let replay = stores.pending_wakes().unwrap();
        assert_eq!(replay.len(), 1);
        assert!(replay[0].about.contains("exited 0"));
        assert!(replay[0].about.contains(".lg-runs/ab.log"));
        assert_eq!(
            fourth.wait(id.as_str(), Duration::ZERO).await.unwrap(),
            view
        );
        assert_eq!(stores.pending_wakes().unwrap(), Vec::new());
    }

    /// The bell of a side thread, which records each end.
    #[cfg(all(feature = "followups", feature = "subthreads"))]
    #[derive(Debug, Default)]
    struct ThreadBell(Mutex<Vec<String>>);

    #[cfg(all(feature = "followups", feature = "subthreads"))]
    impl crate::jobs::Waker for ThreadBell {
        fn book(&self, _: &str, job: &crate::jobs::JobId, _: &str) -> Option<i64> {
            self.0.lock().unwrap().push(job.to_string());
            Some(1)
        }

        fn cancel(&self, _: i64) {}
    }

    // ADR `a-thread-with-its-own-sprite`: after a restart, the job of such a
    // thread goes on at its own Sprite, and its end wakes the thread alone.
    #[cfg(all(feature = "followups", feature = "subthreads"))]
    #[tokio::test]
    async fn a_restart_follows_a_job_at_the_sprite_of_its_thread() {
        use super::super::super::sprite_jobs::{Starter, resume_at};

        let (rig, fake) = sprite_rig(false).await;
        fake.state.lock().unwrap().thread = Some(String::from("3"));
        let stores = Arc::new(littleguy_stores::SqliteStores::open_in_memory().unwrap());
        let kept = littleguy_stores::kept_jobs::KeptJob {
            id: littleguy_stores::kept_jobs::JobId::new("a-1"),
            call: littleguy_stores::kept_jobs::CallKey::new("c1"),
            run: littleguy_stores::kept_jobs::RunKey::new("r1"),
            project: String::from("app"),
            runtime: String::from("bash"),
            seat: 3,
            started_ms: 5,
        };
        stores.keep_job(&kept).unwrap();
        fake.state.lock().unwrap().keys.push(String::from("r1"));
        fake.state.lock().unwrap().polls =
            VecDeque::from([seen_job(&json!(0), &json!("exited"), "ok\n")]);
        let waker = crate::jobs::StoredWaker {
            stores: Arc::clone(&stores),
            links: crate::plans::WakeLinks::default(),
        };
        let jobs = Arc::new(Jobs::new(None, 1, Some(Arc::new(waker)), false));
        jobs.keep_in(Arc::clone(&stores));
        let holds = Arc::new(crate::subthreads::holds::Holds::default());
        let projects = rig.projects.as_ref().clone();
        let projects = Arc::new(projects.with_seat(0, Arc::clone(&holds)));
        let bell = Arc::new(ThreadBell::default());
        let starter = |seat| {
            assert_eq!(seat, 3);
            Starter {
                own: Some(String::from("app")),
                waker: Some(Arc::clone(&bell) as Arc<dyn crate::jobs::Waker>),
            }
        };
        resume_at(&jobs, Some(&projects), starter, PACE);
        holds.take("app", 0).unwrap();
        for _ in 0..500 {
            if stores.kept_jobs().unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(stores.kept_jobs().unwrap(), Vec::new(), "the job ended");
        assert_eq!(*bell.0.lock().unwrap(), ["a-1"]);
        assert_eq!(stores.pending_wakes().unwrap(), Vec::new());
        let end = jobs.status("a-1").unwrap();
        assert_eq!(end["exit_code"], 0, "{end}");
    }
}

#[tokio::test]
async fn zerg_refuses_a_bad_token_and_another_project() {
    let root = tempfile::tempdir().unwrap();
    let fake = Fake::start(root.path()).await;
    let wrong = Zerg::at(&fake.base, String::from("zmcp.mark.bad")).unwrap();
    let error = wrong.list("app", "").await.unwrap_err();
    assert_eq!(error.status(), Some(401));
    let right = Zerg::at(&fake.base, String::from(TOKEN)).unwrap();
    let error = right.list("other", "").await.unwrap_err();
    assert_eq!(error.status(), Some(404));
    let error = right.list("app", "../x").await.unwrap_err();
    assert_eq!(error.status(), Some(400));
    assert!(error.to_string().contains("a bad path"));
}

#[test]
fn the_lines_of_a_run_parse_as_the_fake_sends_them() {
    let mut lines = RunLines::default();
    lines
        .feed(b"{\"stream\":\"stdout\",\"text\":\"a\"}\n{\"exit\":124,\"log\":\"h\"}\n")
        .unwrap();
    assert_eq!(lines.finish().unwrap().exit, 124);
}

#[tokio::test]
async fn the_tools_of_a_project_sprite_declare_their_effects_and_say_where_they_run() {
    let (rig, _fake) = sprite_rig(false).await;
    let tools = super::super::tools(&rig.projects);
    let find = |name: &str| tools.iter().find(|tool| tool.name() == name).unwrap();
    assert_eq!(find("project_checkpoint").effect(), ToolEffect::Write);
    assert_eq!(find("project_restore").effect(), ToolEffect::Write);
    assert_eq!(find("project_checkpoints").effect(), ToolEffect::ReadOnly);
    for name in [
        "project_read",
        "project_edit",
        "project_status",
        "project_sync",
        "propose_branch",
    ] {
        assert!(
            find(name).description().contains("package registries"),
            "{name}"
        );
    }
    let code = code_of(&rig.projects);
    assert_eq!(code.effect(), ToolEffect::External);
    assert!(code.labels().iter().any(|l| l == "untrusted_input"));
    assert!(code.description().contains("app"));
    assert!(!code.uses_workspace());
    // A config with no project Sprite has no checkpoint tool, and says
    // nothing of one.
    let plain = super::super::tests::rig(false);
    let plain_tools = super::super::tools(&plain.projects);
    assert!(
        !plain_tools
            .iter()
            .any(|tool| tool.name() == "project_checkpoint")
    );
    assert!(
        !plain_tools
            .iter()
            .any(|tool| tool.description().contains("package registries"))
    );
}
