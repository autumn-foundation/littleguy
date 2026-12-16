//! The hang-up of a caller of the socket (issue 317).
//!
//! A caller closes its write side after its request, and then reads the
//! stream. So the end of the read side does not show that the caller went.
//! A hang-up does: the caller closed its whole socket, or its process
//! ended.

use std::os::fd::{AsFd, OwnedFd};

use tokio::io::Interest;
use tokio::net::UnixStream;

/// Waits until the caller of `stream` hangs up. A caller that closes only
/// its write side still reads, so the wait continues.
///
/// The wait uses a copy of the socket, so it holds no borrow of `stream`.
/// The copy has its own readiness, so the wait takes no event from a write
/// on `stream`. When the watch cannot start, the wait never ends: the
/// stream then acts as before this watch.
pub fn hung_up(stream: &UnixStream) -> impl Future<Output = ()> + Send + 'static {
    let copy = stream.as_fd().try_clone_to_owned();
    async move {
        if let Err(error) = watch(copy).await {
            tracing::warn!(%error, "the socket cannot watch for a hang-up");
            std::future::pending::<()>().await;
        }
    }
}

/// Waits for the hang-up on `copy`, a copy of the socket.
async fn watch(copy: std::io::Result<OwnedFd>) -> std::io::Result<()> {
    let copy = UnixStream::from_std(std::os::unix::net::UnixStream::from(copy?))?;
    loop {
        // A hang-up closes the write side. A plain change of the room to
        // write is no hang-up, so the watch clears it and waits for the
        // next event.
        if copy.ready(Interest::WRITABLE).await?.is_write_closed() {
            return Ok(());
        }
        let _ = copy.try_io(Interest::WRITABLE, || {
            Err::<(), _>(std::io::ErrorKind::WouldBlock.into())
        });
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;

    /// A caller that closes its write side still reads: no hang-up. A
    /// write goes on while the watch waits. The hang-up comes when the
    /// caller closes the socket.
    #[tokio::test]
    async fn only_a_closed_socket_is_a_hang_up() {
        let (daemon, caller) = UnixStream::pair().unwrap();
        let (mut from_caller, mut to_caller) = daemon.into_split();
        let (mut read, mut write) = caller.into_split();
        write.shutdown().await.unwrap();
        let mut end = [0_u8; 1];
        assert_eq!(from_caller.read(&mut end).await.unwrap(), 0);
        let watch = hung_up(to_caller.as_ref());
        tokio::pin!(watch);
        for line in [b"one\n", b"two\n"] {
            tokio::select! {
                () = &mut watch => panic!("a half-closed caller hung up"),
                written = to_caller.write_all(line) => written.unwrap(),
            }
            let mut got = [0_u8; 4];
            read.read_exact(&mut got).await.unwrap();
            assert_eq!(&got, line);
        }
        assert!(
            tokio::time::timeout(Duration::from_millis(200), &mut watch)
                .await
                .is_err(),
            "a half-closed caller hung up"
        );
        drop((read, write));
        tokio::time::timeout(Duration::from_secs(5), watch)
            .await
            .expect("a closed caller hangs up");
    }

    /// A caller that is gone before the watch starts has hung up.
    #[tokio::test]
    async fn a_caller_that_went_before_the_watch_hung_up() {
        let (daemon, caller) = UnixStream::pair().unwrap();
        drop(caller);
        tokio::time::timeout(Duration::from_secs(5), hung_up(&daemon))
            .await
            .expect("a closed caller hangs up");
    }
}
