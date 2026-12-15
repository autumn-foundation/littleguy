//! The web tools work on a machine with no CA bundle (issue #378).
//!
//! The outer test runs the inner one in a child process whose
//! `SSL_CERT_FILE` and `SSL_CERT_DIR` point at nothing, so the platform
//! verifier finds no roots. A child process keeps the test free of
//! `std::env::set_var`.

use std::error::Error;
use std::net::{IpAddr, Ipv4Addr};
use std::process::Command;

use littleguy_tools::{FetchTool, SearchTool};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

/// The marker that tells the inner test it runs in the child.
const CHILD: &str = "LG_TEST_NO_SYSTEM_ROOTS";

#[test]
fn the_web_tools_work_on_a_machine_with_no_ca_bundle() -> TestResult {
    let output = Command::new(std::env::current_exe()?)
        .args(["--exact", "inner_web_tools_answer", "--ignored"])
        .args(["--nocapture", "--test-threads", "1"])
        .env(CHILD, "1")
        .env("SSL_CERT_FILE", "/nonexistent/lg-test/ca.pem")
        .env("SSL_CERT_DIR", "/nonexistent/lg-test/certs")
        .output()?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "the child failed\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(
        stdout.contains("1 passed"),
        "the inner test did not run\nstdout:\n{stdout}"
    );
    Ok(())
}

/// Answers each HTTP request with `body` and returns the address.
async fn serve(content_type: &'static str, body: &'static str) -> TestResult<String> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?.to_string();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut buffer = vec![0_u8; 64 * 1024];
            // One read holds the whole small request of the test.
            let _ = socket.read(&mut buffer).await;
            let reply = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(reply.as_bytes()).await;
        }
    });
    Ok(addr)
}

#[tokio::test]
#[ignore = "runs only in the child process of the test above"]
async fn inner_web_tools_answer() -> TestResult {
    if std::env::var_os(CHILD).is_none() {
        return Err(
            "run this test through the_web_tools_work_on_a_machine_with_no_ca_bundle".into(),
        );
    }
    let search = serve("application/json", r#"{"web":{"results":[]}}"#).await?;
    let tool = SearchTool::with_endpoint("key", format!("http://{search}/search"));
    tool.search("green tea", 1).await?;
    let page = serve("text/plain", "hello from the page").await?;
    let fetched = FetchTool::new(1_000)
        .allow(IpAddr::V4(Ipv4Addr::LOCALHOST))
        .fetch(&format!("http://{page}/"))
        .await?;
    assert!(
        fetched.to_string().contains("hello from the page"),
        "{fetched}"
    );
    Ok(())
}
