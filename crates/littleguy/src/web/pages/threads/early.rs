//! Why the last turn of a thread stopped early, on its page (ADR
//! `a-side-thread-goes-on-after-an-early-stop`).
//!
//! It stands under the turns, because no turn says it. The list beside the
//! chat asks every ten seconds, and brings it to an open page.

use autumn_web::AppState;
use autumn_web::prelude::*;
use autumn_web::reexports::axum::response::Response;
use autumn_web::session::Session;
use littleguy_core::SubthreadId;

use super::unanswered::press;
use super::{Request, SubthreadEntry, SubthreadPhase, path};

/// Why the last turn of `entry` stopped early, with a button when the same
/// work can go on. With `oob`, it replaces the one of the page from an htmx
/// answer. The element is there with no stop too, so the first one has a
/// place.
pub fn block(entry: &SubthreadEntry, oob: bool) -> Markup {
    let archived = entry.phase == SubthreadPhase::Archived;
    html! {
        div #early-stop aria-live="polite" hx-swap-oob=[oob.then_some("true")] {
            @if let Some(stop) = &entry.early_stop {
                div.msg.lg.approval {
                    div.body {
                        p { strong { "The last turn stopped early." } }
                        p { (stop.reason) "." }
                        @if archived {
                            p.muted { "Restore the thread to go on." }
                        } @else if stop.goes_on {
                            div.actions {
                                // The id keeps the focus when the list swaps the block.
                                button.approve #go-on hx-post={ (path(entry.id)) "/go-on" }
                                    hx-target="#early-stop" hx-swap="beforeend" { "Go on" }
                            }
                        } @else {
                            p.muted { "Write below what it should do in another way." }
                        }
                    }
                }
            }
        }
    }
}

/// Lets the thread `id` go on with the work that stopped early.
#[post("/threads/{id}/go-on")]
pub async fn go_on(
    State(state): State<AppState>,
    session: Session,
    Path(id): Path<SubthreadId>,
) -> Response {
    let request = Request::SubthreadGoOn { thread: Some(id) };
    press(&state, &session, id, request).await
}
