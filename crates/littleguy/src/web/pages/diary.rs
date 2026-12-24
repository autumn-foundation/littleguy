//! The Diary page of the owner (ADR `the-owner-reads-the-diary`).
//!
//! `/diary` shows one row for each local day of the owner, today first:
//! the model calls of the day and what they cost, from the cost ledger,
//! beside the ticks that ran on their own that day, from the tick log. A
//! bar shows the share of the busiest day. The page asks the daemon with
//! an owner request, as each page does, and changes nothing.

use autumn_web::AppState;
use autumn_web::prelude::*;
use autumn_web::reexports::axum::response::{IntoResponse, Response};
use autumn_web::security::CsrfToken;
use autumn_web::session::Session;
use littleguy_core::diary::{DEFAULT_DAYS, Day, MAX_DAYS};
use serde::Deserialize;

use super::{Answer, Request, ask, bar, note, page, signed, unread, window};

/// The lengths that the page offers, in days.
const LENGTHS: [u32; 3] = [DEFAULT_DAYS, 14, MAX_DAYS];

/// The query of the page.
#[derive(Debug, Deserialize)]
pub(super) struct Length {
    /// The days.
    #[serde(default, deserialize_with = "window::or_default")]
    days: Option<u32>,
}

/// What each day cost, beside what ran on its own.
#[get("/diary")]
pub(super) async fn diary_page(
    State(state): State<AppState>,
    session: Session,
    csrf: CsrfToken,
    Query(length): Query<Length>,
) -> Response {
    let web = match signed(&state, &session, false).await {
        Ok(web) => web,
        Err(refused) => return *refused,
    };
    let answer = ask(&web, Request::Diary { days: length.days }).await;
    let count = unread::count(&web).await;
    let body = html! {
        (bar(csrf.token(), "/diary", count))
        @if let Answer::Diary { zone, partial, days, .. } = &answer {
            (diary_body(zone, *partial, days))
        } @else {
            main { (note(&answer)) }
        }
    };
    page(&unread::titled("Diary", count), Some(csrf.token()), &body).into_response()
}

/// The body of the Diary page.
fn diary_body(zone: &str, partial: bool, days: &[Day]) -> Markup {
    let shown = u32::try_from(days.len()).unwrap_or(MAX_DAYS);
    let priced = days.iter().any(|day| day.cost_usd_micros > 0);
    html! {
        main #diary {
            div.page-head {
                div {
                    h1 { "Diary" }
                    p {
                        "What each day cost, today first, in " (zone) ", beside the ticks "
                        "that ran on their own. The bar measures "
                        @if priced { "the cost" } @else { "the model calls" }
                        " of the busiest day. A + marks a cost with unpriced calls."
                    }
                }
                nav aria-label="Days" {
                    @for length in LENGTHS {
                        a href={ "/diary?days=" (length) }
                            aria-current=[(length == shown).then_some("page")] { (length) " days" }
                        " "
                    }
                }
            }
            @if cfg!(feature = "lately") {
                p.muted { a href="/lately" { "What littleguy did on its own lately" } }
            }
            @if partial {
                p.muted #partial {
                    "The tick log keeps its newest rows only, so older ticks are gone."
                }
            }
            div.table-wrap {
                table {
                    thead { tr {
                        th { "Day" } th { "Share" } th { "Model calls" } th { "Cost" }
                        th { "Ticks" } th { "With a model call" }
                    } }
                    tbody {
                        @for day in days {
                            tr data-start=(day.start_ms)
                                data-empty=[(day.calls == 0 && day.ticks == 0).then_some("true")] {
                                td { (day.label) }
                                td { meter min="0" max="100" value=(day.bar) { (day.bar) "%" } }
                                td { (day.calls) }
                                td { (day.cost()) }
                                td { (day.ticks) }
                                td { (day.spent_ticks()) }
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
    fn the_body_shows_each_day_with_its_share() {
        let mut today = Day::new(String::from("Thu 2026-12-10"), 0, 1);
        today.calls = 3;
        today.cost_usd_micros = 42_000;
        today.ticks = 5;
        today.quiet_ticks = 4;
        today.bar = 100;
        let quiet = Day::new(String::from("Wed 2026-12-09"), -1, 0);
        let html = diary_body("Europe/Paris", true, &[today, quiet]).into_string();
        assert_eq!(html.matches("<tr data-start=").count(), 2);
        assert_eq!(html.matches("data-empty=\"true\"").count(), 1);
        assert!(html.contains("<td>Thu 2026-12-10</td>"));
        assert!(html.contains("value=\"100\""));
        assert!(html.contains("<td>$0.042</td>"));
        assert!(html.contains("the cost"));
        assert!(html.contains("in Europe/Paris"));
        assert!(html.contains("id=\"partial\""));
        // Two days match no length of the nav.
        assert!(!html.contains("aria-current"));
    }

    #[test]
    fn a_week_with_no_price_measures_the_calls() {
        let week: Vec<Day> = (0..7)
            .map(|n| Day::new(format!("day {n}"), -n - 1, -n))
            .collect();
        let html = diary_body("UTC", false, &week).into_string();
        assert!(
            html.contains("aria-current=\"page\" href=\"/diary?days=7\"")
                || html.contains("href=\"/diary?days=7\" aria-current=\"page\"")
        );
        assert!(html.contains("the model calls"));
        assert!(!html.contains("id=\"partial\""));
    }
}
