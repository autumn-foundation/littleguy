//! The lines of the littleguy protocol that the bridge sends and reads.
//!
//! The bridge does not build the daemon, so it keeps its own copy of the
//! few request and response kinds that it uses. A test of the `littleguy`
//! crate checks that each copy reads and writes the same JSON as the
//! daemon. A response of a kind that the bridge does not know reads as
//! [`Response::Other`], so a newer daemon never breaks it.

use serde::{Deserialize, Serialize};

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
}

/// One call that waits for an approval.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalEntry {
    /// The request number.
    pub id: i64,
    /// The tool.
    pub tool: String,
    /// What the call does, as the approver sees it.
    pub text: String,
}

/// The response kinds that the bridge reads.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Known {
    Reply { text: String },
    Duplicate { last_answer: Option<String> },
    NoAnswer { reason: String },
    Dropped,
    Waiting { approval: i64 },
    Busy { approval: i64 },
    Approvals { entries: Vec<ApprovalEntry> },
    Cleared,
    Error { message: String },
}

/// The kinds of [`Known`], as the wire spells them.
const KNOWN: [&str; 9] = [
    "reply",
    "duplicate",
    "no_answer",
    "dropped",
    "waiting",
    "busy",
    "approvals",
    "cleared",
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
    /// The id of the call. The start and the end of a call share it.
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
}

/// The kinds of [`Piece`], as the wire spells them.
const PIECES: [&str; 3] = ["restart", "delta", "tool"];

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
pub struct WireError(#[from] serde_json::Error);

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
