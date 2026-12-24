//! The lines of the littleguy protocol that the bridge sends and reads.
//!
//! The bridge does not build the daemon, so it keeps its own copy of the
//! few request and response kinds that it uses. A test of the `littleguy`
//! crate checks that each copy reads and writes the same JSON as the
//! daemon. A response of a kind that the bridge does not know reads as
//! [`Response::Other`], so a newer daemon never breaks it.

use serde::{Deserialize, Serialize};

/// The largest `editor_answer` line, in bytes, with its newline.
///
/// The daemon has the same limit (`littleguy_core::request_size`). The
/// test `the_bridge_and_the_daemon_have_one_answer_limit` of the
/// `littleguy` crate checks that the two are equal.
pub const MAX_ANSWER_BYTES: usize = 8 * 1024 * 1024;

/// One request of the bridge to the assistant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Request {
    /// A message of the owner from the editor. It streams.
    EditorChat {
        /// The id of the message. A retry with the same id delivers it once.
        message_id: String,
        /// The text.
        text: String,
        /// The folder that the editor lends to the op.
        #[serde(skip_serializing_if = "Option::is_none")]
        editor: Option<EditorFolder>,
    },
    /// A decision on a call that waits. It streams as `editor_chat` does.
    EditorDecide {
        /// The key of the stream, as the id of an editor message.
        message_id: String,
        /// The request number.
        id: i64,
        /// Whether the owner approves the call.
        approve: bool,
        /// Why the owner refuses it.
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        /// The folder that the editor lends to the op.
        #[serde(skip_serializing_if = "Option::is_none")]
        editor: Option<EditorFolder>,
    },
    /// The result of an [`EditorCall`].
    EditorAnswer {
        /// The id of the editor call.
        call: String,
        /// What the editor did.
        answer: EditorAnswer,
    },
    /// The owner cancelled the prompt of `message_id`, so its op stops.
    EditorStop {
        /// The id of the editor message or decision.
        message_id: String,
    },
    /// A slash command of the owner, such as `/ahead 12`.
    EditorCommand {
        /// The line, with its slash.
        line: String,
    },
    /// The calls that wait for an approval.
    Approvals,
    /// Run the call that waits as request `id`.
    Approve {
        /// The request number.
        id: i64,
    },
    /// Refuse the call that waits as request `id`.
    Deny {
        /// The request number.
        id: i64,
        /// Why, for the assistant.
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    /// The text turns of the conversation that goes on, for a load.
    History,
    /// The conversations, for the one that goes on now.
    Conversations,
    /// Whether the conversation that goes on holds a message of a thread
    /// of the editor, for a load.
    EditorThread {
        /// The session id of the thread.
        session: String,
    },
    /// The last turns of the conversation that goes on, also those that
    /// the window dropped, for a load.
    EditorReplay {
        /// The id of that conversation in the listing, if it has one.
        #[serde(skip_serializing_if = "Option::is_none")]
        conversation: Option<i64>,
    },
}

impl Request {
    /// Makes the `editor_answer` of `call`. If its line is longer than
    /// [`MAX_ANSWER_BYTES`], the answer changes to a failure that gives
    /// the size. Thus the tool fails at once and does not wait 60 seconds
    /// (issue #305).
    #[must_use]
    pub fn editor_answer(call: String, answer: EditorAnswer) -> Self {
        let request = Self::EditorAnswer { call, answer };
        let bytes = line_bytes(&request);
        if bytes <= MAX_ANSWER_BYTES {
            return request;
        }
        let Self::EditorAnswer { call, answer } = request else {
            return request;
        };
        let what = match answer {
            EditorAnswer::Text { .. } => "the file",
            _ => "the answer of the editor",
        };
        Self::EditorAnswer {
            call,
            answer: EditorAnswer::Failed {
                message: format!(
                    "{what} is too large for the editor link: {bytes} bytes, over \
                     {MAX_ANSWER_BYTES}"
                ),
            },
        }
    }
}

/// The number of bytes in the line of `request`, with its newline.
fn line_bytes(request: &Request) -> usize {
    /// A writer that only counts the bytes.
    struct Count(usize);
    impl std::io::Write for Count {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 += bytes.len();
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut count = Count(0);
    // A request that does not serialize cannot go, so it counts as too large.
    serde_json::to_writer(&mut count, request).map_or(usize::MAX, |()| count.0 + 1)
}

/// The folder that an editor lends to an op.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each one is its own capability of the editor, as the wire names it"
)]
pub struct EditorFolder {
    /// The folder of the session, as the editor names it.
    pub cwd: String,
    /// Whether the editor reads files. An older bridge lends a folder
    /// only to an editor that reads, so a missing field means it does.
    #[serde(default = "reads_by_default")]
    pub read: bool,
    /// Whether the editor writes files.
    pub write: bool,
    /// Whether the editor runs commands in its terminals.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub terminal: bool,
    /// Whether the bridge takes an [`EditorOp::Cancel`]. An older bridge
    /// does not read one, so it gets none (issue 322).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cancels: bool,
}

/// The `read` of an [`EditorFolder`] that does not say.
const fn reads_by_default() -> bool {
    true
}

/// A call of an op on the files of the editor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditorCall {
    /// The id of this editor call, for the answer.
    pub call: String,
    /// The tool call that makes it.
    pub tool_call: String,
    /// What to do.
    pub op: EditorOp,
}

/// What an editor call does. Each path is relative to the folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum EditorOp {
    /// Read a file.
    Read {
        /// The path.
        path: String,
        /// The first line, from 1.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        line: Option<u32>,
        /// The most lines.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<u32>,
    },
    /// Write files, all or none.
    Write {
        /// The files.
        files: Vec<FileWrite>,
    },
    /// Run a command in a terminal of the editor, in the folder of the
    /// session. The editor asks the owner first, each time.
    Run {
        /// The program.
        command: String,
        /// Its arguments.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        args: Vec<String>,
    },
    /// Stop the editor call with the id of this one, because the assistant
    /// no longer waits for it (issue 322). It gets no answer.
    Cancel,
}

/// One file that an editor call writes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileWrite {
    /// The path.
    pub path: String,
    /// The text before, or `None` for a new file.
    #[serde(default)]
    pub old: Option<String>,
    /// The text after.
    pub new: String,
}

/// What the editor did with an editor call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EditorAnswer {
    /// The text of a read.
    Text {
        /// The text.
        text: String,
    },
    /// The file of a read does not exist.
    Missing,
    /// The write is done.
    Done,
    /// The owner refused the write or the command in the editor.
    Refused,
    /// A command ran to its end, or to its time limit.
    Ran {
        /// The output of the terminal, maybe cut at its start.
        output: String,
        /// Whether the editor cut the output.
        #[serde(default)]
        truncated: bool,
        /// The exit code, when the command exited.
        #[serde(default)]
        exit_code: Option<i64>,
        /// The signal that ended the command, if any.
        #[serde(default)]
        signal: Option<String>,
        /// Whether the bridge killed the command at its time limit.
        #[serde(default)]
        timed_out: bool,
    },
    /// The call failed.
    Failed {
        /// Why.
        message: String,
    },
}

/// The connected account that a call waits for (ADR
/// `a-call-waits-for-a-connect`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectNeed {
    /// The integration key. A wait can name none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub integration: Option<String>,
}

/// One call that waits for an approval or for a connect.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalEntry {
    /// The request number.
    pub id: i64,
    /// The tool.
    pub tool: String,
    /// What the call does, as the approver sees it.
    pub text: String,
    /// The account that the call needs, when it waits for a connect
    /// and not for an approval (ADR `a-call-waits-for-a-connect`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connect: Option<ConnectNeed>,
}

/// Who wrote one turn of the conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Speaker {
    /// A person, on any channel.
    Person,
    /// The assistant.
    Assistant,
    /// The assistant on its own: the answer of a brief or a heartbeat.
    Unprompted,
    /// A speaker that a newer daemon names.
    #[serde(other)]
    Other,
}

/// One text turn of the conversation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Turn {
    /// Who wrote it.
    pub from: Speaker,
    /// The text.
    pub text: String,
}

/// One conversation of a listing. The bridge reads only its id and
/// whether it goes on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConversationEntry {
    /// The id of the conversation: the place of its first turn.
    pub id: i64,
    /// Whether it goes on now: no new conversation followed it.
    pub live: bool,
}

/// The response kinds that the bridge reads.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Known {
    Reply {
        text: String,
    },
    Duplicate {
        last_answer: Option<String>,
    },
    NoAnswer {
        reason: String,
    },
    Dropped,
    Waiting {
        approval: i64,
    },
    Busy {
        approval: i64,
    },
    Approvals {
        entries: Vec<ApprovalEntry>,
    },
    Cleared,
    Answered,
    Stopped {
        stopped: bool,
    },
    History {
        turns: Vec<Turn>,
    },
    Conversations {
        entries: Vec<ConversationEntry>,
        #[serde(default)]
        partial: bool,
    },
    EditorThread {
        joined: bool,
    },
    EditorReplay {
        turns: Vec<Turn>,
        older: usize,
    },
    Error {
        message: String,
    },
}

/// The kinds of [`Known`], as the wire spells them.
const KNOWN: [&str; 15] = [
    "answered",
    "stopped",
    "reply",
    "duplicate",
    "no_answer",
    "dropped",
    "waiting",
    "busy",
    "approvals",
    "cleared",
    "history",
    "conversations",
    "editor_thread",
    "editor_replay",
    "error",
];

/// One response of the assistant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Response {
    /// The assistant answered.
    Reply {
        /// The answer text.
        text: String,
    },
    /// The message id was delivered before. Nothing ran again.
    Duplicate {
        /// The last answer of the assistant, if it has one.
        last_answer: Option<String>,
    },
    /// The op ran, but it ended without an answer.
    NoAnswer {
        /// Why.
        reason: String,
    },
    /// The daemon dropped the message.
    Dropped,
    /// The op waits until a person approves a call.
    Waiting {
        /// The request number.
        approval: i64,
    },
    /// A call waits for an approval, so the daemon took no new message.
    Busy {
        /// The request number of the call that waits.
        approval: i64,
    },
    /// The calls that wait for an approval.
    Approvals {
        /// Each call, oldest first.
        entries: Vec<ApprovalEntry>,
    },
    /// The conversation starts over.
    Cleared,
    /// The editor call took the answer.
    Answered,
    /// The answer to an [`Request::EditorStop`].
    Stopped {
        /// Whether the op of the message ran and now stops.
        stopped: bool,
    },
    /// The text turns of the conversation, oldest first.
    History {
        /// The turns.
        turns: Vec<Turn>,
    },
    /// The conversations, newest first.
    Conversations {
        /// The conversations.
        entries: Vec<ConversationEntry>,
        /// Whether a purge took the runs before the oldest that the file
        /// keeps, so the first turns of the oldest conversation are gone.
        partial: bool,
    },
    /// The answer to an [`Request::EditorThread`].
    EditorThread {
        /// Whether the conversation that goes on holds a message of the
        /// thread.
        joined: bool,
    },
    /// The answer to an [`Request::EditorReplay`].
    EditorReplay {
        /// The last turns, oldest first.
        turns: Vec<Turn>,
        /// How many turns come before them.
        older: usize,
    },
    /// The request failed.
    Error {
        /// What went wrong.
        message: String,
    },
    /// A kind that the bridge does not read.
    Other {
        /// The kind.
        kind: String,
    },
}

impl From<Known> for Response {
    fn from(known: Known) -> Self {
        match known {
            Known::Reply { text } => Self::Reply { text },
            Known::Duplicate { last_answer } => Self::Duplicate { last_answer },
            Known::NoAnswer { reason } => Self::NoAnswer { reason },
            Known::Dropped => Self::Dropped,
            Known::Waiting { approval } => Self::Waiting { approval },
            Known::Busy { approval } => Self::Busy { approval },
            Known::Approvals { entries } => Self::Approvals { entries },
            Known::Cleared => Self::Cleared,
            Known::Answered => Self::Answered,
            Known::Stopped { stopped } => Self::Stopped { stopped },
            Known::History { turns } => Self::History { turns },
            Known::Conversations { entries, partial } => Self::Conversations { entries, partial },
            Known::EditorThread { joined } => Self::EditorThread { joined },
            Known::EditorReplay { turns, older } => Self::EditorReplay { turns, older },
            Known::Error { message } => Self::Error { message },
        }
    }
}

/// What a tool call does now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolPhase {
    /// The call starts.
    Start,
    /// The call returned a result.
    Done,
    /// The call returned an error.
    Failed,
}

/// A tool call of an op.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolPiece {
    /// The key of the call: its run, its round and its provider id. The
    /// start and the end of a call share it. A provider id used twice in
    /// one round gives two calls one key.
    pub call: String,
    /// The tool.
    pub tool: String,
    /// The effect of the tool, such as `read_only` or `write`.
    pub effect: String,
    /// What the call does now.
    pub phase: ToolPhase,
    /// The arguments as compact JSON. Only a start has them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<String>,
    /// The result or the error. Only an end has it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
}

/// A piece of an answer while the model writes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Piece {
    /// A model call starts.
    Restart,
    /// Text that the model wrote.
    Delta {
        /// The text.
        text: String,
    },
    /// A tool call starts or ends.
    Tool(ToolPiece),
    /// The op asks the editor to read or write its files.
    EditorCall(EditorCall),
}

/// The kinds of [`Piece`], as the wire spells them.
const PIECES: [&str; 4] = ["restart", "delta", "tool", "editor_call"];

/// One line of a stream: a piece, or the response that ends it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Line {
    /// A piece of the answer.
    Piece(Piece),
    /// The response. It is the last line.
    Response(Response),
}

/// Why a line does not read.
#[derive(Debug, thiserror::Error)]
#[error("the line of the assistant is not valid: {0}")]
pub struct WireError(serde_json::Error);

// The message prints the cause. So the cause is not the `source` of the
// error, and a `{:#}` chain prints it once (issue 130).
impl From<serde_json::Error> for WireError {
    fn from(error: serde_json::Error) -> Self {
        Self(error)
    }
}

impl Line {
    /// Reads one line of a stream.
    ///
    /// # Errors
    ///
    /// Returns an error when the line is not JSON, has no `kind`, or a
    /// known kind has the wrong fields.
    pub fn parse(line: &str) -> Result<Self, WireError> {
        let value: serde_json::Value = serde_json::from_str(line)?;
        let kind = value
            .get("kind")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned);
        match kind {
            Some(kind) if PIECES.contains(&kind.as_str()) => {
                Ok(Self::Piece(serde_json::from_value(value)?))
            }
            Some(kind) if !KNOWN.contains(&kind.as_str()) => {
                Ok(Self::Response(Response::Other { kind }))
            }
            _ => Ok(Self::Response(
                serde_json::from_value::<Known>(value)?.into(),
            )),
        }
    }
}

impl Response {
    /// Reads one response line.
    ///
    /// # Errors
    ///
    /// Returns an error when the line is not a response.
    pub fn parse(line: &str) -> Result<Self, WireError> {
        match Line::parse(line)? {
            Line::Response(response) => Ok(response),
            Line::Piece(_) => Ok(Self::Other {
                kind: String::from("piece"),
            }),
        }
    }
}

#[cfg(test)]
mod tests;
