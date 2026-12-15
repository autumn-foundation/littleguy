//! The editor tools (ADR `the-assistant-in-an-editor`): `editor_read` and
//! `editor_edit` act on the files of the editor that sent the message of
//! the op. `editor_run` runs a command in a terminal of that editor, when
//! `[editor] run` turns it on.
//!
//! The daemon has no file of the editor. So each call goes to the bridge
//! as a [`Piece::EditorCall`] on the stream of the editor message. The
//! bridge does it through the editor and sends an `editor_answer`. The
//! tool waits for that answer up to [`ANSWER_WAIT`], and an edit up to
//! [`WRITE_WAIT`], because the owner may take a while to allow it.
//!
//! Outside the op of an editor message, no reader lends a folder. So a
//! tick, a reflection or a colleague message never reaches the files of
//! the owner. Each path passes the tree path kernel
//! (`littleguy_core::patch_path::is_tree_path`), which Verus proves: it is
//! relative, and no segment is empty, `.`, `..` or `.git`. The bridge
//! checks again on its own machine that no symbolic link leaves the
//! folder.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use autumn_harvest_agent::flow::labels;
use autumn_harvest_agent::{AgentError, BoxFuture, ErrorKind, Tool, ToolContext, ToolEffect};
use serde_json::{Value, json};

use crate::daemon::live::{Live, Piece};
use crate::patches::edit::{self, BaseFile, Edit};
use crate::protocol::{EditorAnswer, EditorCall, EditorFolder, EditorOp, FileWrite};

/// How long a tool waits for the editor.
pub const ANSWER_WAIT: Duration = Duration::from_secs(60);

/// How long `editor_run` waits for the editor: the owner decides, then
/// the command runs up to the limit of the bridge. The bridge bounds both
/// parts by less, so a command never runs after the tool gave up on it.
pub const RUN_WAIT: Duration = Duration::from_mins(25);

/// The most characters of the output of a command that the model gets.
pub const MAX_OUTPUT_CHARS: usize = 30_000;

/// The longest command line, in characters.
pub const MAX_COMMAND_CHARS: usize = 4_000;

/// How long an edit waits for the editor. It covers the permission
/// prompt, which the bridge bounds by a shorter limit, so a write that
/// the owner allows never lands after the tool gave up on it.
pub const WRITE_WAIT: Duration = Duration::from_mins(15);

/// The most characters of a read that the model gets.
pub const MAX_READ_CHARS: usize = 100_000;

/// The most characters of the diff that `editor_edit` returns.
pub const MAX_DIFF_CHARS: usize = 20_000;

/// The error of a call outside an editor op.
pub const NO_EDITOR: &str = "no editor is attached: the editor tools work only in the op of a \
                             message from an editor";

/// The prefix that each path of the edit kernel gets. The kernel refuses a
/// first segment `.github`, which a file of the editor may have.
const KERNEL_ROOT: &str = "f/";

fn refuse(message: impl Into<String>) -> AgentError {
    AgentError::new(ErrorKind::Tool, message)
}

/// The path of `path` inside the folder `cwd`, as the kernel takes it.
///
/// A path under `cwd` loses that prefix. A `file:` URI (RFC 8089) also
/// works, so a link that the editor put in the prompt works.
///
/// A folder with `\` or a drive letter, such as `C:\p`, is a Windows
/// folder. On a Windows folder, each `\` reads as `/`, a drive letter
/// matches in upper or lower case, `file:///C:/p` reads as `C:/p`, and a
/// path with `:` is refused.
///
/// # Errors
///
/// Returns why the path is not inside the folder.
pub fn relative(cwd: &str, path: &str) -> Result<String, String> {
    let windows = cwd.contains('\\') || has_drive(cwd);
    let refusal = || {
        format!(
            "`{path}` is not a file inside the folder of the editor ({cwd}). Give a path \
             relative to that folder, with no `..` and no `.git`"
        )
    };
    let uri = path
        .get(..6)
        .filter(|scheme| scheme.eq_ignore_ascii_case("file:/"))
        .and_then(|_| path.get(5..));
    let full = match uri {
        Some(uri) => uri_path(uri, windows).ok_or_else(refusal)?,
        None => path.to_owned(),
    };
    let fold = |text: &str| {
        if windows {
            let mut text = text.replace('\\', "/");
            if has_drive(&text) {
                text[..1].make_ascii_uppercase();
            }
            text
        } else {
            text.to_owned()
        }
    };
    let full = fold(&full);
    let root = fold(cwd);
    let root = root.trim_end_matches('/');
    let rest = full
        .strip_prefix(root)
        .and_then(|rest| rest.strip_prefix('/'))
        .unwrap_or(&full);
    let rest = rest.strip_prefix("./").unwrap_or(rest);
    // A Windows name has no `:`. So `D:/a.rs` and the stream `a.rs:x`
    // never pass as a path inside the folder.
    if littleguy_core::patch_path::is_tree_path(rest) && !(windows && rest.contains(':')) {
        Ok(rest.to_owned())
    } else {
        Err(refusal())
    }
}

/// True when `text` starts with a drive letter, such as `C:`.
const fn has_drive(text: &str) -> bool {
    matches!(text.as_bytes(), [drive, b':', ..] if drive.is_ascii_alphabetic())
}

/// The file path of the URI `file:{uri}`, or `None` when an escape is
/// bad. `uri` starts with `/`.
///
/// The URI loses its query and fragment, and each `%` escape decodes. An
/// empty host or `localhost` names this machine. Another host names a UNC
/// share, `//host/path`. On a Windows folder, `/C:/p` reads as `C:/p`.
fn uri_path(uri: &str, windows: bool) -> Option<String> {
    let uri = uri.split(['?', '#']).next().unwrap_or_default();
    let path = match uri.strip_prefix("//") {
        Some(authority) => {
            let (host, path) = authority
                .find('/')
                .map_or((authority, ""), |at| authority.split_at(at));
            if host.is_empty() || host.eq_ignore_ascii_case("localhost") {
                decode(path)?
            } else {
                format!("//{}{}", decode(host)?, decode(path)?)
            }
        }
        None => decode(uri)?,
    };
    match path.strip_prefix('/') {
        Some(rest) if windows && has_drive(rest) => Some(rest.to_owned()),
        _ => Some(path),
    }
}

/// `text` with each `%` escape decoded, or `None` when an escape is bad or
/// the bytes are not UTF-8.
fn decode(text: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let Some((&byte, tail)) = rest.split_first() {
        if byte == b'%' {
            let ([high, low], tail) = tail.split_first_chunk::<2>()?;
            bytes.push(hex(*high)? << 4 | hex(*low)?);
            rest = tail;
        } else {
            bytes.push(byte);
            rest = tail;
        }
    }
    String::from_utf8(bytes).ok()
}

/// The value of the hex digit `digit`.
fn hex(digit: u8) -> Option<u8> {
    char::from(digit)
        .to_digit(16)
        .and_then(|value| u8::try_from(value).ok())
}

/// Sends `op` to the editor of the op of `ctx`, and waits for its answer.
async fn ask(live: &Live, ctx: &ToolContext, op: EditorOp) -> Result<EditorAnswer, AgentError> {
    ask_within(live, ctx, op, ANSWER_WAIT).await
}

/// Sends `op` to the editor of the op of `ctx`, and waits for its answer
/// up to `wait`.
async fn ask_within(
    live: &Live,
    ctx: &ToolContext,
    op: EditorOp,
    wait: Duration,
) -> Result<EditorAnswer, AgentError> {
    let (_, reader) = live
        .editor(ctx.run_id.as_str())
        .ok_or_else(|| refuse(NO_EDITOR))?;
    let (call, answer) = live.ask();
    let piece = Piece::EditorCall(EditorCall {
        call: call.clone(),
        tool_call: ctx.call_id.clone(),
        op,
    });
    if reader.send(piece).await.is_err() {
        live.drop_call(&call);
        return Err(refuse("the editor went away"));
    }
    let answer = tokio::time::timeout(wait, answer).await;
    live.drop_call(&call);
    match answer {
        Ok(Ok(answer)) => Ok(answer),
        Ok(Err(_)) => Err(refuse("the editor went away")),
        Err(_) => Err(refuse("the editor did not answer")),
    }
}

/// The folder of the editor of the op of `ctx`.
fn folder(live: &Live, ctx: &ToolContext) -> Result<EditorFolder, AgentError> {
    live.editor(ctx.run_id.as_str())
        .map(|(folder, _)| folder)
        .ok_or_else(|| refuse(NO_EDITOR))
}

/// The last `max` characters of `text`, with a note when it was cut. The
/// end of an output holds the result and the errors.
fn tail(text: &str, max: usize) -> String {
    let count = text.chars().count();
    if count <= max {
        return text.to_owned();
    }
    let start = text.char_indices().nth(count - max).map_or(0, |(at, _)| at);
    format!("[cut: the last {max} characters]\n{}", &text[start..])
}

/// `text`, cut to `max` characters, with a note when it was cut.
fn cut(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((end, _)) => format!(
            "{}\n[cut at {max} characters: read on with `line`]",
            &text[..end]
        ),
        None => text.to_owned(),
    }
}

/// A whole number argument of `input`, from 1.
fn number(input: &Value, key: &str) -> Result<Option<u32>, AgentError> {
    match input.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_u64()
            .filter(|n| *n >= 1)
            .and_then(|n| u32::try_from(n).ok())
            .map(Some)
            .ok_or_else(|| refuse(format!("`{key}` is a whole number from 1"))),
    }
}

/// Which editor tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Which {
    Read,
    Edit,
    Run,
}

/// An editor tool.
#[derive(Debug)]
pub struct EditorTool {
    which: Which,
    live: Arc<Live>,
    labels: Vec<String>,
}

/// The editor tools, on the taps of `live`. `editor_run` is one of them
/// only when `run` is on (`[editor] run`).
#[must_use]
pub fn tools(live: &Arc<Live>, run: bool) -> Vec<Arc<dyn Tool>> {
    let mut which = vec![Which::Read, Which::Edit];
    if run {
        which.push(Which::Run);
    }
    which
        .into_iter()
        .map(|which| {
            Arc::new(EditorTool {
                which,
                live: Arc::clone(live),
                // A file of the editor, or the output of a command, holds
                // text that anyone could write.
                labels: vec![labels::UNTRUSTED_INPUT.to_owned()],
            }) as Arc<dyn Tool>
        })
        .collect()
}

impl EditorTool {
    async fn read(&self, input: Value, ctx: &ToolContext) -> Result<Value, AgentError> {
        let folder = folder(&self.live, ctx)?;
        if !folder.read {
            return Err(refuse("this editor does not let the assistant read files"));
        }
        let asked = input
            .get("path")
            .and_then(Value::as_str)
            .ok_or_else(|| refuse("`path` is a string"))?;
        let path = relative(&folder.cwd, asked).map_err(refuse)?;
        let op = EditorOp::Read {
            path: path.clone(),
            line: number(&input, "line")?,
            limit: number(&input, "limit")?,
        };
        match ask(&self.live, ctx, op).await? {
            EditorAnswer::Text { text } => Ok(json!({
                "path": path,
                "text": cut(&text, MAX_READ_CHARS),
            })),
            EditorAnswer::Missing => Err(refuse(format!("there is no file `{path}`"))),
            EditorAnswer::Failed { message } => Err(refuse(message)),
            other => Err(refuse(format!("the editor answered {other:?} to a read"))),
        }
    }

    async fn edit(&self, input: Value, ctx: &ToolContext) -> Result<Value, AgentError> {
        let folder = folder(&self.live, ctx)?;
        if !(folder.read && folder.write) {
            return Err(refuse("this editor does not let the assistant write files"));
        }
        let edits: Vec<Edit> = serde_json::from_value(input["edits"].clone()).map_err(|e| {
            refuse(format!(
                "`edits` is a list of {{path, old, new}} or {{path, create}}: {e}"
            ))
        })?;
        // The kernel keys each file by a path under one root.
        let mut keyed = Vec::with_capacity(edits.len());
        for edit in edits {
            let path = relative(&folder.cwd, edit.path()).map_err(refuse)?;
            let path = format!("{KERNEL_ROOT}{path}");
            keyed.push(match edit {
                Edit::Replace { old, new, .. } => Edit::Replace { path, old, new },
                Edit::Create { create, .. } => Edit::Create { path, create },
                Edit::Delete { .. } => {
                    return Err(refuse("an editor edit never deletes a file"));
                }
            });
        }
        edit::check(&keyed).map_err(|e| refuse(e.to_string()))?;
        let mut base: BTreeMap<String, BaseFile> = BTreeMap::new();
        for edit in &keyed {
            let key = edit.path();
            if base.contains_key(key) {
                continue;
            }
            let path = key[KERNEL_ROOT.len()..].to_owned();
            let read = EditorOp::Read {
                path: path.clone(),
                line: None,
                limit: None,
            };
            let file = match ask(&self.live, ctx, read).await? {
                EditorAnswer::Text { text } => Some(Ok(text)),
                EditorAnswer::Missing => None,
                EditorAnswer::Failed { message } => {
                    return Err(refuse(format!("reading `{path}`: {message}")));
                }
                other => {
                    return Err(refuse(format!("the editor answered {other:?} to a read")));
                }
            };
            base.insert(key.to_owned(), file);
        }
        let changes = edit::apply(&base, &keyed).map_err(|e| refuse(e.to_string()))?;
        let unkeyed: Vec<edit::Change> = changes
            .into_iter()
            .map(|change| edit::Change {
                path: change.path[KERNEL_ROOT.len()..].to_owned(),
                ..change
            })
            .collect();
        let files = unkeyed
            .iter()
            .filter_map(|change| {
                change.after.clone().map(|new| FileWrite {
                    path: change.path.clone(),
                    old: change.before.clone(),
                    new,
                })
            })
            .collect();
        match ask_within(&self.live, ctx, EditorOp::Write { files }, WRITE_WAIT).await? {
            EditorAnswer::Done => Ok(json!({
                "files": unkeyed.iter().map(|c| c.path.as_str()).collect::<Vec<_>>(),
                "diff": cut(&edit::diff(&unkeyed), MAX_DIFF_CHARS),
            })),
            EditorAnswer::Refused => Err(refuse("the owner refused these edits in the editor")),
            EditorAnswer::Failed { message } => Err(refuse(message)),
            other => Err(refuse(format!("the editor answered {other:?} to a write"))),
        }
    }
}

impl EditorTool {
    async fn run(&self, input: Value, ctx: &ToolContext) -> Result<Value, AgentError> {
        let folder = folder(&self.live, ctx)?;
        if !folder.terminal {
            return Err(refuse("this editor offers no terminal"));
        }
        let command = input
            .get("command")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|command| !command.is_empty())
            .ok_or_else(|| refuse("`command` is the program to run"))?
            .to_owned();
        let args: Vec<String> = match input.get("args") {
            None | Some(Value::Null) => Vec::new(),
            Some(args) => serde_json::from_value(args.clone())
                .map_err(|_| refuse("`args` is a list of strings"))?,
        };
        let chars =
            command.chars().count() + args.iter().map(|a| a.chars().count() + 1).sum::<usize>();
        if chars > MAX_COMMAND_CHARS {
            return Err(refuse(format!(
                "the command line holds {chars} characters, over {MAX_COMMAND_CHARS}"
            )));
        }
        let op = EditorOp::Run { command, args };
        match ask_within(&self.live, ctx, op, RUN_WAIT).await? {
            EditorAnswer::Ran {
                output,
                truncated,
                exit_code,
                signal,
                timed_out,
            } => Ok(json!({
                "exit_code": exit_code,
                "signal": signal,
                "timed_out": timed_out,
                "output": tail(&output, MAX_OUTPUT_CHARS),
                "output_cut": truncated || output.chars().count() > MAX_OUTPUT_CHARS,
            })),
            EditorAnswer::Refused => Err(refuse("the owner refused this command in the editor")),
            EditorAnswer::Failed { message } => Err(refuse(message)),
            other => Err(refuse(format!(
                "the editor answered {other:?} to a command"
            ))),
        }
    }
}

impl Tool for EditorTool {
    fn name(&self) -> &str {
        match self.which {
            Which::Read => "editor_read",
            Which::Edit => "editor_edit",
            Which::Run => "editor_run",
        }
    }

    fn description(&self) -> &str {
        match self.which {
            Which::Read => {
                "Read a file of the editor that sent this message, with the text that it has \
                 not saved. `path` is relative to the folder of the editor. `line` (from 1) and \
                 `limit` read a part. Works only while you answer a message from an editor."
            }
            Which::Edit => {
                "Change files of the editor that sent this message. Each edit is an exact \
                 replacement {path, old, new}, where `old` occurs exactly once in the file, or \
                 a new file {path, create}. The edits apply in order, all or none, and the \
                 editor shows each diff. Paths are relative to the folder of the editor. It \
                 never deletes a file. Works only while you answer a message from an editor."
            }
            Which::Run => {
                "Run a command in a terminal of the editor that sent this message, in its \
                 folder, on the machine of the owner. `command` is the program and `args` its \
                 arguments; no shell reads them. The owner approves each command in the \
                 editor. You get the exit code and the end of the output. Works only while \
                 you answer a message from an editor."
            }
        }
    }

    fn input_schema(&self) -> Value {
        match self.which {
            Which::Read => json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "line": {"type": "integer", "minimum": 1},
                    "limit": {"type": "integer", "minimum": 1},
                },
                "required": ["path"],
            }),
            Which::Edit => json!({
                "type": "object",
                "properties": {
                    "edits": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "path": {"type": "string"},
                                "old": {"type": "string"},
                                "new": {"type": "string"},
                                "create": {"type": "string"},
                            },
                            "required": ["path"],
                        },
                    },
                },
                "required": ["edits"],
            }),
            Which::Run => json!({
                "type": "object",
                "properties": {
                    "command": {"type": "string"},
                    "args": {"type": "array", "items": {"type": "string"}},
                },
                "required": ["command"],
            }),
        }
    }

    fn execute<'a>(
        &'a self,
        input: Value,
        ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<Value, AgentError>> {
        Box::pin(async move {
            match self.which {
                Which::Read => self.read(input, ctx).await,
                Which::Edit => self.edit(input, ctx).await,
                Which::Run => self.run(input, ctx).await,
            }
        })
    }

    fn effect(&self) -> ToolEffect {
        match self.which {
            Which::Read => ToolEffect::ReadOnly,
            Which::Edit => ToolEffect::Write,
            // A command runs outside every sandbox of littleguy.
            Which::Run => ToolEffect::External,
        }
    }

    fn labels(&self) -> &[String] {
        &self.labels
    }
}

#[cfg(test)]
mod tests;
