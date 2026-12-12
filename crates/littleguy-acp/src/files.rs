//! The editor calls of an op: the bridge reads and writes the files of the
//! editor for the assistant (ADR `the-assistant-in-an-editor`).
//!
//! The daemon sends each path relative to the folder of the session, and
//! its path kernel refused `..`, `.git` and every other way out. The
//! daemon may run on another machine, so it cannot see a symbolic link
//! here. So the bridge checks each path again on this machine: the real
//! path of the file, or of its nearest folder that exists, lies in the
//! real path of the folder of the session.

use std::path::{Path, PathBuf};

use crate::rpc::{Peer, RpcError};
use crate::schema::{
    PermissionOption, PermissionOptionKind, ReadTextFileRequest, ReadTextFileResponse,
    RequestPermissionOutcome, RequestPermissionRequest, RequestPermissionResponse, SessionUpdate,
    ToolCallContent, ToolCallStatus, ToolCallUpdate, ToolKind, WriteTextFileRequest,
};
use crate::wire::{EditorAnswer, EditorCall, EditorOp, FileWrite};

/// The option id that lets the edits go.
pub const ALLOW: &str = "allow";

/// The option id that refuses the edits.
pub const REJECT: &str = "reject";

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
