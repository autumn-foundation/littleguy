//! The private socket on Windows: a named pipe.
//!
//! The default access list of a named pipe gives write access to its
//! creator, to the administrators and to the system only. So no other user
//! sends a request, as with mode 0600 on Unix. The pipe refuses a client on
//! another machine.
//!
//! A pipe has no half close: the drop of a [`WriteHalf`] alone does not
//! tell the peer the end. Each request and each answer is one line, so the
//! newline ends it.

use std::io::{Error, ErrorKind, Result as IoResult};
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context as Poller, Poll, ready};
use std::time::Duration;

use anyhow::{Context, Result};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::windows::named_pipe::{
    ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions,
};
use tokio::sync::Mutex;

use super::Caller;

/// `ERROR_PIPE_BUSY`: each instance of the pipe has a client. The daemon
/// makes the next instance right after it takes a client.
const PIPE_BUSY: i32 = 231;

/// How often a client tries a busy pipe again, and the pause between.
const BUSY_TRIES: u32 = 250;
const BUSY_PAUSE: Duration = Duration::from_millis(20);

/// The name of the pipe for the socket `path`. Two databases get two
/// sockets, so they get two pipes. A pipe name holds no backslash and
/// ignores case, as a Windows path does. So the name is a hash of the
/// absolute path in lower case.
pub fn pipe_name(path: &Path) -> String {
    let full = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let text = full.to_string_lossy().to_lowercase().replace('/', "\\");
    format!(r"\\.\pipe\littleguy-{:016x}", crate::fnv::fnv1a(&text))
}

/// The listening side: the instance of the pipe that waits for the next
/// client.
#[derive(Debug)]
pub struct Listener {
    name: String,
    next: Mutex<NamedPipeServer>,
}

/// The next client of `listener`.
///
/// # Errors
///
/// Returns an error when the client left at once, or the system makes no
/// new instance. The next call tries again.
pub async fn accept(listener: &Listener) -> IoResult<Stream> {
    let mut next = listener.next.lock().await;
    if let Err(error) = next.connect().await {
        // The client is gone. The instance takes another one only after a
        // disconnect.
        next.disconnect()?;
        return Err(error);
    }
    // Without a new instance the client stays on this one, and the next
    // call takes it.
    let fresh = ServerOptions::new().create(&listener.name)?;
    let taken = std::mem::replace(&mut *next, fresh);
    drop(next);
    Ok(Stream(Arc::new(End::Server(taken))))
}

/// One end of a pipe.
#[derive(Debug)]
enum End {
    Server(NamedPipeServer),
    Client(NamedPipeClient),
}

impl End {
    fn poll_read_ready(&self, cx: &mut Poller<'_>) -> Poll<IoResult<()>> {
        match self {
            Self::Server(pipe) => pipe.poll_read_ready(cx),
            Self::Client(pipe) => pipe.poll_read_ready(cx),
        }
    }

    fn poll_write_ready(&self, cx: &mut Poller<'_>) -> Poll<IoResult<()>> {
        match self {
            Self::Server(pipe) => pipe.poll_write_ready(cx),
            Self::Client(pipe) => pipe.poll_write_ready(cx),
        }
    }

    fn try_read(&self, buf: &mut [u8]) -> IoResult<usize> {
        match self {
            Self::Server(pipe) => pipe.try_read(buf),
            Self::Client(pipe) => pipe.try_read(buf),
        }
    }

    fn try_write(&self, buf: &[u8]) -> IoResult<usize> {
        match self {
            Self::Server(pipe) => pipe.try_write(buf),
            Self::Client(pipe) => pipe.try_write(buf),
        }
    }
}

/// A connection, on either side.
#[derive(Debug)]
pub struct Stream(Arc<End>);

impl Stream {
    /// The two sides of the connection. It closes when both are dropped.
    #[must_use]
    pub fn into_split(self) -> (ReadHalf, WriteHalf) {
        (ReadHalf(Arc::clone(&self.0)), WriteHalf(self.0))
    }
}

/// The read side of a connection.
#[derive(Debug)]
pub struct ReadHalf(Arc<End>);

/// The write side of a connection.
#[derive(Debug)]
pub struct WriteHalf(Arc<End>);

impl AsyncRead for ReadHalf {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Poller<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<IoResult<()>> {
        loop {
            ready!(self.0.poll_read_ready(cx))?;
            match self.0.try_read(buf.initialize_unfilled()) {
                Ok(read) => {
                    buf.advance(read);
                    return Poll::Ready(Ok(()));
                }
                Err(error) if error.kind() == ErrorKind::WouldBlock => {}
                // The peer closed the pipe: the end of the stream.
                Err(error) if error.kind() == ErrorKind::BrokenPipe => return Poll::Ready(Ok(())),
                Err(error) => return Poll::Ready(Err(error)),
            }
        }
    }
}

impl AsyncWrite for WriteHalf {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Poller<'_>, buf: &[u8]) -> Poll<IoResult<usize>> {
        loop {
            ready!(self.0.poll_write_ready(cx))?;
            match self.0.try_write(buf) {
                Err(error) if error.kind() == ErrorKind::WouldBlock => {}
                done => return Poll::Ready(done),
            }
        }
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Poller<'_>) -> Poll<IoResult<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Poller<'_>) -> Poll<IoResult<()>> {
        Poll::Ready(Ok(()))
    }
}

/// Connects to the pipe of `path`. A busy pipe has a daemon, so it tries
/// that one again for a few seconds.
///
/// # Errors
///
/// Returns an error when nothing answers on `path`.
pub async fn connect(path: &Path) -> IoResult<Stream> {
    let name = pipe_name(path);
    for _ in 0..BUSY_TRIES {
        match ClientOptions::new().open(&name) {
            Ok(pipe) => return Ok(Stream(Arc::new(End::Client(pipe)))),
            Err(error) if error.raw_os_error() == Some(PIPE_BUSY) => {
                tokio::time::sleep(BUSY_PAUSE).await;
            }
            Err(error) => return Err(error),
        }
    }
    Err(Error::new(
        ErrorKind::TimedOut,
        "the daemon takes no new connection",
    ))
}

/// Whether `error` of [`connect`] can come from a daemon that starts: it
/// has not made its pipe yet. A pipe ends with its process, so none is
/// stale.
pub fn may_be_starting(error: &Error) -> bool {
    error.kind() == ErrorKind::NotFound
}

/// Makes the pipe of `path`. It must be the first instance, so a pipe of
/// that name that another process made is an error.
///
/// # Errors
///
/// Returns an error when the system does not make the pipe.
pub fn bind(path: &Path) -> Result<Listener> {
    let name = pipe_name(path);
    let first = ServerOptions::new()
        .first_pipe_instance(true)
        .create(&name)
        .with_context(|| format!("making the pipe {name} of {}", path.display()))?;
    Ok(Listener {
        name,
        next: Mutex::new(first),
    })
}

/// Who called on a stream: the owner, because the pipe lets in no other
/// user.
///
/// # Errors
///
/// None. The Unix side can fail.
#[expect(
    clippy::unnecessary_wraps,
    reason = "the Unix side can fail, and both share one signature"
)]
pub const fn caller(_stream: &Stream) -> IoResult<Caller> {
    Ok(Caller {
        uid: crate::system::uid(),
        pid: None,
    })
}

/// Whether the peer still holds the connection. The client sends nothing
/// after its request, so a read finds only the end of the pipe.
pub async fn open(write: &WriteHalf) -> bool {
    match write.0.try_read(&mut [0_u8; 1]) {
        Ok(read) => read > 0,
        Err(error) => error.kind() == ErrorKind::WouldBlock,
    }
}
