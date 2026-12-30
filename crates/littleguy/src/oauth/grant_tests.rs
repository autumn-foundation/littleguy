//! One suite of the provider tools for both modes (ADR
//! `calls-through-a-grant`). The local mode mints its own grant. The
//! remote mode calls a San Mateo of its own, through its real routes.

use autumn_harvest_agent::{AgentError, RunId, Tool, ToolContext};
use littleguy_core::grant_reach::Reach;
use littleguy_core::permissions::PermissionsConfig;
use littleguy_core::{IntegrationSettings, RemoteSanMateo, RemoteToken};
use littleguy_tools::Reaches;
use littleguy_tools::api::{ApiCall, ProviderApi, api_tools};
use littleguy_tools::google::{GoogleApi, google_tools};
use san_mateo::store::{GrantCallRow, GrantIntegration};
use san_mateo::transport::{HttpRequest, HttpResponse, TransportError};
use san_mateo::{GrantSpec, MemoryStore, MemoryTransport, policy};
use serde_json::{Value, json};
use tower::ServiceExt as _;

use super::tests::{GOOGLE, KEY, file_holds, hooks, import_with, section, start, start_with};
use super::*;
use crate::purpose::{Goals, Purposed};
use crate::ticks::{CallReach, Watched};

/// The base URL of the remote.
pub const REMOTE: &str = "https://zerg.example.com";
/// The base URL of the `acme` provider.
const ACME: &str = "https://api.acme.example.com";
/// The run that a person watches.
const WATCHED: &str = "1:s0";
/// A run that no person watches.
const TICK: &str = "1:s1";

/// A San Mateo that answers on its real routes, as zerg does.
pub struct Hosted {
    pub san: SanMateo,
    token: String,
    router: axum::Router,
}

impl Hosted {
    /// A remote whose providers answer on `fake`, with a grant for `mark`.
    pub async fn new(fake: &MemoryTransport) -> Arc<Self> {
        Self::with(fake, false).await
    }

    /// [`Self::new`] with a grant that requires a purpose or not.
    async fn with(fake: &MemoryTransport, require_purpose: bool) -> Arc<Self> {
        let mut environment = EnvironmentConfig::new(ENVIRONMENT, "sk_zerg");
        environment.grant_connect_url = Some(format!("{REMOTE}/integrations/connect"));
        let san = SanMateo::builder()
            .server_url(REMOTE)
            .environment(environment)
            .key_ring(KeyRing::new("zerg", [7; 32]).unwrap())
            .store(Arc::new(MemoryStore::new()))
            .transport(Arc::new(fake.clone()))
            .catalog(hooks(fake).catalog.unwrap())
            .build()
            .unwrap();
        put_integrations(&san, &both(None), &|_: &str| None)
            .await
            .unwrap();
        let list = ["acme", "google"].map(|key| GrantIntegration {
            key: String::from(key),
            write: true,
        });
        let made = san
            .create_grant(
                ENVIRONMENT,
                GrantSpec {
                    display_name: String::from("mark"),
                    end_user_id: String::from("mark"),
                    integrations: list.to_vec(),
                    expires_in_ms: 3_600_000,
                    max_uses: None,
                    require_purpose,
                },
            )
            .await
            .unwrap();
        Arc::new(Self {
            router: san_mateo::api::router(san.clone()),
            token: made.token.expose().to_owned(),
            san,
        })
    }

    /// The remote mode of lg on this San Mateo.
    pub async fn connections(self: &Arc<Self>) -> Connections {
        let hooks = Hooks {
            transport: Some(Arc::new(Wire(Arc::clone(self)))),
            ..hooks(&MemoryTransport::new())
        };
        let token = self.token.clone();
        Connections::start_remote(
            &remote_section(),
            "mark",
            move |var| (var == "ZERG_GRANT_TOKEN").then(|| token.clone()),
            hooks,
        )
        .await
        .unwrap()
    }

    async fn answer(&self, request: HttpRequest) -> HttpResponse {
        // The real client parses the URL before it sends the request, so the
        // remote sees the parsed path.
        let url = reqwest::Url::parse(&request.url).unwrap();
        let path = url.as_str().strip_prefix(REMOTE).unwrap();
        let mut builder = axum::http::Request::builder()
            .method(request.method.as_str())
            .uri(path);
        for (name, value) in &request.headers {
            builder = builder.header(name, value);
        }
        let request = builder.body(axum::body::Body::from(request.body)).unwrap();
        let reply = self.router.clone().oneshot(request).await.unwrap();
        let mut answer = HttpResponse {
            status: reply.status().as_u16(),
            headers: Vec::new(),
            body: Vec::new(),
        };
        for (name, value) in reply.headers() {
            answer
                .headers
                .push((name.to_string(), value.to_str().unwrap().to_owned()));
        }
        answer.body = axum::body::to_bytes(reply.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec();
        answer
    }
}

/// The network between lg and [`Hosted`].
struct Wire(Arc<Hosted>);

impl HttpTransport for Wire {
    fn send<'life0, 'async_trait>(
        &'life0 self,
        request: HttpRequest,
    ) -> std::pin::Pin<
        Box<dyn Future<Output = Result<HttpResponse, TransportError>> + Send + 'async_trait>,
    >
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move { Ok(self.0.answer(request).await) })
    }
}

/// The section with `acme` and `google`.
fn both(remote: Option<RemoteSanMateo>) -> SanMateoConfig {
    let mut config = section("acme", None);
    config.integrations.push(IntegrationSettings {
        key: String::from("google"),
        provider: String::from("google"),
        ..config.integrations[0].clone()
    });
    config.remote = remote;
    config
}

/// The section of the remote mode with a grant token.
pub fn remote_section() -> SanMateoConfig {
    both(Some(RemoteSanMateo {
        url: String::from(REMOTE),
        token: RemoteToken::Grant(String::from("ZERG_GRANT_TOKEN")),
    }))
}

/// lg in one mode, with the San Mateo that keeps the connections.
struct Bench {
    mode: &'static str,
    connections: Connections,
    /// The San Mateo that keeps the connections and the call log.
    san: SanMateo,
    fake: MemoryTransport,
    watched: Arc<Watched>,
    goals: Arc<Goals>,
    _dir: tempfile::TempDir,
}

impl Bench {
    /// lg in the local mode and in the remote mode.
    async fn each() -> [Self; 2] {
        Self::each_with(false).await
    }

    /// lg in each mode, on a grant that requires a purpose or not.
    async fn each_with(require_purpose: bool) -> [Self; 2] {
        let mut config = both(None);
        config.require_purpose = require_purpose;
        let dir = tempfile::tempdir().unwrap();
        let fake = MemoryTransport::new();
        let connections = start(&dir.path().join("lg.db"), &config, &fake)
            .await
            .unwrap();
        let local = Self {
            mode: "local",
            san: connections.san.clone(),
            connections,
            fake,
            watched: Arc::default(),
            goals: Arc::default(),
            _dir: dir,
        };
        let fake = MemoryTransport::new();
        let hosted = Hosted::with(&fake, require_purpose).await;
        let remote = Self {
            mode: "remote",
            connections: hosted.connections().await,
            san: hosted.san.clone(),
            fake,
            watched: Arc::default(),
            goals: Arc::default(),
            _dir: tempfile::tempdir().unwrap(),
        };
        for bench in [&local, &remote] {
            bench.watched.note(WATCHED, true);
            bench.watched.note(TICK, false);
        }
        [local, remote]
    }

    async fn connect(&self) {
        for key in ["acme", "google"] {
            import_with(&self.san, key, &format!("at-{key}"), "mark", None).await;
        }
    }

    /// Each provider tool, with the owner's `named` tools for ticks.
    fn tools(&self, named: &[&str]) -> Vec<Arc<dyn Tool>> {
        let mut grants = PermissionsConfig::default();
        grants
            .tools
            .extend(named.iter().map(|name| (*name).to_owned()));
        let reaches: Arc<dyn Reaches> = Arc::new(CallReach {
            watched: Arc::clone(&self.watched),
            grants,
        });
        let (api, integrations) = self.connections.api(&[String::from("acme")]);
        let api: Arc<dyn ProviderApi> = Arc::new(api);
        let google: Arc<dyn GoogleApi> = Arc::new(self.connections.google("google"));
        let mut tools = api_tools(&api, &reaches, &integrations, None);
        tools.extend(google_tools(&google, &reaches, true, true));
        tools
            .into_iter()
            .map(|tool| Purposed::wrap(tool, &self.goals))
            .collect()
    }

    async fn run(
        &self,
        named: &[&str],
        run: &str,
        tool: &str,
        input: Value,
    ) -> Result<Value, AgentError> {
        let tools = self.tools(named);
        let tool = tools.iter().find(|t| t.name() == tool).unwrap();
        let ctx = ToolContext::new(RunId::new(run), String::from("call-1"));
        tool.execute(input, &ctx).await
    }

    /// The call log of the root grant, or of the grants below it.
    async fn log(&self, root: bool) -> Vec<GrantCallRow> {
        let mut rows = Vec::new();
        for grant in self.san.list_grants(ENVIRONMENT).await.unwrap() {
            if grant.parent_id.is_none() == root {
                rows.extend(
                    self.san
                        .grant_calls(ENVIRONMENT, grant.id, 100)
                        .await
                        .unwrap(),
                );
            }
        }
        rows
    }
}

/// Each tool with an input.
fn calls() -> Vec<(&'static str, Value)> {
    let event = json!({
        "summary": "Tea",
        "start": "2026-12-24T10:00:00Z",
        "end": "2026-12-24T11:00:00Z",
    });
    let mut invite = event.clone();
    invite["attendees"] = json!(["ana@x.org"]);
    let mail = json!({"to": "ana@x.org", "subject": "Hi", "body": "Tea?"});
    vec![
        (
            "api_get",
            json!({"integration": "acme", "path": "/v1/items"}),
        ),
        (
            "api_send",
            json!({"integration": "acme", "method": "POST", "path": "/v1/items", "body": {"a": 1}}),
        ),
        ("mail_search", json!({"query": "tea"})),
        ("mail_read", json!({"id": "m1"})),
        ("mail_draft", mail.clone()),
        ("mail_send", mail),
        (
            "calendar_events",
            json!({"from": "2026-12-24T00:00:00Z", "to": "2026-12-25T00:00:00Z"}),
        ),
        ("calendar_create", event),
        ("calendar_invite", invite),
    ]
}

const WRITES: [&str; 5] = [
    "api_send",
    "mail_draft",
    "mail_send",
    "calendar_create",
    "calendar_invite",
];

/// Answers of the providers for [`calls`].
fn answers(fake: &MemoryTransport) {
    let items = format!("{ACME}/v1/items");
    let mail = format!("{GOOGLE}/gmail/v1/users/me");
    let events = format!("{GOOGLE}/calendar/v3/calendars/primary/events");
    let message = json!({"id": "m1", "threadId": "t1", "snippet": "tea",
        "payload": {"mimeType": "text/plain", "headers": [], "body": {"data": "dGVh"}}});
    for (method, url, body) in [
        ("GET", items.clone(), json!({"items": [1]})),
        ("POST", items, json!({"id": "i1"})),
        (
            "GET",
            format!("{mail}/messages"),
            json!({"messages": [{"id": "m1"}]}),
        ),
        ("GET", format!("{mail}/messages/m1"), message),
        (
            "POST",
            format!("{mail}/drafts"),
            json!({"id": "d1", "message": {"id": "m2"}}),
        ),
        (
            "POST",
            format!("{mail}/messages/send"),
            json!({"id": "s1", "threadId": "t1"}),
        ),
        ("GET", events.clone(), json!({"items": []})),
        (
            "POST",
            events,
            json!({"id": "e1", "htmlLink": "https://cal/e1"}),
        ),
    ] {
        fake.reply(method, &url, HttpResponse::json(200, &body));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn each_tool_answers_the_same_through_the_grant_of_either_mode() {
    let mut seen = Vec::new();
    for bench in Bench::each().await {
        bench.connect().await;
        answers(&bench.fake);
        let mut answers = Vec::new();
        for (tool, input) in calls() {
            let before = bench.log(true).await.len();
            let answer = bench.run(&[], WATCHED, tool, input).await;
            let answer = answer.unwrap_or_else(|e| panic!("{} {tool}: {e}", bench.mode));
            assert!(
                bench.log(true).await.len() > before,
                "{}: the call log of the grant misses {tool}",
                bench.mode
            );
            answers.push((tool, answer));
        }
        for request in bench.fake.requests() {
            let token = if request.url.starts_with(ACME) {
                "Bearer at-acme"
            } else {
                "Bearer at-google"
            };
            assert_eq!(request.header_value("authorization"), Some(token));
        }
        assert!(bench.log(false).await.is_empty(), "no call needs the child");
        seen.push(answers);
        bench.connections.stop().await;
    }
    assert_eq!(seen[0], seen[1]);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_grant_refuses_each_write_of_a_run_that_no_person_watches() {
    let mut seen = Vec::new();
    for bench in Bench::each().await {
        bench.connect().await;
        answers(&bench.fake);
        let mut texts = Vec::new();
        for (tool, input) in calls() {
            // A run that lg never noted gets the rules of a tick.
            for run in [TICK, "9:s9"] {
                let answer = bench.run(&[], run, tool, input.clone()).await;
                if WRITES.contains(&tool) {
                    let error = answer.unwrap_err();
                    assert!(error.authorization().is_none(), "{tool} asks for a connect");
                    // San Mateo checks the grant before it sends the call.
                    assert_eq!(error.kind(), autumn_harvest_agent::ErrorKind::Refused);
                    texts.push((tool, error.to_string()));
                } else {
                    answer.unwrap_or_else(|e| panic!("{} {tool}: {e}", bench.mode));
                }
            }
        }
        assert!(texts[0].1.contains("read"), "{}", texts[0].1);
        assert!(
            bench.fake.requests().iter().all(|r| r.method == "GET"),
            "{}: a write went out",
            bench.mode
        );
        let refused = bench
            .log(false)
            .await
            .iter()
            .filter(|row| row.verdict == policy::GRANT_READ_ONLY)
            .count();
        assert_eq!(refused, 2 * WRITES.len(), "San Mateo refused each write");
        assert!(
            bench.log(true).await.is_empty(),
            "no call took the full grant"
        );
        let children = bench.san.list_grants(ENVIRONMENT).await.unwrap();
        assert_eq!(children.len(), 2, "one child serves each tick");
        seen.push(texts);
        bench.connections.stop().await;
    }
    assert_eq!(seen[0], seen[1], "the model reads the same refusal");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tool_that_the_owner_named_writes_on_a_tick_unless_it_always_asks() {
    for bench in Bench::each().await {
        bench.connect().await;
        answers(&bench.fake);
        for (tool, input) in calls() {
            let answer = bench.run(&WRITES, TICK, tool, input).await;
            assert_eq!(
                answer.is_err(),
                ["api_send", "mail_send", "calendar_invite"].contains(&tool),
                "{} {tool}",
                bench.mode
            );
        }
        bench.connections.stop().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_with_no_connection_asks_for_the_same_connect() {
    let mut seen = Vec::new();
    for bench in Bench::each().await {
        answers(&bench.fake);
        let mut asked = Vec::new();
        for (tool, input) in calls() {
            for run in [WATCHED, TICK] {
                let error = bench.run(&[], run, tool, input.clone()).await.unwrap_err();
                let request = error.authorization().cloned();
                if let Some(request) = &request {
                    assert_eq!(request.connect_url, None, "the request holds no link");
                } else {
                    assert!(run == TICK && WRITES.contains(&tool), "{tool}: {error}");
                }
                asked.push((tool, run, error.to_string()));
            }
        }
        assert_eq!(bench.fake.requests().len(), 0);
        assert!(!bench.connections.has_connection("acme").await.unwrap());
        let link = bench.connections.connect("acme").await.unwrap();
        if bench.mode == "remote" {
            assert!(
                link.starts_with(&format!("{REMOTE}/integrations/connect?integration=acme")),
                "the link of the remote"
            );
        } else {
            assert!(link.contains("connect_session_token="));
        }
        assert!(bench.connections.connect("gone").await.is_err());
        bench.connect().await;
        assert!(bench.connections.has_connection("acme").await.unwrap());
        let (tool, input) = calls().swap_remove(0);
        bench.run(&[], WATCHED, tool, input).await.unwrap();
        seen.push(asked);
        bench.connections.stop().await;
    }
    assert_eq!(seen[0], seen[1]);
}

/// San Mateo 0.3 loses the kind of a failed refresh on the wire
/// (san-mateo#73). So the two texts differ. When they agree, San Mateo has
/// the fix: move the case into the suite above.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_refresh_reads_differently_until_san_mateo_73() {
    let mut texts = Vec::new();
    for bench in Bench::each().await {
        let past = chrono::Utc::now() - chrono::Duration::hours(1);
        import_with(&bench.san, "acme", "at-acme", "mark", Some(past)).await;
        bench.fake.reply(
            "POST",
            "https://auth.acme.example.com/token",
            HttpResponse::json(400, &json!({"error": "invalid_grant"})),
        );
        let (tool, input) = calls().swap_remove(0);
        let error = bench.run(&[], WATCHED, tool, input).await.unwrap_err();
        assert!(error.to_string().contains("did not reach acme"), "{error}");
        texts.push(error.to_string());
        bench.connections.stop().await;
    }
    assert_ne!(texts[0], texts[1]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_child_whose_grant_ended_is_made_again() {
    for bench in Bench::each().await {
        bench.connect().await;
        answers(&bench.fake);
        let (tool, input) = calls().swap_remove(0);
        bench.run(&[], TICK, tool, input.clone()).await.unwrap();
        for grant in bench.san.list_grants(ENVIRONMENT).await.unwrap() {
            if grant.parent_id.is_some() {
                bench.san.revoke_grant(ENVIRONMENT, grant.id).await.unwrap();
            }
        }
        bench.run(&[], TICK, tool, input.clone()).await.unwrap();
        // The grant of the owner ends. Only the local mode can mint one.
        for grant in bench.san.list_grants(ENVIRONMENT).await.unwrap() {
            bench.san.revoke_grant(ENVIRONMENT, grant.id).await.unwrap();
        }
        for run in [TICK, WATCHED] {
            let answer = bench.run(&[], run, tool, input.clone()).await;
            if bench.mode == "local" {
                answer.unwrap();
            } else {
                let error = answer.unwrap_err();
                assert!(error.to_string().contains("revoked"));
                assert_eq!(error.kind(), autumn_harvest_agent::ErrorKind::Refused);
            }
        }
        bench.connections.stop().await;
    }
}

#[tokio::test]
async fn a_remote_call_goes_to_the_grant_proxy_with_the_grant_token() {
    let fake = MemoryTransport::new();
    let connections = Connections::start_remote(
        &remote_section(),
        "mark",
        |var| (var == "ZERG_GRANT_TOKEN").then(|| String::from("smg_mark\n")),
        hooks(&fake),
    )
    .await
    .unwrap();
    fake.reply(
        "POST",
        &format!("{REMOTE}/grants/narrow"),
        HttpResponse::json(200, &json!({"data": {"token": "smg_reads"}})),
    );
    let watched = Arc::new(Watched::default());
    watched.note(WATCHED, true);
    let bench = Bench {
        mode: "remote",
        san: connections.san.clone(),
        connections,
        fake,
        watched,
        goals: Arc::default(),
        _dir: tempfile::tempdir().unwrap(),
    };
    for (tool, input) in calls() {
        // The fake has no answer, so only the request counts.
        let _ = bench.run(&[], WATCHED, tool, input.clone()).await;
        let sent = bench.fake.requests().pop().unwrap();
        let key = if tool.starts_with("api") {
            "acme"
        } else {
            "google"
        };
        let proxy = format!("{REMOTE}/grant/proxy/{key}/");
        assert!(sent.url.starts_with(&proxy), "{tool}: {}", sent.url);
        assert_eq!(sent.header_value("authorization"), Some("Bearer smg_mark"));
        let _ = bench.run(&[], TICK, tool, input).await;
        let sent = bench.fake.requests().pop().unwrap();
        assert!(sent.url.starts_with(&proxy), "{tool}: {}", sent.url);
        assert_eq!(sent.header_value("authorization"), Some("Bearer smg_reads"));
    }
    let narrow = &bench.fake.requests_to(&format!("{REMOTE}/grants/narrow"))[0];
    let body: Value = serde_json::from_slice(&narrow.body).unwrap();
    assert_eq!(
        body["integrations"],
        json!([{"key": "acme", "write": false}, {"key": "google", "write": false}])
    );
    // The connections are on the remote, so the listing is off.
    let listed = listing(Some(&bench.connections.lister())).await.unwrap();
    assert!(
        matches!(listed, crate::protocol::Response::Off { message } if message.contains(REMOTE))
    );
    assert!(bench.connections.disconnect("acme", "x").await.is_err());
    // No debug text holds the token.
    let (api, _) = bench.connections.api(&[String::from("acme")]);
    let google = bench.connections.google("google");
    let text = format!(
        "{:?} {api:?} {google:?} {:?} {:?}",
        bench.connections,
        bench.connections.callers,
        remote_section()
    );
    assert!(!text.contains("smg_"), "a debug text holds the token");
}

/// The project tools and the patches call the proxy without the check of
/// the API tools. So the callers check each path too, for each reach.
#[tokio::test]
async fn no_caller_sends_a_path_that_leaves_its_integration() {
    for bench in Bench::each().await {
        bench.connect().await;
        let (api, _) = bench.connections.api(&[String::from("acme")]);
        for reach in [Reach::Full, Reach::Read] {
            for path in ["/../google/gmail/v1/users/me/messages", "/v1/%2e%2E/x"] {
                let call = ApiCall {
                    integration: String::from("acme"),
                    method: String::from("GET"),
                    path: String::from(path),
                    params: Vec::new(),
                    headers: Vec::new(),
                    body: Vec::new(),
                };
                let refused = api.send_with(call, reach).await.unwrap_err();
                assert_eq!(refused.kind(), autumn_harvest_agent::ErrorKind::Refused);
                assert!(
                    refused.to_string().contains(".. segment"),
                    "{}: {refused}",
                    bench.mode
                );
            }
        }
        assert_eq!(
            bench.fake.requests().len(),
            0,
            "{}: a call went out",
            bench.mode
        );
        bench.connections.stop().await;
    }
}

/// The camel steps know no grant (san-mateo#129). Their calls still reach
/// the grant proxy, and each header of a step gets through.
#[tokio::test]
async fn a_camel_call_reaches_the_grant_proxy_with_its_headers() {
    let fake = MemoryTransport::new();
    let connections = Connections::start_remote(
        &remote_section(),
        "mark",
        |_| Some(String::from("smg_mark")),
        hooks(&fake),
    )
    .await
    .unwrap();
    let request = san_mateo::ProxyRequest::new("POST", "/v1/items").header("idempotency-key", "k1");
    connections
        .san
        .proxy(ENVIRONMENT, &ConnectionKey::new("acme", "remote"), request)
        .await
        .unwrap();
    let sent = &fake.requests_to(&format!("{REMOTE}/grant/proxy/acme/v1/items"))[0];
    assert_eq!(sent.header_value("authorization"), Some("Bearer smg_mark"));
    assert_eq!(
        sent.header_value("san-mateo-proxy-idempotency-key"),
        Some("k1")
    );
}

/// The ids of the live root grants of `connections`.
async fn live(connections: &Connections) -> Vec<String> {
    connections
        .san
        .list_grants(ENVIRONMENT)
        .await
        .unwrap()
        .into_iter()
        .filter(|g| g.parent_id.is_none() && g.revoked_at.is_none())
        .map(|g| g.id.to_string())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_local_grant_survives_a_restart_and_follows_the_config() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lg.db");
    let fake = MemoryTransport::new();
    let first = start(&db, &both(None), &fake).await.unwrap();
    let minted = live(&first).await;
    assert_eq!(minted.len(), 1);
    first.stop().await;
    assert!(
        !file_holds(&path_for(&db), "smg_"),
        "the token is in plain text"
    );

    let again = start(&db, &both(None), &fake).await.unwrap();
    assert_eq!(live(&again).await, minted, "the start uses the kept grant");
    again.stop().await;

    // Another set of integrations needs another grant, and ends the old one.
    let fewer = start(&db, &section("acme", None), &fake).await.unwrap();
    let next = live(&fewer).await;
    assert_eq!(next.len(), 1);
    assert_ne!(next, minted);
    fewer.stop().await;

    // A ring without the old key does not open the token.
    let ring = KeyRing::new("k9", [9; 32]).unwrap();
    let other = start_with(&db, &section("acme", None), &fake, ring)
        .await
        .unwrap();
    let last = live(&other).await;
    assert_eq!(last.len(), 1);
    assert_ne!(last, next);
    other.stop().await;

    // A new active key that still holds the old one keeps the tools
    // working, with the kept grant or a new one.
    let ring = KeyRing::new("k10", [10; 32])
        .unwrap()
        .with_key("k9", [9; 32])
        .unwrap()
        .with_base64_key("k1", KEY)
        .unwrap();
    let rotated = start_with(&db, &section("acme", None), &fake, ring)
        .await
        .unwrap();
    assert_eq!(live(&rotated).await.len(), 1);
    rotated.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn no_integration_needs_no_grant() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = section("acme", None);
    config.integrations.clear();
    let fake = MemoryTransport::new();
    let connections = start(&dir.path().join("lg.db"), &config, &fake)
        .await
        .unwrap();
    assert_eq!(live(&connections).await, Vec::<String>::new());
    let error = connections
        .google("google")
        .send_with(
            littleguy_tools::google::ApiRequest {
                method: "GET",
                endpoint: String::from("/x"),
                params: Vec::new(),
                body: None,
            },
            littleguy_core::grant_reach::Reach::Full,
        )
        .await
        .unwrap_err();
    assert!(error.to_string().contains("no integration"), "{error}");
    assert_eq!(error.kind(), autumn_harvest_agent::ErrorKind::Refused);
    connections.stop().await;
}

/// The goal and the intent of each call in the log of `grants`, the
/// oldest first.
async fn purposes_of(san: &SanMateo) -> Vec<(String, String)> {
    let mut rows = Vec::new();
    for grant in san.list_grants(ENVIRONMENT).await.unwrap() {
        rows.extend(san.grant_calls(ENVIRONMENT, grant.id, 100).await.unwrap());
    }
    rows.sort_by_key(|row| (row.at, row.id));
    rows.into_iter()
        .map(|row| (row.goal.unwrap(), row.intent.unwrap()))
        .collect()
}

/// The purposes in the call log where the connections live.
pub async fn purposes(
    connections: &Connections,
    hosted: Option<&Arc<Hosted>>,
) -> Vec<(String, String)> {
    purposes_of(hosted.map_or(&connections.san, |hosted| &hosted.san)).await
}

#[tokio::test(flavor = "multi_thread")]
async fn the_grant_logs_the_goal_and_the_intent_of_each_call() {
    for bench in Bench::each().await {
        bench.connect().await;
        answers(&bench.fake);
        bench
            .goals
            .expect(Some(String::from(WATCHED)), String::from("plan the tea"));
        bench.goals.note(WATCHED, false);
        let intents = [
            "call api_get",
            "call api_send",
            "search mail",
            "read mail",
            "save a mail draft",
            "send mail",
            "read the calendar",
            "add a calendar event",
            "invite people to an event",
        ];
        for ((tool, input), intent) in calls().into_iter().zip(intents) {
            let before = purposes_of(&bench.san).await.len();
            bench.run(&[], WATCHED, tool, input).await.unwrap();
            let logged = purposes_of(&bench.san).await;
            assert!(logged.len() > before, "{tool}");
            for purpose in &logged[before..] {
                assert_eq!(
                    *purpose,
                    (String::from("plan the tea"), String::from(intent)),
                    "{} {tool}",
                    bench.mode
                );
            }
        }
        bench.connections.stop().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_intent_of_the_model_is_logged_and_never_fails_a_call() {
    for bench in Bench::each().await {
        bench.connect().await;
        answers(&bench.fake);
        for (said, logged) in [
            (json!("find the green tea"), "find the green tea"),
            (json!(" find\nthe tea\u{7}"), "find the tea"),
            (json!("  "), "call api_get"),
            (json!(7), "call api_get"),
        ] {
            let input = json!({"integration": "acme", "path": "/v1/items", "intent": said});
            bench.run(&[], WATCHED, "api_get", input).await.unwrap();
            let all = purposes_of(&bench.san).await;
            assert_eq!(all.last().unwrap().1, logged, "{}", bench.mode);
        }
        let long = "why ".repeat(100);
        let input = json!({"integration": "acme", "path": "/v1/items", "intent": long});
        bench.run(&[], WATCHED, "api_get", input).await.unwrap();
        let (_, intent) = purposes_of(&bench.san).await.pop().unwrap();
        assert!(intent.starts_with("why why") && intent.ends_with('…'));
        // The intent is no part of the request.
        for request in bench.fake.requests() {
            assert!(!format!("{request:?}").contains("green tea"));
        }
        bench.connections.stop().await;
    }
}

/// Each run of lg says a goal: a watched run, a tick, and a run that lg
/// never saw. So a grant that requires a purpose refuses none of them.
#[tokio::test(flavor = "multi_thread")]
async fn a_grant_that_requires_a_purpose_takes_each_call() {
    for bench in Bench::each_with(true).await {
        bench.connect().await;
        answers(&bench.fake);
        for (tool, input) in calls() {
            for run in [WATCHED, TICK] {
                if run == TICK && WRITES.contains(&tool) {
                    continue;
                }
                let answer = bench.run(&[], run, tool, input.clone()).await;
                answer.unwrap_or_else(|e| panic!("{} {tool}: {e}", bench.mode));
            }
        }
        // A call of the daemon itself, outside each tool call.
        let (api, _) = bench.connections.api(&[String::from("acme")]);
        let call = ApiCall {
            integration: String::from("acme"),
            method: String::from("GET"),
            path: String::from("/v1/items"),
            params: Vec::new(),
            headers: Vec::new(),
            body: Vec::new(),
        };
        assert_eq!(api.send(call).await.unwrap().status, 200);
        let grants = bench.san.list_grants(ENVIRONMENT).await.unwrap();
        assert_eq!(grants.len(), 2, "the grant and its child");
        assert!(grants.iter().all(|grant| grant.require_purpose));
        bench.connections.stop().await;
    }
}

/// A change of the switch mints the local grant again.
#[tokio::test(flavor = "multi_thread")]
async fn the_switch_of_the_config_reaches_the_kept_grant() {
    let dir = tempfile::tempdir().unwrap();
    let fake = MemoryTransport::new();
    let mut config = both(None);
    let mut minted = 0;
    for (on, new) in [(false, 1), (true, 1), (true, 0), (false, 1)] {
        config.require_purpose = on;
        let connections = start(&dir.path().join("lg.db"), &config, &fake)
            .await
            .unwrap();
        let grants = connections.san.list_grants(ENVIRONMENT).await.unwrap();
        assert_eq!(grants.len(), minted + new);
        minted = grants.len();
        let live: Vec<_> = grants.iter().filter(|g| g.revoked_at.is_none()).collect();
        assert_eq!(live.len(), 1);
        assert_eq!(live[0].require_purpose, on);
        connections.stop().await;
    }
}
