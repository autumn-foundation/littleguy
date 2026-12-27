//! The server of the warehouse, on autumn-web.
//!
//! | Route | Does |
//! | --- | --- |
//! | `POST /build` | starts a [`BuildRequest`]: 202, or 409 while one runs |
//! | `GET /status` | gives the [`crate::builder::Status`] |
//! | `POST /query` | gives the [`crate::warehouse::Page`] of a [`Query`] |
//! | `GET /health` | answers with no token, and wakes the Sprite |
//!
//! Each route but the probe needs the serve token in the
//! `Elder-Brain-Token` header, because the Sprite proxy takes
//! `Authorization` for itself. Only zerg holds the token. An assistant asks
//! zerg, and never this server.

use std::net::SocketAddr;

use autumn_web::AppState;
use autumn_web::app::AppBuilder;
use autumn_web::config::{AutumnConfig, ConfigError, ConfigLoader, LogConfig, TelemetryConfig};
use autumn_web::prelude::*;
use autumn_web::reexports::axum::Json;
use autumn_web::reexports::axum::extract::Request;
use autumn_web::reexports::axum::http::{HeaderMap, StatusCode};
use autumn_web::reexports::axum::middleware::{Next, from_fn_with_state};
use autumn_web::reexports::axum::response::{IntoResponse, Response};
use autumn_web::telemetry::{TelemetryGuard, TelemetryInitError, TelemetryProvider};
use sha2::{Digest as _, Sha256};

use crate::builder::{Brain, BuildRequest};
use crate::warehouse::Query;

/// The header of the serve token.
pub const TOKEN_HEADER: &str = "elder-brain-token";

/// The fewest bytes of a serve token.
pub const MIN_TOKEN_BYTES: usize = 32;

/// The serve token, kept as its SHA-256.
#[derive(Clone)]
pub struct Token([u8; 32]);

impl std::fmt::Debug for Token {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Token")
    }
}

impl Token {
    /// The token `text`, or `None` when it is shorter than
    /// [`MIN_TOKEN_BYTES`].
    #[must_use]
    pub fn new(text: &str) -> Option<Self> {
        (text.len() >= MIN_TOKEN_BYTES).then(|| Self(Sha256::digest(text.as_bytes()).into()))
    }

    /// Whether `text` is the token. The compare of two hashes tells nothing
    /// about the token through its time.
    fn opens(&self, text: &[u8]) -> bool {
        let given: [u8; 32] = Sha256::digest(text).into();
        given
            .iter()
            .zip(self.0)
            .fold(0_u8, |acc, (a, b)| acc | (a ^ b))
            == 0
    }
}

/// Refuses each request with no token, before any route sees it. The paths
/// of autumn-web, such as its actuator, need the token too.
async fn guard(State(token): State<Token>, request: Request, next: Next) -> Response {
    let open = request.uri().path() == "/health";
    let known = |headers: &HeaderMap| {
        headers
            .get(TOKEN_HEADER)
            .is_some_and(|value| token.opens(value.as_bytes()))
    };
    if open || known(request.headers()) {
        next.run(request).await
    } else {
        (
            StatusCode::UNAUTHORIZED,
            "the warehouse needs its serve token\n",
        )
            .into_response()
    }
}

/// The brain of the app, or the answer when it has none.
fn brain(state: &AppState) -> Result<Brain, StatusCode> {
    state
        .extension::<Brain>()
        .map(|brain| Brain::clone(&brain))
        .ok_or(StatusCode::SERVICE_UNAVAILABLE)
}

/// Starts a build.
#[post("/build")]
async fn build(State(state): State<AppState>, Json(request): Json<BuildRequest>) -> Response {
    let brain = match brain(&state) {
        Ok(brain) => brain,
        Err(refused) => return refused.into_response(),
    };
    if brain.start(request) {
        (StatusCode::ACCEPTED, Json(brain.status())).into_response()
    } else {
        (StatusCode::CONFLICT, Json(brain.status())).into_response()
    }
}

/// Where the builds stand.
#[get("/status")]
async fn status(State(state): State<AppState>) -> Response {
    match brain(&state) {
        Ok(brain) => Json(brain.status()).into_response(),
        Err(refused) => refused.into_response(),
    }
}

/// Answers a query.
#[post("/query")]
async fn query(State(state): State<AppState>, Json(query): Json<Query>) -> Response {
    let brain = match brain(&state) {
        Ok(brain) => brain,
        Err(refused) => return refused.into_response(),
    };
    match brain.query(query).await {
        Ok(page) => Json(page).into_response(),
        Err(error) => {
            tracing::error!(%error, "a query failed");
            (StatusCode::INTERNAL_SERVER_ERROR, format!("{error}\n")).into_response()
        }
    }
}

/// The most connections that the server holds, and the most requests that
/// it runs at one time. Each connection takes a file of the process, and
/// Linux gives a process 1024 by default.
const CONNECTIONS: usize = 256;

/// The longest wait for the head of a request, in milliseconds.
const HEAD_WAIT_MS: u64 = 10_000;

/// The longest life of a connection with no request, in milliseconds.
const IDLE_WAIT_MS: u64 = 75_000;

/// The settings of the server at `bind`.
///
/// The limits of autumn-web are off by default. The address is public, so
/// an unfinished request must not hold a connection for good (ADR 0015).
/// The token check comes before the body, so only a holder of the token
/// sends one.
///
/// It takes any `Host`, since the Sprite proxy sends a name that this
/// binary cannot know. The token guards each route instead. It has no page
/// and no cookie, so a token of a form protects nothing here.
#[must_use]
pub fn settings(bind: SocketAddr) -> AutumnConfig {
    let mut config = AutumnConfig::default();
    config.server.host = bind.ip().to_string();
    config.server.port = bind.port();
    config.server.prestop_grace_secs = 0;
    config.server.http.header_read_timeout_ms = Some(HEAD_WAIT_MS);
    config.server.http.keep_alive_timeout_ms = Some(IDLE_WAIT_MS);
    config.server.http.max_connections = Some(CONNECTIONS);
    config.server.max_concurrent_requests = Some(CONNECTIONS);
    config.aeo.enabled = false;
    config.security.csrf.enabled = false;
    config.security.submit_token.enabled = false;
    config.security.trusted_hosts.hosts = vec![String::from("*")];
    config
}

/// The routes of the server.
#[must_use]
pub fn routes() -> Vec<autumn_web::Route> {
    routes![build, status, query]
}

/// The layer that asks each request for `token`.
pub fn guarded(token: Token) -> impl autumn_web::app::IntoAppLayer + Clone {
    from_fn_with_state(token, guard)
}

/// One fixed config: the server reads no `autumn.toml`.
struct Fixed(AutumnConfig);

impl ConfigLoader for Fixed {
    fn load(&self) -> impl Future<Output = Result<AutumnConfig, ConfigError>> + Send {
        let config = self.0.clone();
        async move { Ok(config) }
    }
}

/// Installs nothing: the binary sets up its own log.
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

/// The app that serves `brain` at `bind`, guarded by `token`.
#[must_use]
pub fn app(brain: Brain, token: Token, bind: SocketAddr) -> AppBuilder {
    autumn_web::app()
        .with_config_loader(Fixed(settings(bind)))
        .with_telemetry_provider(Quiet)
        .routes(routes())
        .layer(guarded(token))
        .state_initializer(move |state| state.insert_extension(brain))
}

#[cfg(test)]
mod tests;
