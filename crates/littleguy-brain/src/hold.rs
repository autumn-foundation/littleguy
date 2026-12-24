//! A Sprite task that keeps the Sprite awake during a build.
//!
//! A Sprite pauses soon after its last inbound request, and a build answers
//! none. So the build holds a task on the Sprite API. [`Hold`] puts it,
//! refreshes it each minute with an expiry of five minutes, and deletes it
//! when it drops. A crash then costs at most five minutes. A host with no
//! Sprite API holds nothing.
//!
//! `lg serve` has a keeper that counts many kinds of work. This binary has
//! one kind of work, so it needs no count.

use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::UnixStream;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

/// The socket of the Sprite API inside a Sprite.
pub const SOCKET: &str = "/.sprite/api.sock";

/// The name of the task.
const TASK: &str = "lg-brain-build";

/// The time that a task lives without a refresh, in seconds.
const EXPIRE_SECS: u64 = 300;

/// The time between two refreshes.
const REFRESH: Duration = Duration::from_secs(60);

/// The time before a put that failed runs again.
const RETRY: Duration = Duration::from_secs(5);

/// The longest time of one call.
const CALL_TIMEOUT: Duration = Duration::from_secs(5);

/// Keeps the Sprite awake until it drops.
#[derive(Debug)]
#[must_use = "the Sprite may pause as soon as the hold drops"]
pub struct Hold {
    /// Tells the keeper to end, and waits for it.
    keeper: Option<(oneshot::Sender<()>, JoinHandle<()>)>,
}

impl Hold {
    /// Holds the Sprite through the API at `socket`. Call it inside a tokio
    /// runtime.
    pub fn start(socket: &Path) -> Self {
        if !socket.exists() {
            return Self { keeper: None };
        }
        let (end, ended) = oneshot::channel();
        let keeper = tokio::spawn(keep(socket.to_path_buf(), ended));
        Self {
            keeper: Some((end, keeper)),
        }
    }

    /// Ends the hold and waits until its task is gone. Each build uses one
    /// task name. So a build that starts before this returns can lose its
    /// new task to the delete of the old one.
    pub async fn release(mut self) {
        if let Some((end, keeper)) = self.keeper.take() {
            let _ = end.send(());
            let _ = keeper.await;
        }
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        if let Some((end, _)) = self.keeper.take() {
            let _ = end.send(());
        }
    }
}

/// Refreshes the task until the [`Hold`] of `ended` drops, then deletes it.
async fn keep(socket: PathBuf, mut ended: oneshot::Receiver<()>) {
    let body = serde_json::json!({ "expire": EXPIRE_SECS }).to_string();
    loop {
        let wait = match call(&socket, "PUT", &body).await {
            Ok(()) => REFRESH,
            Err(error) => {
                tracing::warn!(%error, "the build does not hold the Sprite yet");
                RETRY
            }
        };
        tokio::select! {
            _ = &mut ended => break,
            () = tokio::time::sleep(wait) => {}
        }
    }
    if let Err(error) = call(&socket, "DELETE", "").await {
        tracing::warn!(%error, "the task of the build ends at its expiry");
    }
}

/// One call to the Sprite API.
async fn call(socket: &Path, method: &str, body: &str) -> std::io::Result<()> {
    let run = async {
        let mut stream = UnixStream::connect(socket).await?;
        let head = format!(
            "{method} /v1/tasks/{TASK} HTTP/1.1\r\nHost: sprite\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(head.as_bytes()).await?;
        stream.write_all(body.as_bytes()).await?;
        let mut answer = Vec::new();
        stream.read_to_end(&mut answer).await?;
        let text = String::from_utf8_lossy(&answer);
        if text
            .split_whitespace()
            .nth(1)
            .is_some_and(|status| status.starts_with('2'))
        {
            Ok(())
        } else {
            Err(std::io::Error::other(format!(
                "the Sprite API answered {method} with `{}`",
                text.lines().next().unwrap_or_default()
            )))
        }
    };
    tokio::time::timeout(CALL_TIMEOUT, run)
        .await
        .map_err(|_| std::io::Error::other("the Sprite API did not answer"))?
}

#[cfg(test)]
mod tests;
