//! The project phase of `cargo xtask profile daemon --pushes N`: the agent
//! edits a checkout and pushes its branch N times, as an agent of zerg that
//! writes code does.
//!
//! The project is the source of `littleguy-core` in a new repository, behind
//! the git proxy that this module serves on a loopback port. A model server
//! calls the tools: `project_sync` once, then an edit of [`FILES`] and a
//! `propose_branch` for each push. git runs in its own processes, outside
//! valgrind, so the profile holds only the work of the daemon.

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command as Process, Stdio};

use smop::prelude::*;

/// The cargo feature of `lg` with the project tools. It is not a default
/// feature.
pub const FEATURE: &str = "projects";

/// The message that syncs the project.
pub const SYNC: &str = "Sync the project.";

/// The files that each push changes: eight files of about 200 KB in all. A
/// merged PR of this repository changes files of 280 KB at the median.
const FILES: [&str; 8] = [
    "brief_wait.rs",
    "catalog.rs",
    "entity.rs",
    "find.rs",
    "gate.rs",
    "reload.rs",
    "rhythm.rs",
    "skill_gate.rs",
];

/// The variables of the house keys, each with a value in the shape of a real
/// one. A push looks for each value in each changed file.
const KEYS: [(&str, &str); 4] = [
    (
        "OPENAI_API_KEY",
        "sk-proj-Q2h0bWVhbmluZ2xlc3M0NzExZm9ycHJvZmlsaW5nb25seQ",
    ),
    ("LG_BRAVE_API_KEY", "BSAprofile7Kq2mXv9TzLw4RnYc"),
    (
        "PROFILE_GRANT",
        "zgrant.5e1f0c7a9b3d4826af60c1d2e3b4a5968778695a4b3c2d1e",
    ),
    (
        "PROFILE_MCP_TOKEN",
        "zmcp.profile.0d9c8b7a6f5e4d3c2b1a09f8e7d6c5b4a3928170",
    ),
];

/// The parts of one push, each with its label and its function.
///
/// The messages hold the sync too, which each run makes once. So compare two
/// runs with the same number of pushes.
const PARTS: [(&str, &str); 3] = [
    ("messages", super::OP_FN),
    ("push", "lg::projects::push_branch::{closure#0} "),
    (
        "key scan",
        "lg::projects::object_holds_secret::{closure#0}::{closure#0} ",
    ),
];

/// The project of the run and the servers around it.
#[derive(Debug, Clone, Copy)]
pub struct Rig {
    /// The git proxy.
    git: SocketAddr,
    /// The model.
    model: SocketAddr,
}

/// The message of push `n`.
pub fn message(n: u32) -> String {
    format!("Make change {n} and push it.")
}

/// Runs `git` with `args` in `dir`.
fn git(dir: &Path, args: &[&str]) -> Result<()> {
    sh::cmd("git")
        .args([
            "-c",
            "user.name=profile",
            "-c",
            "user.email=profile@localhost",
        ])
        .args(args)
        .dir(dir)
        .run()
}

/// Copies the files of `from` to `to`, folder by folder.
fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from).context("listing the project")? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), &target).context("copying the project")?;
        }
    }
    Ok(())
}

impl Rig {
    /// Makes the repository of the project under `home` from the source in
    /// `root`, and starts the git proxy and the model. Their threads end
    /// with the process.
    pub fn start(root: &Path, home: &Path) -> Result<Self> {
        let source = root.join("crates/littleguy-core/src");
        let work = home.join("seed");
        copy_tree(&source, &work)?;
        git(&work, &["init", "-q", "-b", "main"])?;
        git(&work, &["add", "."])?;
        git(&work, &["commit", "-q", "-m", "Start"])?;
        let folder = home.join("remote/github/acme");
        fs::create_dir_all(&folder)?;
        let bare = folder.join("app.git");
        let to = bare.display().to_string();
        git(&work, &["clone", "-q", "--bare", ".", &to])?;
        git(&bare, &["config", "http.receivepack", "true"])?;
        let edited: Vec<(&'static str, String)> = FILES
            .iter()
            .map(|file| {
                let text = fs::read_string(source.join(file))?;
                let line = lone_line(&text)
                    .with_context(|| format!("{file} has no line of its own to edit"))?;
                Ok((*file, line.to_owned()))
            })
            .collect::<Result<_>>()?;
        let remote = home.join("remote");
        let read = super::rounds::Reads::of(&source)?;
        Ok(Self {
            git: serve(move |request, stream| proxy(&remote, request, stream))?,
            model: serve(move |request, stream| {
                let calls = next_call(&request.body, &edited, &read);
                stream
                    .write_all(&reply(calls, read.given()))
                    .map_err(Into::into)
            })?,
        })
    }

    /// The config sections of the project.
    pub fn section(self) -> String {
        format!(
            "\n[san_mateo]\nremote = {{ url = \"https://localhost:1\", token_env = \"PROFILE_GRANT\" }}\n\n\
             [[san_mateo.integration]]\nkey = \"github\"\nprovider = \"github\"\n\n\
             [projects]\ngit_url = \"http://{}/git\"\ngit_token_env = \"PROFILE_MCP_TOKEN\"\n\n\
             [[projects.project]]\nname = \"app\"\nintegration = \"github\"\nrepo = \"acme/app\"\n",
            self.git
        )
    }

    /// The arguments of `lg serve` that select the model.
    pub const fn args() -> [&'static str; 4] {
        super::answers::Wire::Openai.args()
    }

    /// The variables of the model and of the house keys.
    pub fn env(self) -> Vec<(&'static str, String)> {
        let mut env = vec![("LG_BASE_URL", format!("http://{}/v1", self.model))];
        env.extend(KEYS.map(|(name, value)| (name, value.to_owned())));
        env
    }
}

/// Fails unless `pushes` commits of the agent reached the repository under
/// `home`. A tool that refuses a call answers the model, and then a profile
/// with no push in it looks like a cheap one.
pub fn check(home: &Path, pushes: u32) -> Result<()> {
    let counted = sh::cmd("git")
        .args(["rev-list", "--count", "main..lg/profile/profile"])
        .dir(home.join("remote/github/acme/app.git"))
        .output()
        .context("no push reached the repository of the project")?;
    ensure!(
        counted.trim() == pushes.to_string(),
        "{} of {pushes} pushes reached the repository of the project",
        counted.trim()
    );
    Ok(())
}

/// The first line of `text` that is a comment and stands there once. Each
/// push adds a word after it, so the file stays the same source.
fn lone_line(text: &str) -> Option<&str> {
    text.lines()
        .find(|line| line.starts_with("///") && line.len() > 20 && text.matches(line).count() == 1)
}

/// What the last message of the owner asks for.
enum Work {
    /// The sync of the project.
    Sync,
    /// The change of this number, and its push.
    Change(u32),
    /// This many reads (`--rounds`).
    Read(usize),
}

/// The tool that the model calls next, with its arguments, or `None` when
/// its work is done. `body` is a Chat Completions request.
fn next_call(
    body: &[u8],
    edited: &[(&'static str, String)],
    read: &super::rounds::Reads,
) -> Option<(&'static str, serde_json::Value)> {
    let request: serde_json::Value = serde_json::from_slice(body).ok()?;
    let messages = request["messages"].as_array()?;
    // The daemon adds messages of its own after the one of the owner.
    let (at, work) = messages.iter().enumerate().rev().find_map(|(at, one)| {
        let text = one["content"].to_string();
        if one["role"] != "user" {
            return None;
        }
        if text.contains(SYNC) {
            return Some((at, Work::Sync));
        }
        if let Some(rounds) = super::rounds::asked(&text) {
            return Some((at, Work::Read(rounds)));
        }
        let (_, rest) = text.split_once("Make change ")?;
        let n: u32 = rest.split(' ').next()?.parse().ok()?;
        Some((at, Work::Change(n)))
    })?;
    let done = messages[at..]
        .iter()
        .filter(|one| one["role"] == "tool")
        .count();
    match (work, done) {
        (Work::Read(rounds), _) => read.next(rounds),
        (Work::Sync, 0) => Some(("project_sync", serde_json::json!({"project": "app"}))),
        (Work::Change(n), 0) => {
            let edits: Vec<serde_json::Value> = edited
                .iter()
                .map(|(path, line)| {
                    serde_json::json!({"path": path, "old": format!("{line}\n"),
                        "new": format!("{line}\n/// Change {n}.\n")})
                })
                .collect();
            Some((
                "project_edit",
                serde_json::json!({"project": "app", "edits": edits}),
            ))
        }
        (Work::Change(n), 1) => Some((
            "propose_branch",
            serde_json::json!({"project": "app", "topic": "profile",
                "message": format!("Change {n}")}),
        )),
        _ => None,
    }
}

/// The streamed answer of the model: a tool call, or the end of its work.
/// `at` makes the id of the call unique in its op.
pub fn reply(call: Option<(&'static str, serde_json::Value)>, at: usize) -> Vec<u8> {
    let (delta, finish) = match call {
        Some((name, arguments)) => (
            serde_json::json!({"tool_calls": [{"index": 0, "id": format!("call_{name}_{at}"),
                "type": "function",
                "function": {"name": name, "arguments": arguments.to_string()}}]}),
            "tool_calls",
        ),
        None => (serde_json::json!({"content": "Done."}), "stop"),
    };
    let chunk = serde_json::json!({"id": "chatcmpl-01", "object": "chat.completion.chunk",
        "choices": [{"index": 0, "delta": delta, "finish_reason": finish}]});
    format!(
        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n\
         data: {chunk}\n\ndata: [DONE]\n\n"
    )
    .into_bytes()
}

/// One HTTP request.
#[derive(Debug, Default)]
pub struct Request {
    /// The method.
    method: String,
    /// The path and the query.
    target: String,
    /// The headers, each name in lower case.
    headers: Vec<(String, String)>,
    /// The body.
    pub body: Vec<u8>,
}

impl Request {
    /// The value of the header `name`, or an empty text.
    fn header(&self, name: &str) -> &str {
        self.headers
            .iter()
            .find(|(key, _)| key == name)
            .map_or("", |(_, value)| value)
    }

    /// Reads a request with a `content-length`. git sends a pack under 1 MB
    /// that way.
    fn read(stream: &TcpStream) -> Result<Self> {
        let mut reader = BufReader::new(stream.try_clone()?);
        let mut line = String::new();
        reader.read_line(&mut line)?;
        let mut words = line.split_whitespace().map(str::to_owned);
        let mut request = Self {
            method: words.next().unwrap_or_default(),
            target: words.next().unwrap_or_default(),
            ..Self::default()
        };
        loop {
            let mut line = String::new();
            reader.read_line(&mut line)?;
            let Some((name, value)) = line.trim().split_once(':') else {
                break;
            };
            request
                .headers
                .push((name.to_ascii_lowercase(), value.trim().to_owned()));
        }
        let length = request.header("content-length").parse().unwrap_or(0);
        reader.take(length).read_to_end(&mut request.body)?;
        Ok(request)
    }
}

/// Starts a server on a free loopback port that gives each request to
/// `answer`.
pub fn serve(
    answer: impl Fn(&Request, &mut TcpStream) -> Result<()> + Send + Sync + 'static,
) -> Result<SocketAddr> {
    let listener = TcpListener::bind(("127.0.0.1", 0)).context("binding a server")?;
    let at = listener.local_addr()?;
    let answer = std::sync::Arc::new(answer);
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let answer = std::sync::Arc::clone(&answer);
            // A request that fails ends its own connection only.
            std::thread::spawn(move || {
                Request::read(&stream).and_then(|request| answer(&request, &mut stream))
            });
        }
    });
    Ok(at)
}

/// Answers `request` with `git http-backend` on the repositories in
/// `remote`.
fn proxy(remote: &PathBuf, request: &Request, stream: &mut TcpStream) -> Result<()> {
    let (path, query) = request
        .target
        .split_once('?')
        .unwrap_or((&request.target, ""));
    let mut backend = Process::new("git")
        .arg("http-backend")
        .env("GIT_PROJECT_ROOT", remote)
        .env("GIT_HTTP_EXPORT_ALL", "1")
        .env("REMOTE_USER", "profile")
        .env("REQUEST_METHOD", &request.method)
        .env("PATH_INFO", path.strip_prefix("/git").unwrap_or(path))
        .env("QUERY_STRING", query)
        .env("CONTENT_TYPE", request.header("content-type"))
        .env("CONTENT_LENGTH", request.body.len().to_string())
        .env("HTTP_CONTENT_ENCODING", request.header("content-encoding"))
        .env("GIT_PROTOCOL", request.header("git-protocol"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .context("starting git http-backend")?;
    if let Some(mut stdin) = backend.stdin.take() {
        stdin.write_all(&request.body)?;
    }
    let answer = backend.wait_with_output()?.stdout;
    // The backend names a status other than 200 in a header of its own.
    let status = answer
        .strip_prefix(b"Status: ")
        .and_then(|rest| rest.split(|byte| *byte == b'\r').next())
        .unwrap_or(b"200 OK");
    stream.write_all(b"HTTP/1.1 ")?;
    stream.write_all(status)?;
    stream.write_all(b"\r\nconnection: close\r\n")?;
    stream.write_all(&answer)?;
    Ok(())
}

/// The lines of the summary on `pushes` pushes. A push that a check refuses
/// scans nothing, so no line shows then. Callgrind counts each poll of a
/// future as a call, so the pushes divide the cost.
pub fn lines(tree: &str, pushes: u32) -> Vec<String> {
    PARTS
        .iter()
        .filter(|_| pushes > 0)
        .filter_map(|(label, name)| {
            let (cost, _) = super::per_call(tree, name)?;
            Some(format!(
                "{label}: {} instructions per push",
                cost / u64::from(pushes)
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A request of the model with `messages`.
    fn asked(messages: &serde_json::Value) -> Option<(&'static str, serde_json::Value)> {
        let body = serde_json::json!({ "messages": messages }).to_string();
        next_call(
            body.as_bytes(),
            &[("a.rs", String::from("/// One line."))],
            &super::super::rounds::Reads::default(),
        )
    }

    #[test]
    fn the_model_edits_then_pushes_then_ends() {
        let user = serde_json::json!({"role": "user", "content": message(7)});
        let tool = serde_json::json!({"role": "tool", "content": "{}"});
        let sync = serde_json::json!({"role": "user", "content": SYNC});
        let name = |messages: &serde_json::Value| asked(messages).map(|(name, _)| name);
        assert_eq!(name(&serde_json::json!([sync])), Some("project_sync"));
        assert_eq!(name(&serde_json::json!([sync, tool])), None);
        assert_eq!(
            name(&serde_json::json!([sync, tool, user])),
            Some("project_edit")
        );
        assert_eq!(
            name(&serde_json::json!([user, tool])),
            Some("propose_branch")
        );
        assert_eq!(name(&serde_json::json!([user, tool, tool])), None);
        let edit = asked(&serde_json::json!([user])).map(|(_, input)| input);
        assert_eq!(
            edit.map(|input| input["edits"][0]["new"].clone()),
            Some(serde_json::json!("/// One line.\n/// Change 7.\n"))
        );
    }

    #[test]
    fn each_edited_file_has_a_line_to_edit() -> Result<()> {
        let source = super::super::super::repo_root().join("crates/littleguy-core/src");
        for file in FILES {
            assert!(
                lone_line(&fs::read_string(source.join(file))?).is_some(),
                "{file}"
            );
        }
        Ok(())
    }

    #[test]
    fn the_proxy_serves_a_clone_of_the_project() -> Result<()> {
        let home = tempfile::tempdir()?;
        let rig = Rig::start(&super::super::super::repo_root(), home.path())?;
        let url = format!("http://{}/git/github/acme/app.git", rig.git);
        let to = home.path().join("clone");
        let status = Process::new("git")
            .args(["clone", "-q", &url])
            .arg(&to)
            .env("NO_PROXY", "127.0.0.1")
            .status()?;
        assert!(status.success());
        assert!(to.join(FILES[0]).is_file());
        Ok(())
    }

    #[test]
    fn the_lines_divide_the_cost_by_the_pushes() {
        let tree = "\
 9,000 ( 8.00%)  < /src/projects.rs:poll (6x) [/lg]
 9,000 ( 8.00%)  *  /src/projects.rs:lg::projects::object_holds_secret::{closure#0}::{closure#0} [/lg]
";
        assert_eq!(lines(tree, 3), ["key scan: 3000 instructions per push"]);
        assert_eq!(lines(tree, 0), [] as [String; 0]);
        assert_eq!(lines("", 3), [] as [String; 0]);
    }
}
