//! The Sources page of the owner (ADR
//! `the-owner-sees-what-the-assistant-reads`).
//!
//! `/sources` lists each host that `web_fetch` read in a window, from the
//! fetch log, the most pages first, with the pages that came back thin.
//! The verdict on top says whether a browser would help, by the 5% of ADR
//! 0063. A host is outside text, so the page shows it escaped and links
//! nowhere. The page asks the daemon with an owner request, as each page
//! does, and changes nothing.

use autumn_web::AppState;
use autumn_web::prelude::*;
use autumn_web::reexports::axum::response::{IntoResponse, Response};
use autumn_web::security::CsrfToken;
use autumn_web::session::Session;
use littleguy_core::lately::ago;
use littleguy_core::plural::counted;
use littleguy_core::sources::{DEFAULT_DAYS, MAX_DAYS, Sources, advice, percent};
use serde::Deserialize;

use super::{Answer, Request, ask, bar, note, page, signed, unread, window};

/// The windows that the page offers, in days.
const WINDOWS: [u32; 4] = [7, DEFAULT_DAYS, 30, MAX_DAYS];

/// The query of the page.
#[derive(Debug, Deserialize)]
pub(super) struct Window {
    /// The window in days.
    #[serde(default, deserialize_with = "window::or_default")]
    days: Option<u32>,
}

/// The hosts that `web_fetch` read in a window.
#[get("/sources")]
pub(super) async fn sources_page(
    State(state): State<AppState>,
    session: Session,
    csrf: CsrfToken,
    Query(window): Query<Window>,
) -> Response {
    let web = match signed(&state, &session, false).await {
        Ok(web) => web,
        Err(refused) => return *refused,
    };
    let answer = ask(&web, Request::Sources { days: window.days }).await;
    let count = unread::count(&web).await;
    let body = html! {
        (bar(csrf.token(), "/sources", count))
        @if let Answer::Sources { now_ms, days, partial, sources } = &answer {
            (sources_body(*now_ms, *days, *partial, sources))
        } @else {
            main #sources { h1 { "Sources" } (note(&answer)) }
        }
    };
    page(&unread::titled("Sources", count), Some(csrf.token()), &body).into_response()
}

/// The body of the Sources page.
fn sources_body(now_ms: i64, days: u32, partial: bool, sources: &Sources) -> Markup {
    html! {
        main #sources {
            div.page-head {
                div {
                    h1 { "Sources" }
                    p {
                        "Each host that web_fetch read in the last "
                        (counted(days.into(), "day")) ". A thin page came back with almost no text, \
                         most often because a script builds it."
                    }
                }
                nav aria-label="Window" {
                    @for window in WINDOWS {
                        a href={ "/sources?days=" (window) }
                            aria-current=[(window == days).then_some("page")] { (window) " d" }
                        " "
                    }
                }
            }
            p #verdict data-verdict=(sources.verdict.word()) {
                strong { (sources.verdict.word()) } ". " (advice(sources))
            }
            @if partial {
                p.muted #partial {
                    "The fetch log keeps its newest rows only, so older pages of this "
                    "window are gone."
                }
            }
            @if sources.hosts.is_empty() {
                p.empty { "No page read in this window." }
            } @else {
                div.table-wrap {
                    table {
                        thead { tr {
                            th { "Host" } th { "Pages" } th { "Thin" } th { "Last read" }
                        } }
                        tbody {
                            @for host in &sources.hosts {
                                tr data-mostly-thin=[host.mostly_thin.then_some("true")] {
                                    td { code { (host.host) } }
                                    td { (host.pages) }
                                    td {
                                        (host.thin)
                                        @if host.thin > 0 {
                                            " (" (percent(host.thin, host.pages)) "%)"
                                        }
                                    }
                                    td { (ago(host.last_ms, now_ms)) }
                                }
                            }
                        }
                    }
                }
                @if sources.more_hosts > 0 {
                    p.muted { "And " (counted(sources.more_hosts, "more host")) "." }
                }
            }
            @if !sources.reasons.is_empty() {
                h2 { "Why pages came back thin" }
                ul #reasons {
                    @for (reason, n) in &sources.reasons {
                        li { code { (reason) } ": " (n) }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use littleguy_core::sources::{DAY_MS, HostReads, tally};

    use super::*;

    #[test]
    fn the_body_shows_the_verdict_and_each_host_escaped() {
        let now = 1_797_422_400_000;
        let host = |name: &str, pages, thin| HostReads {
            host: name.to_owned(),
            pages,
            thin,
            last_ms: now - 3 * DAY_MS,
        };
        let sources = tally(
            &[host("arxiv.org", 18, 0), host("<b>x</b>.example", 4, 3)],
            vec![(String::from("empty_root"), 3)],
        );
        let html = sources_body(now, 14, true, &sources).into_string();
        assert!(html.contains("data-verdict=\"a browser would help\""));
        assert!(html.contains("3 of 22 pages came back thin (13.6%)"));
        assert!(html.contains("&lt;b&gt;x&lt;/b&gt;.example"));
        assert!(!html.contains("<b>x</b>"));
        assert_eq!(html.matches("data-mostly-thin=\"true\"").count(), 1);
        assert!(html.contains("3 (75%)"));
        assert!(html.contains("3 d ago"));
        assert!(html.contains("id=\"partial\""));
        assert!(html.contains("id=\"reasons\""));
        assert!(
            html.contains("aria-current=\"page\" href=\"/sources?days=14\"")
                || html.contains("href=\"/sources?days=14\" aria-current=\"page\"")
        );
    }

    #[test]
    fn an_empty_window_says_so() {
        let html = sources_body(0, 7, false, &Sources::default()).into_string();
        assert!(html.contains("No page read in this window."));
        assert!(html.contains("too few to judge"));
        assert!(!html.contains("<table"));
        assert!(!html.contains("id=\"reasons\""));
    }
}
