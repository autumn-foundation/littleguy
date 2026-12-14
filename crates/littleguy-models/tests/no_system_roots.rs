//! A machine with no CA bundle still starts each remote model (issue #378).
//!
//! Many task images ship without `ca-certificates`. The platform verifier
//! then finds no roots, and the model clients used to panic at start. The
//! outer test runs the inner one in a child process whose `SSL_CERT_FILE`
//! and `SSL_CERT_DIR` point at nothing, so the verifier finds no roots.
//! A child process keeps the test free of `std::env::set_var`.

use std::error::Error;
use std::process::Command;

use autumn_harvest_agent::{AgentModel, ChatMessage, ChatRequest, ChatRole, ContentPart};
use littleguy_models::{ClaudeModel, JevGate, OpenAiEmbedder, OpenAiModel, Provider};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

/// The marker that tells the inner test it runs in the child.
const CHILD: &str = "LG_TEST_NO_SYSTEM_ROOTS";

#[test]
fn each_remote_model_starts_on_a_machine_with_no_ca_bundle() -> TestResult {
    let output = Command::new(std::env::current_exe()?)
        .args(["--exact", "inner_models_start_and_answer", "--ignored"])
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

/// Answers one HTTP request with `body` as JSON and returns the base URL.
async fn serve_once(body: &'static str) -> TestResult<String> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}/v1", listener.local_addr()?);
    tokio::spawn(async move {
        let Ok((mut socket, _)) = listener.accept().await else {
            return;
        };
        let mut buffer = vec![0_u8; 64 * 1024];
        // One read holds the whole small request of the test.
        let _ = socket.read(&mut buffer).await;
        let reply = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = socket.write_all(reply.as_bytes()).await;
    });
    Ok(base)
}

#[tokio::test]
#[ignore = "runs only in the child process of the test above"]
async fn inner_models_start_and_answer() -> TestResult {
    if std::env::var_os(CHILD).is_none() {
        return Err(
            "run this test through each_remote_model_starts_on_a_machine_with_no_ca_bundle".into(),
        );
    }
    // Each constructor builds its HTTP clients. None may panic.
    let _claude = ClaudeModel::new("sk-ant-test");
    let _gate = JevGate::new("http://127.0.0.1:9/v1", "gate", "key");
    let _embedder = OpenAiEmbedder::new("http://127.0.0.1:9/v1", "embed", 8, None);
    let base = serve_once(
        r#"{"choices":[{"finish_reason":"stop","message":{"role":"assistant","content":"hello"}}],"usage":{"prompt_tokens":1,"completion_tokens":1}}"#,
    )
    .await?;
    let model = OpenAiModel::new(Provider::OpenAi, "sk-test", "gpt-test").base_url(base);
    let request = ChatRequest {
        messages: vec![ChatMessage::text(ChatRole::User, "hi")],
        tools: Vec::new(),
        max_tokens: None,
        temperature: None,
        draw: None,
    };
    let reply = model.chat(&request).await?;
    assert_eq!(reply.content, vec![ContentPart::Text("hello".into())]);
    Ok(())
}
