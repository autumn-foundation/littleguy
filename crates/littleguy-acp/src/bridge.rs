//! The ACP agent: each method of the editor, mapped onto the owner
//! requests of the assistant (ADR `the-assistant-in-an-editor`).
//!
//! The assistant has one conversation, and every channel of the owner
//! feeds it. So a session of the editor attaches to that conversation. It
//! does not start it over: `/new` does. A prompt is an `editor_chat`. Its
//! stream gives the text and the tool calls of the op. A call that waits
//! for an approval becomes a permission request of the editor.
//!
//! With [`Bridge::fresh`], each session opens its own assistant instead,
//! at its first prompt, as `lg acp --run` does.

use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::Value;
use tokio::sync::{OnceCell, mpsc, watch};

use crate::commands::{self, COMMANDS};
use crate::daemon::{Daemon, DaemonError};
use crate::files::{self, Mode};
use crate::rpc::{Handler, Notice, Peer, Reply, RpcError};
use crate::schema::{
    AgentCapabilities, AvailableCommand, CancelNotification, CommandInput, ContentBlock,
    Implementation, InitializeRequest, InitializeResponse, NewSessionRequest, NewSessionResponse,
    PROTOCOL_VERSION, PermissionOption, PermissionOptionKind, PromptCapabilities, PromptRequest,
    PromptResponse, RequestPermissionOutcome, RequestPermissionRequest, RequestPermissionResponse,
    SessionMode, SessionModeState, SessionNotification, SessionUpdate, SetSessionModeRequest,
    StopReason, ToolCall, ToolCallContent, ToolCallStatus, ToolCallUpdate,
};
use crate::text::{self, Answer};
use crate::wire::{
    EditorAnswer, EditorFolder, Line, Piece, Request, Response, ToolPhase, ToolPiece,
};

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

/// Opens the assistant of one session, in the folder of the session.
pub type Opener<D> = Arc<
    dyn Fn(String) -> Pin<Box<dyn Future<Output = Result<D, DaemonError>> + Send>> + Send + Sync,
>;

/// Where the sessions find their assistant.
enum Source<D> {
    /// Every session talks to one assistant.
    Shared(Arc<D>),
    /// Each session opens an assistant of its own.
    Fresh(Opener<D>),
}

impl<D: std::fmt::Debug> std::fmt::Debug for Source<D> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Shared(daemon) => f.debug_tuple("Shared").field(daemon).finish(),
            Self::Fresh(_) => f.write_str("Fresh"),
        }
    }
}

/// How long a cancel waits for the assistant to take its stop and its
/// refusal. The cancel of the editor ends after it, also when the
/// assistant stalls.
pub const STOP_WAIT: Duration = Duration::from_secs(3);

/// The most characters of a refusal that a failure answer repeats.
const MAX_REASON_CHARS: usize = 1_000;

/// One session of the editor.
#[derive(Debug)]
struct Session<D> {
    /// The place of the last cancel among the lines of the editor. A
    /// prompt ends when a cancel comes after its own place.
    cancel: watch::Sender<u64>,
    /// The prompts so far, for the message ids.
    prompts: AtomicU64,
    /// The folder of the session, which the editor tools reach.
    cwd: String,
    /// The mode of the session.
    mode: Mutex<Mode>,
    /// The message id of the stream that runs now, for a stop.
    streaming: Mutex<Option<String>>,
    /// The assistant of the session, once it is open.
    daemon: OnceCell<Arc<D>>,
    /// The editor call that the bridge does now, for a cancel.
    calling: Mutex<Option<String>>,
}

impl<D> Session<D> {
    fn mode(&self) -> Mode {
        // A panic while the lock is held leaves a mode that is still whole.
        *self.mode.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The ACP agent of one editor.
#[derive(Debug)]
pub struct Bridge<D> {
    source: Source<D>,
    sessions: Mutex<HashMap<String, Arc<Session<D>>>>,
    made: AtomicU64,
    /// Whether the editor reads files for the assistant.
    reads: AtomicBool,
    /// Whether the editor writes files for the assistant.
    writes: AtomicBool,
    /// Whether the editor runs commands in its terminals.
    terminals: AtomicBool,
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

/// The modes of a session in `mode`.
fn modes(mode: Mode) -> SessionModeState {
    let one = |mode: Mode, name: &str, description: &str| SessionMode {
        id: mode.id().to_owned(),
        name: name.to_owned(),
        description: description.to_owned(),
    };
    SessionModeState {
        current_mode_id: mode.id().to_owned(),
        available_modes: vec![
            one(
                Mode::Ask,
                "Ask",
                "Each edit of your files waits for your permission.",
            ),
            one(
                Mode::Edit,
                "Edit",
                "Edits of your files go without a question. Each diff shows for review.",
            ),
        ],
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
        Self::on(Source::Shared(Arc::new(daemon)))
    }

    /// The agent of one editor, where each session opens its own assistant
    /// with `open` at its first prompt.
    #[must_use]
    pub fn fresh(open: Opener<D>) -> Self {
        Self::on(Source::Fresh(open))
    }

    fn on(source: Source<D>) -> Self {
        Self {
            source,
            sessions: Mutex::new(HashMap::new()),
            made: AtomicU64::new(0),
            reads: AtomicBool::new(false),
            writes: AtomicBool::new(false),
            terminals: AtomicBool::new(false),
        }
    }

    fn sessions(&self) -> MutexGuard<'_, HashMap<String, Arc<Session<D>>>> {
        // A panic while the lock is held leaves a map that is still whole.
        self.sessions.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn session(&self, id: &str) -> Result<Arc<Session<D>>, RpcError> {
        self.sessions()
            .get(id)
            .cloned()
            .ok_or_else(|| RpcError::new(crate::rpc::INVALID_PARAMS, format!("no session `{id}`")))
    }

    fn initialize(&self, request: &InitializeRequest) -> Result<Reply, RpcError> {
        let fs = request.client_capabilities.fs;
        self.reads.store(fs.read_text_file, Ordering::Relaxed);
        self.writes
            .store(fs.read_text_file && fs.write_text_file, Ordering::Relaxed);
        self.terminals
            .store(request.client_capabilities.terminal, Ordering::Relaxed);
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
            cwd: request.cwd.clone(),
            mode: Mutex::new(Mode::Ask),
            streaming: Mutex::new(None),
            daemon: OnceCell::new(),
            calling: Mutex::new(None),
        };
        self.sessions().insert(id.clone(), Arc::new(session));
        let mut reply = Reply::of(NewSessionResponse {
            session_id: id.clone(),
            modes: modes(Mode::Ask),
        })?;
        let commands = serde_json::to_value(commands_update(&id))
            .map_err(|e| RpcError::internal(e.to_string()))?;
        reply.then.push(Notice {
            method: "session/update",
            params: commands,
        });
        Ok(reply)
    }

    fn set_mode(&self, request: &SetSessionModeRequest) -> Result<Reply, RpcError> {
        let session = self.session(&request.session_id)?;
        let mode = Mode::of(&request.mode_id).ok_or_else(|| {
            RpcError::new(
                crate::rpc::INVALID_PARAMS,
                format!("no mode `{}`", request.mode_id),
            )
        })?;
        *session.mode.lock().unwrap_or_else(PoisonError::into_inner) = mode;
        Reply::of(serde_json::json!({}))
    }

    /// The folder that the editor lends to an op of `session`, when the
    /// session has a folder and the editor reads files or runs commands.
    /// An edit reads each file first, so it needs both reads and writes.
    fn folder(&self, session: &Session<D>) -> Option<EditorFolder> {
        let read = self.reads.load(Ordering::Relaxed);
        let terminal = self.terminals.load(Ordering::Relaxed);
        ((read || terminal) && !session.cwd.is_empty()).then(|| EditorFolder {
            cwd: session.cwd.clone(),
            read,
            write: read && self.writes.load(Ordering::Relaxed),
            terminal,
        })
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
        let ran = tokio::select! {
            biased;
            _ = cancel.wait_for(|last| *last > place) => None,
            stop = self.run(peer, &id, &session, text) => Some(stop),
        };
        let streaming = session
            .streaming
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let stop = if let Some(stop) = ran {
            stop?
        } else {
            // A cancel stops the op of the stream that ran, so it calls no
            // more tools and waits for no editor.
            if let Some(message_id) = streaming {
                self.stop(&session, message_id).await;
            }
            StopReason::Cancelled
        };
        // A cancel drops the editor call that the bridge did. The op waits
        // for its answer, so it gets a refusal now.
        let calling = session
            .calling
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(call) = calling {
            let answer = EditorAnswer::Refused;
            let refused = tokio::time::timeout(
                STOP_WAIT,
                self.call(&session, Request::EditorAnswer { call, answer }),
            )
            .await;
            match refused {
                Ok(Ok(_)) => {}
                Ok(Err(error)) => {
                    tracing::warn!(message = %error.message, "a cancelled editor call got no refusal");
                }
                Err(_) => tracing::warn!("the assistant did not take the refusal in time"),
            }
        }
        Reply::of(PromptResponse { stop_reason: stop })
    }

    async fn run(
        &self,
        peer: &Peer,
        id: &str,
        session: &Session<D>,
        text: String,
    ) -> Result<StopReason, RpcError> {
        // An empty prompt starts no op, so the model gets no empty turn.
        if text.trim().is_empty() {
            return Ok(StopReason::EndTurn);
        }
        if commands::split(&text).is_some() {
            let response = self
                .call(session, Request::EditorCommand { line: text })
                .await?;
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
        let mut decisions = 0;
        loop {
            let request = Request::EditorChat {
                message_id: message_id.clone(),
                text: text.clone(),
                editor: self.folder(session),
            };
            let mut response = self.streamed(peer, id, session, request).await?;
            loop {
                match self.next(peer, id, response) {
                    Next::Stop(stop) => return Ok(stop),
                    Next::Ask { approval, retry } => {
                        let choice = self.ask(peer, id, session, approval).await?;
                        if choice == Choice::Cancelled {
                            return Ok(StopReason::Cancelled);
                        }
                        let approve = choice == Choice::Approve;
                        let reason = (!approve).then(|| String::from(DENY_REASON));
                        response = if retry {
                            // The call belongs to the op of another
                            // message. Its text and its files are not this
                            // prompt's, so the decision does not stream.
                            let decide = if approve {
                                Request::Approve { id: approval }
                            } else {
                                Request::Deny {
                                    id: approval,
                                    reason,
                                }
                            };
                            self.call(session, decide).await?
                        } else {
                            decisions += 1;
                            let decide = Request::EditorDecide {
                                message_id: format!("{message_id}-d{decisions}"),
                                id: approval,
                                approve,
                                reason,
                                editor: self.folder(session),
                            };
                            self.streamed(peer, id, session, decide).await?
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

    /// The assistant of `session`. A fresh session opens it here, once.
    async fn daemon(&self, session: &Session<D>) -> Result<Arc<D>, RpcError> {
        match &self.source {
            Source::Shared(daemon) => Ok(Arc::clone(daemon)),
            Source::Fresh(open) => session
                .daemon
                .get_or_try_init(|| {
                    let opened = open(session.cwd.clone());
                    async move { opened.await.map(Arc::new) }
                })
                .await
                .map(Arc::clone)
                .map_err(|e| daemon_error(&e)),
        }
    }

    async fn call(&self, session: &Session<D>, request: Request) -> Result<Response, RpcError> {
        self.daemon(session)
            .await?
            .call(request)
            .await
            .map_err(|e| daemon_error(&e))
    }

    /// Sends `answer` to the editor call `call`. If the assistant refuses
    /// the answer, or the send fails, the bridge sends one failure with the
    /// reason. It does not send a refused failure again. Thus the tool fails
    /// at once and does not wait 60 seconds (issue #305).
    async fn give(
        &self,
        session: &Session<D>,
        call: String,
        answer: EditorAnswer,
    ) -> Result<(), RpcError> {
        let request = Request::editor_answer(call.clone(), answer);
        let failed = matches!(
            request,
            Request::EditorAnswer {
                answer: EditorAnswer::Failed { .. },
                ..
            }
        );
        let reason = match self.call(session, request).await {
            Ok(Response::Error { message }) => message,
            Ok(_) => return Ok(()),
            Err(error) if !failed => error.message,
            Err(error) => return Err(error),
        };
        tracing::warn!(message = %reason, "the assistant did not take an editor answer");
        if failed {
            return Ok(());
        }
        // A relay can give a whole error page, so the reason is cut.
        let reason: String = reason.chars().take(MAX_REASON_CHARS).collect();
        let answer = EditorAnswer::Failed {
            message: format!("the assistant did not take the answer of the editor: {reason}"),
        };
        if let Response::Error { message } = self
            .call(session, Request::editor_answer(call, answer))
            .await?
        {
            tracing::warn!(%message, "the assistant did not take the failure either");
        }
        Ok(())
    }

    /// Stops the op of `message_id`. An assistant that cannot stop it
    /// leaves it running, as before, so a failure only logs.
    async fn stop(&self, session: &Session<D>, message_id: String) {
        // A stop is best effort. A stalled assistant must not hold the
        // cancel of the editor.
        let sent = tokio::time::timeout(
            STOP_WAIT,
            self.call(session, Request::EditorStop { message_id }),
        )
        .await;
        match sent {
            Ok(Ok(Response::Stopped { stopped })) => tracing::debug!(stopped, "the op stops"),
            Ok(Ok(other)) => tracing::warn!(?other, "the assistant did not stop the op"),
            Ok(Err(error)) => tracing::warn!(%error, "the stop did not reach the assistant"),
            Err(_) => tracing::warn!("the assistant did not answer the stop in time"),
        }
    }

    /// Streams `request`, and returns the response that ends it.
    async fn streamed(
        &self,
        peer: &Peer,
        id: &str,
        session: &Session<D>,
        request: Request,
    ) -> Result<Response, RpcError> {
        if let Request::EditorChat { message_id, .. } | Request::EditorDecide { message_id, .. } =
            &request
        {
            *session
                .streaming
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = Some(message_id.clone());
        }
        let lines = self
            .daemon(session)
            .await?
            .stream(request)
            .await
            .map_err(|e| daemon_error(&e))?;
        self.relay(peer, id, session, lines).await
    }

    /// Shows each piece of `lines`, does each editor call, and returns the
    /// response that ends it.
    async fn relay(
        &self,
        peer: &Peer,
        id: &str,
        session: &Session<D>,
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
                // The op waits for this answer, so the stream holds no
                // line until it goes.
                Line::Piece(Piece::EditorCall(call)) => {
                    let name = call.call.clone();
                    let cwd = PathBuf::from(&session.cwd);
                    let calling = || {
                        session
                            .calling
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                    };
                    *calling() = Some(name.clone());
                    let answer = files::run(peer, id, &cwd, session.mode(), call).await;
                    calling().take();
                    self.give(session, name, answer).await?;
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
            Response::Approvals { .. } | Response::Answered | Response::Stopped { .. } => {
                Next::Stop(StopReason::EndTurn)
            }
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
    async fn ask(
        &self,
        peer: &Peer,
        id: &str,
        session: &Session<D>,
        approval: i64,
    ) -> Result<Choice, RpcError> {
        let entry = match self.call(session, Request::Approvals).await? {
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
            "initialize" => self.initialize(&params(value)?),
            "session/set_mode" => self.set_mode(&params(value)?),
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
