//! The relay hooks of zerg (ADR `chat-through-zerg`), against a real
//! daemon and the fake relay.

use autumn_web::test::TestResponse;
use littleguy_channels::RelayApi;
use littleguy_channels::testing::relay::{FakeRelay, RELAY_TOKEN};
use littleguy_core::{ChatRelayConfig, SenderId};
use serde_json::{Value, json};

use super::*;

const MESSAGE: &str = "/hooks/relay/message";
const PRESS: &str = "/hooks/relay/press";

/// The links and the relay hooks of a rig whose config has
/// `[chat_relay]`. Any other rig keeps `links` and gets no relay hooks.
pub(super) fn relay_links(
    config: &Config,
    daemon: &Daemon,
    handle: &Handle,
    links: Links,
) -> (Links, Option<RelayHook>) {
    let Some(relay) = &config.chat_relay else {
        return (links, None);
    };
    let links = links.with_relay(RelayApi::new(relay.url.clone(), RELAY_TOKEN));
    let hook = RelayHook::new(config.owner.as_str(), daemon.relay_inbox(handle));
    (links, Some(hook))
}

/// A config with the owner hook and `[chat_relay]` at `url`. The Slack
/// user `U1` may talk.
fn relayed(url: &str) -> Config {
    let mut config = config(false);
    config.hooks = Some(HooksConfig {
        bind: "0.0.0.0:0".parse().unwrap(),
        owner_token_env: Some(String::from("O")),
        ..HooksConfig::default()
    });
    config.chat_relay = Some(ChatRelayConfig {
        url: url.to_owned(),
        bearer_env: String::from("R"),
    });
    config.slack.allowed = vec![SenderId::new("slack:U1").unwrap()];
    config
}

async fn relay_rig() -> (Rig, FakeRelay) {
    let fake = FakeRelay::start().await.unwrap();
    let rig = rig(&relayed(&fake.url)).await;
    (rig, fake)
}

/// Posts `body` to `path` with `token` as zerg does: in the hook header.
async fn post(rig: &Rig, path: &str, token: &str, body: &Value) -> TestResponse {
    rig.client
        .post(path)
        .header("Content-Type", "application/json")
        .header("X-Lg-Hook-Token", token)
        .body(body.to_string())
        .send()
        .await
}

fn message(owner: &str, service: &str, id: &str, author: &str, text: &str) -> Value {
    json!({
        "owner": owner,
        "service": service,
        "message": {"id": id, "channel_id": "C7/1700.1", "author_id": author, "content": text},
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn a_relayed_message_runs_and_its_reply_goes_back_through_the_relay() {
    let (rig, fake) = relay_rig().await;
    let answer = post(
        &rig,
        MESSAGE,
        OWNER_TOKEN,
        &message("mark", "slack", "1700.2", "U1", "hi"),
    )
    .await;
    answer.assert_status(200);
    // The hook answers after the reply went out, so it is there now.
    let sent = fake.sent();
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0].service, "slack");
    assert_eq!(sent[0].channel, "C7/1700.1");
    assert_eq!(sent[0].text, "littleguy (offline): you said 'hi'");
    // A retry from zerg with the same id runs nothing new.
    post(
        &rig,
        MESSAGE,
        OWNER_TOKEN,
        &message("mark", "slack", "1700.2", "U1", "hi"),
    )
    .await
    .assert_status(200);
    assert_eq!(fake.sent().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reply_that_did_not_go_out_fails_the_hook_and_a_retry_sends_it() {
    let (rig, fake) = relay_rig().await;
    let hi = message("mark", "slack", "1700.3", "U1", "hi");
    fake.set_down(true);
    let failed = post(&rig, MESSAGE, OWNER_TOKEN, &hi).await;
    failed.assert_status(503);
    assert!(
        failed.text().contains("did not go out"),
        "{}",
        failed.text()
    );
    assert_eq!(fake.sent().len(), 0);
    // zerg tries again. The op ran once, so the retry sends its answer.
    fake.set_down(false);
    post(&rig, MESSAGE, OWNER_TOKEN, &hi)
        .await
        .assert_status(200);
    let sent = fake.sent();
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0].text, "littleguy (offline): you said 'hi'");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stranger_gets_the_pairing_answer_as_on_a_native_bot() {
    let (rig, fake) = relay_rig().await;
    post(
        &rig,
        MESSAGE,
        OWNER_TOKEN,
        &message("mark", "discord", "42", "999", "let me in"),
    )
    .await
    .assert_status(200);
    let sent = fake.sent();
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0].service, "discord");
    assert!(sent[0].text.contains("lg pair"), "{}", sent[0].text);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_relay_hooks_take_the_owner_token_owner_and_service() {
    let (rig, fake) = relay_rig().await;
    let hi = message("mark", "slack", "1.1", "U1", "hi");
    post(&rig, MESSAGE, TOKEN, &hi).await.assert_status(401);
    post(&rig, MESSAGE, "wrong", &hi).await.assert_status(401);
    post(
        &rig,
        MESSAGE,
        OWNER_TOKEN,
        &message("ana", "slack", "1.1", "U1", "hi"),
    )
    .await
    .assert_status(404);
    post(
        &rig,
        MESSAGE,
        OWNER_TOKEN,
        &message("mark", "irc", "1.1", "U1", "hi"),
    )
    .await
    .assert_status(400);
    post(
        &rig,
        MESSAGE,
        OWNER_TOKEN,
        &message("mark", "slack", "", "U1", "hi"),
    )
    .await
    .assert_status(400);
    post(&rig, MESSAGE, OWNER_TOKEN, &json!({"owner": "mark"}))
        .await
        .assert_status(400);
    assert_eq!(fake.sent().len(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_relayed_press_answers_what_zerg_shows() {
    let (rig, _fake) = relay_rig().await;
    let press = |custom_id: &str| {
        json!({
            "owner": "mark",
            "service": "slack",
            "user_id": "U1",
            "custom_id": custom_id,
            "channel_id": "D1",
        })
    };
    let answer = post(&rig, PRESS, OWNER_TOKEN, &press("nothing")).await;
    answer.assert_status(200);
    let body: Value = answer.json();
    assert_eq!(body, json!({"private": "This button is not one of mine."}));
    let answer = post(
        &rig,
        PRESS,
        OWNER_TOKEN,
        &press(&format!("{}:approve:1", crate::approvals::BUTTON_PREFIX)),
    )
    .await;
    answer.assert_status(200);
    let body: Value = answer.json();
    // U1 may talk, but is not the approver.
    assert_eq!(
        body,
        json!({"private": "Only the approver can decide this request."})
    );
    post(
        &rig,
        PRESS,
        TOKEN,
        &press(&format!("{}:approve:1", crate::approvals::BUTTON_PREFIX)),
    )
    .await
    .assert_status(401);
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_relay_the_relay_hooks_do_not_serve() {
    let mut config = config(false);
    config.hooks = Some(HooksConfig {
        bind: "0.0.0.0:0".parse().unwrap(),
        owner_token_env: Some(String::from("O")),
        ..HooksConfig::default()
    });
    let rig = rig(&config).await;
    post(
        &rig,
        MESSAGE,
        OWNER_TOKEN,
        &message("mark", "slack", "1.1", "U1", "hi"),
    )
    .await
    .assert_status(404);
}

/// Posts the raw `body` to `path`, with `token` in the hook header if
/// there is one.
async fn post_raw(rig: &Rig, path: &str, token: Option<&str>, body: &str) -> TestResponse {
    let mut request = rig
        .client
        .post(path)
        .header("Content-Type", "application/json");
    if let Some(token) = token {
        request = request.header("X-Lg-Hook-Token", token);
    }
    request.body(body.to_owned()).send().await
}

/// Bodies that are not a relayed call.
const BAD_BODIES: [&str; 3] = ["{}", "invalid-json", r#"{"owner":"mark"}"#];

#[tokio::test(flavor = "multi_thread")]
async fn a_relay_hook_checks_the_token_before_it_reads_the_body() {
    // Issue 389.
    let (rig, fake) = relay_rig().await;
    for path in [MESSAGE, PRESS] {
        for body in BAD_BODIES {
            for token in [None, Some("wrong"), Some(TOKEN)] {
                let answer = post_raw(&rig, path, token, body).await;
                answer.assert_status(401);
                assert!(
                    !answer.text().contains("not a relayed"),
                    "{path} {body}: {}",
                    answer.text()
                );
            }
            // With the token, a bad body still answers 400.
            post_raw(&rig, path, Some(OWNER_TOKEN), body)
                .await
                .assert_status(400);
        }
    }
    assert_eq!(fake.sent().len(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_relay_hook_that_does_not_serve_does_not_read_the_body() {
    // Hooks but no owner hook: 404 for each body, with or without a token.
    let mut no_owner_hook = config(false);
    no_owner_hook.hooks = Some(HooksConfig {
        bind: "0.0.0.0:0".parse().unwrap(),
        ..HooksConfig::default()
    });
    let bare = rig(&no_owner_hook).await;
    for path in [MESSAGE, PRESS] {
        for body in BAD_BODIES {
            post_raw(&bare, path, None, body).await.assert_status(404);
            post_raw(&bare, path, Some(OWNER_TOKEN), body)
                .await
                .assert_status(404);
        }
    }
    // An owner hook but no relay: 401 without the token, 404 with it.
    let mut config = config(false);
    config.hooks = Some(HooksConfig {
        bind: "0.0.0.0:0".parse().unwrap(),
        owner_token_env: Some(String::from("O")),
        ..HooksConfig::default()
    });
    let hooked = rig(&config).await;
    for path in [MESSAGE, PRESS] {
        for body in BAD_BODIES {
            post_raw(&hooked, path, None, body).await.assert_status(401);
            post_raw(&hooked, path, Some(OWNER_TOKEN), body)
                .await
                .assert_status(404);
        }
    }
}
