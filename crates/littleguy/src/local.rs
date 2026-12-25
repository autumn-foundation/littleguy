//! The private socket between `lg serve` and the other `lg` commands (ADR
//! `lg-runs-on-windows`).
//!
//! On Unix it is a Unix socket with mode 0600. Windows has no such socket
//! in tokio, so there it is a named pipe, whose name comes from the socket
//! path. Both sides use these types, so no other module knows which one
//! serves.

#[cfg(unix)]
#[path = "local/unix.rs"]
mod imp;
#[cfg(windows)]
#[path = "local/windows.rs"]
mod imp;

#[cfg(feature = "acp")]
pub use imp::ReadHalf;
pub use imp::{Listener, Stream, WriteHalf, accept, bind, caller, connect, may_be_starting, open};

/// Who is on the other end of a connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caller {
    /// The uid of the caller. On Windows it is always
    /// [`crate::system::uid`], because the pipe lets in no other user.
    pub uid: u32,
    /// The process of the caller, when the system tells.
    pub pid: Option<i32>,
}

/// The two ends of one connection: the side of the daemon, then the side
/// of its client.
#[cfg(test)]
pub async fn pair() -> (Stream, Stream) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("lg.sock");
    let listener = bind(&path).unwrap();
    let (taken, client) = tokio::join!(accept(&listener), connect(&path));
    (taken.unwrap(), client.unwrap())
}

#[cfg(test)]
mod tests;
