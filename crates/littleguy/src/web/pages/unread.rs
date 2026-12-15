//! The unread marker of the chat: news that littleguy sends on its own.
//!
//! Each page shows a badge on **Chat** with the count of news turns after
//! the seen mark, and the tab title gets a `(n)` prefix. A page that is not
//! the chat polls the badge. The chat marks the thread seen when it renders
//! it. While it is open, it polls for news and appends each new turn.
//!
//! The chat page carries its own mark: the turns that it shows, and the
//! newest kept news row that it read. So a poll appends each turn once, and
//! two tabs each get the news. The owner's mark moves only while the tab is
//! visible and has the focus. A hidden tab keeps the badge and the title
//! until the owner looks.
//!
//! News that left the window before the owner looked waits in the kept
//! news (ADR `news-outlives-the-window`). The chat shows it at the end of
//! the thread, labelled "littleguy, on its own, earlier".

use autumn_web::AppState;
use autumn_web::prelude::*;
use autumn_web::reexports::axum::http::StatusCode;
use autumn_web::reexports::axum::response::{IntoResponse, Response};
use autumn_web::session::Session;
use serde::Deserialize;

use super::{Answer, Owner, Request, Speaker, Turn, ask, earlier_turn, note, signed, turn};
use crate::protocol::{KeptNews, SeenMark};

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

/// The badge on **Chat**. It is empty and hidden at 0. A screen reader
/// reads "3 new", not the bare digit. With `poll`, it asks for the count
/// again every minute. With `oob`, it replaces the badge of the page from
/// an htmx answer.
pub(super) fn badge(count: u64, poll: bool, oob: bool) -> Markup {
    html! {
        span #unread .badge data-count=(count)
            hx-get=[poll.then_some("/chat/unread")]
            hx-trigger=[poll.then_some(EVERY)]
            hx-swap=[poll.then_some("outerHTML")]
            hx-swap-oob=[oob.then_some("true")] {
            @if count > 0 {
                span aria-hidden="true" { (count) }
                span.visually-hidden { (count) " new" }
            }
        }
    }
}

/// Keeps `mark` as the point that the owner saw last, and drops the kept
/// news up to the row `shown`. Returns whether the daemon kept it.
pub(super) async fn see(web: &Owner, mark: &SeenMark, shown: u64) -> bool {
    let mark = mark.clone();
    matches!(
        ask(web, Request::MarkSeen { mark, shown }).await,
        Answer::Seen
    )
}

/// The element that polls the news of the chat page that shows `mark`,
/// and that read the kept news up to the row `kept`. `fresh` is the count
/// of turns that this poll appended, for the chat script. With `oob`, it
/// replaces the poller of the page from an htmx answer.
///
/// A new poll replaces one in flight. So the poll when the tab shows again
/// is never lost behind a poll of the hidden tab.
pub(super) fn poller(mark: &SeenMark, kept: u64, fresh: usize, oob: bool) -> Markup {
    // Each value is a string, so a print keeps all of its 64 bits in JS.
    let tail: Vec<String> = mark.tail.iter().map(u64::to_string).collect();
    let vals = serde_json::json!({
        "turns": mark.turns.to_string(),
        "tail": tail.join(","),
        "kept": kept.to_string(),
    })
    .to_string();
    html! {
        div #news hidden hx-get="/chat/news" hx-trigger={ (EVERY) ", lg-visible" }
            hx-swap="outerHTML" hx-sync="this:replace" hx-vals=(vals) data-fresh=(fresh)
            hx-swap-oob=[oob.then_some("true")] {}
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
    /// The prints of the last turns that the page shows, oldest first, in
    /// decimal, with commas between them.
    tail: String,
    /// The id of the newest kept news row that the page read. A page from
    /// before the kept news sends none.
    #[serde(default)]
    kept: u64,
    /// 1 when the tab is hidden.
    hidden: u8,
}

impl Since {
    /// The mark of the page, or `None` for a tail that is not a short list
    /// of numbers.
    fn mark(&self) -> Option<SeenMark> {
        let tail = if self.tail.is_empty() {
            Vec::new()
        } else {
            self.tail
                .split(',')
                .map(str::parse)
                .collect::<Result<Vec<u64>, _>>()
                .ok()?
        };
        (tail.len() <= littleguy_core::unread::TAIL).then_some(SeenMark {
            turns: self.turns,
            tail,
        })
    }
}

/// The news after the mark of the chat page: the poller with the new mark,
/// each new turn for the end of the thread, and the badge.
///
/// A turn of a person or an answer to one shows on the page already, or
/// belongs to another channel. So the poll appends only the turns that the
/// assistant sent on its own: first the kept news that left the window
/// since the page read the kept news, then the news in the window.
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
    let Some(shown) = since.mark() else {
        return (StatusCode::BAD_REQUEST, "a bad tail").into_response();
    };
    let (turns, earlier, kept) = match ask(&web, Request::Thread).await {
        Answer::Thread {
            turns,
            earlier,
            kept,
        } => (turns, earlier, kept),
        // The old poller stays, and polls again.
        other => return (StatusCode::SERVICE_UNAVAILABLE, note(&other)).into_response(),
    };
    // A row that the page read before stays out. The page showed it.
    let earlier: Vec<&KeptNews> = earlier.iter().filter(|row| row.id > since.kept).collect();
    let from = crate::unread::resume(&turns, Some(&shown));
    let fresh: Vec<&Turn> = turns
        .iter()
        .skip(from)
        .filter(|each| each.from == Speaker::Unprompted)
        .collect();
    let mark = crate::unread::mark_of(&turns);
    let read = kept.max(since.kept);
    let count = if since.hidden == 0 && see(&web, &mark, read).await {
        0
    } else {
        count(&web).await
    };
    html! {
        (poller(&mark, read, earlier.len() + fresh.len(), false))
        @if !earlier.is_empty() || !fresh.is_empty() {
            div.news hx-swap-oob="beforeend:#thread" {
                @for row in &earlier { (earlier_turn(&row.text)) }
                @for each in &fresh { (turn(each)) }
            }
        }
        (badge(count, false, true))
    }
    .into_response()
}
