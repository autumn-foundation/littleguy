//! `lg serve` as an autumn-web app (M5.2, ADR 0014).
//!
//! autumn-web serves the pages, owns the signals and the graceful shutdown,
//! and runs the job loop of the daemon as a task. The pages are maud markup
//! with htmx. They reach the daemon through a [`Handle`], so each action is
//! one owner request, as `lg` sends over the socket.
//!
//! The engine runtime stays in the job loop. `HarvestPlugin` cannot run a
//! harness per tenant yet, so the app does not mount it (ADR 0048).
//!
//! The app serves the pages of the one owner of `lg serve` (ADR
//! `durability`). A sign-in link names its owner, and the session keeps
//! that owner.

pub mod decisions;
pub mod hooks;
pub mod logins;
mod pages;
#[cfg(feature = "chat-relay")]
pub mod relay;
#[cfg(feature = "slack")]
pub mod slack;
pub mod streams;

use std::future::Future;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use autumn_plugin_markstream::sse::stream::{self, StreamExt as _};
use autumn_web::app::AppBuilder;
use autumn_web::config::{AutumnConfig, ConfigError, ConfigLoader};
use autumn_web::config::{LogConfig, TelemetryConfig};
use autumn_web::reexports::axum;
use autumn_web::telemetry::{TelemetryGuard, TelemetryInitError, TelemetryProvider};
use axum::body::Body;
use axum::extract::State;
use axum::middleware::Next;
use std::net::SocketAddr;

use littleguy_core::Config;
use tokio::sync::Notify;
use tokio::task::JoinHandle;

pub use decisions::Decisions;
pub use hooks::HookToken;
pub use logins::Logins;
#[cfg(feature = "chat-relay")]
pub use relay::RelayHook;
#[cfg(feature = "slack")]
pub use slack::SlackHook;
pub use streams::Streams;

use crate::daemon::Handle;
use crate::start_steps::{Steps, age_text};

/// The session cookie of the pages.
pub const COOKIE: &str = "lg.sid";

/// What the pages of one owner need from its daemon.
#[derive(Debug, Clone)]
pub struct Owner {
    /// The owner name, which the session holds.
    pub name: String,
    /// The way into the job loop, as the owner.
    pub handle: Handle,
    /// The sign-in links of this owner.
    pub logins: Logins,
    /// The chat answers that wait for their stream.
    pub streams: Streams,
    /// The approvals that a page decided, until their run answers.
    pub decisions: Decisions,
}

impl Owner {
    /// The pages of the owner `name`, on its daemon.
    #[must_use]
    pub fn new(name: impl Into<String>, handle: Handle, logins: Logins) -> Self {
        Self {
            name: name.into(),
            handle,
            logins,
            streams: Streams::default(),
            decisions: Decisions::default(),
        }
    }
}

/// What the app answers before the daemons serve (ADR
/// memory-moves-to-new-embeddings).
///
/// The app binds its address before the daemons start. A start can take
/// minutes, as when the memory moves to new embeddings. So a hook gets a
/// 503 with `Retry-After` and a body that says what runs, never a refused
/// connection. A start that fails says why in the same body.
#[derive(Debug, Default)]
pub struct Starting {
    /// The memory directory of each owner, whose move the body reports.
    memory: Vec<PathBuf>,
    /// Why the start failed, once it has.
    failed: Mutex<Option<String>>,
    /// The step that runs (ADR `a-stuck-start-says-so`).
    steps: Arc<Steps>,
}

/// The seconds that a 503 of a start asks a caller to wait.
pub const STARTING_RETRY_SECS: u32 = 15;

impl Starting {
    /// A start that reports the moves of the memory directories `memory`.
    #[must_use]
    pub fn new(memory: Vec<PathBuf>) -> Self {
        Self {
            memory,
            ..Self::default()
        }
    }

    /// The steps of this start.
    #[must_use]
    pub fn steps(&self) -> Arc<Steps> {
        Arc::clone(&self.steps)
    }

    /// True while a move of a memory directory runs.
    #[must_use]
    pub fn moving(&self) -> bool {
        !moves(&self.memory).is_empty()
    }

    /// Records why the start failed.
    pub fn fail(&self, why: impl Into<String>) {
        *self.failed.lock().unwrap_or_else(PoisonError::into_inner) = Some(why.into());
    }

    /// The body of the answer: the failure, or that lg starts, with the
    /// step that runs, each move of the memory in flight, and each step
    /// that ended. zerg reads these lines, so a change here needs one there
    /// (ADR `a-start-shows-its-steps`).
    #[must_use]
    pub fn text(&self) -> String {
        if let Some(why) = self
            .failed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
        {
            return format!("lg did not start: {why}\n");
        }
        let mut lines = moves(&self.memory);
        if let Some((step, age)) = self.steps.now() {
            lines.insert(0, format!("{step} runs for {}", age_text(age)));
        }
        lines.insert(0, String::from("lg is starting"));
        for (step, took) in self.steps.done() {
            lines.push(format!("done: {step} in {}", age_text(took)));
        }
        lines.join("\n") + "\n"
    }
}

/// A line for each move of the memory in flight among `dirs`.
#[cfg(feature = "aletheia")]
pub fn moves(dirs: &[PathBuf]) -> Vec<String> {
    use littleguy_core::reembed::Phase;
    dirs.iter()
        .filter(|dir| {
            matches!(
                littleguy_stores::aletheia::reembed::status(dir),
                Ok(Some(journal)) if journal.phase != Phase::Done
            )
        })
        .filter_map(|dir| crate::memory::move_status(dir, false).ok())
        .map(|status| {
            format!(
                "the memory moves to new embeddings: {}",
                status.replace('\n', "; ")
            )
        })
        .collect()
}

/// A build without `aletheia` moves no memory.
#[cfg(not(feature = "aletheia"))]
const fn moves(_dirs: &[PathBuf]) -> Vec<String> {
    Vec::new()
}

/// The answer of a route that needs the daemons before they serve.
#[must_use]
pub fn starting(state: &autumn_web::AppState) -> autumn_web::reexports::axum::response::Response {
    use autumn_web::reexports::axum;
    use axum::response::IntoResponse;
    let text = state.extension::<Starting>().map_or_else(
        || String::from("lg is starting\n"),
        |starting| starting.text(),
    );
    (
        axum::http::StatusCode::SERVICE_UNAVAILABLE,
        [(
            axum::http::header::RETRY_AFTER,
            STARTING_RETRY_SECS.to_string(),
        )],
        text,
    )
        .into_response()
}

/// What the routes need from the daemons.
#[derive(Debug, Clone)]
pub struct Web {
    /// The owner of `lg serve`.
    pub owner: Owner,
    /// The bearer token of the hooks, when the hooks serve.
    pub hooks: Option<HookToken>,
    /// The bearer token of the owner request hook, when it serves (M5.6).
    pub owner_hook: Option<HookToken>,
    /// How the host hands off for a move, when it claims its slots in zerg
    /// (M5.9).
    pub handoff: Option<hooks::Handoff>,
    /// The Slack hooks, when Slack runs over the Events API.
    #[cfg(feature = "slack")]
    pub slack: Option<SlackHook>,
    /// The relay hooks, when chat runs through zerg (ADR
    /// `chat-through-zerg`).
    #[cfg(feature = "chat-relay")]
    pub relay: Option<RelayHook>,
}

impl Web {
    /// The pages of the owner `name`, when `name` is the owner of this
    /// host.
    #[must_use]
    pub fn owner(&self, name: &str) -> Option<&Owner> {
        (self.owner.name == name).then_some(&self.owner)
    }
}

/// Where the app serves, and what.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Plan {
    /// The address of the app.
    pub bind: SocketAddr,
    /// Whether the pages serve. They serve only on a loopback address.
    pub pages: bool,
    /// Whether the hooks serve.
    pub hooks: bool,
}

impl Plan {
    /// The plan of `config`. With `[hooks]`, the app serves on the hooks
    /// address, and the pages serve only when that address is loopback.
    /// Without it, the pages serve on the ui address.
    #[must_use]
    pub fn of(config: &Config) -> Self {
        config.hooks.as_ref().map_or(
            Self {
                bind: config.ui.bind,
                pages: true,
                hooks: false,
            },
            |hooks| Self {
                bind: hooks.bind,
                pages: hooks.bind.ip().is_loopback(),
                hooks: true,
            },
        )
    }
}

/// The base address of the app at `bind`.
#[must_use]
pub fn base_url(bind: SocketAddr) -> String {
    format!("http://{bind}")
}

/// Checks that the address of `plan` binds, before the daemon opens its
/// files and its socket. autumn-web stops the process on a failed bind and
/// gives no hint. This error names the config key to change (issue 130).
///
/// # Errors
///
/// Returns an error when the address does not bind, as when another
/// process holds it.
pub fn check_port(plan: &Plan) -> anyhow::Result<()> {
    let key = if plan.hooks {
        "[hooks] bind"
    } else {
        "[ui] bind"
    };
    let bind = plan.bind;
    // The listener closes at once. autumn-web binds the address again.
    std::net::TcpListener::bind(bind)
        .map(drop)
        .map_err(|error| {
            let why = if error.kind() == std::io::ErrorKind::AddrInUse {
                format!(
                    "another process holds the web address {bind}. Another lg serve on another \
                 database can hold it. Stop that process, or set {key} to a free address"
                )
            } else {
                format!(
                    "the web address {bind} does not bind. Set {key} to an address of this host"
                )
            };
            anyhow::Error::new(error).context(why)
        })
}

/// The most connections that the app holds, and the most requests that it
/// runs at one time.
///
/// Each connection takes a file of the process, and Linux gives a process
/// 1024 by default. So this leaves files for the database, the owner socket
/// and the calls to the model.
pub const CONNECTIONS: usize = 256;

/// The longest wait for the head of a request, in milliseconds.
const HEAD_WAIT_MS: u64 = 10_000;

/// The longest life of a connection with no request, in milliseconds.
const IDLE_WAIT_MS: u64 = 75_000;

/// The longest wait for the whole body of a request.
const BODY_WAIT: Duration = Duration::from_secs(30);

/// The autumn-web settings of the app at `plan`.
///
/// The limits of autumn-web are off by default. A stranger reaches a public
/// bind with no token, so an unfinished request must not hold a connection
/// for good (ADR 0015). No limit bounds the time of a hook that works, as a
/// tick can run a model for minutes.
///
/// Every mutating request of a page needs the CSRF token. A hook comes from
/// a machine, with a bearer token instead. The session cookie
/// is HTTP-only and same-site strict. It is not `Secure`, because the
/// pages serve plain HTTP on a loopback address only.
///
/// A host with only hooks takes any `Host` header. A Sprite proxy sends
/// the name of the Sprite, which lg cannot know ahead. Each hook checks a
/// bearer token or a signature, so the header guards nothing there. With
/// pages, the default check stays: it keeps a rebound name away from the
/// session cookie.
///
/// No load balancer sits in front, so shutdown skips the pre-stop grace.
/// The routes are private, so the answer-engine documents, such as
/// `llms.txt`, are off.
#[must_use]
pub fn settings(plan: &Plan) -> AutumnConfig {
    let mut config = AutumnConfig::default();
    config.server.host = plan.bind.ip().to_string();
    config.server.port = plan.bind.port();
    config.server.prestop_grace_secs = 0;
    config.server.http.header_read_timeout_ms = Some(HEAD_WAIT_MS);
    config.server.http.keep_alive_timeout_ms = Some(IDLE_WAIT_MS);
    config.server.http.max_connections = Some(CONNECTIONS);
    config.server.max_concurrent_requests = Some(CONNECTIONS);
    config.aeo.enabled = false;
    // Each of these guards reads a form to find its token, before a hook
    // checks its own. A host with only hooks has no form of its own.
    let hooks = vec![String::from("/hooks")];
    config.security.csrf.enabled = plan.pages;
    config.security.csrf.exempt_paths.clone_from(&hooks);
    config.security.submit_token.enabled = plan.pages;
    config.security.submit_token.exempt_paths = hooks;
    if plan.hooks && !plan.pages {
        config.security.trusted_hosts.hosts = vec![String::from("*")];
    }
    config.session.cookie_name = String::from(COOKIE);
    config.session.http_only = true;
    config.session.secure = false;
    config.session.same_site = String::from("Strict");
    config
}

/// The first segment of the actuator of autumn-web. It counts each call
/// of each route, so it shows when the owner's channels, wakes and ticks
/// arrive. autumn-web mounts it on every app, with no switch to turn it
/// off.
const ACTUATOR: &str = "/actuator";

/// The probes of autumn-web. Each one answers `{"status":"ok"}` and
/// nothing else, so a public bind serves them (ADR 0015).
pub const PROBES: [&str; 4] = ["/health", "/live", "/ready", "/startup"];

/// The paths that the app of a plan answers (ADR 0015).
///
/// A public bind answers a hook and a probe only. Each hook checks a
/// bearer token or a signature, so a caller with neither gets nothing. A
/// loopback bind answers the pages, the hooks and the probes, and never the
/// actuator: another user of the machine reaches a loopback address too.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Edge {
    /// Whether the app serves the hooks and no pages.
    hooks_only: bool,
}

impl Edge {
    /// The edge of the app of `plan`.
    #[must_use]
    pub const fn of(plan: &Plan) -> Self {
        Self {
            hooks_only: plan.hooks && !plan.pages,
        }
    }

    /// Whether the app answers a request for `path`.
    #[must_use]
    pub fn admits(self, path: &str) -> bool {
        if self.hooks_only {
            return path.starts_with("/hooks/") || PROBES.contains(&path);
        }
        let segment = path.split('/').find(|part| !part.is_empty());
        !segment.is_some_and(is_actuator)
    }
}

/// Whether the path segment `part` names the actuator, in any case and
/// with any percent escapes.
fn is_actuator(part: &str) -> bool {
    let decoded = percent_decoded(part);
    decoded.eq_ignore_ascii_case(&ACTUATOR[1..])
}

/// `text` with each `%XX` escape decoded. A broken escape stays as it is.
fn percent_decoded(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let escape = (bytes[i] == b'%')
            .then(|| text.get(i + 1..i + 3))
            .flatten()
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        if let Some(byte) = escape {
            out.push(byte);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `body`, which fails when it does not end within `wait`. The wait is for
/// the whole body, so a caller who sends a byte at a time gains no time.
fn timed(body: Body, wait: Duration) -> Body {
    let end = tokio::time::Instant::now() + wait;
    let pieces = stream::unfold(Some(body.into_data_stream()), move |state| async move {
        let mut data = state?;
        match tokio::time::timeout_at(end, data.next()).await {
            Ok(None) => None,
            Ok(Some(Ok(piece))) => Some((Ok(piece), Some(data))),
            Ok(Some(Err(error))) => Some((Err(axum::BoxError::from(error)), None)),
            Err(_) => Some((Err("the body takes too long".into()), None)),
        }
    });
    Body::from_stream(pieces)
}

/// Answers 404 for each path that `edge` does not admit, before any route
/// of lg or of autumn-web sees the request. A route gets [`BODY_WAIT`] to
/// read the body.
async fn guard_edge(
    State(edge): State<Edge>,
    request: axum::extract::Request,
    next: Next,
) -> axum::response::Response {
    use axum::response::IntoResponse as _;
    if edge.admits(request.uri().path()) {
        next.run(request.map(|body| timed(body, BODY_WAIT))).await
    } else {
        axum::http::StatusCode::NOT_FOUND.into_response()
    }
}

/// The layer that keeps the app of `plan` to its [`Edge`]. Each app of lg
/// takes it: `lg serve` and the tests alike.
#[must_use]
pub fn edge(plan: &Plan) -> impl autumn_web::app::IntoAppLayer + Clone {
    axum::middleware::from_fn_with_state(Edge::of(plan), guard_edge)
}

/// A config loader that gives one fixed config. lg reads `lg.toml`, never
/// `autumn.toml`.
struct Fixed(AutumnConfig);

impl ConfigLoader for Fixed {
    fn load(&self) -> impl Future<Output = Result<AutumnConfig, ConfigError>> + Send {
        let config = self.0.clone();
        async move { Ok(config) }
    }
}

/// A telemetry provider that installs nothing. `lg` sets up its own
/// subscriber before the app starts, with `LG_LOG`.
struct Quiet;

impl TelemetryProvider for Quiet {
    fn init(
        &self,
        _log: &LogConfig,
        _telemetry: &TelemetryConfig,
        _profile: Option<&str>,
    ) -> Result<TelemetryGuard, TelemetryInitError> {
        Ok(TelemetryGuard::disabled())
    }
}

/// The routes of `plan`.
#[must_use]
pub fn routes(plan: &Plan) -> Vec<autumn_web::Route> {
    let mut routes = Vec::new();
    if plan.pages {
        routes.extend(pages::routes());
    }
    if plan.hooks {
        routes.extend(hooks::routes());
        #[cfg(feature = "slack")]
        routes.extend(slack::routes());
        #[cfg(feature = "chat-relay")]
        routes.extend(relay::routes());
    }
    routes
}

/// Gives `app` the script and style of the pages, when the pages serve. A
/// public bind serves hooks only (ADR 0015), so it serves no files either.
#[must_use]
pub fn with_assets(app: AppBuilder, plan: &Plan) -> AppBuilder {
    if plan.pages {
        app.plugin(pages::Assets)
    } else {
        app
    }
}

/// Runs `daemon` as a task of the app, and the app until a signal stops
/// it. The app stops the daemon first, so the runtime closes cleanly.
///
/// The daemon starts in a startup hook. autumn-web starts to wait for the
/// stop signals before it runs the hooks. So once the daemon answers, a
/// SIGTERM stops the app cleanly and does not kill the process.
///
/// `daemon` gets a [`Ready`]. The routes answer with [`starting`] until
/// the daemon gives it the [`Web`]. So the app serves while the daemons
/// start, as during a move of the memory.
///
/// # Errors
///
/// Returns an error when the daemon fails, also after its start.
pub async fn serve<F>(starting: Starting, plan: &Plan, daemon: F) -> anyhow::Result<()>
where
    F: FnOnce(Arc<Notify>, Ready) -> JoinHandle<anyhow::Result<()>> + Send + 'static,
{
    let stop = Arc::new(Notify::new());
    let task: Arc<Mutex<Option<JoinHandle<anyhow::Result<()>>>>> = Arc::new(Mutex::new(None));
    // It turns true when the daemons end.
    let (ended, done) = tokio::sync::watch::channel(false);
    // It wakes when the daemon fails by itself.
    let failed = Arc::new(Notify::new());
    let start = Mutex::new(Some((daemon, ended, Arc::clone(&failed))));
    let (start_stop, start_task) = (Arc::clone(&stop), Arc::clone(&task));
    let hook_stop = Arc::clone(&stop);
    if plan.pages {
        tracing::info!(url = %base_url(plan.bind), "the pages serve; run `lg ui` to sign in");
    }
    if plan.hooks {
        tracing::info!(url = %base_url(plan.bind), "the hooks serve");
    }
    let app = Box::pin(
        app_starting(starting, plan)
            .on_startup(move |state| {
                // The hook is `Fn`, and the daemon starts once.
                let daemon = start.lock().unwrap_or_else(PoisonError::into_inner).take();
                if let Some((daemon, ended, failed)) = daemon {
                    let running = daemon(Arc::clone(&start_stop), Ready(state));
                    let watched = tokio::spawn(async move {
                        let result = running.await;
                        let _ = ended.send(true);
                        if !matches!(result, Ok(Ok(()))) {
                            failed.notify_one();
                        }
                        result?
                    });
                    *start_task.lock().unwrap_or_else(PoisonError::into_inner) = Some(watched);
                }
                async { Ok(()) }
            })
            .on_shutdown(move || {
                let stop = Arc::clone(&hook_stop);
                let mut done = done.clone();
                async move {
                    // The hook only waits. When its time runs out, `serve`
                    // still waits for the daemons below.
                    stop.notify_one();
                    let _ = done.wait_for(|ended| *ended).await;
                }
            })
            .run(),
    );
    // On Windows `lg` cannot send itself a signal that stops the app.
    tokio::select! {
        () = app => {}
        () = crate::system::stop_asked() => {
            tracing::info!("lg serve stops itself");
        }
        // Routes with no daemon behind them help no one. The service starts
        // lg again only when the process ends.
        () = failed.notified() => {
            tracing::error!("the daemon failed, so lg serve stops");
        }
    }
    // The app can also end without its hooks, as when no route serves.
    stop.notify_one();
    let running = task.lock().unwrap_or_else(PoisonError::into_inner).take();
    match running {
        Some(running) => running.await?,
        None => Ok(()),
    }
}

/// The app of `plan` before its daemons serve: the routes answer with
/// [`starting`] until [`Ready::serve`] gives them the [`Web`].
#[must_use]
pub fn app_starting(starting: Starting, plan: &Plan) -> AppBuilder {
    let app = autumn_web::app()
        .with_config_loader(Fixed(settings(plan)))
        .with_telemetry_provider(Quiet)
        .routes(routes(plan))
        .layer(edge(plan))
        .state_initializer(move |state| state.insert_extension(starting));
    with_assets(app, plan)
}

/// The way a starting daemon hands the app its [`Web`], or says why it
/// did not start.
#[derive(Clone)]
pub struct Ready(autumn_web::AppState);

impl Ready {
    /// The routes serve `web` from now on.
    pub fn serve(&self, web: Web) {
        self.0.insert_extension(web);
    }

    /// The steps of the start.
    #[must_use]
    pub fn steps(&self) -> Arc<Steps> {
        self.0
            .extension::<Starting>()
            .map_or_else(Arc::default, |starting| starting.steps())
    }

    /// True while a move of the memory runs in the start.
    #[must_use]
    pub fn moving(&self) -> bool {
        self.0
            .extension::<Starting>()
            .is_some_and(|starting| starting.moving())
    }

    /// The routes answer that the start failed, and why.
    pub fn fail(&self, why: impl Into<String>) {
        if let Some(starting) = self.0.extension::<Starting>() {
            starting.fail(why);
        }
    }
}

#[cfg(test)]
mod tests;
