//! The inbound hooks: routes that wake a sleeping host (M5.3, ADR 0015).
//!
//! A host such as a Fly Sprite pauses soon after its last inbound request,
//! about 30 s today. A paused host fires no timer. ADR 0051 has the facts. So something outside calls a hook, and the hook holds the
//! request open while the work it starts goes on, for [`HOLD`] at most. A
//! Sprite task holds the host after that (ADR `a-long-tick-answers-early`).
//!
//! Each hook needs the bearer token from the variable that `[hooks]`
//! names. The token is compared in constant time and never logged. A hook
//! reads its body only after that check, so a stranger fills no memory.
//!
//! The owner request hook (M5.6, ADR 0051) takes one owner [`Request`] and
//! answers with its [`Answer`] as JSON. The zerg control plane forwards its
//! pages through it, because the pages of `lg serve` serve only on loopback.
//! It acts as the owner, so it takes a token of its own, apart from the
//! tick token. Without `owner_token_env`, the route answers 404.
//!
//! Each hook answer carries [`NEXT_WAKE_HEADER`] when the runtime has a
//! timer or a schedule slot ahead (M5.7). So the control plane knows when
//! to tick a paused host next. Each answer also carries [`WAITING_HEADER`]:
//! the counts of what waits for the owner (ADR 0057), so the control plane
//! shows them with no call. The fleet wake hook takes a wake that the
//! assistant booked on the control plane, with its note as untrusted text,
//! and books it here as due now. It takes the owner hook token, because
//! only the control plane calls it.
//!
//! The handoff hook (M5.9, ADR 0053) stops this host for a move to another
//! Sprite. It writes a marker first, so the next start refuses to serve
//! here. Then `lg serve` stops: it ships its last writes and releases its
//! slots in zerg. zerg waits for that release before the move goes on.

use autumn_web::AppState;
use autumn_web::prelude::*;
use autumn_web::reexports::axum::extract::{FromRequest as _, Request as Call};
use autumn_web::reexports::axum::http::{HeaderMap, StatusCode, header};
use autumn_web::reexports::axum::response::{IntoResponse, Response};
use std::convert::Infallible;
use std::time::Duration;

use autumn_plugin_markstream::sse::stream;
use autumn_web::reexports::axum::body::{Body, Bytes};
use serde::{Deserialize, Serialize};

use super::Web;
use super::logins::same;
use crate::daemon::live::Piece;
use crate::daemon::{Handle, Held, HookStatus, wire_piece};
use crate::protocol::{Request, Response as Answer};

/// The longest time that a tick or a wake holds its request open.
///
/// zerg cuts a call after 300 seconds, and other links to a Sprite end at
/// that age too. An answer before that says that the agent still works.
const HOLD: Duration = Duration::from_mins(4);

/// The longest tick that counts as work. The longest one seen on a slow
/// disk took 53 minutes.
const LONGEST_TICK: Duration = Duration::from_hours(2);

/// The header that carries a hook token beside an `Authorization` header
/// that the host proxy takes for itself.
pub const TOKEN_HEADER: &str = "x-lg-hook-token";

/// The header of a hook answer that holds the next wake of the runtime, or
/// the next try of a kept answer, in epoch milliseconds. It is absent when
/// nothing waits.
pub const NEXT_WAKE_HEADER: &str = "x-lg-next-wake";

/// The header of a hook answer that holds the kind of the next wake:
/// `heartbeat`, `brief`, `reflection` or `follow-up` (ADR
/// `the-next-wake-names-its-kind`). It is absent when the next wake is
/// another timer of the engine, or when nothing waits.
pub const NEXT_WAKE_KIND_HEADER: &str = "x-lg-next-wake-kind";

/// The header of a hook answer that holds what waits for the owner, as
/// `approvals=1;goals=0;skills=2;scripts=0;patches=0` (ADR 0057). It is
/// absent when the daemon has no stores.
pub const WAITING_HEADER: &str = "x-lg-waiting";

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
    pub(super) fn admits(&self, headers: &HeaderMap) -> bool {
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
    routes![tick, owner, fleet_wake, handoff]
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

/// The body of `call`, or the answer that refuses it.
///
/// An extractor of a route runs before its token check, so a hook calls
/// this after the check.
pub(super) async fn body_of(call: Call) -> Result<Bytes, Box<Response>> {
    Bytes::from_request(call, &())
        .await
        .map_err(|refused| Box::new(refused.into_response()))
}

/// Sends one owner request to the daemon of its owner, and answers with
/// the response as JSON. The request holds the hook open until the daemon
/// answers, so the host stays awake while it works.
#[post("/hooks/owner")]
async fn owner(State(state): State<AppState>, headers: HeaderMap, call: Call) -> Response {
    let Some(web) = state.extension::<Web>() else {
        return super::starting(&state);
    };
    let Some(token) = web.owner_hook.as_ref() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !token.admits(&headers) {
        return (StatusCode::UNAUTHORIZED, "a hook needs its bearer token\n").into_response();
    }
    let body = match body_of(call).await {
        Ok(body) => body,
        Err(refused) => return *refused,
    };
    let call: OwnerCall = match serde_json::from_slice(&body) {
        Ok(call) => call,
        Err(error) => {
            return (
                StatusCode::BAD_REQUEST,
                format!("not an owner call: {error}\n"),
            )
                .into_response();
        }
    };
    let Some(owner) = web.owner(&call.owner) else {
        return (StatusCode::NOT_FOUND, "no such owner on this host\n").into_response();
    };
    // A chat of a side thread streams from the loop of that thread, and the
    // status of each answer is that of the whole assistant (ADR
    // `a-littleguy-has-side-threads`).
    #[cfg(feature = "subthreads")]
    let (speaker, beside, request) = match call.request {
        Request::InSubthread { thread, request }
            if crate::daemon::subthreads::streams(&request) =>
        {
            match owner.handle.thread(thread).await {
                Ok(speaker) => (speaker, true, *request),
                Err(error) => {
                    let answer = Answer::Error {
                        message: format!("{error:#}"),
                    };
                    let status = owner.handle.status_beside().await;
                    return with_status(json(&answer), status);
                }
            }
        }
        request => (owner.handle.clone(), false, request),
    };
    #[cfg(not(feature = "subthreads"))]
    let (speaker, beside, request) = (owner.handle.clone(), false, call.request);
    let request = match request {
        Request::ChatStream {
            message_id,
            text,
            tools,
        } => {
            let pieces = speaker.chat_live_as(message_id, text, tools);
            return streamed(pieces, owner.handle.clone(), beside);
        }
        // An editor chat or decision streams its tool and editor calls
        // too, so a bridge behind a control plane works as on the socket
        // (ADR `the-assistant-in-an-editor`).
        #[cfg(feature = "acp")]
        request @ (Request::EditorChat { .. } | Request::EditorDecide { .. }) => {
            let pieces = speaker.editor_live(request);
            return streamed(pieces, owner.handle.clone(), beside);
        }
        // The op waits for this answer and holds the loop, so it never
        // goes through the loop.
        #[cfg(feature = "acp")]
        Request::EditorAnswer { call, answer } => {
            let answer = speaker.editor_answer(&call, answer);
            return with_status(json(&answer), owner.handle.side_status());
        }
        // The op holds the loop while it runs, so a stop never goes
        // through the loop.
        #[cfg(feature = "acp")]
        Request::EditorStop { message_id } => {
            let answer = speaker.editor_stop(&message_id);
            return with_status(json(&answer), owner.handle.side_status());
        }
        request => request,
    };
    // A request can book or end a timer, or decide a proposal, so the
    // answer says the next wake and the waiting counts.
    let Ok((answer, status)) = owner.handle.ask_with_status(request).await else {
        return stopping();
    };
    with_status(json(&answer), status)
}

/// The content type of a streamed owner call: one JSON value a line.
pub const NDJSON: &str = "application/x-ndjson";

/// The last line of a streamed owner call. It says what the headers of a
/// JSON answer say, because the headers of a stream go out before the
/// chat books a timer or leaves a call that waits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename = "status")]
pub struct StatusLine {
    /// As [`NEXT_WAKE_HEADER`].
    pub next_wake_ms: Option<i64>,
    /// As [`NEXT_WAKE_KIND_HEADER`]. An older zerg skips it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_wake_kind: Option<String>,
    /// As [`WAITING_HEADER`].
    pub waiting: Option<String>,
}

impl From<HookStatus> for StatusLine {
    fn from(status: HookStatus) -> Self {
        Self {
            next_wake_ms: status.next_wake_ms,
            next_wake_kind: status.next_wake_kind.map(str::to_owned),
            waiting: status.waiting.map(|waiting| waiting.header()),
        }
    }
}

/// One value as a line of a stream.
fn line(value: &impl Serialize) -> String {
    let mut text = serde_json::to_string(value).unwrap_or_else(|_| String::from("null"));
    text.push('\n');
    text
}

/// Streams the answer of a `chat_stream` owner call (ADR 0058), or of an
/// `editor_chat` or `editor_decide`.
///
/// The body has the lines of the socket protocol: a [`Piece`] line for
/// each piece, then the response line. A [`StatusLine`] ends it. The call
/// stays open until the answer, so the host stays awake. The message id
/// of the caller keeps the op idempotent, as with `chat`. With `beside`,
/// a side thread answers, and its status never waits for a long turn of
/// the main chat.
///
/// [`Piece`]: crate::protocol::Piece
fn streamed(
    pieces: tokio::sync::mpsc::Receiver<crate::daemon::live::Piece>,
    handle: Handle,
    beside: bool,
) -> Response {
    let lines = stream::unfold(Some((pieces, handle)), move |state| async move {
        let (mut pieces, handle) = state?;
        let text = match pieces.recv().await {
            Some(Piece::Answer(answer)) => {
                #[cfg(feature = "subthreads")]
                let status = if beside {
                    handle.status_beside().await
                } else {
                    handle.status().await.unwrap_or_default()
                };
                #[cfg(not(feature = "subthreads"))]
                let status = {
                    let _ = beside;
                    handle.status().await.unwrap_or_default()
                };
                let last = format!("{}{}", line(&answer), line(&StatusLine::from(status)));
                return Some((Ok::<_, Infallible>(last), None));
            }
            Some(piece) => wire_piece(piece).map_or_else(String::new, |piece| line(&piece)),
            // The chat task always sends the answer. With none, the daemon
            // stopped.
            None => {
                let stopped = Answer::Error {
                    message: String::from("the daemon is stopping"),
                };
                return Some((Ok(line(&stopped)), None));
            }
        };
        Some((Ok(text), Some((pieces, handle))))
    });
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, NDJSON)],
        Body::from_stream(lines),
    )
        .into_response()
}

/// How this host hands off its owner for a move (M5.9).
#[derive(Clone)]
pub struct Handoff {
    /// The marker that stops the next start, beside the host database.
    pub marker: std::path::PathBuf,
    /// Stops `lg serve`, as a signal does.
    pub stop: std::sync::Arc<dyn Fn() + Send + Sync>,
}

impl std::fmt::Debug for Handoff {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Handoff")
            .field("marker", &self.marker)
            .finish_non_exhaustive()
    }
}

/// The body of a handoff hook.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HandoffCall {
    /// An owner of this host. The whole host hands off.
    pub owner: String,
}

/// The body of a fleet wake hook.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FleetWakeCall {
    /// The owner whose assistant booked the wake.
    pub owner: String,
    /// The id of the wake on the control plane. A retry sends the same id.
    pub wake: String,
    /// The note of the wake. The assistant wrote it, maybe after it read a
    /// page, so it is untrusted text.
    pub untrusted_text: String,
    /// The failed check that the wake is about, when it is about one. The
    /// side thread that pushed the branch then takes the wake.
    #[serde(default)]
    pub check: Option<crate::daemon::FailedCheck>,
    /// The new review that the wake is about, when it is about one. It goes
    /// to the same side thread. A wake is about one of the two at most.
    #[serde(default)]
    pub review: Option<crate::daemon::NewReview>,
}

impl FleetWakeCall {
    /// What the wake says about a branch of the assistant.
    fn news(&self) -> Option<crate::daemon::BranchNews> {
        use crate::daemon::BranchNews;
        let review = || self.review.clone().map(BranchNews::Reviewed);
        self.check.clone().map(BranchNews::Failed).or_else(review)
    }
}

/// The longest wake id, in bytes.
const MAX_WAKE_ID: usize = 64;

/// Whether `id` is a plain wake id: 1 to 64 letters, digits, `-` or `_`.
fn is_wake_id(id: &str) -> bool {
    (1..=MAX_WAKE_ID).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Books a wake of the control plane as due now, ticks, and answers with
/// the next wake (M5.7). It answers after [`HOLD`] at the latest.
#[post("/hooks/wake")]
async fn fleet_wake(State(state): State<AppState>, headers: HeaderMap, call: Call) -> Response {
    let Some(web) = state.extension::<Web>() else {
        return super::starting(&state);
    };
    let Some(token) = web.owner_hook.as_ref() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !token.admits(&headers) {
        return (StatusCode::UNAUTHORIZED, "a hook needs its bearer token\n").into_response();
    }
    let body = match body_of(call).await {
        Ok(body) => body,
        Err(refused) => return *refused,
    };
    let call = match serde_json::from_slice::<FleetWakeCall>(&body) {
        Ok(call) if is_wake_id(&call.wake) => call,
        Ok(_) => {
            return (StatusCode::BAD_REQUEST, "not a wake id\n").into_response();
        }
        Err(error) => {
            return (
                StatusCode::BAD_REQUEST,
                format!("not a fleet wake: {error}\n"),
            )
                .into_response();
        }
    };
    let Some(owner) = web.owner(&call.owner) else {
        return (StatusCode::NOT_FOUND, "no such owner on this host\n").into_response();
    };
    let news = call.news();
    let asked = tokio::time::Instant::now();
    let booked = owner
        .handle
        .fleet_wake(call.wake, call.untrusted_text, news);
    match tokio::time::timeout(HOLD, booked).await {
        // The loop books the wake once its work ends, and a retry with the
        // same id books no second one. Until then the wake is not safe
        // here, so the control plane keeps it.
        Err(_) => (
            StatusCode::GATEWAY_TIMEOUT,
            "the agent is busy, and the wake is not booked yet\n",
        )
            .into_response(),
        Ok(Err(_)) => stopping(),
        Ok(Ok(Err(why))) => (StatusCode::UNPROCESSABLE_ENTITY, format!("{why}\n")).into_response(),
        Ok(Ok(Ok(()))) => {
            let left = HOLD.saturating_sub(asked.elapsed());
            tick_answer(&owner.handle.hold_tick(left).await, "woken\n")
        }
    }
}

/// Stops this host for a move: it marks the home, then stops `lg serve`,
/// which ships and releases (M5.9).
#[post("/hooks/handoff")]
async fn handoff(State(state): State<AppState>, headers: HeaderMap, call: Call) -> Response {
    let Some(web) = state.extension::<Web>() else {
        return super::starting(&state);
    };
    let (Some(token), Some(handoff)) = (web.owner_hook.as_ref(), web.handoff.as_ref()) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !token.admits(&headers) {
        return (StatusCode::UNAUTHORIZED, "a hook needs its bearer token\n").into_response();
    }
    let body = match body_of(call).await {
        Ok(body) => body,
        Err(refused) => return *refused,
    };
    let call = match serde_json::from_slice::<HandoffCall>(&body) {
        Ok(call) => call,
        Err(error) => {
            return (StatusCode::BAD_REQUEST, format!("not a handoff: {error}\n")).into_response();
        }
    };
    if web.owner(&call.owner).is_none() {
        return (StatusCode::NOT_FOUND, "no such owner on this host\n").into_response();
    }
    let at = jiff::Timestamp::now().to_string();
    if let Err(error) = std::fs::write(&handoff.marker, format!("handed off at {at}\n")) {
        tracing::error!(%error, "the handoff marker could not be written");
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            "the handoff marker could not be written\n",
        )
            .into_response();
    }
    tracing::warn!(owner = %call.owner, "this host hands off: it ships, releases its slots and stops");
    (handoff.stop)();
    (StatusCode::OK, "handing off\n").into_response()
}

/// The answer while the daemon stops.
fn stopping() -> Response {
    (StatusCode::SERVICE_UNAVAILABLE, "the daemon is stopping\n").into_response()
}

/// `response` with the next wake in [`NEXT_WAKE_HEADER`] and the waiting
/// counts in [`WAITING_HEADER`].
pub(super) fn with_status(mut response: Response, status: HookStatus) -> Response {
    if let Some(next) = status.next_wake_ms {
        response
            .headers_mut()
            .insert(NEXT_WAKE_HEADER, header::HeaderValue::from(next));
    }
    if let Some(kind) = status.next_wake_kind {
        response.headers_mut().insert(
            NEXT_WAKE_KIND_HEADER,
            header::HeaderValue::from_static(kind),
        );
    }
    if let Some(waiting) = status
        .waiting
        .and_then(|waiting| header::HeaderValue::from_str(&waiting.header()).ok())
    {
        response.headers_mut().insert(WAITING_HEADER, waiting);
    }
    response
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

/// Ticks the daemon, and answers once its runs block or [`HOLD`] ends.
#[post("/hooks/tick")]
async fn tick(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let Some(web) = state.extension::<Web>() else {
        return super::starting(&state);
    };
    let Some(token) = web.hooks.as_ref() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !token.admits(&headers) {
        return (StatusCode::UNAUTHORIZED, "a hook needs its bearer token\n").into_response();
    }
    tick_answer(&web.owner.handle.hold_tick(HOLD).await, "ticked\n")
}

/// The answer of a hook that ticked. `done` is its text when the tick
/// worked.
///
/// A tick that still runs answers 200 too, because an older zerg takes
/// only that status as an answer. Its next wake is now, so zerg asks again
/// and joins the same tick. After [`LONGEST_TICK`] it is a failure, so an
/// agent whose loop hangs still fails its wake check.
fn tick_answer(held: &anyhow::Result<Held>, done: &'static str) -> Response {
    let (code, text, status) = match *held {
        Err(_) => return stopping(),
        Ok(Held::NotQueued) => {
            return (
                StatusCode::GATEWAY_TIMEOUT,
                "the agent is busy, and its job queue is full\n",
            )
                .into_response();
        }
        Ok(Held::Done(ticked)) if ticked.worked => (StatusCode::OK, done, ticked.status),
        Ok(Held::Done(ticked)) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            "the tick failed\n",
            ticked.status,
        ),
        Ok(Held::Working { age, status }) if age < LONGEST_TICK => {
            (StatusCode::OK, "still working\n", status)
        }
        Ok(Held::Working { age, status }) => {
            tracing::warn!(minutes = age.as_secs() / 60, "a tick runs for too long");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "the tick runs for too long\n",
                status,
            )
        }
    };
    with_status((code, text).into_response(), status)
}

#[cfg(test)]
mod tests {
    use littleguy_stores::waiting::Waiting;

    use super::*;

    fn working(age: Duration) -> Response {
        let status = HookStatus {
            next_wake_ms: Some(7),
            ..HookStatus::default()
        };
        tick_answer(&Ok(Held::Working { age, status }), "ticked\n")
    }

    #[test]
    fn a_tick_that_still_runs_is_an_answer_until_it_runs_too_long() {
        let answer = working(HOLD);
        assert_eq!(answer.status(), StatusCode::OK);
        assert_eq!(answer.headers()[NEXT_WAKE_HEADER], "7");
        let answer = working(LONGEST_TICK);
        assert_eq!(answer.status(), StatusCode::INTERNAL_SERVER_ERROR);
        // A tick that never reached the loop is not work.
        let answer = tick_answer(&Ok(Held::NotQueued), "ticked\n");
        assert_eq!(answer.status(), StatusCode::GATEWAY_TIMEOUT);
        // zerg and the links to a Sprite end a call at 300 seconds.
        assert!(HOLD < Duration::from_secs(300));
    }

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
    fn a_wake_id_is_plain_and_short() {
        for good in ["7", "w-1_a", &"a".repeat(MAX_WAKE_ID)] {
            assert!(is_wake_id(good), "{good}");
        }
        for bad in ["", "a b", "a/b", "a.b", &"a".repeat(MAX_WAKE_ID + 1)] {
            assert!(!is_wake_id(bad), "{bad}");
        }
    }

    #[test]
    fn the_next_wake_rides_in_its_header() {
        let plain = with_status(StatusCode::OK.into_response(), HookStatus::default());
        assert!(plain.headers().get(NEXT_WAKE_HEADER).is_none());
        assert!(plain.headers().get(WAITING_HEADER).is_none());
        let status = HookStatus {
            next_wake_ms: Some(1_700_000_000_000),
            next_wake_kind: None,
            waiting: None,
        };
        let next = with_status(StatusCode::OK.into_response(), status);
        assert_eq!(next.headers()[NEXT_WAKE_HEADER], "1700000000000");
        assert!(next.headers().get(NEXT_WAKE_KIND_HEADER).is_none());
    }

    #[test]
    fn the_kind_of_the_next_wake_rides_in_its_header() {
        let status = HookStatus {
            next_wake_ms: Some(7),
            next_wake_kind: Some("heartbeat"),
            waiting: None,
        };
        let next = with_status(StatusCode::OK.into_response(), status);
        assert_eq!(next.headers()[NEXT_WAKE_KIND_HEADER], "heartbeat");
        let line: serde_json::Value =
            serde_json::from_str(&line(&StatusLine::from(status))).unwrap();
        assert_eq!(line["next_wake_kind"], "heartbeat");
    }

    #[test]
    fn the_waiting_counts_ride_in_their_header() {
        let status = HookStatus {
            next_wake_ms: Some(20),
            next_wake_kind: None,
            waiting: Some(Waiting {
                approvals: 1,
                goals: 3,
                skills: 3,
                ..Waiting::default()
            }),
        };
        let answer = with_status(StatusCode::OK.into_response(), status);
        assert_eq!(answer.headers()[NEXT_WAKE_HEADER], "20");
        assert_eq!(
            answer.headers()[WAITING_HEADER],
            "approvals=1;goals=3;skills=3;scripts=0;patches=0;prompts=0;memory=0;metaskill=0"
        );
    }

    #[test]
    fn the_status_line_says_what_the_headers_say() {
        let status = HookStatus {
            next_wake_ms: Some(42),
            next_wake_kind: None,
            waiting: None,
        };
        let line: serde_json::Value =
            serde_json::from_str(&line(&StatusLine::from(status))).unwrap();
        assert_eq!(
            line,
            serde_json::json!({"kind": "status", "next_wake_ms": 42, "waiting": null})
        );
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
