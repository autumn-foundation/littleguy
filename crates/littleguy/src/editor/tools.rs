//! The editor tools (ADR `the-assistant-in-an-editor`): `editor_read` and
//! `editor_edit` act on the files of the editor that sent the message of
//! the op. `editor_run` runs a command in a terminal of that editor, when
//! `[editor] run` turns it on.
//!
//! The daemon has no file of the editor. So each call goes to the bridge
//! as a [`Piece::EditorCall`] on the stream of the editor message. The
//! bridge does it through the editor and sends an `editor_answer`. The
//! tool waits for that answer up to [`ANSWER_WAIT`], and an edit up to
//! [`WRITE_WAIT`], because the owner may take a while to allow it. Each
//! wait ends before the engine gives up on the tool call. A call also
//! ends at once when the reader goes, for example when the editor closes.
//! A call that ends with no answer sends an [`EditorOp::Cancel`], also when
//! the engine drops it, so the bridge stops the work (issue 322).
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
use autumn_harvest_agent::{AgentError, BoxFuture, Tool, ToolContext, ToolEffect};
use littleguy_core::refusal::{as_refusal, refused, unsure};
use serde_json::{Value, json};
use tokio::sync::mpsc::OwnedPermit;
use tokio::time::Instant;

use crate::daemon::live::{Live, Piece};
use crate::patches::edit::{self, BaseFile, Edit, EditError};
use crate::protocol::{EditorAnswer, EditorCall, EditorFolder, EditorOp, FileWrite};

/// How long a tool waits for the editor.
pub const ANSWER_WAIT: Duration = Duration::from_secs(60);

/// How long all reads of one edit wait for the editor together.
pub const EDIT_READS_WAIT: Duration = Duration::from_secs(90);

/// How long `editor_run` waits for the editor.
///
/// The owner decides, then the command runs up to the limit of the
/// bridge. The bridge bounds both parts by less, so a command never runs
/// after the tool gave up on it. It is less than the
/// `DEFAULT_TOOL_TIMEOUT` of the engine (9 minutes).
pub const RUN_WAIT: Duration = Duration::from_secs(8 * 60 + 30);

/// The most characters of the output of a command that the model gets.
pub const MAX_OUTPUT_CHARS: usize = 30_000;

/// The longest command line, in characters.
pub const MAX_COMMAND_CHARS: usize = 4_000;

/// How long an edit waits for its write.
///
/// It covers the permission prompt, which the bridge bounds by a shorter
/// limit, so a write that the owner allows never lands after the tool
/// gave up on it. The reads of the edit take one [`EDIT_READS_WAIT`]
/// before it. Both together are less than the `DEFAULT_TOOL_TIMEOUT` of the
/// engine (9 minutes).
pub const WRITE_WAIT: Duration = Duration::from_mins(7);

/// The most characters of a read that the model gets.
pub const MAX_READ_CHARS: usize = 100_000;

/// The most characters of the diff that `editor_edit` returns.
pub const MAX_DIFF_CHARS: usize = 20_000;

/// The error of a call outside an editor op.
pub const NO_EDITOR: &str = "no editor is attached: the editor tools work only in the op of a \
                             message from an editor";

/// The error of a call in the op of an editor that lends nothing.
pub const LENDS_NOTHING: &str =
    "this editor lends the assistant no folder, so no files and no terminal";

/// The prefix that each path of the edit kernel gets. The kernel refuses a
/// first segment `.github`, which a file of the editor may have.
const KERNEL_ROOT: &str = "f/";

/// The path of `path` inside the folder `cwd`, as the kernel takes it.
///
/// A path under `cwd` loses that prefix. The function also accepts a
/// `file:` URI (RFC 8089), such as a link that the editor puts in the
/// prompt.
///
/// A folder with `\` or a drive letter, such as `C:\p`, is a Windows
/// folder. On a Windows folder:
///
/// - Each `\` reads as `/`, and `\\?\C:\p` reads as `C:\p`.
/// - A drive letter matches in upper or lower case.
/// - `file:///C:/p` reads as `C:/p`.
/// - Each segment of the answer must be a plain Windows name
///   ([`plain_windows_name`]).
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
    let uri = file_scheme(path)
        .filter(|uri| uri.starts_with('/') || (windows && drive_path(uri).is_some()));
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
    let root = match cwd.strip_prefix(r"\\?\") {
        Some(verbatim) if windows => verbatim
            .strip_prefix(r"UNC\")
            .map_or_else(|| verbatim.to_owned(), |share| format!(r"\\{share}")),
        _ => cwd.to_owned(),
    };
    let root = fold(&root);
    let root = root.trim_end_matches('/');
    let rest = full
        .strip_prefix(root)
        .and_then(|rest| rest.strip_prefix('/'))
        .unwrap_or(&full);
    let rest = rest.strip_prefix("./").unwrap_or(rest);
    if littleguy_core::patch_path::is_tree_path(rest)
        && (!windows || rest.split('/').all(plain_windows_name))
    {
        Ok(rest.to_owned())
    } else {
        Err(refusal())
    }
}

/// True when `text` starts with a drive letter, such as `C:`.
const fn has_drive(text: &str) -> bool {
    matches!(text.as_bytes(), [drive, b':', ..] if drive.is_ascii_alphabetic())
}

/// The path `path` with its drive as `C:`, when `path` starts with a drive
/// such as `C:`, `/C:` or `/C|` (RFC 8089, appendix E.2).
fn drive_path(path: &str) -> Option<String> {
    let path = path.strip_prefix('/').unwrap_or(path);
    match path.as_bytes() {
        [drive, b':' | b'|', tail @ ..]
            if drive.is_ascii_alphabetic() && matches!(tail.first(), None | Some(b'/')) =>
        {
            Some(format!("{}:{}", char::from(*drive), path.get(2..)?))
        }
        _ => None,
    }
}

/// True when Windows reads `name` as the file of that name.
///
/// Windows reads some names as other files. It removes a last `.` or
/// space, so `.git.` is `.git`. It reads `GIT~1` as the short name of a
/// long name, such as `.git`. It reads `CON` or `nul.txt` as a device. It
/// reads `a.rs:x` as a stream of `a.rs`, and `D:` as a drive. This
/// function refuses each of these names.
fn plain_windows_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or_default().trim_end();
    let device = match stem.to_ascii_uppercase().as_bytes() {
        b"CON" | b"PRN" | b"AUX" | b"NUL" => true,
        [b'C', b'O', b'M', digit] | [b'L', b'P', b'T', digit] => digit.is_ascii_digit(),
        _ => false,
    };
    let short = name
        .as_bytes()
        .windows(2)
        .any(|pair| pair[0] == b'~' && pair[1].is_ascii_digit());
    !device && !short && !name.contains(':') && !name.ends_with(['.', ' '])
}

/// The file path of the URI `file:{uri}`. Returns `None` when the decoded
/// bytes are not UTF-8.
///
/// The URI loses its query and fragment, and each `%` escape decodes. An
/// empty host or `localhost` names this machine. Another host names a UNC
/// share, `//host/path`. On a Windows folder, `/C:/p` and `/C|/p` read as
/// `C:/p`, and so does the host `C:` of `file://C:/p`.
fn uri_path(uri: &str, windows: bool) -> Option<String> {
    let uri = uri.find(['?', '#']).map_or(uri, |at| &uri[..at]);
    let path = match uri.strip_prefix("//") {
        Some(authority) => {
            let (host, path) = authority
                .find('/')
                .map_or((authority, ""), |at| authority.split_at(at));
            if host.is_empty() || host.eq_ignore_ascii_case("localhost") {
                decode(path)?
            } else if windows && drive_path(host).is_some() {
                decode(authority)?
            } else {
                format!("//{}{}", decode(host)?, decode(path)?)
            }
        }
        None => decode(uri)?,
    };
    if windows {
        return Some(drive_path(&path).unwrap_or(path));
    }
    Some(path)
}

/// `text` with each `%` escape decoded. A `%` with no two hex digits after
/// it stays a `%`, as in a WHATWG URL. Returns `None` when the bytes are
/// not UTF-8.
fn decode(text: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let Some((&byte, tail)) = rest.split_first() {
        rest = tail;
        if byte == b'%'
            && let Some(([high, low], tail)) = rest.split_first_chunk::<2>()
            && let (Some(high), Some(low)) = (hex(*high), hex(*low))
        {
            bytes.push((high << 4) | low);
            rest = tail;
        } else {
            bytes.push(byte);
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

/// `error` with [`KERNEL_ROOT`] cut from the start of its path, so it
/// names the file as the model gave it.
fn unrooted(mut error: EditError) -> EditError {
    if let EditError::Path { path, .. }
    | EditError::Missing { path, .. }
    | EditError::Exists { path, .. }
    | EditError::Binary { path, .. }
    | EditError::Matches { path, .. } = &mut error
        && let Some(rest) = path.strip_prefix(KERNEL_ROOT)
    {
        *path = rest.to_owned();
    }
    error
}

/// The text after the `file:` scheme of `path`, in any case. `None` when
/// `path` has no such scheme.
fn file_scheme(path: &str) -> Option<&str> {
    path.get(..5)
        .filter(|scheme| scheme.eq_ignore_ascii_case("file:"))
        .and_then(|_| path.get(5..))
}

/// `error`, about no file at `path`, with a hint when the model `asked`
/// for a plain path and its `%` escapes name another path in the folder
/// `cwd`.
///
/// A model may cut a `file:` URI to its tail, such as `my%20notes.md`.
/// The tools do not decode a plain path, because a file name can have a
/// `%`. So the hint gives the decoded path to the model. A `file:` URI
/// gets no hint, because [`relative`] decoded it already.
fn with_hint(cwd: &str, asked: &str, path: &str, error: String) -> String {
    match decoded_hint(cwd, path).filter(|_| file_scheme(asked).is_none()) {
        Some(hint) => format!(
            "{error}. The `%` escapes of `{path}` decode to `{hint}`. To use that file, give \
             `{hint}` or the full `file:` URI"
        ),
        None => error,
    }
}

/// The path that the `%` escapes of `path` name in the folder `cwd`.
/// Returns `None` when the decoded path is the same as `path`, is not
/// UTF-8 or is not inside the folder.
fn decoded_hint(cwd: &str, path: &str) -> Option<String> {
    let decoded = decode(path).filter(|decoded| decoded != path)?;
    relative(cwd, &decoded).ok()
}

/// Sends `op` to the editor of the op of `ctx`, and waits for its answer
/// up to `wait`.
async fn ask_within(
    live: &Live,
    ctx: &ToolContext,
    op: EditorOp,
    wait: Duration,
) -> Result<EditorAnswer, AgentError> {
    ask_until(live, ctx, op, Instant::now() + wait).await
}

/// Sends `op` to the editor of the op of `ctx`, and waits for its answer
/// up to `deadline`. The wait ends at once when the reader goes.
async fn ask_until(
    live: &Live,
    ctx: &ToolContext,
    op: EditorOp,
    deadline: Instant,
) -> Result<EditorAnswer, AgentError> {
    let (folder, reader) = lent(live, ctx)?;
    // The place of the cancel is kept first. A drop cannot wait for room,
    // so a cancel always fits.
    let cancel = if folder.cancels {
        Some(
            reader
                .clone()
                .reserve_owned()
                .await
                .map_err(|_| refused(GONE))?,
        )
    } else {
        None
    };
    let place = reader.reserve().await.map_err(|_| refused(GONE))?;
    // A call past its deadline goes nowhere, so the editor does no work
    // that no one reads.
    if Instant::now() >= deadline {
        return Err(refused(LATE));
    }
    let (call, answer) = live.ask();
    // The key that `Watched` gives the call, so the editor finds it.
    let tool_call = littleguy_core::call_key(ctx);
    place.send(Piece::EditorCall(EditorCall {
        call: call.clone(),
        tool_call: tool_call.clone(),
        op,
    }));
    let mut open = Open {
        live,
        call,
        tool_call,
        cancel,
    };
    let ended = wait_for_answer(answer, reader.closed(), deadline).await;
    if ended.is_ok() {
        open.cancel = None;
    }
    // The editor has the call, so it may have done it.
    ended.map_err(unsure)
}

/// An editor call that waits for its answer.
///
/// The engine drops the tool call at its own time limit, or before it when
/// the deadline of the run is near. The drop then sends a cancel, so the
/// bridge kills the command and no late edit lands (issue 322). A call that
/// ends with no answer cancels too.
struct Open<'a> {
    live: &'a Live,
    call: String,
    tool_call: String,
    /// The place of the cancel. An answer clears it.
    cancel: Option<OwnedPermit<Piece>>,
}

impl Drop for Open<'_> {
    fn drop(&mut self) {
        self.live.drop_call(&self.call);
        if let Some(place) = self.cancel.take() {
            place.send(Piece::EditorCall(EditorCall {
                call: std::mem::take(&mut self.call),
                tool_call: std::mem::take(&mut self.tool_call),
                op: EditorOp::Cancel,
            }));
        }
    }
}

/// Waits for an answer, the deadline, or the loss of the reader.
async fn wait_for_answer(
    mut answer: tokio::sync::oneshot::Receiver<EditorAnswer>,
    closed: impl Future<Output = ()>,
    deadline: Instant,
) -> Result<EditorAnswer, &'static str> {
    tokio::select! {
        biased;
        result = tokio::time::timeout_at(deadline, &mut answer) => match result {
            Ok(Ok(answer)) => Ok(answer),
            Ok(Err(_)) => Err(GONE),
            Err(_) => Err(LATE),
        },
        // The reply can arrive after the first poll of the oneshot but
        // before the reader's close is observed in that same poll.
        () = closed => answer.try_recv().map_err(|_| GONE),
    }
}

/// The error of a call whose editor went before it answered.
const GONE: &str = "the editor went away";

/// The error of a call that got no answer before its deadline.
const LATE: &str = "the editor did not answer";

/// The folder and the reader of the editor of the op of `ctx`.
fn lent(
    live: &Live,
    ctx: &ToolContext,
) -> Result<(EditorFolder, tokio::sync::mpsc::Sender<Piece>), AgentError> {
    let run = ctx.run_id.as_str();
    live.editor(run).ok_or_else(|| {
        if live.sent_by_editor(run) {
            refused(LENDS_NOTHING)
        } else {
            refused(NO_EDITOR)
        }
    })
}

/// The folder of the editor of the op of `ctx`.
fn folder(live: &Live, ctx: &ToolContext) -> Result<EditorFolder, AgentError> {
    lent(live, ctx).map(|(folder, _)| folder)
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
        Some(value) => littleguy_core::tool_args::whole_u64(value)
            .filter(|n| *n >= 1)
            .and_then(|n| u32::try_from(n).ok())
            .map(Some)
            .ok_or_else(|| refused(format!("`{key}` is a whole number from 1"))),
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
            return Err(refused("this editor does not let the assistant read files"));
        }
        let asked = littleguy_core::tool_args::text(&input, "path").map_err(refused)?;
        let path = relative(&folder.cwd, asked).map_err(refused)?;
        let op = EditorOp::Read {
            path: path.clone(),
            line: number(&input, "line")?,
            limit: number(&input, "limit")?,
        };
        match ask_within(&self.live, ctx, op, ANSWER_WAIT).await? {
            EditorAnswer::Text { text } => Ok(json!({
                "path": path,
                "text": cut(&text, MAX_READ_CHARS),
            })),
            EditorAnswer::Missing => Err(refused(with_hint(
                &folder.cwd,
                asked,
                &path,
                format!("there is no file `{path}`"),
            ))),
            EditorAnswer::Failed { message } => Err(refused(message)),
            other => Err(refused(format!("the editor answered {other:?} to a read"))),
        }
    }

    async fn edit(&self, input: Value, ctx: &ToolContext) -> Result<Value, AgentError> {
        let folder = folder(&self.live, ctx)?;
        if !(folder.read && folder.write) {
            return Err(refused(
                "this editor does not let the assistant write files",
            ));
        }
        let edits: Vec<Edit> = serde_json::from_value(input["edits"].clone()).map_err(|e| {
            refused(format!(
                "`edits` is a list of {{path, old, new}} or {{path, create}}: {e}"
            ))
        })?;
        // The kernel keys each file by a path under one root.
        let mut keyed = Vec::with_capacity(edits.len());
        let asked: Vec<String> = edits.iter().map(|edit| edit.path().to_owned()).collect();
        for edit in edits {
            let path = relative(&folder.cwd, edit.path()).map_err(refused)?;
            let path = format!("{KERNEL_ROOT}{path}");
            keyed.push(match edit {
                Edit::Replace { old, new, .. } => Edit::Replace { path, old, new },
                Edit::Create { create, .. } => Edit::Create { path, create },
                Edit::Delete { .. } => {
                    return Err(refused("an editor edit never deletes a file"));
                }
            });
        }
        edit::check(&keyed).map_err(|e| refused(unrooted(e).to_string()))?;
        // The reads share one wait, so the write keeps its whole wait
        // within the limit of the engine.
        let reads = Instant::now() + EDIT_READS_WAIT;
        let mut base: BTreeMap<String, BaseFile> = BTreeMap::new();
        for edit in &keyed {
            let key = edit.path();
            if base.contains_key(key) {
                continue;
            }
            let path = key[KERNEL_ROOT.len()..].to_owned();
            // A read changes nothing, so its failure is a refusal.
            let read = EditorOp::Read {
                path: path.clone(),
                line: None,
                limit: None,
            };
            let file = match ask_until(&self.live, ctx, read, reads)
                .await
                .map_err(as_refusal)?
            {
                EditorAnswer::Text { text } => Some(Ok(text)),
                EditorAnswer::Missing => None,
                EditorAnswer::Failed { message } => {
                    return Err(refused(format!("reading `{path}`: {message}")));
                }
                other => {
                    return Err(refused(format!("the editor answered {other:?} to a read")));
                }
            };
            base.insert(key.to_owned(), file);
        }
        let changes = edit::apply(&base, &keyed).map_err(|e| {
            let e = unrooted(e);
            refused(match &e {
                EditError::Missing { index, path } => {
                    // The index of an edit counts from 1.
                    let asked = asked.get(index.wrapping_sub(1)).map_or("", String::as_str);
                    with_hint(&folder.cwd, asked, path, e.to_string())
                }
                _ => e.to_string(),
            })
        })?;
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
            EditorAnswer::Refused => Err(refused("the owner refused these edits in the editor")),
            EditorAnswer::Failed { message } => Err(unsure(message)),
            other => Err(unsure(format!("the editor answered {other:?} to a write"))),
        }
    }
}

impl EditorTool {
    async fn run(&self, input: Value, ctx: &ToolContext) -> Result<Value, AgentError> {
        let folder = folder(&self.live, ctx)?;
        if !folder.terminal {
            return Err(refused("this editor offers no terminal"));
        }
        let command = input
            .get("command")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|command| !command.is_empty())
            .ok_or_else(|| refused("`command` is the program to run"))?
            .to_owned();
        let args: Vec<String> = match input.get("args") {
            None | Some(Value::Null) => Vec::new(),
            Some(args) => serde_json::from_value(args.clone())
                .map_err(|_| refused("`args` is a list of strings"))?,
        };
        let chars =
            command.chars().count() + args.iter().map(|a| a.chars().count() + 1).sum::<usize>();
        if chars > MAX_COMMAND_CHARS {
            return Err(refused(format!(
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
            EditorAnswer::Refused => Err(refused("the owner refused this command in the editor")),
            EditorAnswer::Failed { message } => Err(unsure(message)),
            other => Err(unsure(format!(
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
                 not saved. `path` is relative to the folder of the editor, or the `file:` URI \
                 of a link in the message. `line` (from 1) and `limit` read a part. Works \
                 only while you answer a message from an editor."
            }
            Which::Edit => {
                "Change files of the editor that sent this message. Each edit is an exact \
                 replacement {path, old, new}, where `old` occurs exactly once in the file, or \
                 a new file {path, create}. The edits apply in order, all or none, and the \
                 editor shows each diff. Each path is relative to the folder of the editor, or \
                 the `file:` URI of a link in the message. It never deletes a file. Works \
                 only while you answer a message from an editor."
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

    /// A read of the editor changes nothing, so a repeat changes nothing
    /// (issue #474). An edit and a command can land twice.
    fn idempotent(&self) -> bool {
        self.which == Which::Read
    }

    fn labels(&self) -> &[String] {
        &self.labels
    }
}

#[cfg(test)]
mod tests;
