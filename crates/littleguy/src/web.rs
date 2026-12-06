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
//! One app serves the pages of each owner of a fleet. A sign-in link names
//! its owner, and the session keeps that owner.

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
use std::sync::{Arc, Mutex, PoisonError};

use autumn_web::app::AppBuilder;
use autumn_web::config::{AutumnConfig, ConfigError, ConfigLoader};
use autumn_web::config::{LogConfig, TelemetryConfig};
use autumn_web::telemetry::{TelemetryGuard, TelemetryInitError, TelemetryProvider};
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

/// What the routes need from the daemons.
#[derive(Debug, Clone)]
pub struct Web {
    /// The owners, the host owner first (ADR 0048).
    pub owners: Vec<Owner>,
    /// The bearer token of the hooks, when the hooks serve.
    pub hooks: Option<HookToken>,
    /// The bearer token of the owner request hook, when it serves (M5.6).
    pub owner_hook: Option<HookToken>,
    /// How the host hands off for a move, when its fleet claims its slots
    /// in zerg (M5.9).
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
    /// The pages of the owner `name`.
    #[must_use]
    pub fn owner(&self, name: &str) -> Option<&Owner> {
        self.owners.iter().find(|owner| owner.name == name)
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

/// The autumn-web settings of the app at `plan`.
///
/// Every mutating request needs the CSRF token, except a hook. A hook
/// comes from a machine, with a bearer token instead. The session cookie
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
    config.aeo.enabled = false;
    config.security.csrf.enabled = true;
    config.security.csrf.exempt_paths = vec![String::from("/hooks")];
    if plan.hooks && !plan.pages {
        config.security.trusted_hosts.hosts = vec![String::from("*")];
    }
    config.session.cookie_name = String::from(COOKIE);
    config.session.http_only = true;
    config.session.secure = false;
    config.session.same_site = String::from("Strict");
    config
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

/// The app of `plan`, with no lifecycle hooks. Tests build it too.
#[must_use]
pub fn app(web: Web, plan: &Plan) -> AppBuilder {
    let app = autumn_web::app()
        .with_config_loader(Fixed(settings(plan)))
        .with_telemetry_provider(Quiet)
        .routes(routes(plan))
        .state_initializer(move |state| state.insert_extension(web));
    with_assets(app, plan)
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
/// # Errors
///
/// Returns an error when the job loop fails.
pub async fn serve<F>(web: Web, plan: &Plan, daemon: F) -> anyhow::Result<()>
where
    F: FnOnce(Arc<Notify>) -> JoinHandle<anyhow::Result<()>> + Send + 'static,
{
    let stop = Arc::new(Notify::new());
    let task: Arc<Mutex<Option<JoinHandle<anyhow::Result<()>>>>> = Arc::new(Mutex::new(None));
    // It turns true when the daemons end.
    let (ended, done) = tokio::sync::watch::channel(false);
    let start = Mutex::new(Some((daemon, ended)));
    let (start_stop, start_task) = (Arc::clone(&stop), Arc::clone(&task));
    let hook_stop = Arc::clone(&stop);
    if plan.pages {
        tracing::info!(url = %base_url(plan.bind), "the pages serve; run `lg ui` to sign in");
    }
    if plan.hooks {
        tracing::info!(url = %base_url(plan.bind), "the hooks serve");
    }
    Box::pin(
        app(web, plan)
            .on_startup(move |_state| {
                // The hook is `Fn`, and the daemon starts once.
                let daemon = start.lock().unwrap_or_else(PoisonError::into_inner).take();
                if let Some((daemon, ended)) = daemon {
                    let running = daemon(Arc::clone(&start_stop));
                    let watched = tokio::spawn(async move {
                        let result = running.await;
                        let _ = ended.send(true);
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
    )
    .await;
    // The app can also end without its hooks, as when no route serves.
    stop.notify_one();
    let running = task.lock().unwrap_or_else(PoisonError::into_inner).take();
    match running {
        Some(running) => running.await?,
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests;
