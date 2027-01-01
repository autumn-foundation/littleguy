//! The log of a CI job. GitHub answers with a link to a storage host that
//! takes no credential, and San Mateo follows no redirect. So the daemon
//! reads that link itself, with no credential.

use std::time::Duration;

/// The most bytes of the end of a log that the daemon keeps.
const MAX_LOG_BYTES: usize = 64 * 1024;

/// The longest that one log takes.
const LOG_TIMEOUT: Duration = Duration::from_secs(60);

/// The end of the log at `link`, the signed address in the answer of GitHub.
///
/// # Errors
///
/// Returns why the log did not read. No reason shows the link, because its
/// query signs the read.
pub async fn read(link: &str) -> Result<Vec<u8>, String> {
    if !link.starts_with("https://") {
        return Err(String::from("its link is not an https address"));
    }
    tail_of(link).await
}

/// Reads `link` to its end, and keeps the last [`MAX_LOG_BYTES`].
async fn tail_of(link: &str) -> Result<Vec<u8>, String> {
    // Reqwest panics without a provider.
    littleguy_core::tls::install_default();
    let client = littleguy_core::tls::with_roots(|tls| {
        let builder = reqwest_13::Client::builder()
            .timeout(LOG_TIMEOUT)
            .redirect(reqwest_13::redirect::Policy::none());
        match tls {
            Some(config) => builder.tls_backend_preconfigured(config),
            None => builder,
        }
        .build()
    })?;
    let said = |e: reqwest_13::Error| e.without_url().to_string();
    let mut answer = client.get(link).send().await.map_err(said)?;
    if !answer.status().is_success() {
        return Err(format!("status {}", answer.status().as_u16()));
    }
    let mut kept: Vec<u8> = Vec::new();
    while let Some(part) = answer.chunk().await.map_err(said)? {
        kept.extend_from_slice(&part);
        // Cut in large steps, so each byte moves only a few times.
        if kept.len() > 4 * MAX_LOG_BYTES {
            kept.drain(..kept.len() - MAX_LOG_BYTES);
        }
    }
    kept.drain(..kept.len().saturating_sub(MAX_LOG_BYTES));
    Ok(kept)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Serves `answer` once and returns its address and the request head.
    async fn serve(answer: Vec<u8>) -> (String, tokio::task::JoinHandle<String>) {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let link = format!("http://{}/log?sig=s3cret", listener.local_addr().unwrap());
        let head = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                head.push(stream.read_u8().await.unwrap());
            }
            stream.write_all(&answer).await.unwrap();
            String::from_utf8(head).unwrap()
        });
        (link, head)
    }

    #[tokio::test]
    async fn a_log_keeps_its_end_and_sends_no_credential() {
        let size = 6 * MAX_LOG_BYTES;
        let mut answer =
            format!("HTTP/1.1 200 OK\r\nContent-Length: {size}\r\nConnection: close\r\n\r\n")
                .into_bytes();
        answer.extend(vec![b'a'; size - 3]);
        answer.extend(b"end");
        let (link, head) = serve(answer).await;
        let log = tail_of(&link).await.unwrap();
        assert_eq!(log.len(), MAX_LOG_BYTES);
        assert!(log.ends_with(b"aend"));
        let head = head.await.unwrap().to_lowercase();
        assert!(!head.contains("authorization"), "{head}");
    }

    #[tokio::test]
    async fn a_log_that_does_not_read_shows_no_link() {
        let gone = b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        let (link, _head) = serve(gone.to_vec()).await;
        assert_eq!(tail_of(&link).await.unwrap_err(), "status 404");
        let why = tail_of("http://127.0.0.1:1/log?sig=s3cret")
            .await
            .unwrap_err();
        assert!(!why.contains("s3cret"), "{why}");
        assert!(read("http://127.0.0.1:1/log").await.is_err());
    }
}
