//! The assistant, as the bridge reaches it.
//!
//! `lg acp` reaches `lg serve` over its socket. A later transport reaches
//! a Sprite through zerg. The bridge sees only this trait, so the tests
//! drive it with a scripted assistant.

use std::future::Future;

use tokio::sync::mpsc;

use crate::wire::{Line, Request, Response};

/// Why the assistant did not answer.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DaemonError {
    /// No assistant answers.
    #[error("no assistant answers: {0}")]
    Unreachable(String),
    /// The assistant answered with a line that does not read.
    #[error("the assistant answered with a line that is not valid: {0}")]
    Invalid(String),
    /// The stream ended before its response line.
    #[error("the assistant closed the stream before its answer")]
    Closed,
}

/// A running assistant.
pub trait Daemon: Send + Sync + 'static {
    /// Sends `request` and returns its one response line.
    fn call(&self, request: Request) -> impl Future<Output = Result<Response, DaemonError>> + Send;

    /// Sends `request` and returns its lines as they come. The last line
    /// is a [`Line::Response`]. An error ends the stream.
    fn stream(
        &self,
        request: Request,
    ) -> impl Future<Output = Result<mpsc::Receiver<Result<Line, DaemonError>>, DaemonError>> + Send;
}
