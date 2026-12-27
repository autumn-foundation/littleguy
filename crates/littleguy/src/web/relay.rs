//! The relay hooks: Discord and Slack messages that zerg brings in (ADR
//! `chat-through-zerg`). Feature `chat-relay`.
//!
//! zerg holds the bot, and calls these routes with the owner hook token.
//! Each call wakes the host, and holds it awake until the work is done:
//!
//! - `POST /hooks/relay/message` runs one message. Its reply goes out
//!   through the relay before the route answers.
//! - `POST /hooks/relay/press` decides one button press, and answers with
//!   the text that zerg shows.
//!
//! Each route checks the owner hook token before it reads the body. A
//! caller without the token receives 401 and no information about the
//! body.
//!
//! The routes route nothing themselves. The daemon checks the sender as
//! it checks a native Discord or Slack sender: pairing, `allowed` and the
//! approver all hold.

use autumn_web::AppState;
use autumn_web::prelude::*;
use autumn_web::reexports::axum::extract::Request;
use autumn_web::reexports::axum::http::{HeaderMap, StatusCode};
use autumn_web::reexports::axum::response::{IntoResponse, Response};
use littleguy_channels::{DmMessage, Service};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::json;

use super::Web;
use crate::daemon::{ChatFailure, RelayAnswer, RelayInbox};

/// The routes of the relay hooks.
pub fn routes() -> Vec<autumn_web::Route> {
    routes![message, press]
}

/// One message of a relayed chat.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelayedMessage {
    /// The message id: a Discord snowflake, or a Slack `ts`.
    pub id: String,
    /// The channel that the reply goes to.
    pub channel_id: String,
    /// The user id of the author.
    pub author_id: String,
    /// The text.
    pub content: String,
}

/// The body of `POST /hooks/relay/message`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MessageCall {
    /// The owner of this host.
    pub owner: String,
    /// `discord` or `slack`.
    pub service: String,
    /// The message.
    pub message: RelayedMessage,
}

/// The body of `POST /hooks/relay/press`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PressCall {
    /// The owner of this host.
    pub owner: String,
    /// `discord` or `slack`.
    pub service: String,
    /// The user who pressed.
    pub user_id: String,
    /// The custom id of the button.
    pub custom_id: String,
    /// The channel of the message.
    pub channel_id: String,
}

/// The longest field of a relayed call, in bytes. A chat message is far
/// shorter. The bound keeps a broken caller from filling the store.
const MAX_FIELD: usize = 64 * 1024;

/// A call of a relay hook. It names the owner of the host.
trait RelayCall: DeserializeOwned {
    /// The name of the call in a 400 answer.
    const NAME: &'static str;
    /// The owner that the call names.
    fn owner(&self) -> &str;
}

impl RelayCall for MessageCall {
    const NAME: &'static str = "message";
    fn owner(&self) -> &str {
        &self.owner
    }
}

impl RelayCall for PressCall {
    const NAME: &'static str = "press";
    fn owner(&self) -> &str {
        &self.owner
    }
}

/// The relay hooks of `state` for a caller with the token in `headers`, or
/// the answer that refuses the caller.
fn known(state: &AppState, headers: &HeaderMap) -> Result<RelayHook, (StatusCode, &'static str)> {
    let Some(web) = state.extension::<Web>() else {
        return Err((StatusCode::SERVICE_UNAVAILABLE, "the app is starting\n"));
    };
    let Some(token) = web.owner_hook.as_ref() else {
        return Err((StatusCode::NOT_FOUND, "the owner hook does not serve\n"));
    };
    if !token.admits(headers) {
        return Err((StatusCode::UNAUTHORIZED, "a hook needs its bearer token\n"));
    }
    web.relay
        .clone()
        .ok_or((StatusCode::NOT_FOUND, "chat does not run through a relay\n"))
}

/// The inbox of `state` and the call in the body of `request`, or the
/// answer that refuses the call.
///
/// It reads the body only after the token and relay checks. A caller
/// without the token receives no information about the body (issue #389).
async fn admitted<T: RelayCall>(
    state: &AppState,
    headers: &HeaderMap,
    request: Request,
) -> Result<(RelayInbox, T), Box<Response>> {
    let relay = known(state, headers).map_err(|why| Box::new(why.into_response()))?;
    let body = super::hooks::body_of(request).await?;
    let call: T = serde_json::from_slice(&body).map_err(|error| {
        let text = format!("not a relayed {}: {error}\n", T::NAME);
        Box::new((StatusCode::BAD_REQUEST, text).into_response())
    })?;
    if relay.owner != call.owner() {
        let text = "no relayed chat for this owner\n";
        return Err(Box::new((StatusCode::NOT_FOUND, text).into_response()));
    }
    Ok((relay.inbox, call))
}

/// The answer to a call that names no chat service.
fn no_service() -> Response {
    (StatusCode::BAD_REQUEST, "service is discord or slack\n").into_response()
}

/// Whether each text of a call is within [`MAX_FIELD`].
fn bounded(texts: &[&str]) -> bool {
    texts.iter().all(|text| text.len() <= MAX_FIELD)
}

/// Runs one relayed message, and answers once its reply went out.
#[post("/hooks/relay/message")]
async fn message(State(state): State<AppState>, headers: HeaderMap, request: Request) -> Response {
    let (inbox, call) = match admitted::<MessageCall>(&state, &headers, request).await {
        Ok(admitted) => admitted,
        Err(refused) => return *refused,
    };
    let Some(service) = Service::from_name(&call.service) else {
        return no_service();
    };
    let RelayedMessage {
        id,
        channel_id,
        author_id,
        content,
    } = call.message;
    if !bounded(&[&id, &channel_id, &author_id, &content]) || id.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            "a relayed message is too long or has no id\n",
        )
            .into_response();
    }
    let message = DmMessage {
        id,
        channel_id,
        author_id,
        content,
    };
    // A held message answers 409 and a failure 503. zerg keeps the
    // message either way and tries again.
    let response = match inbox.message(service, message).await {
        Ok(()) => Json(json!({})).into_response(),
        Err(error @ ChatFailure::Held) => {
            (StatusCode::CONFLICT, format!("{error}\n")).into_response()
        }
        Err(error @ ChatFailure::Failed(_)) => {
            (StatusCode::SERVICE_UNAVAILABLE, format!("{error}\n")).into_response()
        }
    };
    // zerg wakes the Sprite at the next wake in the status, such as the
    // next try of a kept answer.
    let status = inbox.status().await.unwrap_or_default();
    super::hooks::with_status(response, status)
}

/// Decides one relayed button press, and answers what zerg shows.
#[post("/hooks/relay/press")]
async fn press(State(state): State<AppState>, headers: HeaderMap, request: Request) -> Response {
    let (inbox, call) = match admitted::<PressCall>(&state, &headers, request).await {
        Ok(admitted) => admitted,
        Err(refused) => return *refused,
    };
    let Some(service) = Service::from_name(&call.service) else {
        return no_service();
    };
    if !bounded(&[&call.user_id, &call.custom_id, &call.channel_id]) {
        return (StatusCode::BAD_REQUEST, "a relayed press is too long\n").into_response();
    }
    let answer = inbox
        .press(service, call.user_id, call.custom_id, call.channel_id)
        .await;
    let Some((answer, status)) = answer else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let body = match answer {
        RelayAnswer::Update(text) => json!({"update": text}),
        RelayAnswer::Private(text) => json!({"private": text}),
    };
    // zerg wakes the Sprite at the next wake in the status, such as the
    // next try of a kept answer.
    super::hooks::with_status(Json(body).into_response(), status)
}

/// The relay side of the hooks: the owner of the host and its inbox.
#[derive(Debug, Clone)]
pub struct RelayHook {
    owner: String,
    inbox: RelayInbox,
}

impl RelayHook {
    /// The relay hooks of the host owner `owner`, into `inbox`.
    #[must_use]
    pub fn new(owner: impl Into<String>, inbox: RelayInbox) -> Self {
        Self {
            owner: owner.into(),
            inbox,
        }
    }
}
