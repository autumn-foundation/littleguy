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

/// How long a command may run. Then the bridge kills it. The daemon waits
/// longer, so the owner has time to decide first.
pub const RUN_LIMIT: std::time::Duration = std::time::Duration::from_mins(10);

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

/// Whether `path` lies in the folder `root` on this machine, after each
/// symbolic link resolves. A path that does not exist yet counts by its
/// nearest folder that exists.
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
        probe = candidate.parent();
    }
    false
}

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
pub async fn run(
    peer: &Peer,
    session: &str,
    cwd: &Path,
    mode: Mode,
    call: EditorCall,
) -> EditorAnswer {
    match call.op {
        EditorOp::Read { path, line, limit } => {
            let full = join(cwd, &path);
            if !full.exists() {
                return EditorAnswer::Missing;
            }
            if !inside(cwd, &full) {
                return outside(&path);
            }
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
                Err(error) => failed(error.message),
            }
        }
        EditorOp::Write { files } => write(peer, session, cwd, mode, &call.tool_call, &files).await,
        EditorOp::Run { command, args } => {
            let line = Command { command, args, cwd };
            execute(peer, session, &call.tool_call, &line, RUN_LIMIT).await
        }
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
/// kills it after `limit`.
pub async fn execute(
    peer: &Peer,
    session: &str,
    tool_call: &str,
    line: &Command<'_>,
    limit: std::time::Duration,
) -> EditorAnswer {
    let mut call = ToolCallUpdate::new(tool_call);
    call.title = Some(title(&line.command, &line.args));
    call.kind = Some(ToolKind::Execute);
    match permitted(peer, session, call).await {
        Ok(true) => {}
        Ok(false) => return EditorAnswer::Refused,
        Err(error) => return failed(error.message),
    }
    let create = CreateTerminalRequest {
        session_id: session.to_owned(),
        command: line.command.clone(),
        args: line.args.clone(),
        cwd: line.cwd.display().to_string(),
        output_byte_limit: OUTPUT_LIMIT,
    };
    let terminal = match peer.request("terminal/create", create).await {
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
    let answer = finish(peer, &this, limit).await;
    // The terminal must be released, also after a failure.
    let _ = peer.request("terminal/release", &this).await;
    answer
}

/// Waits for the command of `this` up to `limit`, kills it then, and reads
/// its output.
async fn finish(peer: &Peer, this: &TerminalRequest, limit: std::time::Duration) -> EditorAnswer {
    let waited = tokio::time::timeout(limit, peer.request("terminal/wait_for_exit", this)).await;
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

async fn write(
    peer: &Peer,
    session: &str,
    cwd: &Path,
    mode: Mode,
    tool_call: &str,
    files: &[FileWrite],
) -> EditorAnswer {
    let mut full = Vec::with_capacity(files.len());
    for file in files {
        let path = join(cwd, &file.path);
        if !inside(cwd, &path) {
            return outside(&file.path);
        }
        full.push((path, file));
    }
    peer.notify("session/update", diffs(session, tool_call, &full));
    if mode == Mode::Ask {
        match allowed(peer, session, tool_call, files.len()).await {
            Ok(true) => {}
            Ok(false) => return EditorAnswer::Refused,
            Err(error) => return failed(error.message),
        }
    }
    for (path, file) in &full {
        let request = WriteTextFileRequest {
            session_id: session.to_owned(),
            path: path.display().to_string(),
            content: file.new.clone(),
        };
        if let Err(error) = peer.request("fs/write_text_file", request).await {
            return failed(format!("writing `{}`: {}", file.path, error.message));
        }
    }
    EditorAnswer::Done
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
