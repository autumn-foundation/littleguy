//! The ACP agent: each method of the editor, mapped onto the owner
//! requests of the assistant (ADR `the-assistant-in-an-editor`).
//!
//! The assistant has one conversation, and every channel of the owner
//! feeds it. So a session of the editor attaches to that conversation. It
//! does not start it over: `/new` does. A prompt is an `editor_chat`. Its
//! stream gives the text and the tool calls of the op. A call that waits
//! for an approval becomes a permission request of the editor.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;
use tokio::sync::{mpsc, watch};

use crate::commands::{self, COMMANDS};
use crate::daemon::{Daemon, DaemonError};
use crate::rpc::{Handler, Notice, Peer, Reply, RpcError};
use crate::schema::{
    AgentCapabilities, AvailableCommand, CancelNotification, CommandInput, ContentBlock,
    Implementation, InitializeRequest, InitializeResponse, NewSessionRequest, NewSessionResponse,
    PROTOCOL_VERSION, PermissionOption, PermissionOptionKind, PromptCapabilities, PromptRequest,
    PromptResponse, RequestPermissionOutcome, RequestPermissionRequest, RequestPermissionResponse,
    SessionNotification, SessionUpdate, StopReason, ToolCall, ToolCallContent, ToolCallStatus,
    ToolCallUpdate,
};
use crate::text::{self, Answer};
use crate::wire::{Line, Piece, Request, Response, ToolPhase, ToolPiece};

/// The prefix of each message id of the bridge. The history of the web
/// and the CLI shows the turns whose id starts with `cli-`.
pub const MESSAGE_ID_PREFIX: &str = "cli-acp-";

/// The text of the error of an `lg serve` that does not know a request,
/// as serde names an unknown tag.
const UNKNOWN_REQUEST: &str = "unknown variant `editor_";

/// The option id that approves a call.
pub const APPROVE: &str = "approve";

/// The option id that denies a call.
pub const DENY: &str = "deny";

/// How many times a prompt asks about a call that holds the assistant
/// before it gives up.
pub const MAX_BUSY: usize = 3;

/// How many lines of a stream wait for the bridge. A transport that reads
/// faster than the bridge shows waits for room.
pub const STREAM_LINES: usize = 256;

/// The reason of a denial from the editor.
pub const DENY_REASON: &str = "the owner denied this call in the editor";

/// One session of the editor.
#[derive(Debug)]
struct Session {
    /// The place of the last cancel among the lines of the editor. A
    /// prompt ends when a cancel comes after its own place.
    cancel: watch::Sender<u64>,
    /// The prompts so far, for the message ids.
    prompts: AtomicU64,
}

/// The ACP agent of one editor.
#[derive(Debug)]
pub struct Bridge<D> {
    daemon: D,
    sessions: Mutex<HashMap<String, Arc<Session>>>,
    made: AtomicU64,
}

/// How a prompt goes on after a response.
enum Next {
    /// The prompt ends.
    Stop(StopReason),
    /// A call waits for the owner. `retry` sends the message again after
    /// the decision, because the assistant did not take it.
    Ask { approval: i64, retry: bool },
}

/// What the owner chose for a call that waits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Choice {
    Approve,
    Deny,
    Cancelled,
}

fn params<T: serde::de::DeserializeOwned>(params: Value) -> Result<T, RpcError> {
    serde_json::from_value(params).map_err(|e| RpcError::params(&e))
}

fn daemon_error(error: &DaemonError) -> RpcError {
    RpcError::internal(error.to_string())
}

/// The update that shows `text` as a piece of the answer.
fn chunk(session: &str, text: impl Into<String>) -> SessionNotification {
    SessionNotification {
        session_id: session.to_owned(),
        update: SessionUpdate::AgentMessageChunk {
            content: ContentBlock::text(text),
        },
    }
}

/// The update that shows a tool call as it starts or ends.
#[must_use]
pub fn tool_update(session: &str, piece: &ToolPiece) -> SessionNotification {
    let update = match piece.phase {
        ToolPhase::Start => {
            let raw = piece.input.as_deref().map(|input| {
                serde_json::from_str::<Value>(input).unwrap_or_else(|_| Value::from(input))
            });
            SessionUpdate::ToolCall(ToolCall {
                tool_call_id: piece.call.clone(),
                title: text::title(&piece.tool, piece.input.as_deref()),
                name: Some(piece.tool.clone()),
                kind: text::kind(&piece.tool, &piece.effect),
                status: ToolCallStatus::InProgress,
                raw_input: raw,
            })
        }
        ToolPhase::Done | ToolPhase::Failed => {
            let mut update = ToolCallUpdate::new(piece.call.clone());
            update.status = Some(if piece.phase == ToolPhase::Done {
                ToolCallStatus::Completed
            } else {
                ToolCallStatus::Failed
            });
            update.content = piece
                .output
                .as_ref()
                .map(|output| vec![ToolCallContent::text(output.clone())]);
            SessionUpdate::ToolCallUpdate(update)
        }
    };
    SessionNotification {
        session_id: session.to_owned(),
        update,
    }
}

/// The update that lists the slash commands.
#[must_use]
pub fn commands_update(session: &str) -> SessionNotification {
    let commands = COMMANDS
        .into_iter()
        .map(|command| AvailableCommand {
            name: command.name.to_owned(),
            description: command.description.to_owned(),
            input: command.hint.map(|hint| CommandInput {
                hint: hint.to_owned(),
            }),
        })
        .collect();
    SessionNotification {
        session_id: session.to_owned(),
        update: SessionUpdate::AvailableCommandsUpdate {
            available_commands: commands,
        },
    }
}

impl<D: Daemon> Bridge<D> {
    /// The agent of one editor, on `daemon`.
    #[must_use]
    pub fn new(daemon: D) -> Self {
        Self {
            daemon,
            sessions: Mutex::new(HashMap::new()),
            made: AtomicU64::new(0),
        }
    }

    fn sessions(&self) -> MutexGuard<'_, HashMap<String, Arc<Session>>> {
        // A panic while the lock is held leaves a map that is still whole.
        self.sessions.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn session(&self, id: &str) -> Result<Arc<Session>, RpcError> {
        self.sessions()
            .get(id)
            .cloned()
            .ok_or_else(|| RpcError::new(crate::rpc::INVALID_PARAMS, format!("no session `{id}`")))
    }

    fn initialize(request: &InitializeRequest) -> Result<Reply, RpcError> {
        Reply::of(InitializeResponse {
            protocol_version: request.protocol_version.min(PROTOCOL_VERSION),
            agent_capabilities: AgentCapabilities {
                load_session: false,
                prompt_capabilities: PromptCapabilities::default(),
            },
            auth_methods: Vec::new(),
            agent_info: Implementation {
                name: String::from(crate::AGENT_NAME),
                version: String::from(env!("CARGO_PKG_VERSION")),
            },
        })
    }

    fn new_session(&self, request: &NewSessionRequest) -> Result<Reply, RpcError> {
        if !request.mcp_servers.is_empty() {
            // The tools of the assistant come from its own config and the
            // gateway, under its flow rules. A server of the editor runs
            // on this machine, out of reach of an assistant on a Sprite.
            tracing::info!(
                servers = request.mcp_servers.len(),
                "the MCP servers of the editor are not used"
            );
        }
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        let made = self.made.fetch_add(1, Ordering::Relaxed);
        let id = format!("{nanos:x}-{}-{made}", std::process::id());
        let (cancel, _) = watch::channel(0);
        let session = Session {
            cancel,
            prompts: AtomicU64::new(0),
        };
        self.sessions().insert(id.clone(), Arc::new(session));
        let mut reply = Reply::of(NewSessionResponse {
            session_id: id.clone(),
        })?;
        let commands = serde_json::to_value(commands_update(&id))
            .map_err(|e| RpcError::internal(e.to_string()))?;
        reply.then.push(Notice {
            method: "session/update",
            params: commands,
        });
        Ok(reply)
    }

    async fn prompt(
        &self,
        peer: &Peer,
        place: u64,
        request: PromptRequest,
    ) -> Result<Reply, RpcError> {
        let id = request.session_id;
        let session = self.session(&id)?;
        let mut cancel = session.cancel.subscribe();
        let text = text::prompt_text(&request.prompt);
        let stop = tokio::select! {
            biased;
            _ = cancel.wait_for(|last| *last > place) => StopReason::Cancelled,
            stop = self.run(peer, &id, &session, text) => stop?,
        };
        Reply::of(PromptResponse { stop_reason: stop })
    }

    async fn run(
        &self,
        peer: &Peer,
        id: &str,
        session: &Session,
        text: String,
    ) -> Result<StopReason, RpcError> {
        if commands::split(&text).is_some() {
            let response = self
                .daemon
                .call(Request::EditorCommand { line: text })
                .await
                .map_err(|e| daemon_error(&e))?;
            let shown = match response {
                Response::Reply { text } => text,
                Response::Cleared => String::from("A new conversation starts."),
                Response::Error { message } => return Err(RpcError::internal(message)),
                other => format!("The assistant answered with {other:?}."),
            };
            peer.notify("session/update", chunk(id, shown));
            return Ok(StopReason::EndTurn);
        }
        let n = session.prompts.fetch_add(1, Ordering::Relaxed);
        let message_id = format!("{MESSAGE_ID_PREFIX}{id}-{n}");
        let mut busy = 0;
        loop {
            let request = Request::EditorChat {
                message_id: message_id.clone(),
                text: text.clone(),
            };
            let lines = self
                .daemon
                .stream(request)
                .await
                .map_err(|e| daemon_error(&e))?;
            let mut response = self.relay(peer, id, lines).await?;
            loop {
                match self.next(peer, id, response) {
                    Next::Stop(stop) => return Ok(stop),
                    Next::Ask { approval, retry } => {
                        let choice = self.ask(peer, id, approval).await?;
                        response = match choice {
                            Choice::Cancelled => return Ok(StopReason::Cancelled),
                            Choice::Approve => self.call(Request::Approve { id: approval }).await?,
                            Choice::Deny => {
                                let reason = Some(String::from(DENY_REASON));
                                self.call(Request::Deny {
                                    id: approval,
                                    reason,
                                })
                                .await?
                            }
                        };
                        if retry {
                            busy += 1;
                            if busy > MAX_BUSY {
                                peer.notify(
                                    "session/update",
                                    chunk(id, "The assistant is still busy. Send the message again later."),
                                );
                                return Ok(StopReason::EndTurn);
                            }
                            break;
                        }
                    }
                }
            }
        }
    }

    async fn call(&self, request: Request) -> Result<Response, RpcError> {
        self.daemon
            .call(request)
            .await
            .map_err(|e| daemon_error(&e))
    }

    /// Shows each piece of `lines`, and returns the response that ends it.
    async fn relay(
        &self,
        peer: &Peer,
        id: &str,
        mut lines: mpsc::Receiver<Result<Line, DaemonError>>,
    ) -> Result<Response, RpcError> {
        let mut answer = Answer::default();
        while let Some(line) = lines.recv().await {
            match line.map_err(|e| daemon_error(&e))? {
                Line::Piece(Piece::Restart) => answer.restart(),
                Line::Piece(Piece::Delta { text }) => {
                    let shown = answer.delta(&text);
                    if !shown.is_empty() {
                        peer.notify("session/update", chunk(id, shown));
                    }
                }
                Line::Piece(Piece::Tool(piece)) => {
                    answer.restart();
                    peer.notify("session/update", tool_update(id, &piece));
                }
                Line::Response(Response::Reply { text }) => {
                    if let Some(rest) = answer.missing(&text) {
                        peer.notify("session/update", chunk(id, rest));
                    }
                    return Ok(Response::Reply {
                        text: String::new(),
                    });
                }
                Line::Response(response) => return Ok(response),
            }
        }
        Err(daemon_error(&DaemonError::Closed))
    }

    /// What a prompt does after `response`. A reply that came through
    /// [`Self::relay`] has no text left to show. A reply after a decision
    /// shows all of its text.
    fn next(&self, peer: &Peer, id: &str, response: Response) -> Next {
        let _ = self;
        let say = |text: String| {
            if !text.is_empty() {
                peer.notify("session/update", chunk(id, text));
            }
        };
        match response {
            Response::Reply { text } => {
                say(text);
                Next::Stop(StopReason::EndTurn)
            }
            Response::Duplicate { last_answer } => {
                say(last_answer.unwrap_or_else(|| {
                    String::from(
                        "The assistant had this message before, and has no answer to show.",
                    )
                }));
                Next::Stop(StopReason::EndTurn)
            }
            Response::NoAnswer { reason } => {
                say(format!("The assistant ended without an answer: {reason}"));
                Next::Stop(StopReason::Refusal)
            }
            Response::Dropped => {
                say(String::from("The assistant dropped the message."));
                Next::Stop(StopReason::Refusal)
            }
            Response::Cleared => {
                say(String::from("A new conversation starts."));
                Next::Stop(StopReason::EndTurn)
            }
            Response::Waiting { approval } => Next::Ask {
                approval,
                retry: false,
            },
            Response::Busy { approval } => Next::Ask {
                approval,
                retry: true,
            },
            Response::Approvals { .. } => Next::Stop(StopReason::EndTurn),
            Response::Error { message } if message.contains(UNKNOWN_REQUEST) => {
                say(String::from(
                    "This assistant is too old for an editor. Upgrade `lg` where it runs.",
                ));
                Next::Stop(StopReason::EndTurn)
            }
            Response::Error { message } => {
                say(format!("The assistant answered with an error: {message}"));
                Next::Stop(StopReason::EndTurn)
            }
            Response::Other { kind } => {
                say(format!(
                    "The assistant answered with `{kind}`, which this bridge does not read."
                ));
                Next::Stop(StopReason::EndTurn)
            }
        }
    }

    /// Asks the owner about the call that waits as `approval`.
    async fn ask(&self, peer: &Peer, id: &str, approval: i64) -> Result<Choice, RpcError> {
        let entry = match self.call(Request::Approvals).await? {
            Response::Approvals { entries } => {
                entries.into_iter().find(|entry| entry.id == approval)
            }
            _ => None,
        };
        let (tool, shown) = entry.map_or_else(
            || {
                (
                    String::from("a call"),
                    format!("Request #{approval} waits for your approval."),
                )
            },
            |entry| (entry.tool, entry.text),
        );
        let mut call = ToolCallUpdate::new(format!("approval-{approval}"));
        call.title = Some(format!("Approve request #{approval}: {tool}"));
        call.kind = Some(text::kind(&tool, ""));
        call.status = Some(ToolCallStatus::Pending);
        call.content = Some(vec![ToolCallContent::text(shown)]);
        let option = |id: &str, name: &str, kind| PermissionOption {
            option_id: id.to_owned(),
            name: name.to_owned(),
            kind,
        };
        let request = RequestPermissionRequest {
            session_id: id.to_owned(),
            tool_call: call,
            options: vec![
                option(APPROVE, "Approve", PermissionOptionKind::AllowOnce),
                option(DENY, "Deny", PermissionOptionKind::RejectOnce),
            ],
        };
        let answer = peer.request("session/request_permission", request).await?;
        let answer: RequestPermissionResponse = params(answer)?;
        Ok(match answer.outcome {
            RequestPermissionOutcome::Selected { option_id } if option_id == APPROVE => {
                Choice::Approve
            }
            RequestPermissionOutcome::Selected { .. } => Choice::Deny,
            RequestPermissionOutcome::Cancelled => Choice::Cancelled,
        })
    }
}

impl<D: Daemon> Handler for Bridge<D> {
    async fn request(
        &self,
        peer: Arc<Peer>,
        place: u64,
        method: String,
        value: Value,
    ) -> Result<Reply, RpcError> {
        match method.as_str() {
            "initialize" => Self::initialize(&params(value)?),
            "authenticate" => Reply::of(serde_json::json!({})),
            "session/new" => self.new_session(&params(value)?),
            "session/prompt" => self.prompt(&peer, place, params(value)?).await,
            other => Err(RpcError::no_method(other)),
        }
    }

    fn notification(&self, _peer: &Arc<Peer>, place: u64, method: &str, value: Value) {
        if method != "session/cancel" {
            tracing::debug!(method, "a notification that the agent does not take");
            return;
        }
        let Ok(cancel) = serde_json::from_value::<CancelNotification>(value) else {
            tracing::warn!("a cancel that does not read");
            return;
        };
        if let Some(session) = self.sessions().get(&cancel.session_id) {
            session
                .cancel
                .send_modify(|last| *last = (*last).max(place));
        }
    }
}

#[cfg(test)]
mod tests;
