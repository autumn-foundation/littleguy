//! The private socket, on each system that `lg` runs on.

use std::path::Path;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};

use super::{Stream, accept, bind, caller, connect, may_be_starting, open, pair};

/// Reads one line from `stream`, writes it back, and closes.
async fn echo(stream: Stream) {
    let (read, mut write) = stream.into_split();
    let mut line = String::new();
    BufReader::new(read).read_line(&mut line).await.unwrap();
    write.write_all(line.as_bytes()).await.unwrap();
}

async fn ask(path: &Path, text: &str) -> String {
    let (read, mut write) = connect(path).await.unwrap().into_split();
    write.write_all(text.as_bytes()).await.unwrap();
    write.write_all(b"\n").await.unwrap();
    drop(write);
    let mut read = BufReader::new(read);
    let mut line = String::new();
    read.read_line(&mut line).await.unwrap();
    // The end of the stream follows the answer.
    assert_eq!(read.read_line(&mut String::new()).await.unwrap(), 0);
    line.trim_end().to_owned()
}

#[tokio::test]
async fn many_clients_each_get_their_own_answer() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("lg.sock");
    let listener = bind(&path).unwrap();
    let serve = tokio::spawn(async move {
        loop {
            if let Ok(stream) = accept(&listener).await {
                tokio::spawn(echo(stream));
            }
        }
    });
    let mut asks = tokio::task::JoinSet::new();
    for n in 0..40 {
        let path = path.clone();
        // Some answers are larger than the buffer of a pipe.
        let text = format!("{n}-").repeat(if n % 4 == 0 { 100_000 } else { 1 });
        asks.spawn(async move { ask(&path, &text).await == text });
    }
    assert!(asks.join_all().await.into_iter().all(|same| same));
    serve.abort();
}

#[tokio::test]
async fn a_caller_is_the_owner() {
    let (stream, _client) = pair().await;
    assert_eq!(caller(&stream).unwrap().uid, crate::system::uid());
}

#[tokio::test]
async fn a_missing_daemon_may_be_starting() {
    let dir = tempfile::tempdir().unwrap();
    let error = connect(&dir.path().join("none.sock")).await.unwrap_err();
    assert!(may_be_starting(&error), "{error}");
}

/// A client that waits for its answer is there. One that left is gone.
#[tokio::test]
async fn a_hang_up_shows() {
    let (server, client) = pair().await;
    let (mut client_read, mut client_write) = client.into_split();
    let (read, mut write) = server.into_split();
    client_write.write_all(b"hello\n").await.unwrap();
    drop(client_write);
    let mut read = BufReader::new(read);
    read.read_line(&mut String::new()).await.unwrap();
    assert!(open(&write).await);
    // A piece of an answer does not count as a hang-up.
    write.write_all(b"piece\n").await.unwrap();
    let mut piece = [0_u8; 6];
    tokio::io::AsyncReadExt::read_exact(&mut client_read, &mut piece)
        .await
        .unwrap();
    assert!(open(&write).await);
    drop(client_read);
    tokio::time::timeout(Duration::from_secs(10), async {
        while open(&write).await {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}

/// Two databases have two sockets. One path has one, however it is written.
#[cfg(windows)]
#[test]
fn a_pipe_name_follows_its_path() {
    let name = |path: &str| super::imp::pipe_name(Path::new(path));
    assert_eq!(name(r"C:\A\lg.sock"), name("c:/a/LG.sock"));
    assert_ne!(name(r"C:\a\lg.sock"), name(r"C:\b\lg.sock"));
    assert!(name(r"C:\a\lg.sock").len() < 256);
}
