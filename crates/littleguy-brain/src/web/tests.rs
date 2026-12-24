//! The server, from its routes to the files on disk.

use autumn_web::test::{TestApp, TestClient};
use serde_json::{Value, json};

use super::*;
use crate::builder::tests::{built, open, served};

const TOKEN: &str = "0123456789abcdef0123456789abcdef";

fn client(brain: Brain) -> TestClient {
    TestApp::new()
        .config(settings("127.0.0.1:0".parse().unwrap()))
        .routes(routes())
        .layer(guarded(Token::new(TOKEN).unwrap()))
        .state_initializer(move |state| state.insert_extension(brain))
        .build()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_build_then_a_query_over_http() {
    let dir = tempfile::tempdir().unwrap();
    let brain = open(dir.path());
    let client = client(brain.clone());
    let request = json!({
        "sources": [
            served("scout-1", &["mark | likes | tea (2026-12-20)"]).await,
            served("scribe-2", &["Mark | likes | tea"]).await,
        ],
        "keep": ["scout-1", "scribe-2"],
    });
    let started = client
        .post("/build")
        .header(TOKEN_HEADER, TOKEN)
        .json(&request)
        .send()
        .await;
    started.assert_status(202);
    built(&brain).await;
    let status = client
        .get("/status")
        .header(TOKEN_HEADER, TOKEN)
        .send()
        .await;
    status.assert_status(200);
    let status: Value = status.json();
    assert_eq!(status["building"], false);
    assert_eq!(status["agents"]["scout-1"]["facts"], 1);

    let ask = async |evicted: Value| -> Value {
        let answer = client
            .post("/query")
            .header(TOKEN_HEADER, TOKEN)
            .json(&json!({
                "agents": ["scout-1", "scribe-2"],
                "evicted": evicted,
                "view": "shared",
            }))
            .send()
            .await;
        answer.assert_status(200);
        answer.json()
    };
    let page = ask(json!([])).await;
    assert_eq!(page["total"], 1);
    let digest = page["groups"][0]["facts"][0]["digest"].clone();
    assert_eq!(ask(json!([digest])).await["total"], 0);
}

#[tokio::test]
async fn each_route_but_the_probe_needs_the_token() {
    let dir = tempfile::tempdir().unwrap();
    let client = client(open(dir.path()));
    client.get("/health").send().await.assert_status(200);
    for path in ["/status", "/actuator/metrics", "/nothing"] {
        client.get(path).send().await.assert_status(401);
        client
            .get(path)
            .header(TOKEN_HEADER, "0123456789abcdef0123456789abcdeX")
            .send()
            .await
            .assert_status(401);
    }
    for path in ["/build", "/query"] {
        client.post(path).send().await.assert_status(401);
    }
}

#[tokio::test]
async fn a_query_that_names_no_evictions_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let client = client(open(dir.path()));
    let answer = client
        .post("/query")
        .header(TOKEN_HEADER, TOKEN)
        .json(&json!({"agents": ["a"], "view": "shared"}))
        .send()
        .await;
    answer.assert_status(422);
}

#[test]
fn a_short_token_is_no_token_and_debug_hides_it() {
    assert!(Token::new("short").is_none());
    let token = Token::new(TOKEN).unwrap();
    assert!(token.opens(TOKEN.as_bytes()));
    assert!(!token.opens(b""));
    assert_eq!(format!("{token:?}"), "Token");
}

#[tokio::test]
async fn the_app_of_the_binary_builds() {
    let dir = tempfile::tempdir().unwrap();
    let bind = "0.0.0.0:8080".parse().unwrap();
    let _app = app(open(dir.path()), Token::new(TOKEN).unwrap(), bind);
    let settings = settings(bind);
    assert_eq!(settings.server.port, 8080);
    assert!(!settings.security.csrf.enabled);
}
