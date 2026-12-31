//! The Shelf page of the owner (ADR
//! `the-owner-sees-which-skills-earn-their-place`).
//!
//! `/shelf` sets each kept skill beside the message ops and ticks that loaded it in
//! a window, from the gate log. The idle skills come first, with what they
//! add to each system prompt. Each name links to its skill on the Skills
//! tab, where the owner can retire it. The page asks the daemon with an
//! owner request, as each page does, and changes nothing.

use autumn_web::AppState;
use autumn_web::prelude::*;
use autumn_web::reexports::axum::response::{IntoResponse, Response};
use autumn_web::security::CsrfToken;
use autumn_web::session::Session;
use littleguy_core::lately::ago;
use littleguy_core::plural::counted;
use littleguy_core::shelf::{DEFAULT_DAYS, MAX_DAYS, Shelf, advice};
use serde::Deserialize;

use super::{Answer, Request, ask, bar, note, page, signed, skill_url, unread, window};

/// The windows that the page offers, in days.
const WINDOWS: [u32; 4] = [7, DEFAULT_DAYS, 60, MAX_DAYS];

/// The query of the page.
#[derive(Debug, Deserialize)]
pub(super) struct Window {
    /// The window in days.
    #[serde(default, deserialize_with = "window::or_default")]
    days: Option<u32>,
}

/// Which kept skills the ops of a window loaded.
#[get("/shelf")]
pub(super) async fn shelf_page(
    State(state): State<AppState>,
    session: Session,
    csrf: CsrfToken,
    Query(window): Query<Window>,
) -> Response {
    let web = match signed(&state, &session, false).await {
        Ok(web) => web,
        Err(refused) => return *refused,
    };
    let answer = ask(&web, Request::Shelf { days: window.days }).await;
    let count = unread::count(&web).await;
    let body = html! {
        (bar(csrf.token(), "/shelf", count))
        @if let Answer::Shelf { now_ms, days, partial, catalog, shelf } = &answer {
            (shelf_body(*now_ms, *days, *partial, *catalog, shelf))
        } @else {
            main #shelf { h1 { "Shelf" } (note(&answer)) }
        }
    };
    page(&unread::titled("Shelf", count), Some(csrf.token()), &body).into_response()
}

/// The body of the Shelf page.
fn shelf_body(now_ms: i64, days: u32, partial: bool, catalog: bool, shelf: &Shelf) -> Markup {
    html! {
        main #shelf {
            div.page-head {
                div {
                    h1 { "Shelf" }
                    p {
                        "Each kept skill beside the conversations of the last "
                        (counted(days.into(), "day")) " that read it. An idle skill sat on the shelf the whole time."
                    }
                }
                nav aria-label="Window" {
                    @for window in WINDOWS {
                        a href={ "/shelf?days=" (window) }
                            aria-current=[(window == days).then_some("page")] { (window) " d" }
                        " "
                    }
                }
            }
            @if shelf.rows.is_empty() {
                p.empty { "No kept skill yet." }
            } @else {
                @if let Some(advice) = advice(shelf, catalog) {
                    p #advice { (advice) }
                }
                @if partial {
                    p.muted #partial {
                        "The gate log keeps its newest rows only, so older loads of this "
                        "window are gone."
                    }
                }
                div.table-wrap {
                    table {
                        thead { tr {
                            th { "Skill" } th { "Standing" } th { "Loaded" } th { "Named" }
                            th { "Last load" } th { "In the prompt" }
                        } }
                        tbody {
                            @for row in &shelf.rows {
                                tr data-standing=(row.standing.word()) {
                                    td { a href=(skill_url(&row.name)) { (row.name) } }
                                    td { (row.standing.word()) }
                                    td { (row.loaded) }
                                    td { (row.named) }
                                    td {
                                        @if let Some(last) = row.last_ms { (ago(last, now_ms)) }
                                        @else { "never" }
                                    }
                                    td {
                                        @if row.listed { (row.listing_chars) " chars" }
                                        @else { "no" }
                                    }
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
    use littleguy_core::shelf::{DAY_MS, Kept, Loads, since_ms, tally};

    use super::*;

    #[test]
    fn the_body_puts_the_idle_skill_first_with_the_advice() {
        let now = 1_797_336_000_000;
        let kept = |name: &str, listed: bool| Kept {
            name: name.to_owned(),
            changed_ms: Some(now - 60 * DAY_MS),
            listed,
            listing_chars: 40,
        };
        let shelf = tally(
            &[kept("read a page", false), kept("weekly-review", true)],
            &[Loads {
                name: String::from("read a page"),
                loaded: 4,
                named: 1,
                last_ms: Some(now - 3 * DAY_MS),
            }],
            since_ms(now, 28),
            now,
        );
        let html = shelf_body(now, 28, true, true, &shelf).into_string();
        assert_eq!(html.matches("<tr data-standing=").count(), 2);
        let idle = html.find("data-standing=\"idle\"").unwrap();
        let used = html.find("data-standing=\"used\"").unwrap();
        assert!(idle < used, "the idle skill comes first");
        assert!(html.contains("id=\"advice\""));
        assert!(html.contains("about 40 characters"));
        assert!(html.contains("id=\"partial\""));
        assert!(html.contains("3 d ago"));
        assert!(html.contains("never"));
        assert!(html.contains("href=\"/workspace?tab=skills&amp;name=read+a+page\""));
        assert!(
            html.contains("aria-current=\"page\" href=\"/shelf?days=28\"")
                || html.contains("href=\"/shelf?days=28\" aria-current=\"page\"")
        );
    }

    #[test]
    fn an_empty_shelf_says_so() {
        let html = shelf_body(0, 7, false, true, &Shelf::default()).into_string();
        assert!(html.contains("No kept skill yet."));
        assert!(!html.contains("<table"));
        assert!(!html.contains("id=\"advice\""));
    }
}
