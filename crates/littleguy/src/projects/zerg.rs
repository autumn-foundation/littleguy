//! The client of the project Sprites through zerg (ADR
//! `a-project-runs-on-its-own-sprite`).
//!
//! zerg holds each project Sprite and its token. `lg` calls two routes of
//! zerg with the MCP token of the agent, the same token that the git proxy
//! takes: `POST /projects/{project}/ops` for the files, the runs and the
//! checkpoints, and `POST /projects/{project}/sync` for a git bundle. The
//! base URL of zerg is the git proxy URL less its last `/git`.
//!
//! Each answer of zerg is outside text: a file, a run log or a list of
//! changes comes from the work tree, which code of the repository writes.
//! The caller checks each path and each byte before it trusts one.

use std::path::Path;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use reqwest_13 as reqwest;
use serde::Deserialize;
use serde_json::{Value, json};

/// The longest that one call of the `ops` route takes, a run aside.
const OP_TIMEOUT: Duration = Duration::from_secs(120);

/// The longest that a sync takes: a bundle may hold 2 GiB.
const SYNC_TIMEOUT: Duration = Duration::from_mins(30);

/// How long a run may take past its own timeout before `lg` gives up on
/// the answer. zerg ends the run at its timeout and then sends the last
/// line.
const RUN_GRACE: Duration = Duration::from_secs(60);

/// The most bytes of each stream of a run that `lg` keeps. It keeps the
/// end, where a build says why it failed. The run log keeps every byte.
pub const MAX_RUN_STREAM: usize = 256 * 1024;

/// The most bytes of an error text of zerg that `lg` keeps.
const MAX_ERROR_TEXT: usize = 2_000;

/// Why a call to zerg failed.
#[derive(Debug, thiserror::Error)]
pub enum ZergError {
    /// The HTTP client did not start.
    #[error("the HTTP client of zerg did not start: {0}")]
    Client(String),
    /// zerg did not answer, or the link broke.
    #[error("zerg did not answer: {0}")]
    Transport(String),
    /// zerg answered with an error status.
    #[error("zerg refused the call ({status}): {text}")]
    Refused {
        /// The HTTP status.
        status: u16,
        /// The error text of zerg.
        text: String,
        /// Whether a sync found a work tree with changes.
        dirty: bool,
    },
    /// The answer does not parse.
    #[error("zerg sent an answer that does not parse: {0}")]
    Answer(String),
}

impl ZergError {
    /// The HTTP status of a refusal.
    #[must_use]
    pub const fn status(&self) -> Option<u16> {
        match self {
            Self::Refused { status, .. } => Some(*status),
            _ => None,
        }
    }
}

/// The client of the project Sprites of one agent.
#[derive(Clone)]
pub struct Zerg {
    client: reqwest::Client,
    base: String,
    token: String,
    /// The project where the side thread of this client has a project Sprite
    /// of its own, and the number of the thread.
    #[cfg(feature = "subthreads")]
    own: Option<(String, u64)>,
}

impl std::fmt::Debug for Zerg {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Zerg")
            .field("base", &self.base)
            .finish_non_exhaustive()
    }
}

/// The base URL of zerg for the git proxy at `git_url`: the URL less its
/// last `/git`. A URL without one stays as it is.
#[must_use]
pub fn base_of(git_url: &str) -> String {
    let url = git_url.trim_end_matches('/');
    url.strip_suffix("/git").unwrap_or(url).to_owned()
}

/// One page of a folder of the work tree.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Listing {
    /// The names, sorted. A folder ends in `/`.
    pub entries: Vec<String>,
    /// Whether more entries follow.
    pub more: bool,
}

/// One window of a file, or of a run log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Window {
    /// The size of the whole file.
    pub size: u64,
    /// The first byte of the window.
    pub offset: u64,
    /// Whether more bytes follow.
    pub more: bool,
    /// The bytes.
    pub bytes: Vec<u8>,
}

/// One file to write, or to delete.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Put {
    /// The path, relative to the work tree.
    pub path: String,
    /// The new bytes, or `None` to delete the file.
    pub bytes: Option<Vec<u8>>,
}

/// One file that the work tree changes from a commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Changed {
    /// The path, relative to the work tree.
    pub path: String,
    /// The bytes, or `None` for a deleted file.
    pub bytes: Option<Vec<u8>>,
    /// Whether the file is executable on the project Sprite.
    pub executable: bool,
}

/// The files that the work tree changes from a commit.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Changes {
    /// The files.
    pub files: Vec<Changed>,
    /// Whether more changed files exist than fit in one answer.
    pub cut: bool,
}

/// One checkpoint of a project Sprite.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, serde::Serialize)]
pub struct Checkpoint {
    /// Its id, such as `v3`.
    pub id: String,
    /// When it was made, in RFC 3339.
    #[serde(default)]
    pub created: String,
    /// Its comment.
    #[serde(default)]
    pub comment: String,
}

/// A run on a project Sprite.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunCall<'a> {
    /// The idempotency key of the run.
    pub key: &'a str,
    /// `bash`, `sh`, `python3` or `node`.
    pub runtime: &'a str,
    /// The code.
    pub code: &'a str,
    /// The wall clock, in seconds: up to one hour for a run, and up to four
    /// for a job.
    pub timeout_secs: u64,
}

/// How a job on a project Sprite goes.
#[cfg(feature = "jobs")]
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct JobSeen {
    /// `running` or `ended`.
    pub state: String,
    /// The exit code of a job that ended. A timeout gives 124.
    pub exit: Option<i32>,
    /// `exited`, `timeout`, `stopped`, `unwatched` or `lost`.
    pub why: Option<String>,
    /// The hash of the key, which names the log.
    pub log: String,
    /// The bytes of the whole log.
    pub size: u64,
    /// The end of the log: stdout and stderr in the order that they came.
    pub tail: String,
}

/// What a run answered.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RunOutcome {
    /// The end of stdout, at most [`MAX_RUN_STREAM`] bytes.
    pub stdout: String,
    /// The end of stderr, at most [`MAX_RUN_STREAM`] bytes.
    pub stderr: String,
    /// Whether a stream lost its start to the bound.
    pub cut: bool,
    /// The exit code. A timeout gives 124.
    pub exit: i32,
    /// The hash of the key, which names the run log.
    pub log: String,
    /// Whether the run had finished before, and zerg sent its log again.
    pub replayed: bool,
}

/// The lines of a `run` answer, as they come.
///
/// Each line is one JSON object: a `stream` line with text, then one last
/// line with `exit` and `log`, or with `error`. A line after the last line,
/// or an answer with no last line, is an error.
#[derive(Debug, Default)]
pub struct RunLines {
    pending: Vec<u8>,
    outcome: RunOutcome,
    end: Option<Result<(), String>>,
}

impl RunLines {
    /// Reads `chunk`, which may end in the middle of a line.
    ///
    /// # Errors
    ///
    /// Returns why a whole line does not parse.
    pub fn feed(&mut self, chunk: &[u8]) -> Result<(), ZergError> {
        self.pending.extend_from_slice(chunk);
        while let Some(at) = self.pending.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.pending.drain(..=at).collect();
            self.line(&line)?;
        }
        Ok(())
    }

    /// The outcome, once the answer ended.
    ///
    /// # Errors
    ///
    /// Returns the error line of the run, or why the answer had no last
    /// line.
    pub fn finish(mut self) -> Result<RunOutcome, ZergError> {
        let rest = std::mem::take(&mut self.pending);
        self.line(&rest)?;
        match self.end {
            Some(Ok(())) => Ok(self.outcome),
            Some(Err(error)) => Err(ZergError::Refused {
                status: 502,
                text: error,
                dirty: false,
            }),
            None => Err(ZergError::Transport(String::from(
                "the answer of the run ended before its last line, so the run may still be \
                 going or may have stopped; its log on the project Sprite holds its output",
            ))),
        }
    }

    /// Reads one line.
    fn line(&mut self, line: &[u8]) -> Result<(), ZergError> {
        let line = String::from_utf8_lossy(line);
        let line = line.trim();
        if line.is_empty() {
            return Ok(());
        }
        if self.end.is_some() {
            return Err(ZergError::Answer(String::from(
                "the run sent a line after its last line",
            )));
        }
        let value: Value = serde_json::from_str(line)
            .map_err(|e| ZergError::Answer(format!("a run line: {e}")))?;
        if let Some(stream) = value["stream"].as_str() {
            let text = value["text"].as_str().unwrap_or_default();
            let (kept, cut) = match stream {
                "stdout" => keep_end(&self.outcome.stdout, text),
                "stderr" => keep_end(&self.outcome.stderr, text),
                other => {
                    return Err(ZergError::Answer(format!("an unknown stream `{other}`")));
                }
            };
            self.outcome.cut |= cut;
            if stream == "stdout" {
                self.outcome.stdout = kept;
            } else {
                self.outcome.stderr = kept;
            }
            return Ok(());
        }
        if let Some(error) = value["error"].as_str() {
            self.end = Some(Err(cut_text(error)));
            return Ok(());
        }
        let exit = value["exit"]
            .as_i64()
            .and_then(|exit| i32::try_from(exit).ok())
            .ok_or_else(|| {
                ZergError::Answer(String::from("a run line with no stream, exit or error"))
            })?;
        self.outcome.exit = exit;
        value["log"]
            .as_str()
            .unwrap_or_default()
            .clone_into(&mut self.outcome.log);
        self.outcome.replayed = value["replayed"].as_bool().unwrap_or(false);
        self.end = Some(Ok(()));
        Ok(())
    }
}

/// `kept` and then `more`, cut at the start to [`MAX_RUN_STREAM`] bytes on
/// a character boundary. Also whether it cut.
fn keep_end(kept: &str, more: &str) -> (String, bool) {
    let mut text = String::with_capacity(kept.len() + more.len());
    text.push_str(kept);
    text.push_str(more);
    if text.len() <= MAX_RUN_STREAM {
        return (text, false);
    }
    let mut start = text.len() - MAX_RUN_STREAM;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    (text.split_off(start), true)
}

/// `text` cut to [`MAX_ERROR_TEXT`] bytes on a character boundary.
fn cut_text(text: &str) -> String {
    let mut end = text.len().min(MAX_ERROR_TEXT);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

/// The bytes of a `base64` field.
fn decoded(value: &Value, what: &str) -> Result<Vec<u8>, ZergError> {
    let text = value
        .as_str()
        .ok_or_else(|| ZergError::Answer(format!("{what} has no base64")))?;
    STANDARD
        .decode(text)
        .map_err(|e| ZergError::Answer(format!("{what}: {e}")))
}

/// A window of a `read` or `log` answer.
fn window(answer: &Value) -> Result<Window, ZergError> {
    let number = |key: &str| {
        answer[key]
            .as_u64()
            .ok_or_else(|| ZergError::Answer(format!("the answer has no `{key}`")))
    };
    Ok(Window {
        size: number("size")?,
        offset: number("offset")?,
        more: answer["more"].as_bool().unwrap_or(false),
        bytes: decoded(&answer["base64"], "the window")?,
    })
}

impl Zerg {
    /// The client of zerg at the git proxy `git_url`, with the MCP token
    /// `token`.
    ///
    /// # Errors
    ///
    /// Returns why the HTTP client did not start.
    pub fn new(git_url: &str, token: String) -> Result<Self, ZergError> {
        // Reqwest panics without a provider. This one offers a post-quantum
        // key exchange first (issue #158).
        littleguy_core::tls::install_default();
        let client = littleguy_core::tls::with_roots(|tls| {
            let builder = reqwest::Client::builder().connect_timeout(Duration::from_secs(30));
            match tls {
                Some(config) => builder.tls_backend_preconfigured(config),
                None => builder,
            }
            .build()
        })
        .map_err(ZergError::Client)?;
        Ok(Self {
            client,
            base: base_of(git_url),
            token,
            #[cfg(feature = "subthreads")]
            own: None,
        })
    }

    /// The client of zerg at the base URL `base`, for a test whose git
    /// proxy is a folder.
    ///
    /// # Errors
    ///
    /// Returns why the HTTP client did not start.
    #[cfg(test)]
    pub fn at(base: &str, token: String) -> Result<Self, ZergError> {
        let mut zerg = Self::new(base, token)?;
        base.trim_end_matches('/').clone_into(&mut zerg.base);
        Ok(zerg)
    }

    /// The client of the side thread at `seat`, which has a project Sprite of
    /// its own for `project`. A call on another project reaches the shared
    /// one, as before.
    #[cfg(feature = "subthreads")]
    #[must_use]
    pub fn on_own(&self, project: &str, seat: u64) -> Self {
        Self {
            own: Some((project.to_owned(), seat)),
            ..self.clone()
        }
    }

    /// The URL of `route` for `project`, with the query `query`. It names the
    /// thread, when the thread has a project Sprite of its own there.
    fn url(&self, project: &str, route: &str, query: &str) -> String {
        let url = format!("{}/projects/{project}/{route}", self.base);
        #[cfg(feature = "subthreads")]
        if let Some((own, seat)) = &self.own
            && own == project
        {
            let rest = if query.is_empty() {
                String::new()
            } else {
                format!("&{query}")
            };
            return format!("{url}?thread={seat}{rest}");
        }
        if query.is_empty() {
            url
        } else {
            format!("{url}?{query}")
        }
    }

    /// Sends `request` and returns its answer, or the refusal of zerg.
    async fn send(&self, request: reqwest::RequestBuilder) -> Result<reqwest::Response, ZergError> {
        let answer = request
            .bearer_auth(&self.token)
            .send()
            .await
            .map_err(|e| ZergError::Transport(e.without_url().to_string()))?;
        let status = answer.status();
        if status.is_success() {
            return Ok(answer);
        }
        let body = answer.text().await.unwrap_or_default();
        let parsed: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        let text = parsed["error"]
            .as_str()
            .map_or_else(|| cut_text(body.trim()), cut_text);
        Err(ZergError::Refused {
            status: status.as_u16(),
            text,
            dirty: parsed["dirty"].as_bool().unwrap_or(false),
        })
    }

    /// Sends the op `body` and returns its JSON answer.
    async fn op(&self, project: &str, body: Value) -> Result<Value, ZergError> {
        let answer = self
            .send(
                self.client
                    .post(self.url(project, "ops", ""))
                    .timeout(OP_TIMEOUT)
                    .json(&body),
            )
            .await?;
        answer
            .json()
            .await
            .map_err(|e| ZergError::Answer(e.without_url().to_string()))
    }

    /// One page of the folder `path` of the work tree. An empty path is the
    /// top.
    ///
    /// # Errors
    ///
    /// Returns the error of the call.
    pub async fn list(&self, project: &str, path: &str) -> Result<Listing, ZergError> {
        let answer = self
            .op(project, json!({"op": "list", "path": path}))
            .await?;
        serde_json::from_value(answer).map_err(|e| ZergError::Answer(e.to_string()))
    }

    /// The window of the file `path` from `offset`.
    ///
    /// # Errors
    ///
    /// Returns the error of the call.
    pub async fn read(&self, project: &str, path: &str, offset: u64) -> Result<Window, ZergError> {
        let answer = self
            .op(
                project,
                json!({"op": "read", "path": path, "offset": offset}),
            )
            .await?;
        window(&answer)
    }

    /// Writes or deletes `files`, all in one call. Returns how many it
    /// wrote.
    ///
    /// # Errors
    ///
    /// Returns the error of the call.
    pub async fn write(&self, project: &str, files: &[Put]) -> Result<u64, ZergError> {
        let files: Vec<Value> = files
            .iter()
            .map(|put| {
                put.bytes.as_ref().map_or_else(
                    || json!({"path": put.path, "delete": true}),
                    |bytes| json!({"path": put.path, "base64": STANDARD.encode(bytes)}),
                )
            })
            .collect();
        let answer = self
            .op(project, json!({"op": "write", "files": files}))
            .await?;
        Ok(answer["written"].as_u64().unwrap_or(0))
    }

    /// Runs `call` on the project Sprite and reads its output as it comes.
    /// Dropping the future closes the link, and zerg then ends the run.
    ///
    /// # Errors
    ///
    /// Returns the error of the call, the error line of the run, or why
    /// the answer broke off.
    pub async fn run(&self, project: &str, call: &RunCall<'_>) -> Result<RunOutcome, ZergError> {
        let body = json!({
            "op": "run",
            "key": call.key,
            "runtime": call.runtime,
            "code": call.code,
            "timeout_secs": call.timeout_secs,
        });
        let mut answer = self
            .send(
                self.client
                    .post(self.url(project, "ops", ""))
                    .timeout(Duration::from_secs(call.timeout_secs) + RUN_GRACE)
                    .json(&body),
            )
            .await?;
        let mut lines = RunLines::default();
        while let Some(chunk) = answer
            .chunk()
            .await
            .map_err(|e| ZergError::Transport(e.without_url().to_string()))?
        {
            lines.feed(&chunk)?;
        }
        lines.finish()
    }

    /// The files that the work tree changes from the commit `base`.
    ///
    /// # Errors
    ///
    /// Returns the error of the call.
    pub async fn changes(&self, project: &str, base: &str) -> Result<Changes, ZergError> {
        let answer = self
            .op(project, json!({"op": "changes", "base": base}))
            .await?;
        changes_of(&answer)
    }

    /// Makes a checkpoint of the project Sprite. Returns its id.
    ///
    /// # Errors
    ///
    /// Returns the error of the call.
    pub async fn checkpoint(&self, project: &str, comment: &str) -> Result<String, ZergError> {
        let answer = self
            .op(project, json!({"op": "checkpoint", "comment": comment}))
            .await?;
        answer["id"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| ZergError::Answer(String::from("the checkpoint has no `id`")))
    }

    /// The checkpoints of the project Sprite, newest first.
    ///
    /// # Errors
    ///
    /// Returns the error of the call.
    pub async fn checkpoints(&self, project: &str) -> Result<Vec<Checkpoint>, ZergError> {
        let answer = self.op(project, json!({"op": "checkpoints"})).await?;
        serde_json::from_value(answer["checkpoints"].clone())
            .map_err(|e| ZergError::Answer(e.to_string()))
    }

    /// Restores the checkpoint `id`. Returns the id that zerg restored.
    ///
    /// # Errors
    ///
    /// Returns the error of the call.
    pub async fn restore(&self, project: &str, id: &str) -> Result<String, ZergError> {
        let answer = self.op(project, json!({"op": "restore", "id": id})).await?;
        answer["restored"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| ZergError::Answer(String::from("the restore has no `restored`")))
    }

    /// Sends the git bundle at `bundle`, which holds `refs/lg/sync` at
    /// `commit`, and moves the work tree to `commit`. Without `discard`, a
    /// work tree with changes refuses with `dirty`. Returns the new head.
    ///
    /// # Errors
    ///
    /// Returns why the bundle did not open, or the error of the call.
    pub async fn sync(
        &self,
        project: &str,
        commit: &str,
        discard: bool,
        bundle: &Path,
    ) -> Result<String, ZergError> {
        let file = tokio::fs::File::open(bundle)
            .await
            .map_err(|e| ZergError::Client(format!("the bundle did not open: {e}")))?;
        let url = self.url(
            project,
            "sync",
            &format!("commit={commit}&discard={discard}"),
        );
        let answer = self
            .send(
                self.client
                    .post(url)
                    .timeout(SYNC_TIMEOUT)
                    .header("content-type", "application/octet-stream")
                    .body(reqwest::Body::from(file)),
            )
            .await?;
        let answer: Value = answer
            .json()
            .await
            .map_err(|e| ZergError::Answer(e.without_url().to_string()))?;
        answer["head"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| ZergError::Answer(String::from("the sync has no `head`")))
    }
}

/// The ops of a background job.
#[cfg(feature = "jobs")]
impl Zerg {
    /// Starts `call` as a job, which runs apart from this link. A key starts
    /// once, so a second call with a key that started changes nothing.
    ///
    /// # Errors
    ///
    /// Returns the error of the call.
    pub async fn start(&self, project: &str, call: &RunCall<'_>) -> Result<(), ZergError> {
        let body = json!({
            "op": "start",
            "key": call.key,
            "runtime": call.runtime,
            "code": call.code,
            "timeout_secs": call.timeout_secs,
        });
        self.op(project, body).await.map(drop)
    }

    /// How the job of `key` goes. zerg ends a job that nobody polls for ten
    /// minutes.
    ///
    /// # Errors
    ///
    /// Returns the error of the call.
    pub async fn poll(&self, project: &str, key: &str) -> Result<JobSeen, ZergError> {
        let answer = self.op(project, json!({"op": "poll", "key": key})).await?;
        serde_json::from_value(answer).map_err(|e| ZergError::Answer(e.to_string()))
    }

    /// Asks the job of `key` to end. A later poll says how it ended.
    ///
    /// # Errors
    ///
    /// Returns the error of the call.
    pub async fn stop(&self, project: &str, key: &str) -> Result<(), ZergError> {
        let body = json!({"op": "stop", "key": key});
        self.op(project, body).await.map(drop)
    }
}

/// The changes in the answer of a `changes` op.
///
/// # Errors
///
/// Returns why the answer does not parse.
fn changes_of(answer: &Value) -> Result<Changes, ZergError> {
    let files = answer["files"]
        .as_array()
        .ok_or_else(|| ZergError::Answer(String::from("the changes have no `files`")))?;
    let mut changes = Changes {
        files: Vec::with_capacity(files.len()),
        cut: answer["cut"].as_bool().unwrap_or(false),
    };
    for file in files {
        let path = file["path"]
            .as_str()
            .ok_or_else(|| ZergError::Answer(String::from("a change has no `path`")))?
            .to_owned();
        let (bytes, executable) = if file["deleted"].as_bool().unwrap_or(false) {
            (None, false)
        } else {
            // A file without the bit would lose the mode of the work
            // tree in silence, so it is refused.
            let executable = file["executable"]
                .as_bool()
                .ok_or_else(|| ZergError::Answer(String::from("a change has no `executable`")))?;
            (Some(decoded(&file["base64"], "a change")?), executable)
        };
        changes.files.push(Changed {
            path,
            bytes,
            executable,
        });
    }
    Ok(changes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_says_whether_it_is_executable_or_is_refused() {
        let answer = json!({"files": [
            {"path": "run.sh", "base64": "IyF4", "executable": true},
            {"path": "a.txt", "base64": "", "executable": false},
            {"path": "old.txt", "deleted": true},
        ], "cut": false});
        let changes = changes_of(&answer).unwrap();
        let modes: Vec<(&str, bool, bool)> = changes
            .files
            .iter()
            .map(|c| (c.path.as_str(), c.bytes.is_some(), c.executable))
            .collect();
        assert_eq!(
            modes,
            [
                ("run.sh", true, true),
                ("a.txt", true, false),
                ("old.txt", false, false)
            ]
        );
        assert_eq!(changes.files[0].bytes.as_deref(), Some(b"#!x".as_slice()));
        // An older zerg sends no bit: the tree would lose a mode, so the
        // answer is refused.
        let old = json!({"files": [{"path": "run.sh", "base64": "IyF4"}]});
        let error = changes_of(&old).unwrap_err();
        assert!(error.to_string().contains("executable"), "{error}");
    }

    #[test]
    fn the_base_of_zerg_drops_the_last_git() {
        assert_eq!(base_of("https://zerg.example/git"), "https://zerg.example");
        assert_eq!(base_of("https://zerg.example/git/"), "https://zerg.example");
        assert_eq!(base_of("https://z.example/a/git"), "https://z.example/a");
        assert_eq!(
            base_of("https://z.example/proxy"),
            "https://z.example/proxy"
        );
    }

    #[test]
    fn a_run_reads_its_streams_and_its_last_line_across_chunks() {
        let mut lines = RunLines::default();
        let answer = "{\"stream\":\"stdout\",\"text\":\"hi \"}\n{\"stream\":\"stderr\",\"text\":\"warn\"}\n\
                      {\"stream\":\"stdout\",\"text\":\"there\"}\n{\"exit\":3,\"log\":\"ab\"}\n";
        for chunk in answer.as_bytes().chunks(7) {
            lines.feed(chunk).unwrap();
        }
        let outcome = lines.finish().unwrap();
        assert_eq!(outcome.stdout, "hi there");
        assert_eq!(outcome.stderr, "warn");
        assert_eq!(outcome.exit, 3);
        assert_eq!(outcome.log, "ab");
        assert!(!outcome.replayed && !outcome.cut);
    }

    #[test]
    fn a_replay_says_so_and_a_last_line_needs_no_newline() {
        let mut lines = RunLines::default();
        lines
            .feed(b"{\"stream\":\"stdout\",\"text\":\"old\"}\n{\"exit\":0,\"log\":\"h\",\"replayed\":true}")
            .unwrap();
        let outcome = lines.finish().unwrap();
        assert!(outcome.replayed);
        assert_eq!(outcome.stdout, "old");
    }

    #[test]
    fn a_run_without_its_last_line_or_with_an_error_fails() {
        let mut lines = RunLines::default();
        lines
            .feed(b"{\"stream\":\"stdout\",\"text\":\"x\"}\n")
            .unwrap();
        assert!(matches!(lines.finish(), Err(ZergError::Transport(_))));
        let mut lines = RunLines::default();
        lines.feed(b"{\"error\":\"the exec failed\"}\n").unwrap();
        let error = lines.finish().unwrap_err();
        assert_eq!(error.status(), Some(502));
        assert!(error.to_string().contains("the exec failed"));
    }

    #[test]
    fn a_line_after_the_last_line_or_a_bad_line_fails() {
        let mut lines = RunLines::default();
        assert!(
            lines
                .feed(b"{\"exit\":0,\"log\":\"h\"}\n{\"stream\":\"stdout\",\"text\":\"x\"}\n")
                .is_err()
        );
        let mut lines = RunLines::default();
        assert!(lines.feed(b"not json\n").is_err());
        let mut lines = RunLines::default();
        assert!(
            lines
                .feed(b"{\"stream\":\"other\",\"text\":\"x\"}\n")
                .is_err()
        );
        let mut lines = RunLines::default();
        assert!(lines.feed(b"{\"nothing\":1}\n").is_err());
    }

    #[test]
    fn a_long_stream_keeps_its_end_on_a_character_boundary() {
        let (kept, cut) = keep_end(&"a".repeat(MAX_RUN_STREAM), "é!");
        assert!(cut);
        assert!(kept.len() <= MAX_RUN_STREAM);
        assert!(kept.ends_with("é!"));
        let (kept, cut) = keep_end("a", "b");
        assert_eq!((kept.as_str(), cut), ("ab", false));
        assert_eq!(cut_text(&"é".repeat(MAX_ERROR_TEXT)).len(), MAX_ERROR_TEXT);
    }
}
