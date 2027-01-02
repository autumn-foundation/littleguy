//! The messages of a thread that got no answer, on its page (ADR
//! `a-side-thread-keeps-an-unanswered-message`).
//!
//! They stand under the turns, because no turn holds them. The list beside
//! the chat asks every ten seconds, and brings a new one to an open page.

use std::time::Duration;

use autumn_web::AppState;
use autumn_web::prelude::*;
use autumn_web::reexports::axum::response::{IntoResponse, Response};
use autumn_web::session::Session;
use littleguy_core::{SubthreadId, ThreadMessageId};

use super::super::when;
use super::{Answer, Owner, Request, SubthreadEntry, SubthreadPhase, ask, note, one, path, signed};
use crate::protocol::UnansweredMessage;

/// How often the answer to a press looks whether the turn started.
const LOOK: Duration = Duration::from_millis(50);

/// How many times it looks. After that the page opens all the same.
const LOOKS: u32 = 60;

/// The messages of the thread of `entry` that got no answer. With `oob`, they
/// replace the ones of the page from an htmx answer. The element is there
/// with no message too, so the first one has a place.
pub async fn block(web: &Owner, entry: &SubthreadEntry, oob: bool) -> Markup {
    let messages = if entry.unanswered == 0 {
        Vec::new()
    } else {
        let request = Request::SubthreadUnanswered { thread: entry.id };
        match ask(web, request).await {
            Answer::SubthreadUnanswered { entries } => entries,
            _ => Vec::new(),
        }
    };
    let archived = entry.phase == SubthreadPhase::Archived;
    html! {
        div #unanswered aria-live="polite" hx-swap-oob=[oob.then_some("true")] {
            @for message in &messages { (card(entry.id, message, archived)) }
        }
    }
}

/// One message with no answer, and its buttons. An archived thread takes no
/// message, so it offers no new send.
fn card(thread: SubthreadId, message: &UnansweredMessage, archived: bool) -> Markup {
    let number = message.id.get();
    let base = format!("{}/unanswered/{number}", path(thread));
    html! {
        div.msg.lg.approval {
            div.body {
                p {
                    strong { "This message got no answer." } " "
                    span.muted { (when(message.at_ms)) }
                }
                pre { (message.text) }
                p.error { (message.error) }
                div.actions {
                    // The ids keep the focus when the list swaps the block.
                    @if !archived {
                        button.approve id=(format!("resend-{number}")) hx-post={ (base) "/resend" }
                            hx-target="#unanswered" hx-swap="beforeend" { "Send again" }
                    }
                    button id=(format!("dismiss-{number}")) hx-post={ (base) "/dismiss" }
                        hx-target="#unanswered" hx-swap="beforeend" { "Dismiss" }
                }
            }
        }
    }
}

/// Sends the message `message` of the thread `id` again.
#[post("/threads/{id}/unanswered/{message}/resend")]
pub async fn resend(
    State(state): State<AppState>,
    session: Session,
    Path((id, message)): Path<(SubthreadId, ThreadMessageId)>,
) -> Response {
    let request = Request::SubthreadResend {
        thread: Some(id),
        message: Some(message),
    };
    press(&state, &session, id, request).await
}

/// Lets the message `message` of the thread `id` go.
#[post("/threads/{id}/unanswered/{message}/dismiss")]
pub async fn dismiss(
    State(state): State<AppState>,
    session: Session,
    Path((id, message)): Path<(SubthreadId, ThreadMessageId)>,
) -> Response {
    let request = Request::SubthreadDismiss {
        thread: id,
        message: Some(message),
    };
    press(&state, &session, id, request).await
}

/// Sends `request`, and opens the page of the thread `id` again. A refusal
/// shows under the messages.
pub(super) async fn press(
    state: &AppState,
    session: &Session,
    id: SubthreadId,
    request: Request,
) -> Response {
    let web = match signed(state, session, true).await {
        Ok(web) => web,
        Err(refused) => return *refused,
    };
    match ask(&web, request).await {
        Answer::SubthreadsResent { .. } | Answer::SubthreadsGoOn { .. } => {
            started(&web, id).await;
            ([("HX-Redirect", path(id))], "").into_response()
        }
        Answer::Subthread { .. } => ([("HX-Redirect", path(id))], "").into_response(),
        refused => note(&refused).into_response(),
    }
}

/// Waits until the thread `id` takes the message that waits. A page that
/// opens in the turn then shows its end. The wait has a bound: a thread that
/// waits for a decision takes no message yet.
async fn started(web: &Owner, id: SubthreadId) {
    for _ in 0..LOOKS {
        let queued = one(web, id)
            .await
            .is_some_and(|entry| entry.phase == SubthreadPhase::Idle && entry.queued > 0);
        if !queued {
            return;
        }
        tokio::time::sleep(LOOK).await;
    }
}
