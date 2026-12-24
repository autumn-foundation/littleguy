//! The daemon side of an editor (ADR `the-assistant-in-an-editor`): the
//! slash commands, and the bridge of `lg acp` on the socket of `lg serve`.
//!
//! An editor shows the commands of `littleguy_acp::commands`. The bridge
//! sends a line that starts with one as an `editor_command`. [`parse`]
//! turns the line into the owner request that it names, and [`answer`]
//! turns the response into the text that `lg` prints for it.

use std::fmt::Write as _;
use std::path::PathBuf;

use littleguy_acp::commands::{self, COMMANDS};
use littleguy_acp::wire::{Line, Request as WireRequest, Response as WireResponse};
use littleguy_acp::{Daemon, DaemonError};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

pub mod fresh;
pub mod tools;

use crate::client::DAEMON_START_WAIT;
use crate::protocol::{Request, Response};

/// The most hours of `/ahead` and `/lately`.
pub const MAX_HOURS: u32 = 168;

/// The default days of `/spend`.
pub const SPEND_DAYS: u32 = 7;

/// The text that lists each command.
#[must_use]
pub fn help() -> String {
    let mut text = String::from("The commands:");
    for command in COMMANDS {
        let hint = command
            .hint
            .map_or_else(String::new, |hint| format!(" <{hint}>"));
        let _ = write!(text, "\n/{}{hint}: {}", command.name, command.description);
    }
    text
}

/// A number argument of `name`, up to `max`. An empty argument is `None`.
fn number(name: &str, argument: &str, max: u32) -> Result<Option<u32>, String> {
    if argument.is_empty() {
        return Ok(None);
    }
    match argument.parse::<u32>() {
        Ok(n) if (1..=max).contains(&n) => Ok(Some(n)),
        _ => Err(format!("/{name} takes a whole number from 1 to {max}")),
    }
}

/// The owner request of the command `line`, at `now_ms`.
///
/// # Errors
///
/// Returns the text to show when the line is no command, or its argument
/// does not read.
pub fn parse(line: &str, now_ms: i64) -> Result<Request, String> {
    let Some((command, argument)) = commands::split(line) else {
        return Err(help());
    };
    let none = |request: Request| {
        if argument.is_empty() {
            Ok(request)
        } else {
            Err(format!("/{} takes no argument", command.name))
        }
    };
    match command.name {
        "new" => none(Request::NewConversation),
        "approvals" => none(Request::Approvals),
        "ahead" => Ok(Request::Ahead {
            hours: number("ahead", argument, MAX_HOURS)?,
        }),
        "lately" => Ok(Request::Lately {
            hours: number("lately", argument, MAX_HOURS)?,
        }),
        "spend" => {
            let days = number("spend", argument, u32::MAX)?.unwrap_or(SPEND_DAYS);
            Ok(Request::Spend {
                since_ms: crate::spend_since(now_ms, days),
            })
        }
        "recall" if argument.is_empty() => Err(String::from("/recall takes what to look for")),
        "recall" => Ok(Request::Recall {
            query: argument.to_owned(),
            what: None,
            limit: None,
            as_of: None,
        }),
        _ => Err(help()),
    }
}

/// The reply that shows `response` of a command as `lg` prints it.
#[must_use]
pub fn answer(response: &Response) -> Response {
    match response {
        Response::Error { .. } => response.clone(),
        other => Response::Reply {
            text: crate::client::render(other).0,
            usage: None,
        },
    }
}

/// The assistant of `lg serve`, on its socket.
#[derive(Debug, Clone)]
pub struct Socket {
    path: PathBuf,
}

impl Socket {
    /// The daemon on the socket at `path`.
    #[must_use]
    pub const fn new(path: PathBuf) -> Self {
        Self { path }
    }

    /// Connects, and sends the line of `request`. The write side closes,
    /// so the daemon reads the end of the line.
    ///
    /// The daemon can refuse a long line and close before it reads all of
    /// it. Then the write fails, but its answer can still arrive. So the
    /// write error comes back beside the reader. It counts only when no
    /// answer arrives, as in `client::exchange` (issue #126).
    async fn send(&self, request: &WireRequest) -> Result<(Reader, Option<String>), DaemonError> {
        let mut line =
            serde_json::to_vec(request).map_err(|e| DaemonError::Invalid(e.to_string()))?;
        line.push(b'\n');
        let stream = crate::client::connect(&self.path, DAEMON_START_WAIT)
            .await
            .map_err(|e| DaemonError::Unreachable(format!("{e:#}")))?;
        let (read, mut write) = stream.into_split();
        let sent = write.write_all(&line).await.err().map(|e| e.to_string());
        drop(write);
        Ok((BufReader::new(read), sent))
    }
}

/// The read side of a connection to the daemon.
type Reader = BufReader<tokio::net::unix::OwnedReadHalf>;

impl Daemon for Socket {
    async fn call(&self, request: WireRequest) -> Result<WireResponse, DaemonError> {
        let (mut read, sent) = self.send(&request).await?;
        let mut line = String::new();
        let got = read.read_line(&mut line).await;
        if let (false, Some(error)) = (line.ends_with('\n'), sent) {
            return Err(DaemonError::Unreachable(error));
        }
        got.map_err(|e| DaemonError::Unreachable(e.to_string()))?;
        if line.is_empty() {
            return Err(DaemonError::Closed);
        }
        WireResponse::parse(&line).map_err(|e| DaemonError::Invalid(e.to_string()))
    }

    async fn stream(
        &self,
        request: WireRequest,
    ) -> Result<mpsc::Receiver<Result<Line, DaemonError>>, DaemonError> {
        let (read, mut sent) = self.send(&request).await?;
        let (tx, rx) = mpsc::channel(littleguy_acp::bridge::STREAM_LINES);
        tokio::spawn(async move {
            let mut lines = read.lines();
            loop {
                let line = match lines.next_line().await {
                    Ok(Some(line)) => {
                        // An answer came, so a failed write does not count.
                        sent = None;
                        Line::parse(&line).map_err(|e| DaemonError::Invalid(e.to_string()))
                    }
                    Ok(None) => {
                        if let Some(error) = sent {
                            let _ = tx.send(Err(DaemonError::Unreachable(error))).await;
                        }
                        return;
                    }
                    Err(error) => Err(DaemonError::Unreachable(error.to_string())),
                };
                let last = !matches!(line, Ok(Line::Piece(_)));
                if tx.send(line).await.is_err() || last {
                    return;
                }
            }
        });
        Ok(rx)
    }
}

/// Serves an editor on stdin and stdout, as a bridge to the daemon on
/// `socket`.
///
/// # Errors
///
/// Returns an error when stdin fails.
pub async fn serve(socket: PathBuf) -> std::io::Result<()> {
    let bridge = littleguy_acp::Bridge::new(Socket::new(socket));
    // A thread of the editor reopens after a restart (ADR
    // `an-editor-thread-outlives-a-restart`).
    #[cfg(feature = "acp-load")]
    let bridge = bridge.loading();
    littleguy_acp::rpc::serve(
        tokio::io::stdin(),
        tokio::io::stdout(),
        std::sync::Arc::new(bridge),
    )
    .await
}

/// The start of the line that [`framed`] adds.
const FRAME_HEAD: &str = "\n[From the editor, in the folder `";

/// The text of an editor message for the conversation. With a folder, the
/// last line says which files the editor tools reach. The files of a
/// project on this machine are not the same files. The words of the owner
/// come first, so a title or a find snippet shows them.
#[must_use]
pub fn framed(text: &str, editor: Option<&crate::protocol::EditorFolder>) -> String {
    editor.map_or_else(
        || text.to_owned(),
        |folder| {
            let can = match (folder.read, folder.write, folder.terminal) {
                (true, true, _) => "editor_read and editor_edit reach its files",
                (true, false, _) => "editor_read reaches its files, and it lets you change none",
                (false, _, true) => "it lends no files, only its terminals",
                (false, _, false) => "it lends no files and no terminal",
            };
            format!(
                "{text}{FRAME_HEAD}{}`: {can}. The project tools act on \
                 other copies.]",
                folder.cwd
            )
        },
    )
}

/// `text` without the last line that [`framed`] adds.
#[must_use]
pub fn unframed(text: &str) -> &str {
    text.rsplit_once(FRAME_HEAD)
        .map_or(text, |(words, _)| words)
}

/// The answer to an `editor_answer` for `call`: whether an editor call
/// waited for it.
#[must_use]
pub fn answered(waited: bool, call: &str) -> Response {
    if waited {
        Response::Answered
    } else {
        Response::Error {
            message: format!("no editor call `{call}` waits for an answer"),
        }
    }
}

#[cfg(test)]
mod tests;
