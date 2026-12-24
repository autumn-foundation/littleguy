//! The download, against a small HTTP server on a loopback port.

use tokio::io::AsyncReadExt as _;
use tokio::net::TcpListener;

use super::*;

/// Serves `body` with `status` for each request, and answers its URL.
pub async fn serve(status: &'static str, body: Vec<u8>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut buf = vec![0_u8; 8192];
            let _ = stream.read(&mut buf).await;
            let head = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nLocation: /other\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes()).await;
            let _ = stream.write_all(&body).await;
        }
    });
    format!("http://127.0.0.1:{port}/snapshot.backup?X-Amz-Signature=hush")
}

/// The source of `body` at `url`.
pub fn source(agent: &str, url: String, body: &[u8]) -> Source {
    Source {
        agent: AgentKey::try_from(agent.to_owned()).unwrap(),
        url,
        sha256: hex(&Sha256::digest(body)),
        len: body.len() as u64,
        shipped_ms: 5,
    }
}

/// The TLS provider that `lg-brain` installs at its start.
pub fn tls() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
}

#[tokio::test]
async fn a_backup_arrives_whole() {
    tls();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("b");
    let url = serve("200 OK", b"memory".to_vec()).await;
    let http = client().unwrap();
    fetch(&http, &source("a", url, b"memory"), &path)
        .await
        .unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"memory");
}

#[tokio::test]
async fn a_wrong_file_or_answer_is_refused_and_no_error_shows_the_link() {
    tls();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("b");
    let http = client().unwrap();
    let mut errors = Vec::new();
    for (status, served) in [
        ("200 OK", b"MEMORY".to_vec()),
        ("200 OK", b"mem".to_vec()),
        ("200 OK", b"memory and more".to_vec()),
        ("403 Forbidden", b"no".to_vec()),
        ("302 Found", Vec::new()),
    ] {
        let url = serve(status, served).await;
        let error = fetch(&http, &source("a", url, b"memory"), &path)
            .await
            .unwrap_err();
        errors.push(error.to_string());
    }
    assert_eq!(errors[3], "the store answered 403 for the backup");
    assert_eq!(errors[4], "the store answered 302 for the backup");
    let gone = source(
        "a",
        String::from("http://127.0.0.1:1/x?X-Amz-Signature=hush"),
        b"memory",
    );
    errors.push(fetch(&http, &gone, &path).await.unwrap_err().to_string());
    errors.push(format!("{gone:?}"));
    for error in &errors {
        assert!(!error.contains("hush"), "{error}");
    }
}

#[tokio::test]
async fn a_plain_link_or_a_huge_backup_is_not_read() {
    tls();
    let http = client().unwrap();
    let path = std::env::temp_dir().join("never-written");
    // This check only parses the link, so no client sees a plain one.
    assert!(!allowed("http://169.254.169.254/x"));
    for url in ["file:///etc/passwd", "x"] {
        let error = fetch(&http, &source("a", url.to_owned(), b"m"), &path)
            .await
            .unwrap_err();
        assert!(matches!(error, FetchError::Link), "{url}");
    }
    let mut huge = source("a", String::from("https://example.com/x"), b"m");
    huge.len = MAX_BACKUP_BYTES + 1;
    assert!(matches!(
        fetch(&http, &huge, &path).await.unwrap_err(),
        FetchError::TooLarge(_)
    ));
}
