use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use super::*;
use crate::wire::Piece;

#[test]
fn the_token_goes_only_over_https_or_to_this_machine() {
    assert_eq!(
        endpoint("https://zerg.example/").unwrap(),
        "https://zerg.example/editor/v1/request"
    );
    assert_eq!(
        endpoint(" http://127.0.0.1:4000 ").unwrap(),
        "http://127.0.0.1:4000/editor/v1/request"
    );
    assert!(endpoint("http://localhost").is_ok());
    for wrong in [
        "http://zerg.example",
        "http://localhost.evil.example",
        "ftp://zerg.example",
        "zerg.example",
        "https://",
        "https:///x",
        "https://zerg.example/?a=b",
        "https://user@zerg.example",
    ] {
        assert!(endpoint(wrong).is_err(), "{wrong}");
    }
}

#[test]
fn a_token_must_be_an_editor_token() {
    assert_eq!(token(Some(String::from(" zed.a.b\n"))).unwrap(), "zed.a.b");
    assert!(token(None).is_err());
    assert!(token(Some(String::from("  "))).is_err());
    assert!(token(Some(String::from("zmcp.a.b"))).is_err());
}

#[test]
fn a_line_buffer_cuts_lines_across_chunks() {
    let mut buffer = LineBuffer::default();
    assert_eq!(buffer.push(b"{\"kind\":\"del"), Vec::<String>::new());
    assert_eq!(
        buffer.push(b"ta\"}\n\n{\"kind\":\"re"),
        [r#"{"kind":"delta"}"#]
    );
    assert_eq!(buffer.rest().as_deref(), Some(r#"{"kind":"re"#));
}

#[test]
fn a_refusal_reads_the_error_line_or_says_the_status() {
    assert_eq!(
        refused(
            401,
            r#"{"kind":"error","message":"the relay needs an editor token"}"#
        ),
        Response::Error {
            message: String::from("the relay needs an editor token")
        }
    );
    assert_eq!(
        refused(502, "Bad Gateway"),
        Response::Error {
            message: String::from("zerg answered 502: Bad Gateway")
        }
    );
}

/// One request that the fake zerg saw.
#[derive(Debug)]
struct Seen {
    head: String,
    body: String,
}

/// A fake zerg on a loopback port. It answers each request with `status`
/// and `body` in chunks, and gives back what it saw.
async fn fake_zerg(
    status: &'static str,
    chunks: Vec<&'static str>,
) -> (String, tokio::task::JoinHandle<Seen>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let served = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut read = Vec::new();
        let (head, body) = loop {
            let mut buf = [0_u8; 4096];
            let n = socket.read(&mut buf).await.unwrap();
            read.extend_from_slice(&buf[..n]);
            let text = String::from_utf8_lossy(&read).to_string();
            if let Some((head, body)) = text.split_once("\r\n\r\n") {
                let length: usize = head
                    .lines()
                    .find_map(|line| {
                        line.to_ascii_lowercase()
                            .strip_prefix("content-length: ")
                            .map(str::to_owned)
                    })
                    .and_then(|n| n.trim().parse().ok())
                    .unwrap_or(0);
                if body.len() >= length {
                    break (head.to_owned(), body.to_owned());
                }
            }
        };
        let answer = format!(
            "HTTP/1.1 {status}\r\ncontent-type: application/x-ndjson\r\ntransfer-encoding: chunked\r\nconnection: close\r\n\r\n"
        );
        socket.write_all(answer.as_bytes()).await.unwrap();
        for chunk in chunks {
            let framed = format!("{:x}\r\n{chunk}\r\n", chunk.len());
            socket.write_all(framed.as_bytes()).await.unwrap();
            socket.flush().await.unwrap();
        }
        socket.write_all(b"0\r\n\r\n").await.unwrap();
        Seen { head, body }
    });
    (url, served)
}

fn zerg_at(url: &str) -> Zerg {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    Zerg::new(url, Some(String::from("zed.mark.abc"))).unwrap()
}

fn chat() -> Request {
    Request::EditorChat {
        message_id: String::from("zed-1"),
        text: String::from("hi"),
        editor: None,
    }
}

#[tokio::test]
async fn a_stream_passes_each_line_until_the_answer() {
    let (url, served) = fake_zerg(
        "200 OK",
        vec![
            "{\"kind\":\"restart\"}\n{\"kind\":\"del",
            "ta\",\"text\":\"hel\"}\n",
            "{\"kind\":\"reply\",\"text\":\"hello\",\"usage\":null}\n",
        ],
    )
    .await;
    let zerg = zerg_at(&url);
    let mut lines = zerg.stream(chat()).await.unwrap();
    let mut got = Vec::new();
    while let Some(line) = lines.recv().await {
        got.push(line.unwrap());
    }
    assert_eq!(got.len(), 3, "{got:?}");
    assert!(matches!(&got[1], Line::Piece(Piece::Delta { text }) if text == "hel"));
    assert!(matches!(&got[2], Line::Response(Response::Reply { text, .. }) if text == "hello"));
    let seen = served.await.unwrap();
    assert!(
        seen.head.starts_with("POST /editor/v1/request "),
        "{}",
        seen.head
    );
    assert!(
        seen.head
            .to_ascii_lowercase()
            .contains("authorization: bearer zed.mark.abc"),
        "{}",
        seen.head
    );
    let body: serde_json::Value = serde_json::from_str(&seen.body).unwrap();
    assert_eq!(body["kind"], "editor_chat");
    assert_eq!(body["message_id"], "zed-1");
}

#[tokio::test]
async fn a_call_takes_the_response_line() {
    let (url, _served) = fake_zerg("200 OK", vec!["{\"kind\":\"answered\"}\n"]).await;
    let zerg = zerg_at(&url);
    let answer = zerg
        .call(Request::EditorAnswer {
            call: String::from("e-1"),
            answer: crate::wire::EditorAnswer::Missing,
        })
        .await
        .unwrap();
    assert_eq!(answer, Response::Answered);
}

#[tokio::test]
async fn a_refusal_of_zerg_is_an_error_answer() {
    let (url, _served) = fake_zerg(
        "401 Unauthorized",
        vec!["{\"kind\":\"error\",\"message\":\"the relay needs an editor token\"}"],
    )
    .await;
    let answer = zerg_at(&url).call(chat()).await.unwrap();
    assert_eq!(
        answer,
        Response::Error {
            message: String::from("the relay needs an editor token")
        }
    );
}

#[tokio::test]
async fn a_stream_cut_before_its_answer_is_closed() {
    let (url, _served) = fake_zerg("200 OK", vec!["{\"kind\":\"restart\"}\n"]).await;
    let answer = zerg_at(&url).call(chat()).await;
    assert_eq!(answer, Err(DaemonError::Closed));
}

#[tokio::test]
async fn no_zerg_is_unreachable() {
    // The socket holds its port and never listens, so the server of another
    // test cannot take the port.
    let silent = tokio::net::TcpSocket::new_v4().unwrap();
    silent.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let url = format!("http://{}", silent.local_addr().unwrap());
    let answer = zerg_at(&url).call(chat()).await;
    assert!(
        matches!(answer, Err(DaemonError::Unreachable(_))),
        "{answer:?}"
    );
}
