//! JSON-RPC 2.0 over a pair of byte streams, one message per line.
//!
//! ACP sends each message as one line of JSON. Both sides send requests:
//! the editor asks for a prompt, and the agent asks the editor for a
//! permission. So [`serve`] reads each line, hands each request of the
//! editor to a [`Handler`] in a task of its own, and matches each response
//! to the request of the agent that waits for it. A notification runs in
//! order, before the next line, so a cancel reaches its prompt at once.
//! Each message of the editor has its place in the order of the lines. A
//! handler compares places, so a cancel that comes before the task of its
//! prompt starts still cancels it.

use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde::Serialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot};

/// The code of a line that is not JSON.
pub const PARSE_ERROR: i64 = -32_700;
/// The code of a message that is not a request.
pub const INVALID_REQUEST: i64 = -32_600;
/// The code of a method that the agent does not offer.
pub const METHOD_NOT_FOUND: i64 = -32_601;
/// The code of params that do not read.
pub const INVALID_PARAMS: i64 = -32_602;
/// The code of a failure inside the agent.
pub const INTERNAL_ERROR: i64 = -32_603;

/// The error of a JSON-RPC call.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message} ({code})")]
pub struct RpcError {
    /// The code.
    pub code: i64,
    /// What went wrong.
    pub message: String,
}

impl RpcError {
    /// An error with `code` and `message`.
    #[must_use]
    pub fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    /// A method that the agent does not offer.
    #[must_use]
    pub fn no_method(method: &str) -> Self {
        Self::new(
            METHOD_NOT_FOUND,
            format!("the agent does not offer `{method}`"),
        )
    }

    /// Params that do not read.
    #[must_use]
    pub fn params(error: &serde_json::Error) -> Self {
        Self::new(INVALID_PARAMS, format!("the params are not valid: {error}"))
    }

    /// A failure inside the agent.
    #[must_use]
    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(INTERNAL_ERROR, message)
    }
}

/// A notification to send right after the response of a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    /// The method.
    pub method: &'static str,
    /// The params.
    pub params: Value,
}

/// The result of a request of the editor, and the notifications that
/// follow its response.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Reply {
    /// The result.
    pub result: Value,
    /// The notifications to send after the response, in order.
    pub then: Vec<Notice>,
}

impl Reply {
    /// The reply of `result`, with no notification after it.
    ///
    /// # Errors
    ///
    /// Returns an error when `result` does not serialize.
    pub fn of(result: impl Serialize) -> Result<Self, RpcError> {
        Ok(Self {
            result: serde_json::to_value(result).map_err(|e| RpcError::internal(e.to_string()))?,
            then: Vec::new(),
        })
    }
}

/// The agent side of the protocol.
pub trait Handler: Send + Sync + 'static {
    /// Answers a request of the editor, the line at `place`.
    fn request(
        &self,
        peer: Arc<Peer>,
        place: u64,
        method: String,
        params: Value,
    ) -> impl Future<Output = Result<Reply, RpcError>> + Send;

    /// Takes a notification of the editor, the line at `place`. It runs
    /// before the next line.
    fn notification(&self, peer: &Arc<Peer>, place: u64, method: &str, params: Value);
}

/// A cleanup for the response of a request that no one waits for any
/// more.
pub type Orphan = Box<dyn FnOnce(&Peer, Result<Value, RpcError>) + Send>;

/// Where the response of a request goes.
enum Waiter {
    /// A request that waits for it.
    Wait(oneshot::Sender<Result<Value, RpcError>>),
    /// A request that no one waits for any more.
    Then(Orphan),
}

impl std::fmt::Debug for Waiter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Wait(_) => "Wait",
            Self::Then(_) => "Then",
        })
    }
}

type Waiters = HashMap<u64, Waiter>;

/// The editor, as the agent talks to it.
#[derive(Debug)]
pub struct Peer {
    out: mpsc::UnboundedSender<String>,
    waiting: Mutex<Waiters>,
    next: AtomicU64,
}

impl Peer {
    fn new(out: mpsc::UnboundedSender<String>) -> Self {
        Self {
            out,
            waiting: Mutex::new(HashMap::new()),
            next: AtomicU64::new(0),
        }
    }

    fn waiting(&self) -> MutexGuard<'_, Waiters> {
        // A panic while the lock is held leaves a map that is still whole.
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn send(&self, message: &Value) {
        // A closed writer means the editor went. Nothing is left to tell.
        let _ = self.out.send(message.to_string());
    }

    /// Sends a notification.
    pub fn notify(&self, method: &str, params: impl Serialize) {
        match serde_json::to_value(params) {
            Ok(params) => self.send(&json!({"jsonrpc": "2.0", "method": method, "params": params})),
            Err(error) => tracing::error!(%error, method, "a notification did not serialize"),
        }
    }

    /// Sends a request and waits for its response.
    ///
    /// # Errors
    ///
    /// Returns the error of the editor, or an error when the editor goes
    /// before it answers.
    pub async fn request(&self, method: &str, params: impl Serialize) -> Result<Value, RpcError> {
        self.ask(method, params, None).await
    }

    /// Sends a request and waits for its response, as [`Peer::request`]
    /// does. When the wait is dropped before the response comes, as a
    /// cancel does, `orphan` gets the response instead.
    ///
    /// # Errors
    ///
    /// As [`Peer::request`].
    pub async fn request_or_else(
        &self,
        method: &str,
        params: impl Serialize,
        orphan: Orphan,
    ) -> Result<Value, RpcError> {
        self.ask(method, params, Some(orphan)).await
    }

    async fn ask(
        &self,
        method: &str,
        params: impl Serialize,
        orphan: Option<Orphan>,
    ) -> Result<Value, RpcError> {
        let params = serde_json::to_value(params).map_err(|e| RpcError::internal(e.to_string()))?;
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.waiting().insert(id, Waiter::Wait(tx));
        let mut pending = Pending {
            peer: self,
            id,
            rx,
            orphan,
            done: false,
        };
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        let answer = (&mut pending.rx).await;
        pending.done = true;
        answer.unwrap_or_else(|_| Err(RpcError::internal("the editor went before it answered")))
    }

    /// Sends a request and does not wait for its response. A drop guard
    /// uses it, where nothing can wait.
    pub fn request_and_forget(&self, method: &str, params: impl Serialize) {
        match serde_json::to_value(params) {
            Ok(params) => {
                let id = self.next.fetch_add(1, Ordering::Relaxed);
                // A cleanup that does nothing takes the response quietly.
                self.waiting().insert(id, Waiter::Then(Box::new(|_, _| {})));
                self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
            }
            Err(error) => tracing::error!(%error, method, "a request did not serialize"),
        }
    }

    fn respond(&self, id: &Value, result: Result<Value, RpcError>) {
        let message = match result {
            Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
            Err(error) => json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": {"code": error.code, "message": error.message},
            }),
        };
        self.send(&message);
    }

    fn resolve(&self, id: &Value, result: Result<Value, RpcError>) {
        let mut waiting = self.waiting();
        match id.as_u64().and_then(|id| waiting.remove(&id)) {
            // The send happens under the lock, so a wait that drops sees
            // either its waiter in the map or the response in its channel.
            Some(Waiter::Wait(tx)) => {
                let _ = tx.send(result);
            }
            Some(Waiter::Then(orphan)) => {
                drop(waiting);
                orphan(self, result);
            }
            None => tracing::warn!(%id, "a response for no request of the agent"),
        }
    }

    /// Fails each request that still waits, because the editor went.
    fn close(&self) {
        self.waiting().clear();
    }
}

/// A request that waits for its response. A drop before the response
/// hands the response to the orphan cleanup, or forgets the request.
struct Pending<'a> {
    peer: &'a Peer,
    id: u64,
    rx: oneshot::Receiver<Result<Value, RpcError>>,
    orphan: Option<Orphan>,
    done: bool,
}

impl Drop for Pending<'_> {
    fn drop(&mut self) {
        if self.done {
            return;
        }
        let mut waiting = self.peer.waiting();
        if let std::collections::hash_map::Entry::Occupied(mut entry) = waiting.entry(self.id) {
            match self.orphan.take() {
                Some(orphan) => {
                    entry.insert(Waiter::Then(orphan));
                }
                None => {
                    entry.remove();
                }
            }
            return;
        }
        drop(waiting);
        // The response came, and no one read it.
        if let (Ok(result), Some(orphan)) = (self.rx.try_recv(), self.orphan.take()) {
            orphan(self.peer, result);
        }
    }
}

/// The error of a response, as the editor sent it.
fn error_of(error: &Value) -> RpcError {
    RpcError::new(
        error
            .get("code")
            .and_then(Value::as_i64)
            .unwrap_or(INTERNAL_ERROR),
        error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("the editor gave no message"),
    )
}

/// One line, read.
#[derive(Debug, PartialEq)]
enum Message {
    Request {
        id: Value,
        method: String,
        params: Value,
    },
    Notification {
        method: String,
        params: Value,
    },
    Response {
        id: Value,
        result: Result<Value, RpcError>,
    },
    Invalid {
        id: Value,
        error: RpcError,
    },
}

fn parse(line: &str) -> Message {
    let value: Value = match serde_json::from_str(line) {
        Ok(value) => value,
        Err(error) => {
            return Message::Invalid {
                id: Value::Null,
                error: RpcError::new(PARSE_ERROR, format!("the line is not JSON: {error}")),
            };
        }
    };
    let id = value.get("id").cloned();
    let params = value.get("params").cloned().unwrap_or(Value::Null);
    match (value.get("method").and_then(Value::as_str), id) {
        (Some(method), Some(id)) => Message::Request {
            id,
            method: method.to_owned(),
            params,
        },
        (Some(method), None) => Message::Notification {
            method: method.to_owned(),
            params,
        },
        (None, Some(id)) => {
            let result = match (value.get("result"), value.get("error")) {
                (_, Some(error)) => Err(error_of(error)),
                (Some(result), None) => Ok(result.clone()),
                (None, None) => Ok(Value::Null),
            };
            Message::Response { id, result }
        }
        (None, None) => Message::Invalid {
            id: Value::Null,
            error: RpcError::new(INVALID_REQUEST, "the message has no method and no id"),
        },
    }
}

/// Writes each message as one line until every sender goes.
async fn write_lines<W: AsyncWrite + Unpin>(
    mut write: W,
    mut lines: mpsc::UnboundedReceiver<String>,
) {
    while let Some(mut line) = lines.recv().await {
        line.push('\n');
        if write.write_all(line.as_bytes()).await.is_err() || write.flush().await.is_err() {
            return;
        }
    }
}

/// Serves `handler` on `read` and `write` until `read` ends.
///
/// # Errors
///
/// Returns an error when `read` fails.
pub async fn serve<R, W, H>(read: R, write: W, handler: Arc<H>) -> std::io::Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin + Send + 'static,
    H: Handler,
{
    let (tx, rx) = mpsc::unbounded_channel();
    let peer = Arc::new(Peer::new(tx));
    let writer = tokio::spawn(write_lines(write, rx));
    let mut lines = BufReader::new(read).lines();
    let mut tasks = tokio::task::JoinSet::new();
    let mut place = 0_u64;
    let ended = loop {
        let line = match lines.next_line().await {
            Ok(Some(line)) => line,
            Ok(None) => break Ok(()),
            Err(error) => break Err(error),
        };
        // A finished task leaves the set here, so the set stays small.
        while tasks.try_join_next().is_some() {}
        if line.trim().is_empty() {
            continue;
        }
        place += 1;
        match parse(&line) {
            Message::Request { id, method, params } => {
                let (peer, handler) = (Arc::clone(&peer), Arc::clone(&handler));
                tasks.spawn(async move {
                    match handler
                        .request(Arc::clone(&peer), place, method, params)
                        .await
                    {
                        Ok(reply) => {
                            peer.respond(&id, Ok(reply.result));
                            for notice in reply.then {
                                peer.notify(notice.method, notice.params);
                            }
                        }
                        Err(error) => peer.respond(&id, Err(error)),
                    }
                });
            }
            Message::Notification { method, params } => {
                handler.notification(&peer, place, &method, params);
            }
            Message::Response { id, result } => peer.resolve(&id, result),
            Message::Invalid { id, error } => peer.respond(&id, Err(error)),
        }
    };
    // The editor went: each request of the agent fails, and each task ends.
    peer.close();
    tasks.abort_all();
    while tasks.join_next().await.is_some() {}
    drop(peer);
    let _ = writer.await;
    ended
}

#[cfg(test)]
mod tests;
