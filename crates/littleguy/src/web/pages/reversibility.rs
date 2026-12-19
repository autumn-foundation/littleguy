//! The Reversibility page of the owner (ADR
//! `write-reversibility-in-shadow`).
//!
//! `/reversibility` shows the counters that the engine keeps under
//! `[reversibility] mode = "shadow"`: each tool call by its class, and
//! what the gate of `enforce` would have asked or denied. These numbers
//! decide whether `enforce` is usable. The page asks the daemon with an
//! owner request, as each page does, and changes nothing.

use autumn_harvest_agent::reversibility::RevCounters;
use autumn_web::AppState;
use autumn_web::prelude::*;
use autumn_web::reexports::axum::response::{IntoResponse, Response};
use autumn_web::security::CsrfToken;
use autumn_web::session::Session;
use littleguy_core::reversibility::{Tally, cell_name};

use super::{Answer, Request, ask, bar, note, page, signed, unread};

/// The reversibility counters of the assistant.
#[get("/reversibility")]
pub(super) async fn reversibility_page(
    State(state): State<AppState>,
    session: Session,
    csrf: CsrfToken,
) -> Response {
    let web = match signed(&state, &session, false).await {
        Ok(web) => web,
        Err(refused) => return *refused,
    };
    let answer = ask(&web, Request::Reversibility).await;
    let count = unread::count(&web).await;
    let body = html! {
        (bar(csrf.token(), "/reversibility", count))
        @if let Answer::Reversibility { mode, counters } = &answer {
            (reversibility_body(mode, counters.as_deref()))
        } @else {
            main #reversibility { h1 { "Reversibility" } (note(&answer)) }
        }
    };
    page(
        &unread::titled("Reversibility", count),
        Some(csrf.token()),
        &body,
    )
    .into_response()
}

/// The body of the Reversibility page.
fn reversibility_body(mode: &str, counters: Option<&RevCounters>) -> Markup {
    html! {
        main #reversibility data-mode=(mode) {
            div.page-head {
                div {
                    h1 { "Reversibility" }
                    p {
                        "Each tool call of the assistant by what it changes and whether it can \
                         be taken back, and what the stricter gate of enforce would have done. \
                         In shadow, no decision changes."
                    }
                }
            }
            @match counters {
                None if mode == "off" => p.empty {
                    "Reversibility is off. Set " code { "[reversibility] mode = \"shadow\"" }
                    " in lg.toml and restart to count what enforce would do."
                },
                None => p.empty { "No counters yet. They start with the first op in shadow." },
                Some(counters) => (tally_body(&Tally::of(counters))),
            }
        }
    }
}

/// The counts of a tally: the share first, then each cell and rule.
fn tally_body(tally: &Tally) -> Markup {
    html! {
        p #headline { (tally.headline()) }
        @if tally.calls > 0 {
            p.muted {
                (tally.attended) " calls ran while a person watched, over "
                (tally.shadow_starts) " ops in shadow."
            }
        }
        @if tally.stopped > 0 {
            div.table-wrap {
                table {
                    thead { tr { th { "Enforce would" } th { "Cell" } th { "Calls" } } }
                    tbody {
                        @for (cell, count) in &tally.would_ask {
                            tr data-rule="ask" {
                                td { "ask" } td { (cell_name(*cell)) } td { (count) }
                            }
                        }
                        @for (cell, count) in &tally.would_deny {
                            tr data-rule="deny" {
                                td { "deny" } td { (cell_name(*cell)) } td { (count) }
                            }
                        }
                        @if tally.pivot_asks > 0 {
                            tr data-rule="pivot" {
                                td { "ask" } td { "after a pivot" } td { (tally.pivot_asks) }
                            }
                        }
                        @if tally.other_rules > 0 {
                            tr data-rule="other" {
                                td { "refuse or hold" } td { "another rule" }
                                td { (tally.other_rules) }
                            }
                        }
                    }
                }
            }
        }
        @if tally.units > 0 || tally.violations > 0 {
            p { "Units " (tally.units) ", violations " (tally.violations) "." }
        }
        @if !tally.unknown.is_empty() {
            p #unknown {
                "Unknown outcomes: "
                @for (index, (cause, count)) in tally.unknown.iter().enumerate() {
                    @if index > 0 { ", " }
                    (cause) " " (count)
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_body_shows_the_share_and_each_cell_that_would_stop() {
        let mut counters = RevCounters::default();
        counters.calls.declared.write_irreversible = 2;
        counters.calls.harness_verified.read_only_clean = 2;
        counters.would_ask.write_irreversible = 2;
        counters.would_deny.external_irreversible = 1;
        counters.unknown.timeout = 1;
        counters.shadow_starts = 3;
        let html = reversibility_body("shadow", Some(&counters)).into_string();
        assert!(html.contains("data-mode=\"shadow\""));
        assert!(html.contains("3 of 4 calls would have stopped under enforce (75.0%)"));
        assert_eq!(html.matches("data-rule=\"ask\"").count(), 1);
        assert_eq!(html.matches("data-rule=\"deny\"").count(), 1);
        assert!(html.contains("write, irreversible"));
        assert!(html.contains("Unknown outcomes: timeout 1"));
    }

    #[test]
    fn no_counters_say_what_to_do() {
        let off = reversibility_body("off", None).into_string();
        assert!(off.contains("Reversibility is off"));
        assert!(off.contains("mode = &quot;shadow&quot;"));
        let waiting = reversibility_body("shadow", None).into_string();
        assert!(waiting.contains("No counters yet"));
        assert!(!waiting.contains("<table"));
    }
}
