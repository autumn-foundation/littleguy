//! The private socket on Unix: a Unix socket with mode 0600.

use std::io::ErrorKind;
use std::path::Path;

use anyhow::{Context, Result};
use tokio::net::{UnixListener, UnixStream};

use super::Caller;

/// The listening side.
pub type Listener = UnixListener;
/// A connection, on either side.
pub type Stream = UnixStream;
/// The read side of a connection.
#[cfg(feature = "acp")]
pub type ReadHalf = tokio::net::unix::OwnedReadHalf;
/// The write side of a connection. Its drop tells the peer the end.
pub type WriteHalf = tokio::net::unix::OwnedWriteHalf;

/// Connects to `path` once.
///
/// # Errors
///
/// Returns an error when nothing answers on `path`.
pub async fn connect(path: &Path) -> std::io::Result<Stream> {
    UnixStream::connect(path).await
}

/// Whether `error` of [`connect`] can come from a daemon that starts: its
/// socket is missing, or a stale one from the last run is still there.
pub fn may_be_starting(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::NotFound | ErrorKind::ConnectionRefused
    )
}

/// Binds `path`, after the caller saw that no daemon answers there. A
/// socket file that is left is stale, and is removed. The socket gets mode
/// 0600, so only its owner connects.
///
/// # Errors
///
/// Returns an error when the bind fails.
pub fn bind(path: &Path) -> Result<Listener> {
    use std::os::unix::fs::PermissionsExt as _;
    if path.exists() {
        std::fs::remove_file(path).with_context(|| format!("removing {}", path.display()))?;
    }
    let listener =
        UnixListener::bind(path).with_context(|| format!("binding {}", path.display()))?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
        .with_context(|| format!("setting the mode of {}", path.display()))?;
    Ok(listener)
}

/// The next client of `listener`.
///
/// # Errors
///
/// Returns an error when the system gives no connection. The next call
/// tries again.
pub async fn accept(listener: &Listener) -> std::io::Result<Stream> {
    listener.accept().await.map(|(stream, _)| stream)
}

/// Who called on `stream`.
///
/// # Errors
///
/// Returns an error when the system does not tell.
pub fn caller(stream: &Stream) -> std::io::Result<Caller> {
    let peer = stream.peer_cred()?;
    Ok(Caller {
        uid: peer.uid(),
        pid: peer.pid(),
    })
}

/// Whether the peer still holds the connection. The client closes its
/// write side after it sends its request, so an end of file on the read
/// side is not a hang-up.
pub async fn open(write: &WriteHalf) -> bool {
    write
        .ready(tokio::io::Interest::WRITABLE)
        .await
        .is_ok_and(|ready| !ready.is_write_closed())
}
