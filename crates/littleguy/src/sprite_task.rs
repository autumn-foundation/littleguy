//! A Sprite task that holds the Sprite running (ADR 0051).
//!
//! A Sprite pauses about a minute after its last inbound request. A long
//! start, such as a move of the memory to new embeddings, answers few
//! requests, so the Sprite would pause in the middle of it. A task on
//! `/.sprite/api.sock` keeps it running. [`Hold`] puts the task, refreshes
//! it each minute with an expiry of five minutes, and deletes it when it
//! drops. A crash then costs at most five minutes of compute. A host with
//! no socket holds nothing.

use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::task::JoinHandle;

/// The socket of the Sprite API inside a Sprite.
pub const SOCKET: &str = "/.sprite/api.sock";

/// How long a task lives without a refresh, in seconds.
const EXPIRE_SECS: u64 = 300;

/// How often a held task is refreshed.
const REFRESH: Duration = Duration::from_secs(60);

/// How long one call to the socket may take.
const CALL_TIMEOUT: Duration = Duration::from_secs(5);

/// A task that holds the Sprite running until it drops.
#[derive(Debug)]
pub struct Hold {
    socket: PathBuf,
    name: String,
    refresh: JoinHandle<()>,
}

impl Hold {
    /// Holds the task `name` on the Sprite socket, or returns `None` on a
    /// host that has no socket.
    pub async fn start(name: &str) -> Option<Self> {
        Self::start_at(Path::new(SOCKET), name, REFRESH).await
    }

    /// [`start`](Self::start) on the socket `socket`, refreshed each
    /// `every`.
    pub async fn start_at(socket: &Path, name: &str, every: Duration) -> Option<Self> {
        if !socket.exists() {
            return None;
        }
        if let Err(error) = put(socket, name).await {
            tracing::warn!(%error, task = name, "the Sprite task did not start; the Sprite may pause");
        }
        let (owned, task) = (socket.to_path_buf(), name.to_owned());
        let refresh = tokio::spawn(async move {
            loop {
                tokio::time::sleep(every).await;
                if let Err(error) = put(&owned, &task).await {
                    tracing::warn!(%error, task, "the Sprite task did not refresh");
                }
            }
        });
        tracing::info!(task = name, "a Sprite task holds the Sprite running");
        Some(Self {
            socket: socket.to_path_buf(),
            name: name.to_owned(),
            refresh,
        })
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        self.refresh.abort();
        let (socket, name) = (self.socket.clone(), self.name.clone());
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                if let Err(error) = call(&socket, "DELETE", &name, "").await {
                    tracing::warn!(%error, task = name, "the Sprite task did not end; it expires");
                }
            });
        }
    }
}

/// Puts or refreshes the task `name`.
async fn put(socket: &Path, name: &str) -> std::io::Result<()> {
    let body = format!("{{\"expire\":{EXPIRE_SECS}}}");
    call(socket, "PUT", name, &body).await
}

/// Sends one call on the socket, and fails unless it answers 2xx.
async fn call(socket: &Path, method: &str, name: &str, body: &str) -> std::io::Result<()> {
    let run = async {
        let mut stream = UnixStream::connect(socket).await?;
        let head = format!(
            "{method} /v1/tasks/{name} HTTP/1.1\r\nHost: sprite\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(head.as_bytes()).await?;
        stream.write_all(body.as_bytes()).await?;
        let mut answer = Vec::new();
        stream.read_to_end(&mut answer).await?;
        let text = String::from_utf8_lossy(&answer);
        let status = text.split_whitespace().nth(1).unwrap_or_default();
        if status.starts_with('2') {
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
mod tests {
    use std::sync::{Arc, Mutex};

    use tokio::net::UnixListener;

    use super::*;

    /// A fake Sprite API that records each request line and answers 200.
    fn fake(socket: &Path) -> Arc<Mutex<Vec<String>>> {
        let seen: Arc<Mutex<Vec<String>>> = Arc::default();
        let listener = UnixListener::bind(socket).unwrap();
        let log = Arc::clone(&seen);
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut buf = vec![0_u8; 4096];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let text = String::from_utf8_lossy(&buf[..n]).into_owned();
                let line = text.lines().next().unwrap_or_default().to_owned();
                let body = text.split("\r\n\r\n").nth(1).unwrap_or_default().to_owned();
                log.lock()
                    .unwrap()
                    .push(format!("{line} {body}").trim().to_owned());
                let _ = stream
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
                    .await;
            }
        });
        seen
    }

    #[tokio::test]
    async fn a_hold_puts_refreshes_and_deletes_its_task() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("api.sock");
        let seen = fake(&socket);
        let hold = Hold::start_at(&socket, "lg-start", Duration::from_millis(20))
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(70)).await;
        drop(hold);
        tokio::time::sleep(Duration::from_millis(50)).await;
        let seen = seen.lock().unwrap().clone();
        assert_eq!(
            seen.first().map(String::as_str),
            Some("PUT /v1/tasks/lg-start HTTP/1.1 {\"expire\":300}")
        );
        assert!(seen.len() >= 3, "{seen:?}");
        assert_eq!(
            seen.last().map(String::as_str),
            Some("DELETE /v1/tasks/lg-start HTTP/1.1")
        );
    }

    #[tokio::test]
    async fn a_host_with_no_socket_holds_nothing() {
        let dir = tempfile::tempdir().unwrap();
        assert!(
            Hold::start_at(&dir.path().join("none.sock"), "x", REFRESH)
                .await
                .is_none()
        );
    }

    #[tokio::test]
    async fn a_refusal_names_the_answer() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("api.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut buf = vec![0_u8; 1024];
                let _ = stream.read(&mut buf).await;
                let _ = stream
                    .write_all(b"HTTP/1.1 409 Conflict\r\nContent-Length: 0\r\n\r\n")
                    .await;
            }
        });
        let error = put(&socket, "x").await.unwrap_err();
        assert!(error.to_string().contains("409"), "{error}");
    }
}
