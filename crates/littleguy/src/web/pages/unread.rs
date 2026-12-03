//! The unread marker of the chat: news that littleguy sends on its own.
//!
//! Each page shows a badge on **Chat** with the count of news turns after
//! the seen mark, and the tab title gets a `(n)` prefix. A page that is not
//! the chat polls the badge. The chat marks the thread seen when it renders
//! it. While it is open, it polls for news and appends each new turn.
//!
//! The chat page carries its own mark: the turns that it shows. So a poll
//! appends each turn once, and two tabs each get the news. The owner's mark
//! moves only while the tab is visible. A hidden tab keeps the badge and
//! the title until the owner looks.

use autumn_web::AppState;
use autumn_web::prelude::*;
use autumn_web::reexports::axum::http::StatusCode;
use autumn_web::reexports::axum::response::{IntoResponse, Response};
use autumn_web::session::Session;
use serde::Deserialize;

use super::{Answer, Owner, Request, Speaker, Turn, ask, note, signed, turn};
use crate::protocol::SeenMark;

/// The time between two polls of the badge and of the news.
const EVERY: &str = "every 60s";

/// The count of news turns that the owner has not seen. A failure counts
/// none, so a page never shows a badge that it cannot back.
pub(super) async fn count(web: &Owner) -> u64 {
    match ask(web, Request::Unread).await {
        Answer::Unread { count } => count,
        _ => 0,
    }
}

/// The page title `title` with the count in front, when there is news.
pub(super) fn titled(title: &str, count: u64) -> String {
    if count > 0 {
        format!("({count}) {title}")
    } else {
        title.to_owned()
    }
}

/// The badge on **Chat**. It is empty and hidden at 0. With `poll`, it asks
/// for the count again every minute. With `oob`, it replaces the badge of
/// the page from an htmx answer.
pub(super) fn badge(count: u64, poll: bool, oob: bool) -> Markup {
    let label = format!("{count} new from littleguy");
    html! {
        span #unread .badge data-count=(count) aria-label=(label)
            hx-get=[poll.then_some("/chat/unread")]
            hx-trigger=[poll.then_some(EVERY)]
            hx-swap=[poll.then_some("outerHTML")]
            hx-swap-oob=[oob.then_some("true")] {
            @if count > 0 { (count) }
        }
    }
}

/// Keeps `mark` as the point that the owner saw last. Returns whether the
/// daemon kept it.
pub(super) async fn see(web: &Owner, mark: SeenMark) -> bool {
    matches!(ask(web, Request::MarkSeen { mark }).await, Answer::Seen)
}

/// The element that polls the news of the chat page that shows `mark`.
/// `fresh` is the count of turns that this poll appended, for the chat
/// script.
pub(super) fn poller(mark: SeenMark, fresh: usize) -> Markup {
    // Each value is a string, so a print keeps all of its 64 bits in JS.
    let vals = serde_json::json!({
        "turns": mark.turns.to_string(),
        "last": mark.last.to_string(),
    })
    .to_string();
    html! {
        div #news hidden hx-get="/chat/news" hx-trigger={ (EVERY) ", lg-visible" }
            hx-swap="outerHTML" hx-vals=(vals) data-fresh=(fresh) {}
    }
}

/// The badge alone, for a page that is not the chat.
#[get("/chat/unread")]
pub(super) async fn unread(State(state): State<AppState>, session: Session) -> Response {
    let web = match signed(&state, &session, true).await {
        Ok(web) => web,
        Err(refused) => return *refused,
    };
    badge(count(&web).await, true, false).into_response()
}

/// The mark of the chat page that polls, and whether its tab is hidden.
#[derive(Debug, Deserialize)]
pub(super) struct Since {
    /// The count of turns that the page shows.
    turns: u64,
    /// The print of the last turn that the page shows.
    last: u64,
    /// 1 when the tab is hidden.
    hidden: u8,
}

/// The news after the mark of the chat page: the poller with the new mark,
/// each new turn for the end of the thread, and the badge.
///
/// A turn of a person or an answer to one shows on the page already, or
/// belongs to another channel. So the poll appends only the turns that the
/// assistant sent on its own.
#[get("/chat/news")]
pub(super) async fn news(
    State(state): State<AppState>,
    session: Session,
    Query(since): Query<Since>,
) -> Response {
    let web = match signed(&state, &session, true).await {
        Ok(web) => web,
        Err(refused) => return *refused,
    };
    let turns = match ask(&web, Request::History).await {
        Answer::History { turns } => turns,
        // The old poller stays, and polls again.
        other => return (StatusCode::SERVICE_UNAVAILABLE, note(&other)).into_response(),
    };
    let shown = SeenMark {
        turns: since.turns,
        last: since.last,
    };
    let from = crate::unread::resume(&turns, Some(shown));
    let fresh: Vec<&Turn> = turns
        .iter()
        .skip(from)
        .filter(|each| each.from == Speaker::Unprompted)
        .collect();
    let mark = crate::unread::mark_of(&turns);
    let count = if since.hidden == 0 && see(&web, mark).await {
        0
    } else {
        count(&web).await
    };
    html! {
        (poller(mark, fresh.len()))
        @if !fresh.is_empty() {
            div.news hx-swap-oob="beforeend:#thread" {
                @for each in &fresh { (turn(each)) }
            }
        }
        (badge(count, false, true))
    }
    .into_response()
}
