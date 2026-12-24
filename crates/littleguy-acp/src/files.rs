//! The editor calls of an op: the bridge reads and writes the files of the
//! editor for the assistant (ADR `the-assistant-in-an-editor`).
//!
//! The daemon sends each path relative to the folder of the session, and
//! its path kernel refused `..`, `.git` and every other way out. The
//! daemon may run on another machine, so it cannot see a symbolic link
//! here. So the bridge checks each path again on this machine: the real
//! path of the file, or of its nearest folder that exists, lies in the
//! real path of the folder of the session.
//!
//! A command of `editor_run` runs in a terminal of the editor, in the
//! folder of the session. It runs on this machine, outside every sandbox
//! of littleguy. So the owner allows each one, in each mode.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde_json::Value;

use crate::rpc::{Peer, RpcError};
use crate::schema::{
    CreateTerminalRequest, CreateTerminalResponse, PermissionOption, PermissionOptionKind,
    ReadTextFileRequest, ReadTextFileResponse, RequestPermissionOutcome, RequestPermissionRequest,
    RequestPermissionResponse, SessionUpdate, TerminalExitStatus, TerminalOutputResponse,
    TerminalRequest, ToolCallContent, ToolCallStatus, ToolCallUpdate, ToolKind,
    WriteTextFileRequest,
};
use crate::wire::{EditorAnswer, EditorCall, EditorOp, FileWrite};

/// The option id that lets the edits go.
pub const ALLOW: &str = "allow";

/// The option id that refuses the edits.
pub const REJECT: &str = "reject";

/// How long a command may take from its call. Then the bridge kills it.
///
/// It covers the permission and the run, so a command that the owner
/// allows at once gets more time to run. `editor_run` waits longer
/// (`RUN_WAIT`), so a command never runs after the tool stops.
pub const RUN_LIMIT: std::time::Duration = std::time::Duration::from_mins(8);

/// The most bytes of output that the editor keeps for the assistant.
pub const OUTPUT_LIMIT: u64 = 256 * 1024;

/// The longest command line in the title of a permission, in characters.
const MAX_TITLE_CHARS: usize = 200;

/// The modes of a session, as `session/set_mode` names them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Each `editor_edit` waits for a permission in the editor.
    Ask,
    /// Edits go without a question. The editor still shows each diff.
    Edit,
}

impl Mode {
    /// The id of the mode.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::Edit => "edit",
        }
    }

    /// The mode with `id`.
    #[must_use]
    pub fn of(id: &str) -> Option<Self> {
        match id {
            "ask" => Some(Self::Ask),
            "edit" => Some(Self::Edit),
            _ => None,
        }
    }
}

/// `relative` under `root`, one segment at a time.
#[must_use]
pub fn join(root: &Path, relative: &str) -> PathBuf {
    relative
        .split('/')
        .fold(root.to_path_buf(), |path, segment| path.join(segment))
}

/// Whether `path` lies in the folder `root` on this machine.
///
/// Each symbolic link resolves first. A path that does not exist yet counts
/// by its nearest folder that exists. A symbolic link that does not resolve, such
/// as one to a file that does not exist, counts as outside: a write would
/// follow it.
#[must_use]
pub fn inside(root: &Path, path: &Path) -> bool {
    let Ok(root) = root.canonicalize() else {
        return false;
    };
    let mut probe = Some(path);
    while let Some(candidate) = probe {
        if let Ok(real) = candidate.canonicalize() {
            return real.starts_with(&root);
        }
        if candidate
            .symlink_metadata()
            .is_ok_and(|meta| meta.file_type().is_symlink())
        {
            return false;
        }
        probe = candidate.parent();
    }
    false
}

/// How long the owner may take to allow an edit or a command. No answer
/// in time counts as a refusal.
pub const PERMISSION_LIMIT: Duration = Duration::from_mins(4);

/// How long an edit may take from its call to its first write.
///
/// It covers the permission, then the check that no file changed. It is
/// shorter than the wait of the tool, so an edit never lands after the
/// tool gave up.
pub const WRITE_LIMIT: Duration = Duration::from_mins(5);

/// Why an edit wrote nothing when its `WRITE_LIMIT` ended.
const LATE: &str = "the edit did not start its write in time, so no file changed. Read the \
                    files again, then do the edit again";

/// The update that shows `diffs` on the tool call `tool_call`.
fn diffs(session: &str, tool_call: &str, files: &[(PathBuf, &FileWrite)]) -> serde_json::Value {
    let mut update = ToolCallUpdate::new(tool_call);
    update.content = Some(
        files
            .iter()
            .map(|(path, file)| ToolCallContent::Diff {
                path: path.display().to_string(),
                old_text: file.old.clone(),
                new_text: file.new.clone(),
            })
            .collect(),
    );
    serde_json::json!({
        "sessionId": session,
        "update": SessionUpdate::ToolCallUpdate(update),
    })
}

fn failed(message: impl Into<String>) -> EditorAnswer {
    EditorAnswer::Failed {
        message: message.into(),
    }
}

fn outside(path: &str) -> EditorAnswer {
    failed(format!(
        "`{path}` leaves the folder of the editor through a symbolic link"
    ))
}

/// Does `call` through the editor of `session`, with the folder `cwd`.
///
/// It sets `writing` right before the first write of an edit. From then on
/// a cancel of the call must let it end, so the edit stays all or none.
pub async fn run(
    peer: &Peer,
    session: &str,
    cwd: &Path,
    mode: Mode,
    call: EditorCall,
    writing: &AtomicBool,
) -> EditorAnswer {
    match call.op {
        EditorOp::Read { path, line, limit } => {
            let full = join(cwd, &path);
            if !inside(cwd, &full) {
                return outside(&path);
            }
            read(peer, session, &full, line, limit).await
        }
        EditorOp::Write { files } => {
            let edit = Edit {
                tool_call: &call.tool_call,
                files: &files,
                writing,
            };
            write(peer, session, cwd, mode, &edit).await
        }
        EditorOp::Run { command, args } => {
            let line = Command { command, args, cwd };
            execute(peer, session, &call.tool_call, &line, RUN_LIMIT).await
        }
        // The bridge takes a cancel itself, so none comes here.
        EditorOp::Cancel => failed("a cancel is no work for the editor"),
    }
}

/// A command of `editor_run`.
#[derive(Debug)]
pub struct Command<'a> {
    /// The program.
    pub command: String,
    /// Its arguments.
    pub args: Vec<String>,
    /// The folder of the session.
    pub cwd: &'a Path,
}

/// The command line as the permission shows it, cut to a short title.
#[must_use]
pub fn title(command: &str, args: &[String]) -> String {
    let line = std::iter::once(command)
        .chain(args.iter().map(String::as_str))
        .collect::<Vec<_>>()
        .join(" ");
    let short: String = line.chars().take(MAX_TITLE_CHARS).collect();
    if short.len() < line.len() {
        format!("Run `{short}…`")
    } else {
        format!("Run `{short}`")
    }
}

/// Runs `line` in a terminal of the editor once the owner allows it, and
/// kills it `limit` after the call.
pub async fn execute(
    peer: &Peer,
    session: &str,
    tool_call: &str,
    line: &Command<'_>,
    limit: std::time::Duration,
) -> EditorAnswer {
    let deadline = tokio::time::Instant::now() + limit;
    let mut call = ToolCallUpdate::new(tool_call);
    call.title = Some(title(&line.command, &line.args));
    call.kind = Some(ToolKind::Execute);
    // The tool of the assistant waits for permission and the run together.
    // A late answer must not start a command that no one waits for.
    match tokio::time::timeout(PERMISSION_LIMIT, permitted(peer, session, call)).await {
        Ok(Ok(true)) => {}
        Ok(Ok(false)) | Err(_) => return EditorAnswer::Refused,
        Ok(Err(error)) => return failed(error.message),
    }
    let create = CreateTerminalRequest {
        session_id: session.to_owned(),
        command: line.command.clone(),
        args: line.args.clone(),
        cwd: line.cwd.display().to_string(),
        output_byte_limit: OUTPUT_LIMIT,
    };
    // A cancel may drop this wait after the editor started the command.
    // The terminal that comes then is killed and released at once.
    let owner = session.to_owned();
    let orphan: crate::rpc::Orphan = Box::new(move |peer, made| {
        let made = made
            .ok()
            .and_then(|value| serde_json::from_value::<CreateTerminalResponse>(value).ok());
        if let Some(made) = made {
            let this = TerminalRequest {
                session_id: owner,
                terminal_id: made.terminal_id,
            };
            peer.request_and_forget("terminal/kill", &this);
            peer.request_and_forget("terminal/release", &this);
        }
    });
    // A terminal that comes after the deadline is an orphan too.
    let made = tokio::time::timeout_at(
        deadline,
        peer.request_or_else("terminal/create", create, orphan),
    )
    .await;
    let Ok(made) = made else {
        return failed("the editor made no terminal in time");
    };
    let terminal = match made {
        Ok(value) => match serde_json::from_value::<CreateTerminalResponse>(value) {
            Ok(made) => made.terminal_id,
            Err(error) => return failed(format!("the terminal does not parse: {error}")),
        },
        Err(error) => return failed(format!("the editor made no terminal: {}", error.message)),
    };
    let mut shown = ToolCallUpdate::new(tool_call);
    shown.content = Some(vec![ToolCallContent::Terminal {
        terminal_id: terminal.clone(),
    }]);
    peer.notify(
        "session/update",
        serde_json::json!({"sessionId": session, "update": SessionUpdate::ToolCallUpdate(shown)}),
    );
    let this = TerminalRequest {
        session_id: session.to_owned(),
        terminal_id: terminal,
    };
    let mut held = Held {
        peer,
        this: &this,
        done: false,
    };
    let answer = finish(peer, &this, deadline).await;
    held.done = true;
    // The terminal must be released, also after a failure.
    let _ = peer.request("terminal/release", &this).await;
    answer
}

/// A terminal that a run holds. A cancel drops the run before it ends,
/// with its timeout. So the drop kills the command and releases the
/// terminal, and no command outlives its prompt.
struct Held<'a> {
    peer: &'a Peer,
    this: &'a TerminalRequest,
    done: bool,
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        if !self.done {
            self.peer.request_and_forget("terminal/kill", self.this);
            self.peer.request_and_forget("terminal/release", self.this);
        }
    }
}

/// Waits for the command of `this` up to `deadline`, kills it then, and
/// reads its output.
async fn finish(
    peer: &Peer,
    this: &TerminalRequest,
    deadline: tokio::time::Instant,
) -> EditorAnswer {
    let waited =
        tokio::time::timeout_at(deadline, peer.request("terminal/wait_for_exit", this)).await;
    let timed_out = match waited {
        Ok(Ok(_)) => false,
        Ok(Err(error)) => return failed(format!("waiting for the command: {}", error.message)),
        Err(_) => {
            let _ = peer.request("terminal/kill", this).await;
            true
        }
    };
    match peer.request("terminal/output", this).await {
        Ok(value) => match serde_json::from_value::<TerminalOutputResponse>(value) {
            Ok(out) => {
                let status = out.exit_status.unwrap_or_default();
                let TerminalExitStatus { exit_code, signal } = status;
                EditorAnswer::Ran {
                    output: out.output,
                    truncated: out.truncated,
                    exit_code,
                    signal,
                    timed_out,
                }
            }
            Err(error) => failed(format!("the output does not parse: {error}")),
        },
        Err(error) => failed(format!("reading the output: {}", error.message)),
    }
}

/// The file that `path` names on this machine, after each link resolves.
/// A new file counts by its folder and its name.
fn identity(path: &Path) -> PathBuf {
    if let Ok(real) = path.canonicalize() {
        return real;
    }
    match (path.parent().map(Path::canonicalize), path.file_name()) {
        (Some(Ok(folder)), Some(name)) => folder.join(name),
        _ => path.to_path_buf(),
    }
}

/// Reads `full` through the editor, so a buffer that the owner has not
/// saved counts, also one with no file on disk. A file that neither the
/// editor nor the disk has is missing.
async fn read(
    peer: &Peer,
    session: &str,
    full: &Path,
    line: Option<u32>,
    limit: Option<u32>,
) -> EditorAnswer {
    let request = ReadTextFileRequest {
        session_id: session.to_owned(),
        path: full.display().to_string(),
        line,
        limit,
    };
    match peer.request("fs/read_text_file", request).await {
        Ok(value) => match serde_json::from_value::<ReadTextFileResponse>(value) {
            Ok(read) => EditorAnswer::Text { text: read.content },
            Err(error) => failed(format!("the editor read does not parse: {error}")),
        },
        Err(_) if !full.exists() => EditorAnswer::Missing,
        Err(error) => failed(error.message),
    }
}

/// Whether each file still holds the text that its edit started from. The
/// owner may change a file while the permission prompt waits.
async fn unchanged(
    peer: &Peer,
    session: &str,
    files: &[(PathBuf, &FileWrite)],
) -> Result<(), EditorAnswer> {
    for (path, file) in files {
        let now = match read(peer, session, path, None, None).await {
            EditorAnswer::Text { text } => Some(text),
            EditorAnswer::Missing => None,
            other => return Err(other),
        };
        if now != file.old {
            return Err(failed(format!(
                "`{}` changed in the editor since the edit read it: read it again and redo the edit",
                file.path
            )));
        }
    }
    Ok(())
}

/// The files that one `editor_edit` writes.
struct Edit<'a> {
    tool_call: &'a str,
    files: &'a [FileWrite],
    /// Set right before the first write.
    writing: &'a AtomicBool,
}

async fn write(
    peer: &Peer,
    session: &str,
    cwd: &Path,
    mode: Mode,
    edit: &Edit<'_>,
) -> EditorAnswer {
    let Edit {
        tool_call,
        files,
        writing,
    } = *edit;
    let mut full = Vec::with_capacity(files.len());
    for file in files {
        let path = join(cwd, &file.path);
        if !inside(cwd, &path) {
            return outside(&file.path);
        }
        full.push((path, file));
    }
    // Two paths of one edit may name one file through a link. Each write
    // would then replace the other, so the edit goes nowhere.
    let mut seen = std::collections::HashSet::new();
    for (path, file) in &full {
        if !seen.insert(identity(path)) {
            return failed(format!(
                "`{}` names a file that another path of this edit names too: edit it once",
                file.path
            ));
        }
    }
    let deadline = tokio::time::Instant::now() + WRITE_LIMIT;
    peer.notify("session/update", diffs(session, tool_call, &full));
    if mode == Mode::Ask {
        let asked = tokio::time::timeout(
            PERMISSION_LIMIT,
            allowed(peer, session, tool_call, files.len()),
        )
        .await;
        match asked {
            Ok(Ok(true)) => {}
            // No answer in time counts as a refusal.
            Ok(Ok(false)) | Err(_) => return EditorAnswer::Refused,
            Ok(Err(error)) => return failed(error.message),
        }
    }
    match tokio::time::timeout_at(deadline, unchanged(peer, session, &full)).await {
        Ok(Ok(())) => {}
        Ok(Err(answer)) => return answer,
        Err(_) => return failed(LATE),
    }
    writing.store(true, Ordering::Relaxed);
    for (done, (path, file)) in full.iter().enumerate() {
        if let Err(error) = put(peer, session, path, &file.new).await {
            let undone = undo(peer, session, &full[..done]).await;
            return failed(format!(
                "writing `{}`: {}. {undone}",
                file.path, error.message
            ));
        }
    }
    EditorAnswer::Done
}

/// Writes `content` to `path` through the editor.
async fn put(peer: &Peer, session: &str, path: &Path, content: &str) -> Result<Value, RpcError> {
    let request = WriteTextFileRequest {
        session_id: session.to_owned(),
        path: path.display().to_string(),
        content: content.to_owned(),
    };
    peer.request("fs/write_text_file", request).await
}

/// Puts back the text before of each file of `written`, so an edit stays
/// all or none. The editor has no delete, so a new file stays, empty.
/// Returns what the owner should know.
async fn undo(peer: &Peer, session: &str, written: &[(PathBuf, &FileWrite)]) -> String {
    let mut left = Vec::new();
    for (path, file) in written {
        let before = file.old.as_deref().unwrap_or_default();
        let back = put(peer, session, path, before).await.is_ok();
        if !back || file.old.is_none() {
            left.push(format!("`{}`", file.path));
        }
    }
    if left.is_empty() {
        String::from("No file changed.")
    } else {
        format!(
            "These files differ from before: {}. Read them before the next edit.",
            left.join(", ")
        )
    }
}

/// Asks the owner whether the edits of `tool_call` may go.
async fn allowed(
    peer: &Peer,
    session: &str,
    tool_call: &str,
    count: usize,
) -> Result<bool, RpcError> {
    let mut call = ToolCallUpdate::new(tool_call);
    call.title = Some(if count == 1 {
        String::from("Edit 1 file")
    } else {
        format!("Edit {count} files")
    });
    call.kind = Some(ToolKind::Edit);
    permitted(peer, session, call).await
}

/// Asks the owner once about `call`: allow or reject, never always.
async fn permitted(peer: &Peer, session: &str, mut call: ToolCallUpdate) -> Result<bool, RpcError> {
    call.status = Some(ToolCallStatus::Pending);
    let option = |id: &str, name: &str, kind| PermissionOption {
        option_id: id.to_owned(),
        name: name.to_owned(),
        kind,
    };
    let request = RequestPermissionRequest {
        session_id: session.to_owned(),
        tool_call: call,
        options: vec![
            option(ALLOW, "Allow", PermissionOptionKind::AllowOnce),
            option(REJECT, "Reject", PermissionOptionKind::RejectOnce),
        ],
    };
    let answer = peer.request("session/request_permission", request).await?;
    let answer: RequestPermissionResponse =
        serde_json::from_value(answer).map_err(|e| RpcError::params(&e))?;
    Ok(matches!(
        answer.outcome,
        RequestPermissionOutcome::Selected { option_id } if option_id == ALLOW
    ))
}

#[cfg(test)]
mod tests;
