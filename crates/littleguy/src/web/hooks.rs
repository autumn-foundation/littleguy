//! The inbound hooks: routes that wake a sleeping host (M5.3, ADR 0015).
//!
//! A host such as a Fly Sprite pauses soon after its last inbound request,
//! about 30 s today. A paused host fires no timer. ADR 0051 has the facts. So something outside calls a hook, and the hook holds the
//! request open until the work it starts is done.
//!
//! Each hook needs the bearer token from the variable that `[hooks]`
//! names. The token is compared in constant time and never logged.
//!
//! The owner request hook (M5.6, ADR 0051) takes one owner [`Request`] and
//! answers with its [`Answer`] as JSON. The zerg control plane forwards its
//! pages through it, because the pages of `lg serve` serve only on loopback.
//! It acts as the owner, so it takes a token of its own, apart from the
//! tick token. Without `owner_token_env`, the route answers 404.

use autumn_web::AppState;
use autumn_web::prelude::*;
use autumn_web::reexports::axum::http::{HeaderMap, StatusCode, header};
use autumn_web::reexports::axum::response::{IntoResponse, Response};
use serde::Deserialize;

use super::Web;
use super::logins::same;
use crate::protocol::{Request, Response as Answer};

/// The header that carries a hook token beside an `Authorization` header
/// that the host proxy takes for itself.
pub const TOKEN_HEADER: &str = "x-lg-hook-token";

/// The shortest token that a hook accepts.
pub const MIN_TOKEN_LEN: usize = 32;

/// The bearer token of the hooks. Its `Debug` output hides the value.
#[derive(Clone)]
pub struct HookToken(String);

impl std::fmt::Debug for HookToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("HookToken(..)")
    }
}

/// Why a hook token is not usable.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum TokenError {
    /// The variable is not set.
    #[error("`{0}` is not set: the hooks need a bearer token")]
    Missing(String),
    /// The value is too short to guess safely.
    #[error("`{0}` is shorter than {MIN_TOKEN_LEN} characters")]
    Short(String),
}

impl HookToken {
    /// The token in `value`, read from the variable `name`.
    ///
    /// # Errors
    ///
    /// Returns an error when the value is missing or shorter than
    /// [`MIN_TOKEN_LEN`].
    pub fn new(name: &str, value: Option<String>) -> Result<Self, TokenError> {
        let value = value
            .filter(|v| !v.is_empty())
            .ok_or_else(|| TokenError::Missing(name.to_owned()))?;
        if value.len() < MIN_TOKEN_LEN {
            return Err(TokenError::Short(name.to_owned()));
        }
        Ok(Self(value))
    }

    /// Whether `headers` carry this token, as a bearer token or in
    /// [`TOKEN_HEADER`].
    ///
    /// A private Sprite URL takes the org token in `Authorization`, so a
    /// caller through it, such as zerg, cannot put the hook token there.
    /// It sends the hook token in [`TOKEN_HEADER`] instead.
    fn admits(&self, headers: &HeaderMap) -> bool {
        let bearer = headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("Bearer "));
        let named = headers
            .get(TOKEN_HEADER)
            .and_then(|value| value.to_str().ok());
        [bearer, named]
            .into_iter()
            .flatten()
            .any(|given| same(given.as_bytes(), self.0.as_bytes()))
    }
}

/// The routes of the hooks.
pub fn routes() -> Vec<autumn_web::Route> {
    routes![tick, owner]
}

/// The body of an owner request hook.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OwnerCall {
    /// The owner who asks. It names one owner of this host.
    pub owner: String,
    /// The request, as `lg` sends it over the socket.
    pub request: Request,
}

/// Why an owner call does not reach a daemon, before the token check.
const fn refusal(request: &Request) -> Option<&'static str> {
    match request {
        // A hook gives one answer, so it cannot stream the pieces.
        Request::ChatStream { .. } => Some("a hook cannot stream: send `chat`\n"),
        _ => None,
    }
}

/// Sends one owner request to the daemon of its owner, and answers with
/// the response as JSON. The request holds the hook open until the daemon
/// answers, so the host stays awake while it works.
#[post("/hooks/owner")]
async fn owner(State(state): State<AppState>, headers: HeaderMap, body: String) -> Response {
    let Some(web) = state.extension::<Web>() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let Some(token) = web.owner_hook.as_ref() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !token.admits(&headers) {
        return (StatusCode::UNAUTHORIZED, "a hook needs its bearer token\n").into_response();
    }
    let call: OwnerCall = match serde_json::from_str(&body) {
        Ok(call) => call,
        Err(error) => {
            return (
                StatusCode::BAD_REQUEST,
                format!("not an owner call: {error}\n"),
            )
                .into_response();
        }
    };
    if let Some(why) = refusal(&call.request) {
        return (StatusCode::BAD_REQUEST, why).into_response();
    }
    let Some(owner) = web.owner(&call.owner) else {
        return (StatusCode::NOT_FOUND, "no such owner on this host\n").into_response();
    };
    owner.handle.ask(call.request).await.map_or_else(
        |_| (StatusCode::SERVICE_UNAVAILABLE, "the daemon is stopping\n").into_response(),
        |answer| json(&answer),
    )
}

/// The answer as a JSON body.
fn json(answer: &Answer) -> Response {
    serde_json::to_string(answer).map_or_else(
        |_| StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        |text| {
            (
                StatusCode::OK,
                [(header::CONTENT_TYPE, "application/json")],
                text,
            )
                .into_response()
        },
    )
}

/// Ticks each daemon and answers once their runs block. It fails when one
/// tick fails, after it ticks the others.
#[post("/hooks/tick")]
async fn tick(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let Some(web) = state.extension::<Web>() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let Some(token) = web.hooks.as_ref() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !token.admits(&headers) {
        return (StatusCode::UNAUTHORIZED, "a hook needs its bearer token\n").into_response();
    }
    let (mut failed, mut stopping) = (false, false);
    for owner in &web.owners {
        match owner.handle.tick().await {
            Ok(true) => {}
            Ok(false) => failed = true,
            Err(_) => stopping = true,
        }
    }
    if stopping {
        (StatusCode::SERVICE_UNAVAILABLE, "the daemon is stopping\n").into_response()
    } else if failed {
        (StatusCode::INTERNAL_SERVER_ERROR, "the tick failed\n").into_response()
    } else {
        (StatusCode::OK, "ticked\n").into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = "0123456789abcdef0123456789abcdef";

    #[test]
    fn a_token_must_be_set_and_long() {
        assert_eq!(
            HookToken::new("T", None).unwrap_err(),
            TokenError::Missing(String::from("T"))
        );
        assert_eq!(
            HookToken::new("T", Some(String::new())).unwrap_err(),
            TokenError::Missing(String::from("T"))
        );
        assert_eq!(
            HookToken::new("T", Some(String::from("short"))).unwrap_err(),
            TokenError::Short(String::from("T"))
        );
        let token = HookToken::new("T", Some(GOOD.to_owned())).unwrap();
        assert_eq!(format!("{token:?}"), "HookToken(..)");
    }

    #[test]
    fn a_hook_refuses_a_stream_and_takes_the_rest() {
        let stream = Request::ChatStream {
            message_id: String::from("m"),
            text: String::from("hi"),
        };
        assert!(refusal(&stream).is_some());
        assert!(refusal(&Request::Approvals).is_none());
    }

    #[test]
    fn an_owner_call_names_its_owner_and_nothing_else() {
        let call: OwnerCall =
            serde_json::from_str(r#"{"owner":"mark","request":{"kind":"approvals"}}"#).unwrap();
        assert_eq!(call.owner, "mark");
        assert_eq!(call.request, Request::Approvals);
        assert!(
            serde_json::from_str::<OwnerCall>(
                r#"{"owner":"mark","uid":0,"request":{"kind":"approvals"}}"#
            )
            .is_err()
        );
        assert!(serde_json::from_str::<OwnerCall>(r#"{"request":{"kind":"approvals"}}"#).is_err());
    }

    #[test]
    fn only_the_bearer_token_is_admitted() {
        let token = HookToken::new("T", Some(GOOD.to_owned())).unwrap();
        let mut headers = HeaderMap::new();
        assert!(!token.admits(&headers));
        headers.insert(
            header::AUTHORIZATION,
            format!("Bearer {GOOD}x").parse().unwrap(),
        );
        assert!(!token.admits(&headers));
        headers.insert(header::AUTHORIZATION, GOOD.parse().unwrap());
        assert!(!token.admits(&headers));
        headers.insert(
            header::AUTHORIZATION,
            format!("Bearer {GOOD}").parse().unwrap(),
        );
        assert!(token.admits(&headers));
    }

    #[test]
    fn the_token_header_works_beside_a_proxy_token() {
        let token = HookToken::new("T", Some(GOOD.to_owned())).unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(header::AUTHORIZATION, "Bearer org-token".parse().unwrap());
        assert!(!token.admits(&headers));
        headers.insert(TOKEN_HEADER, format!("{GOOD}x").parse().unwrap());
        assert!(!token.admits(&headers));
        headers.insert(TOKEN_HEADER, GOOD.parse().unwrap());
        assert!(token.admits(&headers));
    }
}
