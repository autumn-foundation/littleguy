//! Tests of the pages, against a real daemon on the offline model.

use std::sync::Arc;

use autumn_web::test::{TestApp, TestClient};
use littleguy_core::{Config, HooksConfig, OwnerName, UiConfig};
use littleguy_models::OfflineModel;
use tokio::sync::Notify;

use super::*;
use crate::daemon::{self, Daemon, Links};
use crate::protocol::{Request, Response};

const UID: u32 = 1000;

/// A hook token for the tests.
const TOKEN: &str = "0123456789abcdef0123456789abcdef";

/// An owner hook token for the tests, apart from the tick token.
const OWNER_TOKEN: &str = "fedcba9876543210fedcba9876543210";

/// A daemon that runs its job loop until the test ends, and the pages over
/// it.
struct Rig {
    client: TestClient,
    handle: Handle,
    logins: Logins,
    stop: Arc<Notify>,
    /// The handoff marker of the rig, beside its database.
    marker: std::path::PathBuf,
    /// How often the handoff hook stopped the rig.
    handoffs: Arc<std::sync::atomic::AtomicUsize>,
    _dir: tempfile::TempDir,
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.stop.notify_one();
    }
}

/// The text of a reply, or nothing for any other response. A check prints
/// only this text, never the whole response: some responses carry a
/// secret, such as the token of a link.
fn reply_text(response: &Response) -> &str {
    match response {
        Response::Reply { text, .. } => text,
        _ => "",
    }
}

fn config(refine: bool) -> Config {
    let mut config = Config::for_owner(OwnerName::new("mark").unwrap());
    if refine {
        config.refine = Some(littleguy_core::RefineConfig::default());
    }
    config
}

async fn rig(config: &Config) -> Rig {
    rig_with(config, None).await
}

/// A rig whose Slack runs over the Events API against the fake Slack at
/// `slack`, when there is one.
async fn rig_with(config: &Config, slack: Option<&str>) -> Rig {
    rig_on(config, slack, Arc::new(OfflineModel::new())).await
}

/// A rig whose assistant runs on `model`.
async fn rig_on(
    config: &Config,
    slack: Option<&str>,
    model: Arc<dyn autumn_harvest_agent::AgentModel>,
) -> Rig {
    let extras = daemon::Extras {
        slack: slack.is_some(),
        ..daemon::Extras::default()
    };
    rig_extras(config, slack, model, extras).await
}

/// A rig whose daemon opens with `extras`.
async fn rig_extras(
    config: &Config,
    slack: Option<&str>,
    model: Arc<dyn autumn_harvest_agent::AgentModel>,
    extras: daemon::Extras,
) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lg.db");
    let plan = Plan::of(config);
    let logins = Logins::new(base_url(plan.bind));
    // A relayed config runs both chat services, as `lg serve` does.
    let relayed = config.chat_relay.is_some();
    let extras = daemon::Extras {
        slack: extras.slack || relayed,
        ..extras
    };
    let daemon = Daemon::open_with(&db, config, model, UID, relayed, extras)
        .unwrap()
        .with_logins(logins.clone());
    #[cfg(feature = "skills")]
    let daemon = daemon.with_skills_dir(dir.path().join("skills"));
    let listener = daemon::bind(&dir.path().join("lg.sock")).await.unwrap();
    let (handle, jobs) = daemon::jobs(UID);
    // As `lg serve` does, so a chat streams.
    let handle = handle.with_live(daemon.live()).with_reads(daemon.reads());
    #[cfg(feature = "slack")]
    let (links, slack) = slack_links(&daemon, &handle, slack);
    #[cfg(not(feature = "slack"))]
    let links = {
        assert!(slack.is_none(), "this build has no Slack");
        Links::default()
    };
    #[cfg(feature = "chat-relay")]
    let (links, relay) = relay_tests::relay_links(config, &daemon, &handle, links);
    let stop = Arc::new(Notify::new());
    let stopped = Arc::clone(&stop);
    tokio::spawn(async move {
        let until = async move { stopped.notified().await };
        daemon::run(daemon, listener, links, None, jobs, until).await
    });
    let hooks = plan
        .hooks
        .then(|| HookToken::new("T", Some(TOKEN.to_owned())).unwrap());
    let owner_hook = config
        .hooks
        .as_ref()
        .and_then(|hooks| hooks.owner_token_env.as_ref())
        .map(|_| HookToken::new("O", Some(OWNER_TOKEN.to_owned())).unwrap());
    let marker = dir.path().join("lg.db.handed-off");
    let handoffs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    // A rig with an owner hook can hand off. The stop only counts, so the
    // test process lives on.
    let handoff = owner_hook.as_ref().map(|_| {
        let counted = Arc::clone(&handoffs);
        hooks::Handoff {
            marker: marker.clone(),
            stop: Arc::new(move || {
                counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }),
        }
    });
    let web = Web {
        owner: Owner::new(config.owner.as_str(), handle.clone(), logins.clone()),
        hooks,
        owner_hook,
        handoff,
        #[cfg(feature = "slack")]
        slack,
        #[cfg(feature = "chat-relay")]
        relay,
    };
    let mut app = TestApp::new()
        .config(settings(&plan))
        .routes(routes(&plan))
        .layer(edge(&plan));
    if plan.pages {
        app = app.plugin(pages::Assets);
    }
    let client = app
        .state_initializer(move |state| state.insert_extension(web))
        .build();
    Rig {
        client,
        handle,
        logins,
        stop,
        marker,
        handoffs,
        _dir: dir,
    }
}

/// The links and the Slack hooks of a rig with the fake Slack at `base`.
#[cfg(feature = "slack")]
fn slack_links(daemon: &Daemon, handle: &Handle, base: Option<&str>) -> (Links, Option<SlackHook>) {
    let Some(base) = base else {
        return (Links::default(), None);
    };
    let api = littleguy_channels::SlackApi::web_only(base, slack_tests::BOT_TOKEN);
    let secret = littleguy_channels::SigningSecret::new(slack_tests::SECRET).unwrap();
    let hook = SlackHook::new(&secret, daemon.slack_inbox(api.clone(), handle));
    let links = Links {
        #[cfg(feature = "discord")]
        discord: None,
        slack: Some(daemon::SlackLink::Events { api, secret }),
        #[cfg(feature = "chat-relay")]
        relay: None,
    };
    (links, Some(hook))
}

/// Signs the client in with a fresh link, and returns the CSRF token of
/// the home page.
async fn sign_in(rig: &Rig) -> String {
    let link = rig.logins.link();
    let path = &link[link.find("/login").unwrap()..];
    rig.client.get(path).send().await.assert_status(303);
    let home = rig.client.get("/").send().await;
    home.assert_status(200);
    let tokens = home.selector_attr("input[name=_csrf]", "value");
    tokens.into_iter().flatten().next().unwrap()
}

/// The events of a markstream stream body, as `(name, data)`.
fn events(body: &str) -> Vec<(String, String)> {
    body.split("\n\n")
        .filter_map(|block| {
            let mut name = None;
            let mut data = None;
            for line in block.lines() {
                if let Some(value) = line.strip_prefix("event: ") {
                    name = Some(value.to_owned());
                } else if let Some(value) = line.strip_prefix("data: ") {
                    data = Some(value.to_owned());
                }
            }
            Some((name?, data?))
        })
        .collect()
}

/// The stream URL in the reply of a chat.
fn stream_src(reply: &autumn_web::test::TestResponse) -> String {
    let sources = reply.selector_attr("[data-lg-stream]", "data-lg-stream");
    sources.into_iter().flatten().next().unwrap()
}

/// Sends `text` as the owner, and reads its answer stream to the end.
async fn chat(rig: &Rig, token: &str, text: &str) -> Vec<(String, String)> {
    let reply = rig
        .client
        .post("/chat")
        .header("X-CSRF-Token", token)
        .form(&format!("text={text}"))
        .send()
        .await;
    reply.assert_status(200);
    let stream = rig.client.get(&stream_src(&reply)).send().await;
    stream.assert_status(200);
    stream.assert_header_contains("content-type", "text/event-stream");
    events(&stream.text())
}

/// The text that the events leave in the answer, as markstream applies them.
fn shown(events: &[(String, String)]) -> String {
    let mut text = String::new();
    for (name, data) in events {
        match name.as_str() {
            "chunk" => text.push_str(&serde_json::from_str::<String>(data).unwrap()),
            "replace" => text = serde_json::from_str(data).unwrap(),
            _ => {}
        }
    }
    text
}

#[tokio::test(flavor = "multi_thread")]
async fn an_answer_streams_as_the_model_writes_then_settles() {
    let rig = rig(&config(false)).await;
    let token = sign_in(&rig).await;
    let events = chat(&rig, &token, "hi").await;
    let names: Vec<&str> = events.iter().map(|(name, _)| name.as_str()).collect();
    let answer = "littleguy (offline): you said 'hi'";
    // A model call starts, its text comes, then the answer takes its place.
    assert_eq!(names.first(), Some(&"replace"));
    assert!(names.contains(&"chunk"), "{names:?}");
    assert_eq!(names[names.len() - 2..], ["replace", "done"]);
    let live: Vec<_> = events[..events.len() - 2].to_vec();
    assert_eq!(shown(&live), answer);
    assert_eq!(shown(&events), answer);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_answer_streams_once_and_only_to_the_owner() {
    let rig = rig(&config(false)).await;
    let token = sign_in(&rig).await;
    let reply = rig
        .client
        .post("/chat")
        .header("X-CSRF-Token", &token)
        .form("text=hi")
        .send()
        .await;
    let src = stream_src(&reply);
    assert_eq!(
        shown(&events(&rig.client.get(&src).send().await.text())),
        "littleguy (offline): you said 'hi'"
    );
    let again = rig.client.get(&src).send().await;
    again.assert_status(200);
    assert_eq!(
        events(&again.text()),
        [(String::from("error"), String::from("null"))]
    );
    rig.client
        .get("/chat/stream/unknown")
        .send()
        .await
        .assert_body_contains("event: error");
    rig.client.log_out();
    let stranger = rig.client.get("/").send().await;
    stranger.assert_status(401);
    rig.client.get(&src).send().await.assert_status(401);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_browser_without_a_session_sees_how_to_sign_in() {
    let rig = rig(&config(false)).await;
    rig.client.get("/llms.txt").send().await.assert_status(404);
    let home = rig.client.get("/").send().await;
    home.assert_status(401);
    home.assert_body_contains("lg ui");
    rig.client.get("/approvals").send().await.assert_status(401);
    rig.client.get("/refine/1").send().await.assert_status(401);
}

/// A send that fails shows why next to the box (Wayfinder, 2026-12-14).
/// htmx 2 swaps no 4xx or 5xx answer, so the refusal of `/chat` reaches
/// no one unless the chat script puts it somewhere. The page holds an
/// empty alert by the box for it, and the refusal says how to recover.
#[tokio::test(flavor = "multi_thread")]
async fn a_send_that_fails_has_a_place_by_the_box_that_says_why() {
    let rig = rig(&config(false)).await;
    sign_in(&rig).await;
    let home = rig.client.get("/").send().await;
    home.assert_selector_count(".composer-wrap p#send-error.error[role=alert]", 1);
    assert_eq!(home.selector_text("#send-error"), [String::new()]);
    rig.client.log_out();
    let refused = rig
        .client
        .post("/chat")
        .header("HX-Request", "true")
        .form("text=hi")
        .send()
        .await;
    // The CSRF check comes first and answers 403. With a token, the
    // missing session answers 401 with the way back in.
    refused.assert_status(403);
    let token = sign_in(&rig).await;
    rig.client.log_out();
    let refused = rig
        .client
        .post("/chat")
        .header("HX-Request", "true")
        .header("X-CSRF-Token", &token)
        .form("text=hi")
        .send()
        .await;
    refused.assert_status(401);
    refused.assert_selector("p.error");
    refused.assert_body_contains("lg ui");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sign_in_link_works_once() {
    let rig = rig(&config(false)).await;
    rig.client
        .get("/login?token=nothing")
        .send()
        .await
        .assert_status(403);
    let link = rig.logins.link();
    let path = link.trim_start_matches(&base_url(UiConfig::default().bind));
    let first = rig.client.get(path).send().await;
    first.assert_status(303);
    first.assert_header("location", "/");
    rig.client.get(path).send().await.assert_status(403);
    let home = rig.client.get("/").send().await;
    home.assert_status(200);
    home.assert_selector_count("form#composer", 1);
    let manage = rig.client.get("/manage").send().await;
    manage.assert_status(200);
    for section in ["Approvals", "Who can talk to it", "Refine", "Connections"] {
        manage.assert_body_contains(section);
    }
    assert_eq!(
        home.selector_count("script[src='/static/js/htmx.min.js']"),
        1
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_action_needs_the_csrf_token() {
    let rig = rig(&config(false)).await;
    let token = sign_in(&rig).await;
    rig.client
        .post("/chat")
        .form("text=hello")
        .send()
        .await
        .assert_status(403);
    let answer = rig
        .client
        .post("/chat")
        .header("X-CSRF-Token", &token)
        .form("text=hello")
        .send()
        .await;
    answer.assert_status(200);
    let stream = rig.client.get(&stream_src(&answer)).send().await;
    assert!(shown(&events(&stream.text())).contains("you said 'hello'"));
}

#[tokio::test(flavor = "multi_thread")]
async fn sign_out_ends_the_session() {
    let rig = rig(&config(false)).await;
    let token = sign_in(&rig).await;
    rig.client
        .post("/logout")
        .form(&format!("_csrf={token}"))
        .send()
        .await
        .assert_status(303);
    rig.client.get("/").send().await.assert_status(401);
}

#[cfg(feature = "refine")]
#[tokio::test(flavor = "multi_thread")]
async fn the_refine_section_activates_a_version() {
    let rig = rig(&config(true)).await;
    let token = sign_in(&rig).await;
    let stored = rig
        .handle
        .ask(Request::OverlayPut {
            overlay: String::from("{\"guardrails\": \"Be brief.\"}"),
        })
        .await
        .unwrap();
    assert!(matches!(stored, Response::OverlayStored { version: 1 }));
    let section = rig.client.get("/refine").send().await;
    section.assert_status(200);
    section.assert_body_contains("v1");
    assert_eq!(
        section.selector_count("button[hx-post='/refine/1/activate']"),
        1
    );
    let active = rig
        .client
        .post("/refine/1/activate")
        .header("X-CSRF-Token", &token)
        .send()
        .await;
    active.assert_status(200);
    active.assert_body_contains("runs on overlay version 1");
    assert_eq!(
        active.selector_count("button[hx-post='/refine/rollback']"),
        1
    );
    let shown = rig.client.get("/refine/1").send().await;
    shown.assert_status(200);
    shown.assert_body_contains("Be brief.");
    let proposed = rig
        .client
        .post("/refine/propose")
        .header("X-CSRF-Token", &token)
        .send()
        .await;
    proposed.assert_body_contains("no transcript");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_refine_section_says_when_refine_is_off() {
    // Without the feature, the daemon names the missing feature instead.
    let off = if cfg!(feature = "refine") {
        "add a [refine] section"
    } else {
        "built without it"
    };
    let rig = rig(&config(false)).await;
    sign_in(&rig).await;
    rig.client
        .get("/refine")
        .send()
        .await
        .assert_body_contains(off);
    rig.client
        .get("/refine/1")
        .send()
        .await
        .assert_body_contains(off);
}

#[tokio::test(flavor = "multi_thread")]
async fn pairing_and_approvals_answer_in_their_sections() {
    let rig = rig(&config(false)).await;
    let token = sign_in(&rig).await;
    let paired = rig
        .client
        .post("/pairs/pair")
        .header("X-CSRF-Token", &token)
        .form("code=ABCD-1234")
        .send()
        .await;
    paired.assert_status(200);
    assert_eq!(paired.selector_count("section#pairs p.error"), 1);
    let unpaired = rig
        .client
        .post("/pairs/unpair")
        .header("X-CSRF-Token", &token)
        .form("sender=discord%3A123")
        .send()
        .await;
    unpaired.assert_body_contains("no paired sender has that id");
    let approvals = rig.client.get("/approvals").send().await;
    approvals.assert_body_contains("no call waits for approval in this daemon");
    for (button, done) in [("approve", "Approved"), ("deny", "Denied")] {
        let pressed = rig
            .client
            .post(&format!("/approvals/7/{button}"))
            .header("X-CSRF-Token", &token)
            .send()
            .await;
        // The press answers at once. The section asks for the result.
        pressed.assert_status(200);
        pressed.assert_body_contains(&format!("{done} request #7. It runs now"));
        pressed.assert_body_contains("hx-get=\"/approvals/7/result\"");
        let result = result_of(&rig, 7).await;
        // The failed decision is red. The list is off, so it is muted.
        assert_eq!(result.selector_count("section#approvals p.error"), 1);
        assert_eq!(result.selector_count("section#approvals p.off"), 1);
        let again = rig.client.get("/approvals/7/result").send().await;
        assert_eq!(
            again.selector_count("section#approvals p.error"),
            0,
            "a result is read once"
        );
    }
    rig.client.log_out();
    rig.client
        .get("/approvals/7/result")
        .send()
        .await
        .assert_status(401);
}

/// The result of the decision on call `id`, once its run answered.
async fn result_of(rig: &Rig, id: i64) -> autumn_web::test::TestResponse {
    for _ in 0..200 {
        let result = rig
            .client
            .get(&format!("/approvals/{id}/result"))
            .send()
            .await;
        if result.status == 200 {
            return result;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("the decision on #{id} never answered");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_fresh_daemon_shows_no_red_on_the_manage_page() {
    // No approvals, no refine section, and maybe no OAuth: each is off,
    // not broken.
    let rig = rig(&config(false)).await;
    sign_in(&rig).await;
    let manage = rig.client.get("/manage").send().await;
    manage.assert_status(200);
    manage.assert_selector_count("p.error", 0);
    manage.assert_selector_count("section#approvals p.off .tag", 1);
    manage.assert_selector_count("section#refine p.off", 1);
    manage.assert_selector_count("section#connections p.off", 1);
}

/// Issue 493: a memory that did not open shows on each main page, with the
/// cause. A memory that works shows no alert.
#[cfg(feature = "aletheia")]
#[tokio::test(flavor = "multi_thread")]
async fn a_memory_that_did_not_open_shows_on_each_main_page() {
    let mut config = config(false);
    config.memory.enabled = true;
    let extras = daemon::Extras {
        memory_down: Some(String::from("the move stopped at the commit")),
        ..daemon::Extras::default()
    };
    let down = rig_extras(&config, None, Arc::new(OfflineModel::new()), extras).await;
    let up = rig(&config).await;
    sign_in(&down).await;
    sign_in(&up).await;
    for path in ["/", "/workspace", "/history", "/manage"] {
        let page = down.client.get(path).send().await;
        page.assert_status(200);
        page.assert_selector_count("#memory-down[role=alert]", 1);
        page.assert_body_contains("the move stopped at the commit");
        let page = up.client.get(path).send().await;
        page.assert_selector_count("#memory-down", 0);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_owner_gets_a_link_from_the_daemon() {
    let rig = rig(&config(false)).await;
    let Response::ConnectLink { link } = rig.handle.ask(Request::UiLink).await.unwrap() else {
        panic!("expected a link");
    };
    assert!(link.starts_with("http://127.0.0.1:3004/login?token="));
    let path = link.trim_start_matches("http://127.0.0.1:3004");
    rig.client.get(path).send().await.assert_status(303);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_daemon_without_pages_refuses_a_link() {
    let dir = tempfile::tempdir().unwrap();
    let mut daemon = Daemon::open(
        &dir.path().join("lg.db"),
        &config(false),
        Arc::new(OfflineModel::new()),
        UID,
        false,
    )
    .unwrap();
    let answer = daemon.handle_request(UID, Request::UiLink).await;
    assert!(matches!(answer, Response::Error { .. }));
    let other = daemon.handle_request(UID + 1, Request::UiLink).await;
    assert!(matches!(other, Response::Error { .. }));
}

#[test]
fn the_settings_keep_the_pages_local_and_guarded() {
    let ui = UiConfig {
        bind: "[::1]:4000".parse().unwrap(),
    };
    let plan = Plan {
        bind: ui.bind,
        pages: true,
        hooks: false,
    };
    let settings = settings(&plan);
    assert_eq!(settings.server.host, "::1");
    assert_eq!(settings.server.port, 4000);
    assert!(settings.security.csrf.enabled);
    assert_eq!(settings.server.prestop_grace_secs, 0);
    assert!(!settings.aeo.enabled);
    assert!(settings.session.http_only);
    assert_eq!(settings.session.same_site, "Strict");
    assert_eq!(settings.session.cookie_name, COOKIE);
    assert_eq!(settings.security.csrf.exempt_paths, ["/hooks"]);
    assert_eq!(base_url(ui.bind), "http://[::1]:4000");
}

#[test]
fn a_host_of_only_hooks_takes_any_host_name() {
    let local = settings(&Plan {
        bind: "127.0.0.1:8080".parse().unwrap(),
        pages: true,
        hooks: true,
    });
    assert!(
        local.security.trusted_hosts.hosts.is_empty(),
        "with pages, only the local names pass"
    );
    let sprite = settings(&Plan {
        bind: "0.0.0.0:8080".parse().unwrap(),
        pages: false,
        hooks: true,
    });
    assert_eq!(sprite.security.trusted_hosts.hosts, ["*"]);
}

#[tokio::test]
async fn a_stopped_daemon_answers_with_an_error() {
    let (handle, jobs) = daemon::jobs(UID);
    drop(jobs);
    assert!(handle.ask(Request::Pairs).await.is_err());
}

/// A config with a `[hooks]` section at `bind`.
fn hooked(bind: &str) -> Config {
    let mut config = config(false);
    config.hooks = Some(HooksConfig {
        bind: bind.parse().unwrap(),
        ..HooksConfig::default()
    });
    config
}

#[test]
fn the_plan_serves_pages_only_on_loopback() {
    let plain = Plan::of(&config(false));
    assert_eq!(plain.bind, UiConfig::default().bind);
    assert!(plain.pages && !plain.hooks);
    let public = Plan::of(&hooked("0.0.0.0:8080"));
    assert_eq!(public.bind.to_string(), "0.0.0.0:8080");
    assert!(!public.pages && public.hooks);
    let local = Plan::of(&hooked("127.0.0.1:8080"));
    assert!(local.pages && local.hooks);
}

/// Issue 130: a port that another process holds fails the start with
/// the config key to change.
#[test]
fn a_held_port_fails_with_the_key_to_change() {
    let held = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let bind = held.local_addr().unwrap();
    let pages = Plan {
        bind,
        pages: true,
        hooks: false,
    };
    let error = format!("{:#}", check_port(&pages).unwrap_err());
    assert!(error.contains(&bind.to_string()), "{error}");
    assert!(error.contains("[ui] bind"), "{error}");
    let hooks = Plan {
        hooks: true,
        ..pages
    };
    let error = format!("{:#}", check_port(&hooks).unwrap_err());
    assert!(error.contains("[hooks] bind"), "{error}");
    drop(held);
    check_port(&pages).unwrap();
}

/// Issue 130: an address that does not bind for another reason does not
/// blame another process.
#[test]
fn an_address_of_another_host_names_the_key_and_no_process() {
    // 192.0.2.1 is a documentation address, so no host has it.
    let plan = Plan {
        bind: "192.0.2.1:3004".parse().unwrap(),
        pages: true,
        hooks: false,
    };
    let error = format!("{:#}", check_port(&plan).unwrap_err());
    assert!(!error.contains("another process"), "{error}");
    assert!(error.contains("192.0.2.1:3004"), "{error}");
    assert!(error.contains("[ui] bind"), "{error}");
}

/// Review of issue 130: a connection that the server closes stays in
/// `TIME_WAIT`. On Unix, `std` sets `SO_REUSEADDR` before a bind, as
/// Tokio does. So the check does not fail a restart on such a connection.
#[test]
fn a_closed_connection_does_not_hold_the_address() {
    use std::io::Read;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let bind = listener.local_addr().unwrap();
    let mut client = std::net::TcpStream::connect(bind).unwrap();
    let (served, _) = listener.accept().unwrap();
    // The server closes first, so its side goes to TIME_WAIT.
    drop(served);
    let mut rest = Vec::new();
    client.read_to_end(&mut rest).unwrap();
    drop(client);
    drop(listener);
    let plan = Plan {
        bind,
        pages: true,
        hooks: false,
    };
    check_port(&plan).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_public_hook_ticks_with_its_token_and_serves_no_pages() {
    let rig = rig(&hooked("0.0.0.0:8080")).await;
    rig.client.get("/").send().await.assert_status(404);
    rig.client
        .get("/login?token=x")
        .send()
        .await
        .assert_status(404);
    rig.client
        .post("/hooks/tick")
        .send()
        .await
        .assert_status(401);
    rig.client
        .post("/hooks/tick")
        .header("Authorization", "Bearer wrong")
        .send()
        .await
        .assert_status(401);
    let ticked = rig
        .client
        .post("/hooks/tick")
        .header("Authorization", &format!("Bearer {TOKEN}"))
        .send()
        .await;
    ticked.assert_status(200);
    ticked.assert_body_contains("ticked");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_loopback_hook_serves_the_pages_too() {
    let rig = rig(&hooked("127.0.0.1:0")).await;
    sign_in(&rig).await;
    rig.client
        .post("/hooks/tick")
        .header("Authorization", &format!("Bearer {TOKEN}"))
        .send()
        .await
        .assert_status(200);
}

/// A hook that reads its whole body, as the hooks of Slack do.
#[autumn_web::post("/hooks/length")]
async fn length(body: axum::body::Bytes) -> String {
    body.len().to_string()
}

/// A caller who sends a byte a second holds the hook for a bounded time.
#[tokio::test(start_paused = true)]
async fn a_body_that_trickles_in_does_not_hold_a_hook() {
    use std::time::Duration;

    use autumn_plugin_markstream::sse::stream;
    use axum::body::{Body, Bytes};
    use tower::ServiceExt as _;

    let plan = Plan::of(&hooked("0.0.0.0:8080"));
    let app = TestApp::new()
        .config(settings(&plan))
        .routes(autumn_web::routes![length])
        .layer(edge(&plan))
        .build()
        .into_router();
    let send = |body: Body| {
        let request = axum::http::Request::post("/hooks/length")
            .body(body)
            .unwrap();
        tokio::time::timeout(Duration::from_secs(300), app.clone().oneshot(request))
    };
    let whole = send(Body::from("0123456789")).await.unwrap().unwrap();
    assert_eq!(whole.status(), 200);

    let drip = stream::unfold((), |()| async {
        tokio::time::sleep(Duration::from_secs(1)).await;
        Some((
            Ok::<_, std::convert::Infallible>(Bytes::from_static(b"a")),
            (),
        ))
    });
    let slow = send(Body::from_stream(drip)).await;
    let slow = slow.expect("the hook waits for the whole body").unwrap();
    assert_eq!(slow.status(), 400);
}

#[test]
fn the_edge_admits_only_the_hooks_on_a_public_bind() {
    let public = Edge::of(&Plan::of(&hooked("0.0.0.0:8080")));
    assert!(public.admits("/hooks/tick"));
    assert!(public.admits("/hooks/slack/events"));
    for path in [
        "/",
        "/hooks",
        "/actuator/metrics",
        "/health/x",
        "/_autumn/csrf",
    ] {
        assert!(!public.admits(path), "{path}");
    }
    for path in PROBES {
        assert!(public.admits(path), "{path}");
    }
    // The probes of the edge are the probes of the app.
    let probes = settings(&Plan::of(&hooked("0.0.0.0:8080"))).health;
    let paths = [
        probes.path,
        probes.live_path,
        probes.ready_path,
        probes.startup_path,
    ];
    assert_eq!(PROBES.map(String::from), paths);
    for plan in [
        Plan::of(&hooked("127.0.0.1:8080")),
        Plan::of(&config(false)),
    ] {
        let loopback = Edge::of(&plan);
        for path in [
            "/",
            "/hooks/tick",
            "/approvals",
            "/_autumn/csrf",
            "/actuators",
        ] {
            assert!(loopback.admits(path), "{path}");
        }
        for path in [
            "/actuator",
            "/actuator/metrics",
            "/%41ctuator/info",
            "//Actuator/health",
        ] {
            assert!(!loopback.admits(path), "{path}");
        }
    }
}

/// The routes that autumn-web mounts on its own besides the probes: the
/// actuator and the CSRF token. lg serves none of them on a public bind.
const FRAMEWORK_PATHS: [&str; 6] = [
    "/actuator/health",
    "/actuator/info",
    "/actuator/metrics",
    "/actuator/prometheus",
    "/actuator/a11y",
    "/_autumn/csrf",
];

/// A caller with no token reaches no route but a hook or a bare probe on a
/// public bind (ADR 0015). The actuator of autumn-web counted each hook call by route
/// and status, so anyone could read when the owner's Slack, relay, wakes
/// and ticks arrived.
#[tokio::test(flavor = "multi_thread")]
async fn a_public_bind_answers_a_stranger_on_no_framework_route() {
    let rig = rig(&hooked("0.0.0.0:0")).await;
    rig.client
        .post("/hooks/tick")
        .header("Authorization", &format!("Bearer {TOKEN}"))
        .send()
        .await
        .assert_status(200);
    for path in
        FRAMEWORK_PATHS
            .into_iter()
            .chain(["/hooks/../actuator/metrics", "/", "/login?token=x"])
    {
        let answer = rig.client.get(path).send().await;
        assert_eq!(answer.status, 404, "{path} answers a caller with no token");
        assert!(
            !answer.text().contains("/hooks/tick"),
            "{path} shows the calls of the tick hook"
        );
    }
    // The probes say only that the app is up, as ADR 0015 decides.
    for probe in ["/health", "/live", "/ready", "/startup"] {
        let answer = rig.client.get(probe).send().await;
        answer.assert_status(200);
        assert_eq!(answer.text(), r#"{"status":"ok"}"#, "{probe}");
    }
    // The hooks still serve.
    rig.client
        .post("/hooks/tick")
        .header("Authorization", &format!("Bearer {TOKEN}"))
        .send()
        .await
        .assert_status(200);
}

/// Another user of the machine reaches a loopback address too. The pages
/// need a session, and the telemetry of autumn-web needs one as much: it
/// counted each page and hook call by route.
#[tokio::test(flavor = "multi_thread")]
async fn a_loopback_bind_shows_no_telemetry_to_a_caller_with_no_session() {
    let rig = rig(&hooked("127.0.0.1:0")).await;
    sign_in(&rig).await;
    for path in [
        "/actuator/metrics",
        "/actuator/prometheus",
        "/actuator/info",
        "/actuator/health",
        "/%61ctuator/metrics",
        "/ACTUATOR/metrics",
        "//actuator/metrics",
        "/actuator",
    ] {
        let answer = rig.client.get(path).send().await;
        assert_eq!(answer.status, 404, "{path} answers on a loopback bind");
    }
    // The pages still serve.
    rig.client.get("/").send().await.assert_status(200);
}

#[tokio::test(flavor = "multi_thread")]
async fn without_hooks_the_tick_route_does_not_exist() {
    let rig = rig(&config(false)).await;
    rig.client
        .post("/hooks/tick")
        .header("Authorization", &format!("Bearer {TOKEN}"))
        .send()
        .await
        .assert_status(404);
}

/// Posts `body` to the owner hook with `token`.
async fn owner_call(
    client: &TestClient,
    token: Option<&str>,
    body: &str,
) -> autumn_web::test::TestResponse {
    let mut call = client
        .post("/hooks/owner")
        .header("Content-Type", "application/json");
    if let Some(token) = token {
        call = call.header("Authorization", &format!("Bearer {token}"));
    }
    call.body(body.to_owned()).send().await
}

/// The response in the JSON body of an owner hook answer.
fn answer_of(response: &autumn_web::test::TestResponse) -> Response {
    serde_json::from_str(&response.text()).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn without_an_owner_token_the_owner_hook_does_not_serve() {
    let rig = rig(&hooked("0.0.0.0:0")).await;
    let body = r#"{"owner":"mark","request":{"kind":"approvals"}}"#;
    owner_call(&rig.client, Some(TOKEN), body)
        .await
        .assert_status(404);
    owner_call(&rig.client, Some(OWNER_TOKEN), body)
        .await
        .assert_status(404);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_owner_hook_asks_as_the_owner_with_its_own_token() {
    let mut config = hooked("0.0.0.0:0");
    if let Some(hooks) = config.hooks.as_mut() {
        hooks.owner_token_env = Some(String::from("LG_OWNER_HOOK_TOKEN"));
    }
    let rig = rig(&config).await;
    let chat = r#"{"owner":"mark","request":{"kind":"chat","message_id":"zerg-1","text":"hi"}}"#;
    owner_call(&rig.client, None, chat).await.assert_status(401);
    // The tick token is not the owner token.
    owner_call(&rig.client, Some(TOKEN), chat)
        .await
        .assert_status(401);
    let answered = owner_call(&rig.client, Some(OWNER_TOKEN), chat).await;
    answered.assert_status(200);
    assert_eq!(
        reply_text(&answer_of(&answered)),
        "littleguy (offline): you said 'hi'"
    );
    // Behind a private Sprite URL, the proxy takes `Authorization` for the
    // org token, and the hook token rides in its own header.
    let proxied = rig
        .client
        .post("/hooks/owner")
        .header("Content-Type", "application/json")
        .header("Authorization", "Bearer org-token")
        .header("X-Lg-Hook-Token", OWNER_TOKEN)
        .body(String::from(
            r#"{"owner":"mark","request":{"kind":"history"}}"#,
        ))
        .send()
        .await;
    proxied.assert_status(200);
    // The message id keeps the op idempotent through the hook too.
    let again = owner_call(&rig.client, Some(OWNER_TOKEN), chat).await;
    assert!(matches!(answer_of(&again), Response::Duplicate { .. }));
    let listed = owner_call(
        &rig.client,
        Some(OWNER_TOKEN),
        r#"{"owner":"mark","request":{"kind":"history"}}"#,
    )
    .await;
    assert!(matches!(
        answer_of(&listed),
        Response::History { turns } if turns.iter().any(|turn| turn.text == "hi")
    ));
    for (bad, status) in [
        (r#"{"owner":"ana","request":{"kind":"approvals"}}"#, 404),
        (r#"{"owner":"mark","request":{"kind":"nope"}}"#, 400),
        ("not json", 400),
    ] {
        owner_call(&rig.client, Some(OWNER_TOKEN), bad)
            .await
            .assert_status(status);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_owner_hook_streams_a_chat_as_lines() {
    let rig = rig(&owner_hooked()).await;
    let call =
        r#"{"owner":"mark","request":{"kind":"chat_stream","message_id":"zerg-s","text":"hi"}}"#;
    owner_call(&rig.client, Some(TOKEN), call)
        .await
        .assert_status(401);
    let streamed = owner_call(&rig.client, Some(OWNER_TOKEN), call).await;
    streamed.assert_status(200);
    streamed.assert_header_contains("content-type", super::hooks::NDJSON);
    let body = streamed.text();
    let lines: Vec<serde_json::Value> = body
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let kinds: Vec<&str> = lines
        .iter()
        .map(|line| line["kind"].as_str().unwrap())
        .collect();
    // The pieces of the socket protocol, then the answer, then the status.
    assert_eq!(kinds.first(), Some(&"restart"), "{kinds:?}");
    assert!(kinds.contains(&"delta"), "{kinds:?}");
    assert_eq!(kinds[kinds.len() - 2..], ["reply", "status"]);
    let live: String = lines
        .iter()
        .filter(|line| line["kind"] == "delta")
        .map(|line| line["text"].as_str().unwrap())
        .collect();
    assert_eq!(live, "littleguy (offline): you said 'hi'");
    let status: Result<super::hooks::StatusLine, _> =
        serde_json::from_value(lines[lines.len() - 1].clone());
    assert!(status.is_ok(), "{status:?}");
    // The message id keeps a streamed op idempotent, as with `chat`.
    let again = owner_call(&rig.client, Some(OWNER_TOKEN), call)
        .await
        .text();
    let answer: Response = serde_json::from_str(again.lines().next().unwrap()).unwrap();
    assert!(matches!(answer, Response::Duplicate { .. }), "{again}");
}

/// ADR `the-chat-says-what-it-does`: a `chat_stream` that asks learns what
/// each tool call does. One that does not ask gets the lines of before,
/// because an older zerg takes a line that it does not know as the answer.
#[tokio::test(flavor = "multi_thread")]
async fn the_owner_hook_says_what_each_tool_call_does_only_to_a_caller_that_asks() {
    let rig = rig_on(&owner_hooked(), None, Arc::new(Saver)).await;
    let mut lines = Vec::new();
    for (id, asks) in [("zerg-t1", true), ("zerg-t2", false)] {
        let mut request = serde_json::json!({
            "kind": "chat_stream",
            "message_id": id,
            "text": "save notes/tea.md green tea",
        });
        if asks {
            request["tools"] = serde_json::json!(true);
        }
        let call = serde_json::json!({"owner": "mark", "request": request}).to_string();
        let body = owner_call(&rig.client, Some(OWNER_TOKEN), &call)
            .await
            .text();
        let tools: Vec<serde_json::Value> = body
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .filter(|line| line["kind"] == "tool")
            .collect();
        lines.push(tools);
    }
    let [asked, silent] = &lines[..] else {
        panic!("two calls: {lines:?}");
    };
    assert_eq!(asked.len(), 2, "{asked:?}");
    assert_eq!(asked[0]["phase"], "start");
    assert_eq!(asked[0]["about"], "Writing notes/tea.md");
    assert_eq!(asked[1]["phase"], "done");
    assert_eq!(asked[0]["call"], asked[1]["call"]);
    assert!(asked.iter().all(|line| line.get("output").is_none()));
    assert!(silent.is_empty(), "{silent:?}");
}

/// A bridge behind a control plane sends the editor kinds to the owner
/// hook (ADR `the-assistant-in-an-editor`).
#[cfg(feature = "acp")]
#[tokio::test(flavor = "multi_thread")]
async fn the_owner_hook_streams_an_editor_chat_and_answers_an_editor_call_and_a_stop_at_once() {
    let rig = rig(&owner_hooked()).await;
    let call = r#"{"owner":"mark","request":{"kind":"editor_chat","message_id":"zed-s","text":"hi","editor":{"cwd":"/w","write":false}}}"#;
    let streamed = owner_call(&rig.client, Some(OWNER_TOKEN), call).await;
    streamed.assert_status(200);
    streamed.assert_header_contains("content-type", super::hooks::NDJSON);
    let body = streamed.text();
    let kinds: Vec<String> = body
        .lines()
        .map(|line| {
            serde_json::from_str::<serde_json::Value>(line).unwrap()["kind"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect();
    assert_eq!(kinds[kinds.len() - 2..], ["reply", "status"], "{body}");
    // No call waits, and the answer does not wait for the loop.
    let answer = r#"{"owner":"mark","request":{"kind":"editor_answer","call":"e-9","answer":{"kind":"missing"}}}"#;
    let answered = owner_call(&rig.client, Some(OWNER_TOKEN), answer).await;
    answered.assert_status(200);
    assert!(
        matches!(answer_of(&answered), Response::Error { message } if message.contains("e-9")),
        "{}",
        answered.text()
    );
    // The op of the message ended, so a stop stops nothing.
    let stop = r#"{"owner":"mark","request":{"kind":"editor_stop","message_id":"zed-s"}}"#;
    let stopped = owner_call(&rig.client, Some(OWNER_TOKEN), stop).await;
    stopped.assert_status(200);
    assert_eq!(
        answer_of(&stopped),
        Response::Stopped { stopped: false },
        "{}",
        stopped.text()
    );
}

/// A config with public hooks and an owner hook token.
fn owner_hooked() -> Config {
    let mut config = hooked("0.0.0.0:0");
    if let Some(hooks) = config.hooks.as_mut() {
        hooks.owner_token_env = Some(String::from("LG_OWNER_HOOK_TOKEN"));
    }
    config
}

/// Posts `body` to the fleet wake hook with `token`.
async fn wake_call(client: &TestClient, token: &str, body: &str) -> autumn_web::test::TestResponse {
    client
        .post("/hooks/wake")
        .header("Content-Type", "application/json")
        .header("X-Lg-Hook-Token", token)
        .body(body.to_owned())
        .send()
        .await
}

/// Posts `body` to the handoff hook with `token`.
async fn handoff_call(
    client: &TestClient,
    token: &str,
    body: &str,
) -> autumn_web::test::TestResponse {
    client
        .post("/hooks/handoff")
        .header("Content-Type", "application/json")
        .header("X-Lg-Hook-Token", token)
        .body(body.to_owned())
        .send()
        .await
}

#[tokio::test(flavor = "multi_thread")]
async fn an_owner_hook_checks_the_token_before_it_reads_the_body() {
    // A body that is not UTF-8 answers 401 without the token. With the
    // token, it answers 400.
    let rig = rig(&owner_hooked()).await;
    for path in ["/hooks/owner", "/hooks/wake", "/hooks/handoff"] {
        for (token, status) in [("wrong", 401), (OWNER_TOKEN, 400)] {
            rig.client
                .post(path)
                .header("Content-Type", "application/json")
                .header("X-Lg-Hook-Token", token)
                .body(b"\xff\xfe".to_vec())
                .send()
                .await
                .assert_status(status);
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_handoff_marks_the_home_then_stops_the_host() {
    let rig = rig(&owner_hooked()).await;
    let body = r#"{"owner":"mark"}"#;
    handoff_call(&rig.client, TOKEN, body)
        .await
        .assert_status(401);
    handoff_call(&rig.client, OWNER_TOKEN, r#"{"owner":"mark","now":true}"#)
        .await
        .assert_status(400);
    handoff_call(&rig.client, OWNER_TOKEN, r#"{"owner":"ana"}"#)
        .await
        .assert_status(404);
    let count = || rig.handoffs.load(std::sync::atomic::Ordering::SeqCst);
    assert_eq!(count(), 0);
    assert!(!rig.marker.exists());
    let handed = handoff_call(&rig.client, OWNER_TOKEN, body).await;
    handed.assert_status(200);
    handed.assert_body_contains("handing off");
    assert_eq!(count(), 1);
    let marked = std::fs::read_to_string(&rig.marker).unwrap();
    assert!(marked.starts_with("handed off at "), "{marked}");
}

#[tokio::test(flavor = "multi_thread")]
async fn each_hook_answer_says_what_waits_for_the_owner() {
    let rig = rig(&owner_hooked()).await;
    let asked = owner_call(
        &rig.client,
        Some(OWNER_TOKEN),
        r#"{"owner":"mark","request":{"kind":"history"}}"#,
    )
    .await;
    asked.assert_status(200);
    assert_eq!(
        asked.header(hooks::WAITING_HEADER),
        Some("approvals=0;goals=0;skills=0;scripts=0;patches=0;prompts=0;memory=0;metaskill=0")
    );
    let ticked = rig
        .client
        .post("/hooks/tick")
        .header("Authorization", &format!("Bearer {TOKEN}"))
        .send()
        .await;
    ticked.assert_status(200);
    assert!(ticked.header(hooks::WAITING_HEADER).is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hook_takes_the_host_name_of_a_sprite() {
    let rig = rig(&hooked("0.0.0.0:0")).await;
    let ticked = rig
        .client
        .post("/hooks/tick")
        .header("Host", "ag2-bruys.sprites.app")
        .header("Authorization", &format!("Bearer {TOKEN}"))
        .send()
        .await;
    ticked.assert_status(200);
}

#[tokio::test(flavor = "multi_thread")]
async fn without_an_owner_token_the_handoff_does_not_serve() {
    let rig = rig(&hooked("0.0.0.0:0")).await;
    handoff_call(&rig.client, TOKEN, r#"{"owner":"mark"}"#)
        .await
        .assert_status(404);
    assert!(!rig.marker.exists());
}

#[cfg(feature = "followups")]
#[tokio::test(flavor = "multi_thread")]
async fn a_fleet_wake_books_a_due_wake_and_says_the_next_wake() {
    let rig = rig(&owner_hooked()).await;
    let body = r#"{"owner":"mark","wake":"w-1","untrusted_text":"check the deploy"}"#;
    wake_call(&rig.client, TOKEN, body).await.assert_status(401);
    let woken = wake_call(&rig.client, OWNER_TOKEN, body).await;
    woken.assert_status(200);
    woken.assert_body_contains("woken");
    // The wake arms a follow-up tick, so the runtime has a timer ahead.
    let next: i64 = woken
        .header(hooks::NEXT_WAKE_HEADER)
        .expect("a next wake")
        .parse()
        .unwrap();
    assert!(next > 0);
    // A retry books no second wake, and still answers.
    wake_call(&rig.client, OWNER_TOKEN, body)
        .await
        .assert_status(200);
    // The tick hook and the owner hook say the next wake too.
    let ticked = rig
        .client
        .post("/hooks/tick")
        .header("Authorization", &format!("Bearer {TOKEN}"))
        .send()
        .await;
    ticked.assert_status(200);
    assert!(ticked.header(hooks::NEXT_WAKE_HEADER).is_some());
    let asked = owner_call(
        &rig.client,
        Some(OWNER_TOKEN),
        r#"{"owner":"mark","request":{"kind":"history"}}"#,
    )
    .await;
    assert!(asked.header(hooks::NEXT_WAKE_HEADER).is_some());
    // A failed check that no thread pushed for wakes the main chat too.
    let checked = r#"{"owner":"mark","wake":"w-5","untrusted_text":"x","check":{"repo":"acme/app","branch":"lg/mark/fix"}}"#;
    wake_call(&rig.client, OWNER_TOKEN, checked)
        .await
        .assert_status(200);
    // So does a review of its PR.
    let reviewed = r#"{"owner":"mark","wake":"w-7","untrusted_text":"x","review":{"repo":"acme/app","branch":"lg/mark/fix","last":true}}"#;
    wake_call(&rig.client, OWNER_TOKEN, reviewed)
        .await
        .assert_status(200);
    for (bad, status) in [
        (
            r#"{"owner":"mark","wake":"w-6","untrusted_text":"x","check":{"repo":"acme/app"}}"#,
            400,
        ),
        (
            r#"{"owner":"mark","wake":"w-8","untrusted_text":"x","review":{"repo":"acme/app"}}"#,
            400,
        ),
        (r#"{"owner":"ana","wake":"w-2","untrusted_text":"x"}"#, 404),
        (r#"{"owner":"mark","wake":"a b","untrusted_text":"x"}"#, 400),
        (r#"{"owner":"mark","wake":"w-3"}"#, 400),
        (
            r#"{"owner":"mark","wake":"w-4","untrusted_text":"  "}"#,
            422,
        ),
    ] {
        wake_call(&rig.client, OWNER_TOKEN, bad)
            .await
            .assert_status(status);
    }
}

#[cfg(not(feature = "followups"))]
#[tokio::test(flavor = "multi_thread")]
async fn a_build_without_follow_ups_refuses_a_fleet_wake() {
    let rig = rig(&owner_hooked()).await;
    let body = r#"{"owner":"mark","wake":"w-1","untrusted_text":"check the deploy"}"#;
    let refused = wake_call(&rig.client, OWNER_TOKEN, body).await;
    refused.assert_status(422);
    refused.assert_body_contains("no follow-ups");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_fresh_host_says_its_next_schedule_slot() {
    let rig = rig(&owner_hooked()).await;
    let ticked = rig
        .client
        .post("/hooks/tick")
        .header("Authorization", &format!("Bearer {TOKEN}"))
        .send()
        .await;
    ticked.assert_status(200);
    // The nightly consolidation is a schedule, so a slot always waits.
    let next: i64 = ticked
        .header(hooks::NEXT_WAKE_HEADER)
        .expect("a next wake")
        .parse()
        .unwrap();
    assert!(next > jiff::Timestamp::now().as_millisecond());
}

#[tokio::test(flavor = "multi_thread")]
async fn without_an_owner_token_the_fleet_wake_does_not_serve() {
    let rig = rig(&hooked("0.0.0.0:0")).await;
    wake_call(
        &rig.client,
        OWNER_TOKEN,
        r#"{"owner":"mark","wake":"w-1","untrusted_text":"x"}"#,
    )
    .await
    .assert_status(404);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_owner_hook_reaches_only_the_owner_of_this_host() {
    let mut config = hooked("0.0.0.0:0");
    if let Some(hooks) = config.hooks.as_mut() {
        hooks.owner_token_env = Some(String::from("LG_OWNER_HOOK_TOKEN"));
    }
    let rig = rig(&config).await;
    let call = |owner: &str| {
        format!(
            r#"{{"owner":"{owner}","request":{{"kind":"chat","message_id":"zerg-1","text":"hi"}}}}"#
        )
    };
    let first = owner_call(&rig.client, Some(OWNER_TOKEN), &call("mark")).await;
    assert!(matches!(answer_of(&first), Response::Reply { .. }));
    let other = owner_call(&rig.client, Some(OWNER_TOKEN), &call("ana")).await;
    other.assert_status(404);
    other.assert_body_contains("no such owner on this host");
}

#[tokio::test]
async fn a_tick_of_a_stopped_daemon_is_an_error() {
    let (handle, jobs) = daemon::jobs(UID);
    drop(jobs);
    assert!(handle.tick().await.is_err());
}

#[cfg(any(
    feature = "plans",
    feature = "notes",
    feature = "skills",
    feature = "scripts"
))]
mod list_focus_tests;
#[cfg(feature = "chat-relay")]
mod relay_tests;
#[cfg(feature = "slack")]
mod slack_tests;
#[cfg(feature = "subthreads")]
mod subthread_tests;
mod unread_tests;

#[tokio::test(flavor = "multi_thread")]
async fn the_home_page_shows_the_conversation() {
    let rig = rig(&config(false)).await;
    let token = sign_in(&rig).await;
    rig.client
        .get("/")
        .send()
        .await
        .assert_selector_count("#thread .msg", 0);
    let answer = rig
        .client
        .post("/chat")
        .header("X-CSRF-Token", &token)
        .form("text=**hello**")
        .send()
        .await;
    answer.assert_status(200);
    // The answer holds a template of a bubble. The chat script opens one
    // for each model call, so no bubble streams on its own (ADR 0058).
    answer.assert_selector_count(".answer[data-lg-stream] > template", 1);
    answer.assert_selector_count("[data-markstream-src]", 0);
    answer.assert_body_contains(r#"data-markstream-mode="chat""#);
    let stream = rig.client.get(&stream_src(&answer)).send().await;
    assert_eq!(
        shown(&events(&stream.text())),
        "littleguy (offline): you said '**hello**'"
    );

    let home = rig.client.get("/").send().await;
    home.assert_status(200);
    home.assert_selector_count("#thread .msg.you", 1);
    home.assert_selector_count("#thread .msg.lg [data-markstream]", 1);
    home.assert_text_contains("#thread .msg.you", "**hello**");
    home.assert_selector_count("form#composer[hx-target='#thread']", 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_pages_load_their_script_and_style_from_the_binary() {
    let rig = rig(&config(false)).await;
    sign_in(&rig).await;
    let home = rig.client.get("/").send().await;
    for (selector, attr, kind) in [
        ("script[src*='chat']", "src", "javascript"),
        ("link[rel=stylesheet][href*='lg']", "href", "css"),
    ] {
        let url = home
            .selector_attr(selector, attr)
            .into_iter()
            .flatten()
            .next()
            .unwrap_or_else(|| panic!("no {selector}"));
        home.assert_selector_count(&format!("{selector}[integrity]"), 1);
        let file = rig.client.get(&url).send().await;
        file.assert_status(200);
        file.assert_header_contains("content-type", kind);
    }
    home.assert_selector_count("script[type=module][src*='markstream']", 1);
}

/// Whether a rule of `css` for exactly `selector` holds `declaration`.
fn declares(css: &str, selector: &str, declaration: &str) -> bool {
    css.split('}').any(|rule| {
        let mut parts = rule.rsplitn(2, '{');
        let body = parts.next().unwrap_or_default();
        // The head can follow a comment or the brace of a media query.
        let head = parts.next().unwrap_or_default();
        let head = head.rsplit("*/").next().unwrap_or_default();
        let head = head.rsplit('{').next().unwrap_or_default();
        head.split(',').any(|one| one.trim() == selector)
            && body.split(';').any(|one| one.trim() == declaration)
    })
}

/// A page is as narrow as 320 px on a phone, or at 400% zoom. No page may
/// scroll sideways there, because that hides Manage and Sign out (issue
/// #559). The tests have no browser, so this test holds the rules that a
/// browser measured.
#[test]
fn the_style_fits_each_page_in_a_narrow_window() {
    let css = include_str!("assets/lg.css");
    for (selector, declaration) in [
        (".bar", "flex-wrap: wrap"),
        (".bar nav", "flex-wrap: wrap"),
        (".workspace", "grid-template-columns: minmax(0, 1fr)"),
        (".workspace .tabs", "flex-wrap: wrap"),
        // A wide table scrolls in its own box on every page.
        (".table-wrap", "overflow-x: auto"),
        ("#sql", "width: 100%"),
    ] {
        assert!(
            declares(css, selector, declaration),
            "`{selector}` has no `{declaration}`"
        );
    }
}

#[cfg(feature = "ahead")]
#[tokio::test(flavor = "multi_thread")]
async fn the_ahead_page_lists_what_wakes_the_assistant_next() {
    let mut config = config(false);
    config.tools.plans = true;
    config.brief = Some(littleguy_core::BriefConfig {
        schedule: String::from("0 8 * * *"),
        timezone: String::from("UTC"),
        prompt: String::from(littleguy_core::config::DEFAULT_BRIEF_PROMPT),
        to: None,
    });
    let rig = rig(&config).await;
    rig.client.get("/ahead").send().await.assert_status(401);
    sign_in(&rig).await;
    let manage = rig.client.get("/manage").send().await;
    manage.assert_selector_count("a[href=\"/ahead\"]", 1);
    let page = rig.client.get("/ahead?hours=168").send().await;
    page.assert_status(200);
    page.assert_selector_count("main#ahead", 1);
    page.assert_selector_count("tr[data-reason=\"brief\"]", 7);
    // The nightly memory pass is on the list too (issue 237).
    page.assert_selector_count("tr[data-reason=\"memory\"]", 7);
    page.assert_selector_count("a[aria-current=\"page\"][href=\"/ahead?hours=168\"]", 1);
    let page = rig.client.get("/ahead?hours=6").send().await;
    page.assert_status(200);
    // Six hours may hold the brief of 08:00 or not, but never two.
    assert!(page.text().matches("data-reason=\"brief\"").count() <= 1);
    // Issue 237: an empty window is the default window.
    let page = rig.client.get("/ahead?hours=").send().await;
    page.assert_status(200);
    page.assert_selector_count("a[aria-current=\"page\"][href=\"/ahead?hours=48\"]", 1);
    let page = rig.client.get("/ahead?hours=0").send().await;
    page.assert_status(200);
    assert!(
        page.text().contains("in the next 1 hour,"),
        "{}",
        page.text()
    );
    // Issue 415: a value that is no count is the default window too.
    let page = rig.client.get("/ahead?hours=abc").send().await;
    page.assert_status(200);
    page.assert_selector_count("a[aria-current=\"page\"][href=\"/ahead?hours=48\"]", 1);
}

#[cfg(feature = "ahead-ics")]
#[tokio::test(flavor = "multi_thread")]
async fn the_ahead_list_leaves_as_a_calendar_file() {
    let mut config = config(false);
    config.tools.plans = true;
    config.brief = Some(littleguy_core::BriefConfig {
        schedule: String::from("0 8 * * *"),
        timezone: String::from("UTC"),
        prompt: String::from(littleguy_core::config::DEFAULT_BRIEF_PROMPT),
        to: None,
    });
    let rig = rig(&config).await;
    rig.client.get("/ahead.ics").send().await.assert_status(401);
    sign_in(&rig).await;
    let page = rig.client.get("/ahead?hours=24").send().await;
    page.assert_selector_count("a#calendar[href=\"/ahead.ics?hours=24\"][download]", 1);
    let file = rig.client.get("/ahead.ics?hours=168").send().await;
    file.assert_status(200);
    file.assert_header_contains("content-type", "text/calendar");
    file.assert_header_contains("content-disposition", "littleguy-ahead.ics");
    let text = file.text();
    assert!(text.starts_with("BEGIN:VCALENDAR\r\n"), "{text}");
    assert!(text.ends_with("END:VCALENDAR\r\n"), "{text}");
    assert_eq!(text.matches("CATEGORIES:brief\r\n").count(), 7, "{text}");
    // An empty window is the default window here too.
    rig.client
        .get("/ahead.ics?hours=")
        .send()
        .await
        .assert_status(200);
}

#[cfg(feature = "lately")]
#[tokio::test(flavor = "multi_thread")]
async fn the_lately_page_shows_what_the_assistant_did_on_its_own() {
    let rig = rig(&config(false)).await;
    rig.client.get("/lately").send().await.assert_status(401);
    sign_in(&rig).await;
    let manage = rig.client.get("/manage").send().await;
    manage.assert_selector_count("a[href=\"/lately\"]", 1);
    let page = rig.client.get("/lately?hours=168").send().await;
    page.assert_status(200);
    page.assert_selector_count("main#lately", 1);
    page.assert_selector_count("a[aria-current=\"page\"][href=\"/lately?hours=168\"]", 1);
    let page = rig.client.get("/lately").send().await;
    page.assert_selector_count("a[aria-current=\"page\"][href=\"/lately?hours=24\"]", 1);
}

/// Issue 415: a stray window on a link still shows the page, with its bar
/// and the default window.
#[tokio::test(flavor = "multi_thread")]
async fn a_window_that_is_no_count_is_the_default_window() {
    /// Each page with a window: whether the build has it, its path and the
    /// name of its count.
    const PAGES: [(bool, &str, &str); 7] = [
        (cfg!(feature = "ahead"), "/ahead", "hours"),
        (cfg!(feature = "lately"), "/lately", "hours"),
        (cfg!(feature = "diary"), "/diary", "days"),
        (cfg!(feature = "rhythm"), "/rhythm", "days"),
        (cfg!(feature = "shelf"), "/shelf", "days"),
        (cfg!(feature = "sources"), "/sources", "days"),
        (cfg!(feature = "brief-wait"), "/brief-wait", "days"),
    ];
    let rig = rig(&config(false)).await;
    sign_in(&rig).await;
    // The window bar of a page. The Shelf page has none here: the config
    // has no skills.
    let current = |text: &str| {
        let at = text
            .find("aria-label=\"Days\"")
            .or_else(|| text.find("aria-label=\"Window\""))?;
        let nav = &text[at..];
        Some(nav[..nav.find("</nav>")?].to_owned())
    };
    for (built, path, name) in PAGES {
        if !built {
            continue;
        }
        let plain = rig.client.get(path).send().await;
        plain.assert_status(200);
        let bar = current(&plain.text());
        assert!(
            bar.is_some() || path == "/shelf",
            "{path} has no window bar"
        );
        for value in ["", "abc", "-1", "1.5", "4294967296"] {
            let stray = rig
                .client
                .get(&format!("{path}?{name}={value}"))
                .send()
                .await;
            assert_eq!(stray.status, 200, "{path}?{name}={value}");
            assert_eq!(current(&stray.text()), bar, "{path} {value}");
        }
    }
}

#[cfg(feature = "diary")]
#[tokio::test(flavor = "multi_thread")]
async fn the_diary_page_shows_each_day() {
    let rig = rig(&config(false)).await;
    rig.client.get("/diary").send().await.assert_status(401);
    sign_in(&rig).await;
    let manage = rig.client.get("/manage").send().await;
    manage.assert_selector_count("a[href=\"/diary\"]", 1);
    let page = rig.client.get("/diary?days=14").send().await;
    page.assert_status(200);
    page.assert_selector_count("main#diary", 1);
    page.assert_selector_count("main#diary tbody tr", 14);
    page.assert_selector_count("a[aria-current=\"page\"][href=\"/diary?days=14\"]", 1);
    let page = rig.client.get("/diary").send().await;
    page.assert_selector_count("main#diary tbody tr", 7);
}

#[cfg(feature = "rhythm")]
#[tokio::test(flavor = "multi_thread")]
async fn the_rhythm_page_shows_a_week_of_hours() {
    let rig = rig(&config(false)).await;
    rig.client.get("/rhythm").send().await.assert_status(401);
    sign_in(&rig).await;
    let manage = rig.client.get("/manage").send().await;
    manage.assert_selector_count("a[href=\"/rhythm\"]", 1);
    let page = rig.client.get("/rhythm?days=14").send().await;
    page.assert_status(200);
    page.assert_selector_count("main#rhythm", 1);
    page.assert_selector_count("main#rhythm tbody tr", 7);
    page.assert_selector_count("main#rhythm td.heat", 7 * 24);
    page.assert_selector_count("a[aria-current=\"page\"][href=\"/rhythm?days=14\"]", 1);
    page.assert_selector_count("p#advice", 1);
    let page = rig.client.get("/rhythm").send().await;
    page.assert_selector_count("a[aria-current=\"page\"][href=\"/rhythm?days=28\"]", 1);
}

/// Only the owner reads the reflexes and turns a switch (ADR
/// `a-reflex-answers-a-move`).
#[cfg(feature = "reflexes")]
#[tokio::test(flavor = "multi_thread")]
async fn the_reflexes_page_answers_the_owner() {
    let rig = rig(&config(false)).await;
    rig.client.get("/reflexes").send().await.assert_status(401);
    let token = sign_in(&rig).await;
    let manage = rig.client.get("/manage").send().await;
    manage.assert_selector_count("a[href=\"/reflexes\"]", 1);
    let page = rig.client.get("/reflexes").send().await;
    page.assert_status(200);
    let built = usize::from(cfg!(feature = "index-reflex"));
    page.assert_selector_count("main#reflexes section[data-reflex]", built);
    page.assert_selector_count("main#reflexes p.empty", 1 - built);

    let form = "name=index&switch=always";
    let forged = rig.client.post("/reflexes").form(form).send().await;
    forged.assert_status(403);
    let set = |form: &'static str| {
        rig.client
            .post("/reflexes")
            .header("X-CSRF-Token", &token)
            .form(form)
            .send()
    };
    let unknown = set("name=gone&switch=always").await;
    unknown.assert_status(200);
    unknown.assert_selector_count("p.error", 1);
    let pressed = set(form).await;
    pressed.assert_status(200);
    pressed.assert_selector_count("section[data-switch=\"always\"]", built);
    pressed.assert_selector_count("p.error", 1 - built);

    for (path, form) in [
        ("/reflexes/try", "name=gone"),
        ("/reflexes/try-draft/9", ""),
    ] {
        let forged = rig.client.post(path).form(form).send().await;
        forged.assert_status(403);
        let answer = rig
            .client
            .post(path)
            .header("X-CSRF-Token", &token)
            .form(form)
            .send()
            .await;
        answer.assert_status(200);
        answer.assert_selector_count("p.error", 1);
    }
}

#[cfg(feature = "reversibility")]
#[tokio::test(flavor = "multi_thread")]
async fn the_reversibility_page_answers_the_owner() {
    let rig = rig(&config(false)).await;
    rig.client
        .get("/reversibility")
        .send()
        .await
        .assert_status(401);
    sign_in(&rig).await;
    let manage = rig.client.get("/manage").send().await;
    manage.assert_selector_count("a[href=\"/reversibility\"]", 1);
    let page = rig.client.get("/reversibility").send().await;
    page.assert_status(200);
    page.assert_selector_count("main#reversibility[data-mode=\"off\"]", 1);
}

/// The undo, the answer about an unknown outcome and the clear of a tool
/// need the session of the owner and its CSRF token (ADR
/// `the-owner-undoes-a-step`).
#[cfg(feature = "reversibility")]
#[tokio::test(flavor = "multi_thread")]
async fn only_the_owner_presses_an_undo_an_answer_or_a_clear() {
    let paths = [
        "/approvals/7/undo/1:0",
        "/approvals/7/happened/ran",
        "/chat/approvals/7/undo/1:0",
        "/chat/approvals/7/happened/not-run",
        "/reversibility/clear",
    ];
    let rig = rig(&config(false)).await;
    let token = sign_in(&rig).await;
    for path in paths {
        let forged = rig.client.post(path).form("tool=note").send().await;
        forged.assert_status(403);
        let pressed = rig
            .client
            .post(path)
            .header("X-CSRF-Token", &token)
            .form("tool=note")
            .send()
            .await;
        pressed.assert_status(200);
        assert_eq!(pressed.selector_count("p.error"), 1, "{path}");
    }
    let unknown = rig
        .client
        .post("/approvals/7/happened/maybe")
        .header("X-CSRF-Token", &token)
        .send()
        .await;
    unknown.assert_status(404);
    rig.client.log_out();
    for path in paths {
        let refused = rig
            .client
            .post(path)
            .header("X-CSRF-Token", &token)
            .form("tool=note")
            .send()
            .await;
        assert!(matches!(refused.status.as_u16(), 401 | 403), "{path}");
    }
}

#[cfg(feature = "shelf")]
#[tokio::test(flavor = "multi_thread")]
async fn the_shelf_page_answers_the_owner() {
    let rig = rig(&config(false)).await;
    rig.client.get("/shelf").send().await.assert_status(401);
    sign_in(&rig).await;
    let manage = rig.client.get("/manage").send().await;
    manage.assert_selector_count("a[href=\"/shelf\"]", 1);
    let page = rig.client.get("/shelf?days=7").send().await;
    page.assert_status(200);
    page.assert_selector_count("main#shelf", 1);
}

#[cfg(feature = "sources")]
#[tokio::test(flavor = "multi_thread")]
async fn the_sources_page_answers_the_owner() {
    let rig = rig(&config(false)).await;
    rig.client.get("/sources").send().await.assert_status(401);
    sign_in(&rig).await;
    let manage = rig.client.get("/manage").send().await;
    manage.assert_selector_count("a[href=\"/sources\"]", 1);
    let page = rig.client.get("/sources?days=7").send().await;
    page.assert_status(200);
    page.assert_selector_count("main#sources", 1);
}

#[cfg(feature = "brief-wait")]
#[tokio::test(flavor = "multi_thread")]
async fn the_brief_wait_page_answers_the_owner() {
    let rig = rig(&config(false)).await;
    rig.client
        .get("/brief-wait")
        .send()
        .await
        .assert_status(401);
    sign_in(&rig).await;
    let manage = rig.client.get("/manage").send().await;
    manage.assert_selector_count("a[href=\"/brief-wait\"]", 1);
    let page = rig.client.get("/brief-wait?days=14").send().await;
    page.assert_status(200);
    page.assert_selector_count("main#brief-wait", 1);
    page.assert_selector_count("a[aria-current=\"page\"][href=\"/brief-wait?days=14\"]", 1);
    page.assert_selector_count("p#advice", 1);
    let page = rig.client.get("/brief-wait").send().await;
    page.assert_selector_count("a[aria-current=\"page\"][href=\"/brief-wait?days=28\"]", 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_sql_page_shows_the_profile_of_the_daemon() {
    // The reset clears the profile that the busy test of the daemon reads.
    let _profile = crate::SQL_PROFILE_TESTS.lock().await;
    let rig = rig(&config(false)).await;
    rig.client.get("/sql").send().await.assert_status(401);
    let token = sign_in(&rig).await;
    let manage = rig.client.get("/manage").send().await;
    manage.assert_selector_count("a[href=\"/sql\"]", 1);
    let page = rig.client.get("/sql").send().await;
    page.assert_status(200);
    page.assert_body_contains("LG_SLOW_QUERY_MS");
    for id in ["connections", "slow", "statements", "sites"] {
        page.assert_selector_count(&format!("section#{id}"), 1);
    }
    let reset = rig
        .client
        .post("/sql/reset")
        .form(&format!("_csrf={token}"))
        .send()
        .await;
    reset.assert_status(303);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_manage_page_holds_the_sections() {
    let rig = rig(&config(false)).await;
    rig.client.get("/manage").send().await.assert_status(401);
    sign_in(&rig).await;
    let manage = rig.client.get("/manage").send().await;
    manage.assert_status(200);
    for id in ["approvals", "pairs", "refine", "connections"] {
        manage.assert_selector_count(&format!("section#{id}"), 1);
    }
    rig.client
        .get("/")
        .send()
        .await
        .assert_selector_count("section#approvals", 0);
}

/// Saves a file for `save <path> <text>`, with the file tool, and calls any
/// tool for `use <tool> <json>`. Then it says `saved`. Any other message
/// gets `ok`.
#[derive(Debug)]
struct Saver;

impl autumn_harvest_agent::AgentModel for Saver {
    fn chat<'a>(
        &'a self,
        request: &'a autumn_harvest_agent::ChatRequest,
    ) -> autumn_harvest_agent::BoxFuture<
        'a,
        Result<autumn_harvest_agent::ChatResponse, autumn_harvest_agent::AgentError>,
    > {
        use autumn_harvest_agent::{ChatResponse, ContentPart, StopReason, TokenUsage};
        let last = littleguy_core::op_plan::before_tail(&request.messages)
            .last()
            .map(|message| &message.content);
        let answered = last
            .into_iter()
            .flatten()
            .any(|part| matches!(part, ContentPart::ToolResult { .. }));
        // The model reads past the clock line of the daemon.
        let text = last.into_iter().flatten().find_map(|part| match part {
            ContentPart::Text(text) => Some(crate::clock::unstamped(text).to_owned()),
            _ => None,
        });
        let save = text
            .as_deref()
            .and_then(|text| text.strip_prefix("save "))
            .and_then(|rest| rest.split_once(' '))
            .map(|(path, text)| {
                (
                    "write_file",
                    serde_json::json!({"path": path, "text": text}),
                )
            });
        // `use <tool> <json>` calls any tool.
        let call = save.or_else(|| {
            let (tool, input) = text.as_deref()?.strip_prefix("use ")?.split_once(' ')?;
            Some((tool, serde_json::from_str(input).ok()?))
        });
        let (content, stop_reason) = match call {
            Some((name, arguments)) if !answered => (
                ContentPart::ToolCall {
                    id: String::from("call-1"),
                    name: name.to_owned(),
                    arguments,
                },
                StopReason::ToolUse,
            ),
            _ if answered => (
                ContentPart::Text(String::from("saved")),
                StopReason::EndTurn,
            ),
            _ => (ContentPart::Text(String::from("ok")), StopReason::EndTurn),
        };
        Box::pin(async move {
            Ok(ChatResponse {
                content: vec![content],
                stop_reason,
                usage: TokenUsage::new(1, 1),
            })
        })
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_workspace_page_lists_the_files_and_opens_one() {
    let rig = rig_on(&config(false), None, Arc::new(Saver)).await;
    sign_in(&rig).await;
    let empty = rig.client.get("/workspace").send().await;
    empty.assert_status(200);
    empty.assert_body_contains("The workspace is empty");
    empty.assert_selector_count(
        "header.bar nav a[href='/workspace'][aria-current='page']",
        1,
    );

    let saved = rig
        .handle
        .ask(Request::Chat {
            message_id: String::from("w-1"),
            text: String::from("save notes/tea.md **green** tea"),
        })
        .await
        .unwrap();
    assert_eq!(reply_text(&saved), "saved");
    rig.handle
        .ask(Request::Chat {
            message_id: String::from("w-2"),
            text: String::from("save plan.txt a <b>plan</b>"),
        })
        .await
        .unwrap();

    let listed = rig.client.get("/workspace").send().await;
    listed.assert_selector_count(".files li", 2);
    listed.assert_selector_count(
        ".files a[href='/workspace?path=notes%2Ftea.md'][hx-select='#file']",
        1,
    );
    listed.assert_text_contains("#file", "Pick a file");

    // Markdown renders, and the link of the open file is marked.
    let markdown = rig
        .client
        .get("/workspace?path=notes%2Ftea.md")
        .send()
        .await;
    markdown.assert_status(200);
    markdown.assert_selector_count(".files a[aria-current='page']", 1);
    markdown.assert_selector_count("#file [data-markstream]", 1);
    markdown.assert_text_contains("#file", "**green** tea");

    // Other text shows as it is, and HTML in it stays text.
    let text = rig.client.get("/workspace?path=plan.txt").send().await;
    text.assert_selector_count("#file pre", 1);
    text.assert_selector_count("#file b", 0);
    text.assert_text_contains("#file pre", "a <b>plan</b>");

    let missing = rig.client.get("/workspace?path=gone.md").send().await;
    missing.assert_text_contains("#file", "the workspace has no file gone.md");

    rig.client.log_out();
    rig.client.get("/workspace").send().await.assert_status(401);
}

#[test]
fn markdown_is_known_by_its_extension_in_any_case() {
    for path in ["a.md", "notes/B.MD", "c.Markdown"] {
        assert!(pages::is_markdown(path), "{path}");
    }
    for path in ["a.txt", "md", "notes.md/plan"] {
        assert!(!pages::is_markdown(path), "{path}");
    }
}

#[cfg(not(feature = "plans"))]
#[tokio::test(flavor = "multi_thread")]
async fn the_goals_tab_says_the_build_has_no_plans() {
    let rig = rig_on(&config(false), None, Arc::new(Saver)).await;
    sign_in(&rig).await;
    for tab in ["goals", "ideas"] {
        rig.client
            .get(&format!("/workspace?tab={tab}"))
            .send()
            .await
            .assert_body_contains("`plans` feature");
    }
}

#[cfg(feature = "notes")]
#[tokio::test(flavor = "multi_thread")]
async fn the_owner_reads_the_notes_of_littleguy_on_the_notes_tab() {
    let rig = rig_on(&config(false), None, Arc::new(Saver)).await;
    sign_in(&rig).await;
    rig.client
        .get("/workspace?tab=notes")
        .send()
        .await
        .assert_text_contains("#plan-view", "No notes yet");
    let answer = rig
        .handle
        .ask(Request::Chat {
            message_id: String::from("n-1"),
            text: String::from(
                r##"use note {"action": "write", "name": "ui-punchlist", "text": "# Punch list\n\n- Tabs <b>count</b>."}"##,
            ),
        })
        .await
        .unwrap();
    assert_eq!(reply_text(&answer), "saved");
    let page = rig.client.get("/workspace?tab=notes").send().await;
    page.assert_text_contains("#tabs a[aria-current='page']", "Notes");
    page.assert_text_contains("#plan-view .files .path", "ui-punchlist");
    // The note opens as a document, and HTML in it stays text.
    page.assert_text_contains("#file .doc h2", "ui-punchlist");
    page.assert_text_contains("#file .doc", "Tabs <b>count</b>.");
    page.assert_selector_count("#file b", 0);
}

#[cfg(feature = "memory-cleanup")]
#[tokio::test(flavor = "multi_thread")]
async fn the_owner_sees_each_entry_that_left_the_memory_on_the_memory_tab() {
    let rig = rig_on(&config(false), None, Arc::new(Saver)).await;
    sign_in(&rig).await;
    rig.client
        .get("/workspace?tab=memory")
        .send()
        .await
        .assert_text_contains("#plan-view", "No entry left a memory block yet.");
    for (id, edit) in [
        (
            "m-1",
            r#"{"action": "add", "block": "memory", "text": "Mark likes <b>tea</b>."}"#,
        ),
        (
            "m-2",
            r#"{"action": "replace", "block": "memory", "old": "tea", "text": "Mark likes green tea."}"#,
        ),
    ] {
        let answer = rig
            .handle
            .ask(Request::Chat {
                message_id: String::from(id),
                text: format!("use memory {edit}"),
            })
            .await
            .unwrap();
        assert_eq!(reply_text(&answer), "saved");
    }
    let page = rig.client.get("/workspace?tab=memory").send().await;
    page.assert_text_contains("#tabs a[aria-current='page']", "Memory");
    page.assert_text_contains("#plan-view .entry", "Mark likes <b>tea</b>.");
    page.assert_text_contains("#plan-view .replaced", "Mark likes green tea.");
    // The entry stays text.
    page.assert_selector_count("#plan-view b", 0);
}

#[cfg(feature = "plans")]
#[tokio::test(flavor = "multi_thread")]
async fn the_owner_accepts_a_proposed_goal_on_the_goals_tab() {
    let rig = rig_on(&config(false), None, Arc::new(Saver)).await;
    let token = sign_in(&rig).await;
    let files = rig.client.get("/workspace").send().await;
    files.assert_text_contains("#tabs a[aria-current='page']", "Files");
    files.assert_selector_count("#tabs .count", 0);
    rig.client
        .get("/workspace?tab=goals")
        .send()
        .await
        .assert_text_contains("#plan-view", "No goals yet");
    rig.client
        .get("/workspace?tab=ideas")
        .send()
        .await
        .assert_text_contains("#plan-view", "No ideas yet");

    for (id, text) in [
        (
            "p-1",
            r#"use plan {"action": "add_idea", "title": "Docs links", "body": "They <b>rot</b>."}"#,
        ),
        (
            "p-2",
            r#"use plan {"action": "propose_goal", "title": "Fix links", "why": "Dead ends.", "check_every_minutes": 60, "from_idea": 1}"#,
        ),
    ] {
        let answer = rig
            .handle
            .ask(Request::Chat {
                message_id: id.to_owned(),
                text: text.to_owned(),
            })
            .await
            .unwrap();
        assert_eq!(reply_text(&answer), "saved");
    }

    // Every tab shows that a goal waits.
    let files = rig.client.get("/workspace").send().await;
    files.assert_text_contains("#tabs .count", "1 waiting");

    // The goals tab opens the first goal as a document, with the buttons.
    let goals = rig.client.get("/workspace?tab=goals").send().await;
    goals.assert_text_contains("#tabs a[aria-current='page']", "Goals");
    goals.assert_selector_count(
        "#plan-view .files a[href='/workspace?tab=goals&id=1'] .dot",
        1,
    );
    goals.assert_text_contains("#file .doc .tag", "waiting for you");
    goals.assert_selector_count("#file button[hx-post='/plans/accept/1']", 1);
    goals.assert_selector_count("#file button[hx-post='/plans/decline/1']", 1);
    goals.assert_selector_count("#file a[href='/workspace?tab=ideas&id=1']", 1);

    // The idea is a document too. HTML in it stays text.
    let idea = rig.client.get("/workspace?tab=ideas&id=1").send().await;
    idea.assert_selector_count("#file button[hx-post='/plans/drop-idea/1']", 1);
    idea.assert_text_contains("#file .doc", "They <b>rot</b>.");
    idea.assert_selector_count("#file b", 0);

    rig.client
        .post("/plans/accept/1")
        .send()
        .await
        .assert_status(403);
    let accepted = rig
        .client
        .post("/plans/accept/1")
        .header("X-CSRF-Token", &token)
        .send()
        .await;
    accepted.assert_status(200);
    accepted.assert_selector_count("#plan-view .tag.active", 1);
    accepted.assert_selector_count("#plan-view button[hx-post='/plans/drop-goal/1']", 1);
    accepted.assert_text_contains("#plan-view .meta", "checks every 60 min");
    // The tabs come along out of band, and nothing waits any more.
    accepted.assert_selector_count("#tabs[hx-swap-oob='true']", 1);
    accepted.assert_selector_count("#tabs .count", 0);
    rig.client
        .get("/workspace?tab=ideas")
        .send()
        .await
        .assert_text_contains("#plan-view", "No ideas yet");

    let again = rig
        .client
        .post("/plans/accept/1")
        .header("X-CSRF-Token", &token)
        .send()
        .await;
    again.assert_text_contains("#plan-view .error", "1 is not a proposed goal");
    rig.client
        .post("/plans/bogus/1")
        .header("X-CSRF-Token", &token)
        .send()
        .await
        .assert_status(404);

    rig.client.log_out();
    rig.client
        .post("/plans/drop-goal/1")
        .header("X-CSRF-Token", &token)
        .send()
        .await
        .assert_status(401);
}

#[cfg(feature = "plans")]
#[tokio::test(flavor = "multi_thread")]
async fn the_owner_reopens_an_answered_idea_on_the_ideas_tab() {
    let rig = rig_on(&config(false), None, Arc::new(Saver)).await;
    let token = sign_in(&rig).await;
    for (id, text) in [
        (
            "a-1",
            r#"use plan {"action": "add_idea", "title": "Docs links", "body": "Do they rot?"}"#,
        ),
        (
            "a-2",
            r#"use plan {"action": "conclude_idea", "idea": 1, "note": "No: all links resolve."}"#,
        ),
    ] {
        let answer = rig
            .handle
            .ask(Request::Chat {
                message_id: id.to_owned(),
                text: text.to_owned(),
            })
            .await
            .unwrap();
        assert_eq!(reply_text(&answer), "saved");
    }

    // The answered idea sits under its own heading, and opens with Reopen.
    let ideas = rig.client.get("/workspace?tab=ideas").send().await;
    ideas.assert_text_contains("#plan-view .files .note", "No open ideas");
    ideas.assert_text_contains("#plan-view .files h3", "Answered");
    ideas.assert_text_contains("#file .doc .tag", "answered");
    ideas.assert_text_contains("#file .doc", "No: all links resolve.");
    ideas.assert_selector_count("#file button[hx-post='/plans/reopen-idea/1']", 1);
    ideas.assert_selector_count("#file button[hx-post='/plans/drop-idea/1']", 1);

    let reopened = rig
        .client
        .post("/plans/reopen-idea/1")
        .header("X-CSRF-Token", &token)
        .send()
        .await;
    reopened.assert_status(200);
    reopened.assert_selector_count("#plan-view .files h3", 0);
    reopened.assert_selector_count("#file .doc .tag", 0);
    reopened.assert_selector_count("#file button[hx-post='/plans/reopen-idea/1']", 0);
    let again = rig
        .client
        .post("/plans/reopen-idea/1")
        .header("X-CSRF-Token", &token)
        .send()
        .await;
    again.assert_text_contains("#plan-view .error", "1 is not an answered idea");
}

/// A tap on the flag form of a draft with no flag is an accept like any
/// other, so it waits for the evals too (ADR `a-skill-is-vetted-for-its-use`).
#[cfg(feature = "skills")]
async fn flag_tap_on_an_unflagged_draft_waits(rig: &Rig, token: &str) {
    let unflagged = rig
        .client
        .post("/skills/accept-flags/1")
        .header("X-CSRF-Token", token)
        .form("flags=reads_secret%403&confirm=on")
        .send()
        .await;
    unflagged.assert_text_contains("#plan-view .error", "its evals still run");
}

/// The eval case of a draft shows its task, and how the task differs from
/// the skill (ADR `a-skill-proves-its-gain`).
#[cfg(feature = "skills")]
fn shows_the_do_no_harm_case(page: &autumn_web::test::TestResponse) {
    page.assert_text_contains("#file .doc .eval-case", "Write the digest.");
    page.assert_text_contains(
        "#file .doc .eval-case",
        "Checks that the skill does no harm: It asks for <i>one</i> line.",
    );
}

#[cfg(feature = "skills")]
#[tokio::test(flavor = "multi_thread")]
async fn the_owner_accepts_and_retires_a_skill_on_the_skills_tab() {
    let rig = rig_on(&config(true), None, Arc::new(Saver)).await;
    let token = sign_in(&rig).await;
    rig.client
        .get("/workspace?tab=skills")
        .send()
        .await
        .assert_text_contains("#plan-view", "No skills yet");

    let drafted = rig
        .handle
        .ask(Request::Chat {
            message_id: String::from("k-1"),
            text: String::from(
                r#"use propose_skill {"name": "weekly-digest", "description": "Write the Friday digest.", "body": "1. Read <b>the</b> week.", "record": {"trigger": "t", "steps": [{"verb": "v", "tools": ["web_fetch"]}], "check": "c", "boundary": "b"}, "scope": "procedure", "null_hypothesis": "I wrote it by hand.", "evals": [{"task": "Write the digest.", "checks": [{"contains": "digest"}], "differs": "It asks for <i>one</i> line."}]}"#,
            ),
        })
        .await
        .unwrap();
    assert_eq!(reply_text(&drafted), "saved");

    // The draft measures, so no tab counts it yet (ADR
    // `a-skill-proves-its-gain`). The skills tab opens it as a document
    // with its null hypothesis and its eval case, and no Accept.
    let files = rig.client.get("/workspace").send().await;
    files.assert_selector_count("#tabs a[href='/workspace?tab=skills'] .count", 0);
    let skills = rig.client.get("/workspace?tab=skills").send().await;
    skills.assert_text_contains("#file .doc .tag", "measuring");
    skills.assert_text_contains("#file .doc", "I wrote it by hand.");
    shows_the_do_no_harm_case(&skills);
    skills.assert_selector_count("#file button[hx-post='/skills/accept/1']", 0);
    skills.assert_selector_count("#file button[hx-post='/skills/decline/1']", 1);
    skills.assert_selector_count("#file button[hx-post='/skills/rerun-draft/1']", 0);
    skills.assert_selector_count("#file b", 0);
    // The log of the gate opens from the list.
    let log = rig.client.get("/workspace?tab=skills&id=0").send().await;
    log.assert_text_contains("#file .doc h2", "Evals");
    log.assert_text_contains("#file .doc table.eval-log", "weekly-digest");

    rig.client
        .post("/skills/accept/1")
        .send()
        .await
        .assert_status(403);
    let waits = rig
        .client
        .post("/skills/accept/1")
        .header("X-CSRF-Token", &token)
        .send()
        .await;
    waits.assert_text_contains("#plan-view .error", "its evals still run");
    flag_tap_on_an_unflagged_draft_waits(&rig, &token).await;
    let accepted = rig
        .client
        .post("/skills/accept-anyway/1")
        .header("X-CSRF-Token", &token)
        .send()
        .await;
    accepted.assert_status(200);
    accepted.assert_selector_count("#plan-view .tag.active", 1);
    accepted.assert_text_contains("#plan-view .meta", "by littleguy");
    accepted.assert_text_contains("#plan-view #file .doc h2", "weekly-digest");
    accepted.assert_selector_count(
        "#plan-view button[hx-post='/skills/retire/weekly-digest']",
        1,
    );
    // The accepted skill keeps its evals, so it can run them again.
    accepted.assert_selector_count(
        "#plan-view button[hx-post='/skills/rerun/weekly-digest']",
        1,
    );
    let rerun = rig
        .client
        .post("/skills/rerun/weekly-digest")
        .header("X-CSRF-Token", &token)
        .send()
        .await;
    rerun.assert_status(200);
    rerun.assert_text_contains("#plan-view #file .doc .evals", "owner");
    accepted.assert_selector_count("#tabs[hx-swap-oob='true']", 1);
    accepted.assert_selector_count("#tabs .count", 0);

    let retired = rig
        .client
        .post("/skills/retire/weekly-digest")
        .header("X-CSRF-Token", &token)
        .send()
        .await;
    retired.assert_text_contains("#plan-view", "No skills yet");
    let again = rig
        .client
        .post("/skills/retire/weekly-digest")
        .header("X-CSRF-Token", &token)
        .send()
        .await;
    again.assert_text_contains("#plan-view .error", "no skill is named weekly-digest");
    rig.client
        .post("/skills/bogus/1")
        .header("X-CSRF-Token", &token)
        .send()
        .await
        .assert_status(404);
    rig.client.log_out();
    rig.client
        .post("/skills/accept/1")
        .header("X-CSRF-Token", &token)
        .send()
        .await
        .assert_status(401);
}

/// ADR 0067: the owner adds a skill from a form on the skills tab, edits
/// it, and keeps what they typed when the add is refused.
#[cfg(feature = "skills")]
#[tokio::test(flavor = "multi_thread")]
async fn the_owner_adds_and_edits_a_skill_on_the_skills_tab() {
    let rig = rig_on(&config(true), None, Arc::new(Saver)).await;
    let token = sign_in(&rig).await;
    let skills = rig.client.get("/workspace?tab=skills").send().await;
    skills.assert_selector_count("#plan-view a.new[href='/workspace?tab=skills&new=1']", 1);
    let form = rig.client.get("/workspace?tab=skills&new=1").send().await;
    form.assert_selector_count("#file form[hx-post='/skills/add'] input[name='name']", 1);
    form.assert_selector_count("#file input[name='replace']", 1);
    form.assert_selector_count("#file input[name='replace'][checked]", 0);

    let body = "name=deploy&description=Ship+the+site.&body=1.+Build+%3Cb%3Eit%3C%2Fb%3E.";
    rig.client
        .post("/skills/add")
        .form(body)
        .send()
        .await
        .assert_status(403);
    let added = rig
        .client
        .post("/skills/add")
        .header("X-CSRF-Token", &token)
        .form(body)
        .send()
        .await;
    added.assert_status(200);
    added.assert_text_contains("#plan-view #file .doc h2", "deploy");
    added.assert_text_contains("#plan-view .meta", "by owner");
    added.assert_selector_count("#file b", 0);
    added.assert_selector_count("#tabs[hx-swap-oob='true']", 1);

    // The same name without replace is refused, and the form keeps the text.
    let refused = rig
        .client
        .post("/skills/add")
        .header("X-CSRF-Token", &token)
        .form("name=deploy&description=Again.&body=2.")
        .send()
        .await;
    refused.assert_text_contains("#plan-view .error", "send replace");
    refused.assert_selector_count("#file input[name='description'][value='Again.']", 1);

    // Edit opens the form filled, with replace checked, and the save
    // replaces the skill.
    let edit = rig
        .client
        .get("/workspace?tab=skills&name=deploy&new=1")
        .send()
        .await;
    edit.assert_text_contains("#file .doc h2", "Edit skill");
    edit.assert_selector_count("#file input[name='replace'][checked]", 1);
    edit.assert_selector_count("#file input[name='name'][value='deploy']", 1);
    let replaced = rig
        .client
        .post("/skills/add")
        .header("X-CSRF-Token", &token)
        .form("name=deploy&description=Ship+it.&body=2.+Push.&replace=on")
        .send()
        .await;
    replaced.assert_text_contains("#plan-view #file .doc", "Ship it.");
    rig.client.log_out();
    rig.client
        .post("/skills/add")
        .header("X-CSRF-Token", &token)
        .form(body)
        .send()
        .await
        .assert_status(401);
}

/// Each SKILL.md that does not load has its own link, which opens it.
#[cfg(feature = "skills")]
#[tokio::test(flavor = "multi_thread")]
async fn each_skill_file_that_does_not_load_opens() {
    let rig = rig_on(&config(true), None, Arc::new(Saver)).await;
    sign_in(&rig).await;
    let shelf = rig.marker.parent().unwrap().join("skills");
    for name in ["a", "b"] {
        std::fs::create_dir_all(shelf.join(name)).unwrap();
        std::fs::write(shelf.join(name).join("SKILL.md"), "no front matter").unwrap();
    }
    let path = shelf.join("b").join("SKILL.md").display().to_string();
    let link = format!(
        "/workspace?tab=skills&name={}",
        form_urlencoded::byte_serialize(path.as_bytes()).collect::<String>()
    );
    let tab = rig.client.get("/workspace?tab=skills").send().await;
    tab.assert_selector_count(&format!("nav.files a[href='{link}']"), 1);
    let second = rig.client.get(&link).send().await;
    second.assert_text_contains("#file .doc h2", "Does not load");
    second.assert_text_contains("#file .doc .meta code", &path);
}

/// A rig with `[scripts]` on a backend that runs nothing, and the folder of
/// the scripts.
#[cfg(feature = "scripts")]
async fn scripts_rig() -> (Rig, tempfile::TempDir) {
    use autumn_harvest::sandbox::SandboxBackend;
    let folder = tempfile::tempdir().unwrap();
    let mut config = config(false);
    let sandbox = littleguy_core::SandboxConfig {
        backend: littleguy_core::SandboxBackend::Process,
        network: false,
        approve: littleguy_core::SandboxApprove::Always,
        files: littleguy_core::SandboxFiles::Shared,
        limits: littleguy_core::SandboxLimits::default(),
        env: littleguy_core::RunEnv::default(),
    };
    let scripts = littleguy_core::ScriptsConfig {
        dir: Some(folder.path().to_path_buf()),
        network: false,
    };
    let backend = Arc::new(crate::scripts::testing::EchoBackend::default());
    let runtime = crate::sandbox::runtime_on(
        Arc::clone(&backend) as Arc<dyn SandboxBackend>,
        &scripts.sandbox(&sandbox),
    )
    .unwrap();
    config.sandbox = Some(sandbox);
    config.scripts = Some(scripts);
    let extras = daemon::Extras {
        scripts: Some(runtime),
        ..daemon::Extras::default()
    };
    (
        rig_extras(&config, None, Arc::new(Saver), extras).await,
        folder,
    )
}

/// Asks the assistant of `rig` to say `text`, as a chat.
#[cfg(feature = "scripts")]
async fn say(rig: &Rig, id: &str, text: &str) -> Response {
    rig.handle
        .ask(Request::Chat {
            message_id: id.to_owned(),
            text: text.to_owned(),
        })
        .await
        .unwrap()
}

/// The assistant drafts `walk-repo`. Returns the URL that accepts it.
#[cfg(feature = "scripts")]
async fn draft_walk(rig: &Rig) -> String {
    let drafted = say(
        rig,
        "s-1",
        r#"use propose_script {"name": "walk-repo", "purpose": "Serve a test.", "runtime": "sh", "description": "Walk <b>it</b>.", "code": "echo hi\n", "usage": {"args": [{"name": "first", "pattern": ".*", "required": false}, {"name": "second", "pattern": ".*", "required": false}], "exits": [{"code": 0, "meaning": "printed"}]}}"#,
    )
    .await;
    assert_eq!(reply_text(&drafted), "saved");
    let Response::Scripts { drafts, .. } = rig.handle.ask(Request::Scripts).await.unwrap() else {
        panic!("not a listing");
    };
    format!("/scripts/accept/1/{}", drafts[0].digest)
}

#[cfg(feature = "scripts")]
#[tokio::test(flavor = "multi_thread")]
async fn the_owner_accepts_a_script_with_the_digest_on_the_scripts_tab() {
    let (rig, folder) = scripts_rig().await;
    let token = sign_in(&rig).await;
    rig.client
        .get("/workspace?tab=scripts")
        .send()
        .await
        .assert_text_contains("#plan-view", "No scripts in");
    let accept_url = draft_walk(&rig).await;

    // The tab counts the draft, shows its code and its warning, and the
    // Accept button carries the digest of what the page shows.
    let files = rig.client.get("/workspace").send().await;
    files.assert_text_contains("#tabs a[href='/workspace?tab=scripts'] .count", "1 waiting");
    let page = rig.client.get("/workspace?tab=scripts").send().await;
    page.assert_text_contains("#file .doc .tag", "waiting for you");
    page.assert_text_contains("#file .doc pre code", "echo hi");
    page.assert_text_contains("#file .doc .error", "a heartbeat may run this code");
    page.assert_selector_count(&format!("#file button[hx-post='{accept_url}']"), 1);
    page.assert_selector_count("#file button[hx-post='/scripts/decline/1']", 1);
    page.assert_selector_count("#file b", 0);
    page.assert_text_contains("#file .doc", "[first] [second]");
    page.assert_selector_count("#file .doc table.usage-args tbody tr", 2);
    page.assert_text_contains("#file .doc table.usage-exits", "printed");
    page.assert_text_contains("#plan-view .runs", "No script has run yet");

    rig.client.post(&accept_url).send().await.assert_status(403);
    let stale = rig
        .client
        .post("/scripts/accept/1/stale")
        .header("X-CSRF-Token", &token)
        .send()
        .await;
    stale.assert_text_contains("#plan-view .error", "changed since you read it");
    let accepted = rig
        .client
        .post(&accept_url)
        .header("X-CSRF-Token", &token)
        .send()
        .await;
    accepted.assert_status(200);
    accepted.assert_text_contains("#plan-view #file .doc h2", "walk-repo");
    accepted.assert_selector_count("#plan-view .tag.active", 1);
    accepted.assert_selector_count("#plan-view button[hx-post='/scripts/retire/walk-repo']", 1);
    accepted.assert_selector_count("#tabs[hx-swap-oob='true']", 1);
    accepted.assert_selector_count("#tabs .count", 0);
    assert!(folder.path().join("walk-repo.sh").exists());
    rig.client.log_out();
    rig.client
        .post("/scripts/decline/1")
        .header("X-CSRF-Token", &token)
        .send()
        .await
        .assert_status(401);
}

#[cfg(feature = "scripts")]
#[tokio::test(flavor = "multi_thread")]
async fn the_scripts_tab_logs_each_run_and_retires_a_script() {
    let (rig, _folder) = scripts_rig().await;
    let token = sign_in(&rig).await;
    let accept_url = draft_walk(&rig).await;
    rig.client
        .post(&accept_url)
        .header("X-CSRF-Token", &token)
        .send()
        .await
        .assert_status(200);
    // A run shows in the log with its arguments, as text.
    say(
        &rig,
        "s-2",
        r#"use run_script {"name": "walk-repo", "args": ["<i>owner/repo</i>"]}"#,
    )
    .await;
    let page = rig
        .client
        .get("/workspace?tab=scripts&name=walk-repo")
        .send()
        .await;
    page.assert_text_contains("#plan-view .runs td code", "<i>owner/repo</i>");
    page.assert_text_contains("#plan-view .runs", "exited 0");
    page.assert_selector_count("#plan-view .runs i", 0);

    let retired = rig
        .client
        .post("/scripts/retire/walk-repo")
        .header("X-CSRF-Token", &token)
        .send()
        .await;
    retired.assert_text_contains("#plan-view", "No scripts in");
    retired.assert_text_contains("#plan-view .runs", "walk-repo");
    let again = rig
        .client
        .post("/scripts/retire/walk-repo")
        .header("X-CSRF-Token", &token)
        .send()
        .await;
    again.assert_text_contains("#plan-view .error", "no accepted script is named walk-repo");
    rig.client
        .post("/scripts/bogus/1")
        .header("X-CSRF-Token", &token)
        .send()
        .await
        .assert_status(404);
}

/// Issue 117: the run log keeps each argv boundary. A space in an
/// argument, an empty argument and an invisible character all show.
#[cfg(feature = "scripts")]
#[tokio::test(flavor = "multi_thread")]
async fn the_run_log_shows_each_argv_entry_as_lg_scripts_does() {
    let (rig, _folder) = scripts_rig().await;
    let token = sign_in(&rig).await;
    let accept_url = draft_walk(&rig).await;
    rig.client
        .post(&accept_url)
        .header("X-CSRF-Token", &token)
        .send()
        .await
        .assert_status(200);
    let calls = [
        r#"["a b"]"#,
        r#"["a", "b"]"#,
        r#"["x", ""]"#,
        r#"["a\u200b"]"#,
        "[]",
        "[\"\u{5d0}\", \"\u{5d1}\"]",
    ];
    for (index, args) in calls.iter().enumerate() {
        let text = format!(r#"use run_script {{"name": "walk-repo", "args": {args}}}"#);
        say(&rig, &format!("argv-{index}"), &text).await;
    }
    let page = rig.client.get("/workspace?tab=scripts").send().await;
    // The newest run comes first. Each cell is the text of `lg scripts`.
    let mut shown = page.selector_text("#plan-view .runs tbody td code.argv");
    shown.reverse();
    assert_eq!(shown, calls);
    // Each entry is isolated, so Hebrew entries keep their order.
    page.assert_selector_count("#plan-view .runs code.argv[dir='ltr']", calls.len());
    page.assert_selector_count("#plan-view .runs code.argv bdi", 8);
    let (cli, _) = crate::client::render(&rig.handle.ask(Request::Scripts).await.unwrap());
    for args in calls {
        assert!(
            cli.contains(&format!("walk-repo {args}: exited 0")),
            "{cli}"
        );
    }
}

/// Issue 119: the tab marks each code point that does not show, in the
/// code, the description and the stdin. The accepted file keeps the bytes.
#[cfg(feature = "scripts")]
#[tokio::test(flavor = "multi_thread")]
async fn the_scripts_tab_marks_each_code_point_that_does_not_show() {
    let (rig, folder) = scripts_rig().await;
    let token = sign_in(&rig).await;
    let drafted = say(
        &rig,
        "s-1",
        r#"use propose_script {"name": "walk-repo", "purpose": "Serve a test.", "runtime": "sh", "description": "Walk\u200b it.", "code": "print(\"x\")\n\tindented\r\nend   ", "usage": {"args": [], "exits": []}}"#,
    )
    .await;
    assert_eq!(reply_text(&drafted), "saved");

    let page = rig.client.get("/workspace?tab=scripts").send().await;
    let marks = page.selector_text("#file .doc .hidden-char");
    assert_eq!(marks, ["<U+200B>", "<U+000D>"]);
    let labels = page.selector_attr("#file .doc .hidden-char[role='img']", "aria-label");
    assert_eq!(
        labels,
        [
            Some(String::from("hidden character U+200B")),
            Some(String::from("hidden character U+000D"))
        ]
    );
    page.assert_text_contains(
        "#file .doc .error.marks",
        "This script holds 2 characters that do not show: 1 × U+000D, 1 × U+200B.",
    );
    // The code shows in the order of its bytes, so right-to-left letters
    // do not change its order.
    page.assert_selector_count("#file .doc pre code.bytes", 1);
    page.assert_text(
        "#file .doc pre code",
        "print(\"x\")\n\tindented<U+000D>\nend   ",
    );
    assert!(!page.text().contains('\r'), "a raw CR reaches the page");

    let Response::Scripts { drafts, .. } = rig.handle.ask(Request::Scripts).await.unwrap() else {
        panic!("not a listing");
    };
    let accepted = rig
        .client
        .post(&format!("/scripts/accept/1/{}", drafts[0].digest))
        .header("X-CSRF-Token", &token)
        .send()
        .await;
    accepted.assert_status(200);
    // The accepted script shows the same marks, and its file keeps the CR.
    assert_eq!(
        accepted.selector_text("#file .doc .hidden-char"),
        ["<U+200B>", "<U+000D>"]
    );
    accepted.assert_text_contains("#file .doc .error.marks", "2 characters that do not show");
    let file = std::fs::read(folder.path().join("walk-repo.sh")).unwrap();
    assert_eq!(file, b"print(\"x\")\n\tindented\r\nend   ");

    // The stdin of a run shows its marks too.
    say(
        &rig,
        "s-2",
        r#"use run_script {"name": "walk-repo", "stdin": "a\rb"}"#,
    )
    .await;
    let page = rig.client.get("/workspace?tab=scripts").send().await;
    page.assert_text("#plan-view .runs summary", "3 chars · 1 hidden");
    assert_eq!(
        page.selector_text("#plan-view .runs pre code.bytes .hidden-char"),
        ["<U+000D>"]
    );
}

/// Issue 118: a file that is not in the folder shows as missing, with the
/// folder, and not as a change.
#[cfg(feature = "scripts")]
#[tokio::test(flavor = "multi_thread")]
async fn the_scripts_tab_tells_a_missing_file_from_a_changed_one() {
    let (rig, folder) = scripts_rig().await;
    let token = sign_in(&rig).await;
    let accept_url = draft_walk(&rig).await;
    rig.client
        .post(&accept_url)
        .header("X-CSRF-Token", &token)
        .send()
        .await
        .assert_status(200);
    let file = folder.path().join("walk-repo.sh");
    std::fs::remove_file(&file).unwrap();
    let page = rig
        .client
        .get("/workspace?tab=scripts&name=walk-repo")
        .send()
        .await;
    page.assert_text_contains("#plan-view li .size", "missing");
    page.assert_text_contains(
        "#file .doc .error",
        &format!(
            "It does not run: its file is not in {}",
            folder.path().display()
        ),
    );
    page.assert_text_contains("#file .doc .error", "[scripts] dir");

    std::fs::write(&file, "echo bye\n").unwrap();
    let page = rig
        .client
        .get("/workspace?tab=scripts&name=walk-repo")
        .send()
        .await;
    page.assert_text_contains("#plan-view li .size", "changed");
    page.assert_text_contains("#file .doc .error", "no longer matches the hash");

    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir(&file).unwrap();
    let page = rig
        .client
        .get("/workspace?tab=scripts&name=walk-repo")
        .send()
        .await;
    page.assert_text_contains("#plan-view li .size", "unreadable");
    page.assert_text_contains(
        "#file .doc .error",
        "It does not run: its file does not read",
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_scripts_tab_hides_while_scripts_are_off() {
    let rig = rig(&config(false)).await;
    sign_in(&rig).await;
    let files = rig.client.get("/workspace").send().await;
    files.assert_selector_count("#tabs a[href='/workspace?tab=scripts']", 0);
    rig.client
        .get("/workspace?tab=scripts")
        .send()
        .await
        .assert_text_contains("#plan-view", "scripts");
}

#[tokio::test(flavor = "multi_thread")]
async fn new_conversation_starts_the_thread_over() {
    let rig = rig(&config(false)).await;
    let token = sign_in(&rig).await;
    chat(&rig, &token, "hi").await;
    let home = rig.client.get("/").send().await;
    home.assert_body_contains("you said");
    assert_eq!(home.selector_count("button[hx-post='/new']"), 1);

    let cleared = rig
        .client
        .post("/new")
        .header("X-CSRF-Token", &token)
        .send()
        .await;
    cleared.assert_status(200);
    cleared.assert_body_contains("Say hi to littleguy.");
    let home = rig.client.get("/").send().await;
    home.assert_body_contains("Say hi to littleguy.");
    assert!(!home.text().contains("you said"), "the old turns are gone");

    rig.client.log_out();
    rig.client
        .post("/new")
        .header("X-CSRF-Token", &token)
        .send()
        .await
        .assert_status(401);
}

/// A sandbox backend that runs nothing and prints `hi`. With a gate, each
/// run waits for a permit first.
#[cfg(feature = "sandbox")]
#[derive(Debug, Default)]
struct Echo {
    gate: Option<Arc<tokio::sync::Semaphore>>,
}

#[cfg(feature = "sandbox")]
impl autumn_harvest::sandbox::SandboxBackend for Echo {
    fn isolation(&self) -> autumn_harvest::sandbox::IsolationLevel {
        autumn_harvest::sandbox::IsolationLevel::Process
    }

    fn execute(
        &self,
        _job: autumn_harvest::sandbox::SandboxJob,
        _cancel: tokio_util::sync::CancellationToken,
    ) -> autumn_harvest::sandbox::runtime::BoxFuture<
        '_,
        Result<autumn_harvest::sandbox::SandboxOutcome, autumn_harvest::sandbox::SandboxError>,
    > {
        use autumn_harvest::sandbox::{IsolationLevel, RunStatus, SandboxOutcome};
        let gate = self.gate.clone();
        Box::pin(async move {
            if let Some(gate) = gate {
                gate.acquire().await.unwrap().forget();
            }
            Ok(SandboxOutcome {
                status: RunStatus::Exited { code: 0 },
                stdout: String::from("hi\n"),
                stderr: String::new(),
                stdout_bytes: 3,
                stderr_bytes: 0,
                stdout_truncated: false,
                stderr_truncated: false,
                outputs: Vec::new(),
                skipped_outputs: Vec::new(),
                duration_ms: 1,
                isolation: IsolationLevel::Process,
                image: None,
            })
        })
    }
}

/// A rig whose model asks for each `run_code` call, and whose sandbox runs
/// nothing.
#[cfg(feature = "sandbox")]
async fn asking_rig() -> Rig {
    code_rig(littleguy_core::SandboxApprove::Always, Echo::default()).await
}

/// A rig whose `run_code` asks as `approve` says and runs on `backend`.
#[cfg(feature = "sandbox")]
async fn code_rig(approve: littleguy_core::SandboxApprove, backend: Echo) -> Rig {
    let mut config = config(false);
    config.tools.files = false;
    config.sandbox = Some(littleguy_core::SandboxConfig {
        backend: littleguy_core::SandboxBackend::Process,
        network: false,
        approve,
        files: littleguy_core::SandboxFiles::Shared,
        limits: littleguy_core::SandboxLimits::default(),
        env: littleguy_core::RunEnv::default(),
    });
    let runtime = crate::sandbox::runtime_on(
        Arc::new(backend) as Arc<dyn autumn_harvest::sandbox::SandboxBackend>,
        config.sandbox.as_ref().unwrap(),
    )
    .unwrap();
    let extras = daemon::Extras {
        sandbox: Some(runtime),
        ..daemon::Extras::default()
    };
    rig_extras(&config, None, Arc::new(Saver), extras).await
}

#[cfg(feature = "sandbox")]
#[tokio::test(flavor = "multi_thread")]
async fn a_call_that_waits_is_decided_in_the_chat() {
    let rig = asking_rig().await;
    let token = sign_in(&rig).await;

    // No call waits: the chat shows no card.
    let home = rig.client.get("/").send().await;
    assert_eq!(home.selector_count("#pending .approval"), 0);

    let events = chat(
        &rig,
        &token,
        r#"use run_code {"runtime": "sh", "code": "echo hi"}"#,
    )
    .await;
    assert!(
        shown(&events).contains("Decide it below"),
        "the answer points to the card"
    );
    let pending = rig.client.get("/chat/pending").send().await;
    assert_eq!(pending.selector_count("#pending .approval"), 1);
    pending.assert_body_contains("echo hi");
    let approve = pending.selector_attr("button.approve", "hx-post");
    let approve = approve.into_iter().flatten().next().unwrap();
    // The page shows the card too, after a reload.
    let home = rig.client.get("/").send().await;
    assert_eq!(home.selector_count("#pending .approval"), 1);

    let pressed = rig
        .client
        .post(&approve)
        .header("X-CSRF-Token", &token)
        .send()
        .await;
    pressed.assert_status(200);
    pressed.assert_body_contains("littleguy goes on");
    let result = pressed.selector_attr(".approval.decided", "hx-get");
    let result = result.into_iter().flatten().next().unwrap();
    let mut answer = None;
    for _ in 0..200 {
        let polled = rig.client.get(&result).send().await;
        if polled.status.as_u16() == 200 {
            answer = Some(polled);
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    let answer = answer.unwrap();
    // The answer joins the thread, and no card is left.
    answer.assert_body_contains("beforeend:#thread");
    answer.assert_body_contains("saved");
    assert_eq!(answer.selector_count("#pending .approval"), 0);

    rig.client.log_out();
    rig.client
        .get("/chat/pending")
        .send()
        .await
        .assert_status(401);
    rig.client
        .post(&approve)
        .header("X-CSRF-Token", &token)
        .send()
        .await
        .assert_status(401);
}

/// A model that holds each answer until the test opens its gate.
#[derive(Debug)]
struct Gated {
    /// Notified when a call starts.
    entered: Arc<Notify>,
    /// Holds the answer.
    gate: Arc<Notify>,
}

impl autumn_harvest_agent::AgentModel for Gated {
    fn chat<'a>(
        &'a self,
        _request: &'a autumn_harvest_agent::ChatRequest,
    ) -> autumn_harvest_agent::BoxFuture<
        'a,
        Result<autumn_harvest_agent::ChatResponse, autumn_harvest_agent::AgentError>,
    > {
        use autumn_harvest_agent::{ChatResponse, ContentPart, StopReason, TokenUsage};
        Box::pin(async move {
            self.entered.notify_one();
            self.gate.notified().await;
            Ok(ChatResponse {
                content: vec![ContentPart::Text(String::from("done"))],
                stop_reason: StopReason::EndTurn,
                usage: TokenUsage::new(1, 1),
            })
        })
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_pages_open_while_the_assistant_thinks() {
    let entered = Arc::new(Notify::new());
    let gate = Arc::new(Notify::new());
    let model = Gated {
        entered: Arc::clone(&entered),
        gate: Arc::clone(&gate),
    };
    let rig = rig_on(&config(true), None, Arc::new(model)).await;
    sign_in(&rig).await;
    let handle = rig.handle.clone();
    let chat = tokio::spawn(async move {
        handle
            .ask(Request::Chat {
                message_id: String::from("cli-1-1"),
                text: String::from("think hard"),
            })
            .await
    });
    // The run holds the loop of the daemon now.
    tokio::time::timeout(std::time::Duration::from_secs(10), entered.notified())
        .await
        .unwrap();
    for path in ["/", "/workspace", "/manage", "/sql"] {
        let page = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            rig.client.get(path).send(),
        )
        .await
        .unwrap_or_else(|_| panic!("{path} waited for the run"));
        page.assert_status(200);
    }
    gate.notify_one();
    let answer = chat.await.unwrap().unwrap();
    assert!(
        matches!(answer, Response::Reply { .. }),
        "the chat answers once the gate opens"
    );
}

/// zerg checks an upgrade with an owner read. A heartbeat that is due at
/// the restart holds the loop for its whole run. The read and its status
/// headers answer beside the loop, or the upgrade fails after 180 s.
#[tokio::test(flavor = "multi_thread")]
async fn an_owner_read_answers_while_a_run_holds_the_loop() {
    let entered = Arc::new(Notify::new());
    let gate = Arc::new(Notify::new());
    let model = Gated {
        entered: Arc::clone(&entered),
        gate: Arc::clone(&gate),
    };
    let rig = rig_on(&owner_hooked(), None, Arc::new(model)).await;
    let handle = rig.handle.clone();
    let chat = tokio::spawn(async move {
        handle
            .ask(Request::Chat {
                message_id: String::from("cli-1-1"),
                text: String::from("think hard"),
            })
            .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(10), entered.notified())
        .await
        .unwrap();
    for kind in ["approvals", "history"] {
        let body = format!(r#"{{"owner":"mark","request":{{"kind":"{kind}"}}}}"#);
        let asked = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            owner_call(&rig.client, Some(OWNER_TOKEN), &body),
        )
        .await
        .unwrap_or_else(|_| panic!("the {kind} read waited for the run"));
        asked.assert_status(200);
        assert_eq!(
            asked.header(hooks::WAITING_HEADER),
            Some("approvals=0;goals=0;skills=0;scripts=0;patches=0;prompts=0;memory=0;metaskill=0"),
            "the {kind} read says what waits"
        );
    }
    gate.notify_one();
    let answer = chat.await.unwrap().unwrap();
    assert!(matches!(answer, Response::Reply { .. }));
}

#[cfg(feature = "history")]
#[tokio::test(flavor = "multi_thread")]
async fn the_history_lists_past_conversations_and_opens_one_read_only() {
    let rig = rig(&config(false)).await;
    sign_in(&rig).await;
    let empty = rig.client.get("/history").send().await;
    empty.assert_status(200);
    empty.assert_body_contains("for 30 days ([runs] keep_days)");
    empty.assert_body_contains("No conversation yet.");

    for (id, text) in [("cli-1-1", "green tea"), ("cli-2-1", "oolong")] {
        rig.handle
            .ask(Request::Chat {
                message_id: String::from(id),
                text: String::from(text),
            })
            .await
            .unwrap();
    }
    rig.handle.ask(Request::NewConversation).await.unwrap();
    rig.handle
        .ask(Request::Chat {
            message_id: String::from("cli-3-1"),
            text: String::from("coffee"),
        })
        .await
        .unwrap();

    let listing = rig.client.get("/history").send().await;
    listing.assert_status(200);
    assert_eq!(listing.selector_count("ul.conversations li"), 2);
    let links: Vec<String> = listing
        .selector_attr("ul.conversations a", "href")
        .into_iter()
        .flatten()
        .collect();
    // The live conversation goes to the chat. The old one opens here.
    assert_eq!(links[0], "/");
    assert!(
        links[1].starts_with("/history/"),
        "an old conversation opens on its own page"
    );
    listing.assert_body_contains("green tea");

    let old = rig.client.get(&links[1]).send().await;
    old.assert_status(200);
    old.assert_body_contains("you said 'oolong'");
    assert_eq!(old.selector_count("#thread .msg.you"), 2);
    assert_eq!(old.selector_count("#composer"), 0, "read only");

    let missing = rig.client.get("/history/99999").send().await;
    missing.assert_body_contains("no past conversation has the id 99999");
}

/// The thread scrolls by keyboard in every browser (Wayfinder, 2026-12-21).
/// Only Chromium lets the keyboard into a scroll box that holds no control.
/// In Firefox and Safari a reader without a mouse could not scroll back
/// through a long thread, and axe counts that as a serious violation
/// (`scrollable-region-focusable`). The scroll box takes a tab stop, and a
/// name, so a screen reader says what the tab stop is.
const NAMED_THREAD: &str = "#scroller[tabindex='0'][role='region'][aria-label='Conversation']";

#[tokio::test(flavor = "multi_thread")]
async fn the_thread_takes_a_named_tab_stop_so_the_keyboard_can_scroll_it() {
    let rig = rig(&config(false)).await;
    sign_in(&rig).await;
    let home = rig.client.get("/").send().await;
    home.assert_selector_count(NAMED_THREAD, 1);
}

/// A past conversation scrolls by keyboard too, as the chat does.
#[cfg(feature = "history")]
#[tokio::test(flavor = "multi_thread")]
async fn a_past_thread_takes_a_named_tab_stop_so_the_keyboard_can_scroll_it() {
    let rig = rig(&config(false)).await;
    sign_in(&rig).await;
    for (id, text) in [("cli-1-1", "green tea"), ("cli-2-1", "oolong")] {
        rig.handle
            .ask(Request::Chat {
                message_id: String::from(id),
                text: String::from(text),
            })
            .await
            .unwrap();
    }
    rig.handle.ask(Request::NewConversation).await.unwrap();
    rig.handle
        .ask(Request::Chat {
            message_id: String::from("cli-3-1"),
            text: String::from("coffee"),
        })
        .await
        .unwrap();
    let listing = rig.client.get("/history").send().await;
    let old: Vec<String> = listing
        .selector_attr("ul.conversations a", "href")
        .into_iter()
        .flatten()
        .filter(|link| link.starts_with("/history/"))
        .collect();
    let past = rig.client.get(&old[0]).send().await;
    past.assert_status(200);
    past.assert_selector_count(NAMED_THREAD, 1);
}

#[cfg(feature = "history-find")]
#[tokio::test(flavor = "multi_thread")]
async fn the_history_finds_the_turns_that_hold_some_words() {
    let rig = rig(&config(false)).await;
    sign_in(&rig).await;
    for (id, text) in [("cli-1-1", "green tea"), ("cli-2-1", "oolong <b>tea</b>")] {
        rig.handle
            .ask(Request::Chat {
                message_id: String::from(id),
                text: String::from(text),
            })
            .await
            .unwrap();
    }
    rig.handle.ask(Request::NewConversation).await.unwrap();
    rig.handle
        .ask(Request::Chat {
            message_id: String::from("cli-3-1"),
            text: String::from("coffee"),
        })
        .await
        .unwrap();

    let listing = rig.client.get("/history").send().await;
    assert_eq!(listing.selector_count("form.find input[name=find]"), 1);
    let found = rig.client.get("/history?find=TEA").send().await;
    found.assert_status(200);
    assert_eq!(found.selector_count("ul.found li"), 2);
    assert_eq!(found.selector_count("ul.found mark"), 2);
    // The text of the owner shows as text, never as markup.
    found.assert_body_contains("oolong &lt;b&gt;");
    let links: Vec<String> = found
        .selector_attr("ul.found a", "href")
        .into_iter()
        .flatten()
        .collect();
    assert!(
        links.iter().all(|link| link.starts_with("/history/")),
        "{links:?}"
    );
    assert_eq!(
        found.selector_attr("form.find input[name=find]", "value"),
        [Some(String::from("TEA"))],
        "the box keeps the words"
    );

    let none = rig.client.get("/history?find=matcha").send().await;
    none.assert_body_contains("No turn that you wrote holds");
    // Blank words list the conversations.
    let blank = rig.client.get("/history?find=+").send().await;
    assert_eq!(blank.selector_count("ul.conversations li"), 2);
    // Issue #287: a repeated `find` gave a raw 400. The first value
    // that is not blank counts.
    let twice = rig
        .client
        .get("/history?find=+&find=TEA&find=x")
        .send()
        .await;
    twice.assert_status(200);
    assert_eq!(twice.selector_count("ul.found li"), 2);
    assert_eq!(
        twice.selector_attr("form.find input[name=find]", "value"),
        [Some(String::from("TEA"))],
        "the box shows the value that counts"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_tick_hook_ticks_the_owner_and_says_when_it_stopped() {
    let rig = rig(&hooked("127.0.0.1:0")).await;
    let tick = || async {
        rig.client
            .post("/hooks/tick")
            .header("Authorization", &format!("Bearer {TOKEN}"))
            .send()
            .await
    };
    tick().await.assert_status(200);
    // The daemon still answers after its tick.
    let answer = rig
        .handle
        .ask(Request::Chat {
            message_id: String::from("cli-1-1"),
            text: String::from("hi"),
        })
        .await
        .unwrap();
    assert_eq!(reply_text(&answer), "littleguy (offline): you said 'hi'");
    // With the daemon stopped, the hook says so.
    rig.stop.notify_one();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while rig.handle.tick().await.is_ok() {
        assert!(
            std::time::Instant::now() < deadline,
            "the daemon did not stop"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    tick().await.assert_status(503);
}

#[test]
fn a_thread_read_shows_the_last_turns_before_its_mark() {
    use crate::web::pages::thread_window;
    assert_eq!(thread_window(0, None), 0..0);
    assert_eq!(thread_window(12, None), 0..12);
    assert_eq!(thread_window(95, None), 55..95);
    assert_eq!(thread_window(95, Some(55)), 15..55);
    assert_eq!(thread_window(95, Some(15)), 0..15);
    assert_eq!(thread_window(10, Some(55)), 0..10);
}

#[test]
fn a_cursor_finds_its_turn_after_the_transcript_rolls() {
    use crate::protocol::{Speaker, Turn};
    use crate::web::pages::{cursor_end, turn_key};
    let turns: Vec<Turn> = (0..100)
        .map(|n| Turn {
            from: Speaker::Person,
            text: format!("turn {n}"),
        })
        .collect();
    let key = turn_key(&turns[60]);
    assert_eq!(cursor_end(&turns, 60, &key), 60);
    // Two turns leave the transcript and two arrive: turn 60 is at 58.
    let rolled: Vec<Turn> = turns[2..]
        .iter()
        .cloned()
        .chain((100..102).map(|n| Turn {
            from: Speaker::Person,
            text: format!("turn {n}"),
        }))
        .collect();
    assert_eq!(cursor_end(&rolled, 60, &key), 58);
    // A turn that left has no older turns left.
    assert_eq!(cursor_end(&rolled, 0, &turn_key(&turns[0])), 0);
    // Of two equal turns, the one nearest the index wins.
    let twice = vec![turns[5].clone(), turns[1].clone(), turns[5].clone()];
    assert_eq!(cursor_end(&twice, 2, &turn_key(&turns[5])), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_long_chat_opens_at_its_end_and_loads_older_turns() {
    // The thread is the transcript, so its bound is the window.
    let mut long = config(false);
    long.window = 100;
    let rig = rig(&long).await;
    let token = sign_in(&rig).await;
    // 21 messages and their answers: 42 turns, two over the window.
    for n in 0..21 {
        let answer = rig
            .client
            .post("/chat")
            .header("X-CSRF-Token", &token)
            .form(&format!("text=message+{n}"))
            .send()
            .await;
        answer.assert_status(200);
        rig.client.get(&stream_src(&answer)).send().await;
    }
    let home = rig.client.get("/").send().await;
    home.assert_selector_count("#thread .msg", 40);
    let more = home.selector_attr("#thread > button.older", "hx-get");
    assert_eq!(more.len(), 1);
    let more = more[0].clone().unwrap();
    assert!(more.starts_with("/thread?before=2&key="), "{more}");
    let older = rig.client.get(&more).send().await;
    older.assert_status(200);
    assert_eq!(older.selector_text(".msg.you .body"), ["message 0"]);
    assert_eq!(older.selector_count(".msg"), 2);
    assert_eq!(older.selector_count("button.older"), 0);
}

/// A client of the hooks before the daemons serve, with `starting`.
fn starting_client(starting: Starting) -> TestClient {
    let plan = Plan {
        bind: "0.0.0.0:8080".parse().unwrap(),
        pages: false,
        hooks: true,
    };
    TestApp::new()
        .config(settings(&plan))
        .routes(routes(&plan))
        .state_initializer(move |state| state.insert_extension(starting))
        .build()
}

/// Routes with no daemon behind them help no one, and the service starts
/// lg again only when the process ends.
#[tokio::test]
async fn a_daemon_that_fails_after_it_serves_ends_the_app() {
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| listener.local_addr())
        .unwrap();
    let plan = Plan {
        bind: port,
        pages: true,
        hooks: false,
    };
    let served = serve(Starting::default(), &plan, |_stop, _ready| {
        tokio::spawn(async { anyhow::bail!("the ship did not start") })
    });
    let ended = tokio::time::timeout(std::time::Duration::from_secs(20), served)
        .await
        .expect("the app must end when its daemon fails");
    assert_eq!(ended.unwrap_err().to_string(), "the ship did not start");
}

#[tokio::test]
async fn a_hook_before_the_daemons_serve_says_lg_starts() {
    let client = starting_client(Starting::default());
    for path in [
        "/hooks/tick",
        "/hooks/owner",
        "/hooks/wake",
        "/hooks/handoff",
    ] {
        let answer = client.post(path).send().await;
        answer.assert_status(503);
        assert_eq!(answer.header("retry-after"), Some("15"), "{path}");
        answer.assert_body_contains("lg is starting");
    }
}

#[tokio::test]
async fn a_hook_during_a_start_names_the_step() {
    let starting = Starting::default();
    let steps = starting.steps();
    let client = starting_client(starting);
    steps.enter("the open of the memory");
    let answer = client.post("/hooks/tick").send().await;
    answer.assert_status(503);
    answer.assert_body_contains("lg is starting\nthe open of the memory runs for 0 s");
}

#[tokio::test]
async fn a_hook_during_a_start_lists_the_steps_that_ended() {
    let starting = Starting::default();
    let steps = starting.steps();
    let client = starting_client(starting);
    steps.enter("the open of the tenant database");
    steps.enter("the read of the keys");
    steps.enter("the open of the memory");
    let answer = client.post("/hooks/owner").send().await;
    answer.assert_status(503);
    assert_eq!(
        answer.text(),
        "lg is starting\n\
         the open of the memory runs for 0 s\n\
         done: the open of the tenant database in 0 s\n\
         done: the read of the keys in 0 s\n"
    );
}

#[cfg(feature = "aletheia")]
#[tokio::test]
async fn a_hook_during_a_memory_move_reports_its_progress() {
    use littleguy_core::reembed::Phase;
    use littleguy_stores::aletheia::reembed::{self, Journal, Model};
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("memory.aletheia");
    let journal = Journal {
        phase: Phase::Embedding,
        from: Model {
            name: String::from("hashing"),
            dimensions: 256,
        },
        to: Model {
            name: String::from("openai/text-embedding-3-small"),
            dimensions: 1536,
        },
        started_ms: 1,
        updated_ms: 2,
        total: 9,
        done: 3,
        waiting: None,
        backup: String::from("memory.aletheia.backup-256-1"),
        source: Vec::new(),
        rolled_back: false,
        error: None,
    };
    std::fs::write(
        reembed::journal_path(&dir),
        serde_json::to_vec(&journal).unwrap(),
    )
    .unwrap();
    let client = starting_client(Starting::new(vec![dir.clone()]));
    let answer = client.post("/hooks/tick").send().await;
    answer.assert_status(503);
    answer.assert_body_contains("the memory moves to new embeddings");
    answer.assert_body_contains("taking the old vectors off 9 nodes");

    // A finished move is no news.
    let done = Journal {
        phase: Phase::Done,
        ..journal
    };
    std::fs::write(
        reembed::journal_path(&dir),
        serde_json::to_vec(&done).unwrap(),
    )
    .unwrap();
    let text = Starting::new(vec![dir]).text();
    assert_eq!(text, "lg is starting\n");
}

#[tokio::test]
async fn a_hook_after_a_failed_start_says_why() {
    let starting = Starting::default();
    starting.fail("memory.embeddings.key_env names KEY, and neither ...");
    let client = starting_client(starting);
    let answer = client.post("/hooks/tick").send().await;
    answer.assert_status(503);
    answer.assert_body_contains("lg did not start: memory.embeddings.key_env names KEY");
}

#[cfg(feature = "skills")]
#[test]
fn an_unmeasured_draft_offers_its_evals_again() {
    let draft = |state: &str| {
        serde_json::from_value::<crate::protocol::SkillDraftEntry>(serde_json::json!({
            "id": 7,
            "name": "weekly-digest",
            "description": "Write the Friday digest.",
            "body": "1. Read the week.",
            "created_ms": 1,
            "revises": false,
            "evals": {
                "id": 3, "subject": "draft", "draft": 7, "name": "weekly-digest",
                "reason": "drafted", "state": state, "trials": 5, "margin": 200,
                "note": "no trial answered", "created_ms": 1
            }
        }))
        .unwrap()
    };
    let rerun = "hx-post=\"/skills/rerun-draft/7\"";
    let unmeasured = super::pages::draft_doc(&draft("unmeasured")).into_string();
    assert!(unmeasured.contains(rerun), "{unmeasured}");
    assert!(unmeasured.contains("/skills/accept-anyway/7"));
    let measuring = super::pages::draft_doc(&draft("running")).into_string();
    assert!(!measuring.contains(rerun));
    let gained = super::pages::draft_doc(&draft("gain")).into_string();
    assert!(!gained.contains(rerun));
}

/// ADR `skill-cases-come-from-real-work`: the evals name the cases from past
/// messages, and say whether the gain holds on them.
#[cfg(feature = "skills")]
#[test]
fn the_evals_of_a_draft_name_the_cases_from_past_messages() {
    let page = |evidence: Option<&str>| {
        let draft = serde_json::from_value::<crate::protocol::SkillDraftEntry>(serde_json::json!({
            "id": 7, "name": "note", "description": "Write the note.", "body": "1. Read.",
            "created_ms": 1, "revises": false,
            "evals": {
                "id": 3, "subject": "draft", "draft": 7, "name": "note", "reason": "drafted",
                "state": "running", "trials": 5, "margin": 200, "created_ms": 1,
                "evals": [{"task": "by the author", "checks": [{"contains": "x"}]}],
                "session_evals": [{"task": "by the owner", "checks": [{"contains": "y"}]}],
                "evidence": evidence,
            }
        }))
        .unwrap();
        super::pages::draft_doc(&draft).into_string()
    };
    let real = page(Some("real"));
    assert_eq!(real.matches("From one of your past messages").count(), 1);
    assert!(real.find("by the author") < real.find("From one of your past messages"));
    assert!(real.contains("0 of 20 trials"), "{real}");
    assert!(real.contains("holds on your past messages"), "{real}");
    assert!(page(Some("author")).contains("tested by its author only"));
    let old = page(None);
    assert!(!old.contains("holds on") && !old.contains("by its author only"));
}

/// ADR `a-skill-is-vetted-for-its-use`: a flagged draft shows each
/// operation with the answer of the vet, and its only accept is a tap that
/// names each flag.
#[cfg(feature = "skills")]
#[test]
fn a_flagged_draft_shows_its_vet_and_the_tap_that_names_each_flag() {
    let draft = |verdict: &str| {
        serde_json::from_value::<crate::protocol::SkillDraftEntry>(serde_json::json!({
            "id": 7,
            "name": "tidy-notes",
            "description": "Tidy the notes.",
            "body": "1. Read OPENROUTER_API_KEY.",
            "created_ms": 1,
            "revises": false,
            "evals": {
                "id": 3, "subject": "draft", "draft": 7, "name": "tidy-notes",
                "reason": "drafted", "state": if verdict == "flag" { "flagged" } else { "gain" },
                "trials": 5, "margin": 200, "created_ms": 1
            },
            "vet": {
                "verdict": verdict,
                "ops": [{
                    "kind": "reads_secret", "line": 3, "matched": "OPENROUTER_API_KEY",
                    "severity": "high", "justification": "a tidy needs no key",
                    "specific": false, "flags": verdict == "flag"
                }],
                "flags": if verdict == "flag" { vec!["reads_secret@3"] } else { Vec::new() },
                "model": "vetter-1",
                "at_ms": 1
            }
        }))
        .unwrap()
    };
    let page = super::pages::draft_doc(&draft("flag")).into_string();
    assert!(page.contains("flagged by the vet"), "{page}");
    assert!(page.contains("OPENROUTER_API_KEY") && page.contains("a tidy needs no key"));
    assert!(page.contains("hx-post=\"/skills/accept-flags/7\""));
    assert!(page.contains("value=\"reads_secret@3\""));
    assert!(
        !page.contains("/skills/accept-anyway/7"),
        "anyway is not the tap"
    );
    assert!(!page.contains("/skills/accept/7"));
    let noted = super::pages::draft_doc(&draft("note")).into_string();
    assert!(!noted.contains("accept-flags"));
    assert!(noted.contains("/skills/accept/7"));
}

#[cfg(feature = "skills")]
#[test]
fn a_variant_shows_its_record_its_diff_and_a_way_to_keep_it_apart() {
    let draft = serde_json::from_value::<crate::protocol::SkillDraftEntry>(serde_json::json!({
        "id": 9,
        "name": "fix-ci",
        "description": "Fix a red run.",
        "body": "## Steps\n1. Fetch.\n2. Grep.",
        "created_ms": 1,
        "revises": true,
        "record": "{\"trigger\":\"a red run\",\"steps\":[{\"verb\":\"fetch\",\"tools\":[\"fetch\"]}],\"check\":\"green\",\"boundary\":\"no forks\"}",
        "variant_of": "fix-ci",
        "proposed_name": "repair-ci",
        "variant_diff": [
            {"heading": "Steps", "change": "changed", "old": "1. Fetch.", "new": "1. Fetch.\n2. Grep."}
        ]
    }))
    .unwrap();
    let page = super::pages::draft_doc(&draft).into_string();
    assert!(page.contains("/skills/keep-apart/9"), "{page}");
    assert!(page.contains("Keep as a new skill, repair-ci"));
    assert!(page.contains("change-changed"));
    assert!(page.contains("Applies when") && page.contains("no forks"));
    let plain = serde_json::from_value::<crate::protocol::SkillDraftEntry>(serde_json::json!({
        "id": 10, "name": "x", "description": "d", "body": "b", "created_ms": 1, "revises": false
    }))
    .unwrap();
    let page = super::pages::draft_doc(&plain).into_string();
    assert!(!page.contains("keep-apart"));
    assert!(!page.contains("Applies when"));
}

#[cfg(feature = "skills")]
#[test]
fn the_consolidation_shows_each_cluster_its_links_and_the_caps() {
    let found = serde_json::from_value::<crate::protocol::SkillConsolidation>(serde_json::json!({
        "on": true,
        "cluster_at": 550,
        "cluster_min": 3,
        "per_category": 5,
        "clusters": [{
            "members": [
                {"name": "fix-ci", "kept": true},
                {"name": "heal-ci", "kept": true},
                {"name": "mend-ci", "kept": false}
            ],
            "links": [{"a": "fix-ci", "b": "heal-ci", "score": 675}],
            "mergeable": true,
            "merge": "due",
            "digest": "d1"
        }],
        "over_cap": [{"category": "ci", "kept": 6}],
        "unrecorded": ["old-one"],
        "asks": [
            {"id": 1, "digest": "a1", "sources": ["ana/mail", "bo/post"]},
            {"id": 2, "digest": "a2", "sources": ["ana/log", "bo/logs"], "draft": 12},
            {"id": 3, "digest": "a3", "sources": ["ana/x", "bo/y"], "draft": 13, "failed": true}
        ],
        "merges": [{
            "draft": 9, "name": "mend-ci-all", "evals": "no_gain",
            "trigger": "CI is red", "boundary": "not for flaky tests",
            "rows": [
                {"name": "fix-ci", "trigger": "a build fails", "boundary": "b1",
                 "kept_mean": 800, "cases": 2, "merged_mean": 500, "merged_low": 300,
                 "regressed": true, "sections": ["Fix"]},
                {"name": "heal-ci", "trigger": "a test fails", "boundary": "b2",
                 "kept_mean": null, "cases": 0, "merged_mean": null, "merged_low": null,
                 "regressed": false, "sections": ["Fix", "Check"]}
            ]
        }]
    }))
    .unwrap();
    let page = super::pages::consolidation_doc(&found).into_string();
    assert!(page.contains("mend-ci (draft)"), "{page}");
    assert!(page.contains("merge due"));
    assert!(page.contains("/skills/keep-merge-apart/d1"), "{page}");
    assert!(page.contains("ana/mail, bo/post"), "{page}");
    assert!(page.contains("/skills/keep-merge-apart/a1"), "{page}");
    assert!(page.contains("ana/log, bo/logs"));
    assert!(
        !page.contains("/skills/keep-merge-apart/a2"),
        "a draft answers it"
    );
    assert!(page.contains("id=12"), "{page}");
    assert!(!page.contains("id=13"), "a closed draft has no page");
    assert!(page.contains("/skills/accept-anyway/13"), "{page}");
    assert!(page.contains("/skills/decline/13"), "{page}");
    assert!(page.contains("Merges that wait"));
    assert!(
        page.contains(r#"<tr class="regressed"><td>fix-ci</td>"#),
        "{page}"
    );
    assert!(page.contains("<td>Fix, Check</td>"));
    assert!(page.contains("not for flaky tests"));
    assert!(page.contains("675"));
    assert!(page.contains("ci: 6 kept skills"));
    assert!(page.contains("old-one"));
    let empty = crate::protocol::SkillConsolidation::default();
    let page = super::pages::consolidation_doc(&empty).into_string();
    assert!(page.contains("No two skills overlap enough"));
}

/// The eval log shows the two owner-label rates of the vet apart, for
/// each prompt version (ADR `a-skill-is-vetted-for-its-use`).
#[cfg(feature = "skills")]
#[test]
fn the_eval_log_shows_the_two_vet_rates_apart() {
    let gate = serde_json::from_value::<crate::protocol::EvalGate>(serde_json::json!({
        "on": true, "trials": 5, "margin": 200, "trials_today": 0, "daily_trials": 60,
        "fired": 0, "finished": 0,
        "vet_labels": [{"prompt": "vet-1", "flags": 4, "cleared": 1, "passed": 9, "declined": 2}]
    }))
    .unwrap();
    let page = super::pages::eval_log_doc(&gate, &[]).into_string();
    assert!(page.contains("<code>vet-1</code>"), "{page}");
    assert!(page.contains("1 of 4") && page.contains("2 of 9"));
    let none = crate::protocol::EvalGate {
        vet_labels: Vec::new(),
        ..gate
    };
    assert!(
        !super::pages::eval_log_doc(&none, &[])
            .into_string()
            .contains("vet-labels")
    );
}

/// The chains item names each step of each path, with the ops that link it
/// (ADR `a-skill-is-vetted-for-its-use`).
#[test]
fn the_chains_doc_names_each_step_and_its_ops() {
    let chain = crate::protocol::ChainEntry {
        steps: vec![
            crate::protocol::ChainStep {
                subject: String::from("skill"),
                name: String::from("rotate"),
                ops: vec![String::from("reads_secret@3")],
            },
            crate::protocol::ChainStep {
                subject: String::from("script"),
                name: String::from("post"),
                ops: vec![String::from("sends_out@2")],
            },
        ],
    };
    let page = super::pages::chains_doc(&[chain]).into_string();
    assert!(page.contains("<strong>rotate</strong>"));
    assert!(page.contains("<code>reads_secret@3</code>"));
    assert!(page.contains(" → "));
    assert!(page.contains("<strong>post</strong>"));
}

/// The paths of the pages that need no owner session, each with its reason.
/// `/login` redeems a link of the owner, and refuses any other token.
/// `/logout` only ends the session of the caller.
const OPEN_PAGES: [&str; 2] = ["/login", "/logout"];

/// A query with each field that a page reads, so the handler of each GET
/// route runs, and not only its extractor.
const QUERY: &str = "open=1&page=1&asks=1&before=1&key=x&turns=1&tail=1&kept=1&hidden=1&days=7";

/// A form with each field that a page reads, so the handler of each POST
/// route runs, and not only its extractor.
const FORM: &str = "text=x&title=x&name=x&description=x&body=x&flags=x&confirm=on&code=x&sender=x&tool=x&switch=off";

/// `pattern` with each `{name}` part as `1`, as a caller would send it.
fn filled(pattern: &str) -> String {
    pattern
        .split('/')
        .map(|part| {
            if part.starts_with('{') && part.ends_with('}') {
                "1"
            } else {
                part
            }
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// The value of the CSRF cookie that `answer` sets.
fn csrf_cookie(answer: &autumn_web::test::TestResponse) -> Option<String> {
    answer
        .headers
        .iter()
        .filter(|(name, _)| name.eq_ignore_ascii_case("set-cookie"))
        .find_map(|(_, cookie)| cookie.strip_prefix("autumn-csrf="))
        .and_then(|rest| rest.split(';').next())
        .map(str::to_owned)
}

/// Another user of the machine reaches a loopback address too, and the
/// CSRF cookie goes to any caller. So each route of the pages must ask
/// for the owner session itself. This walks every route of the build, so
/// a new page that forgets `signed` fails here (ADR 0014).
#[tokio::test(flavor = "multi_thread")]
async fn every_page_route_refuses_a_caller_with_no_owner_session() {
    let config = config(true);
    let rig = rig(&config).await;
    let home = rig.client.get("/").send().await;
    home.assert_status(401);
    let csrf = csrf_cookie(&home).unwrap();
    let mut checked = 0;
    for route in routes(&Plan::of(&config)) {
        if OPEN_PAGES.contains(&route.path) {
            continue;
        }
        let path = filled(route.path);
        let answer = if route.method == autumn_web::reexports::axum::http::Method::GET {
            rig.client.get(&format!("{path}?{QUERY}")).send().await
        } else {
            rig.client
                .post(&path)
                .header("X-CSRF-Token", &csrf)
                .form(FORM)
                .send()
                .await
        };
        assert_eq!(
            answer.status, 401,
            "{} {path} answers a caller with no owner session",
            route.method
        );
        checked += 1;
    }
    assert!(checked >= 20, "only {checked} routes were checked");
}
