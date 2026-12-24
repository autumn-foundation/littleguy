//! The Lately page of the owner (ADR `the-owner-looks-back`).
//!
//! `/lately` shows what the assistant did on its own in a window, from the
//! tick log: one tally for each kind of tick, how many ended with no model
//! call, and the newest ticks with their outcomes. It is the record beside
//! the forecast of the Ahead page. The page asks the daemon with an owner
//! request, as each page does, and changes nothing.

use autumn_web::AppState;
use autumn_web::prelude::*;
use autumn_web::reexports::axum::response::{IntoResponse, Response};
use autumn_web::security::CsrfToken;
use autumn_web::session::Session;
use littleguy_core::lately::{DEFAULT_HOURS, MAX_HOURS, Tally, Tick, ago};
use littleguy_core::plural::counted;
use serde::Deserialize;

use super::{Answer, Request, ask, bar, note, page, signed, unread, when, window};

/// The windows that the page offers, in hours.
const WINDOWS: [u32; 4] = [6, DEFAULT_HOURS, 48, MAX_HOURS];

/// The query of the page.
#[derive(Debug, Deserialize)]
pub(super) struct Window {
    /// The window in hours.
    #[serde(default, deserialize_with = "window::or_default")]
    hours: Option<u32>,
}

/// What the assistant did on its own lately.
#[get("/lately")]
pub(super) async fn lately_page(
    State(state): State<AppState>,
    session: Session,
    csrf: CsrfToken,
    Query(window): Query<Window>,
) -> Response {
    let web = match signed(&state, &session, false).await {
        Ok(web) => web,
        Err(refused) => return *refused,
    };
    let answer = ask(
        &web,
        Request::Lately {
            hours: window.hours,
        },
    )
    .await;
    let count = unread::count(&web).await;
    let body = html! {
        (bar(csrf.token(), "/lately", count))
        @if let Answer::Lately { now_ms, hours, partial, tallies, ticks } = &answer {
            (lately_body(*now_ms, *hours, *partial, tallies, ticks))
        } @else {
            main { (note(&answer)) }
        }
    };
    page(&unread::titled("Lately", count), Some(csrf.token()), &body).into_response()
}

/// The body of the Lately page.
fn lately_body(
    now_ms: i64,
    hours: u32,
    partial: bool,
    tallies: &[Tally],
    ticks: &[Tick],
) -> Markup {
    html! {
        main #lately {
            div.page-head {
                div {
                    h1 { "Lately" }
                    p {
                        "What littleguy did on its own in the last " (counted(hours.into(), "hour")) ", "
                        "the newest first. A tick with no model call cost nothing."
                    }
                }
                nav aria-label="Window" {
                    @for window in WINDOWS {
                        a href={ "/lately?hours=" (window) }
                            aria-current=[(window == hours).then_some("page")] { (window) " h" }
                        " "
                    }
                }
            }
            @if cfg!(feature = "ahead") {
                p.muted { a href="/ahead" { "What wakes littleguy next" } }
            }
            @if tallies.is_empty() {
                p.empty { "Nothing ran on its own in this window." }
            } @else {
                ul #tallies {
                    @for tally in tallies {
                        li data-kind=(tally.kind) {
                            strong { (tally.kind) } ": " (tally.ran) " ran, "
                            (tally.spent()) " with a model call, "
                            (tally.quiet) " with none, the longest "
                            (tally.longest_minutes) " min."
                        }
                    }
                }
                @if partial {
                    p.muted #partial {
                        "The tick log keeps its newest rows only, so older ticks of "
                        "this window are gone."
                    }
                }
                div.table-wrap {
                    table {
                        thead { tr {
                            th { "Ended" } th { "Ago" } th { "Kind" } th { "Took" } th { "Outcome" }
                        } }
                        tbody {
                            @for tick in ticks {
                                tr data-kind=(tick.kind) data-quiet=[tick.quiet().then_some("true")] {
                                    td { (when(tick.seen_ms)) }
                                    td { (ago(tick.seen_ms, now_ms)) }
                                    td { (tick.kind) }
                                    td { (tick.minutes()) " min" }
                                    td { (tick.outcome) }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_body_shows_each_tally_and_marks_each_quiet_tick() {
        let now = 1_794_204_000_000;
        let tallies = [Tally {
            kind: String::from("heartbeat"),
            ran: 2,
            quiet: 1,
            longest_minutes: 3,
        }];
        let tick = |outcome: &str| Tick {
            kind: String::from("heartbeat"),
            due_ms: now - 600_000,
            seen_ms: now - 420_000,
            outcome: String::from(outcome),
        };
        let ticks = [tick("ran"), tick("skipped by the precheck; no model call")];
        let html = lately_body(now, 24, true, &tallies, &ticks).into_string();
        assert!(html.contains("2 ran, 1 with a model call, 1 with none, the longest 3 min"));
        assert_eq!(html.matches("<tr data-kind=\"heartbeat\"").count(), 2);
        assert_eq!(html.matches("data-quiet=\"true\"").count(), 1);
        assert!(html.contains("id=\"partial\""));
        assert!(html.contains("7 min ago"));
        assert!(
            html.contains("aria-current=\"page\" href=\"/lately?hours=24\"")
                || html.contains("href=\"/lately?hours=24\" aria-current=\"page\"")
        );
    }

    #[test]
    fn an_empty_window_says_so() {
        let html = lately_body(0, 6, false, &[], &[]).into_string();
        assert!(html.contains("Nothing ran on its own in this window."));
        assert!(!html.contains("<table"));
    }
}
