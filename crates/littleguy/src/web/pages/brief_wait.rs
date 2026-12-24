//! The Brief wait page of the owner (ADR `the-brief-meets-the-owner`).
//!
//! `/brief-wait` shows each morning of a window with a brief: when the
//! brief landed, when the owner first wrote, and how long the brief
//! waited for them. Under the table, it names the median first turn and
//! the `[brief] schedule` line that has the brief ready a quarter hour
//! before the owner. The page asks the daemon with an owner request, as
//! each page does, and changes nothing.

use autumn_web::AppState;
use autumn_web::prelude::*;
use autumn_web::reexports::axum::response::{IntoResponse, Response};
use autumn_web::security::CsrfToken;
use autumn_web::session::Session;
use littleguy_core::brief_wait::{
    Brief, BriefWait, DEFAULT_DAYS, MAX_DAYS, Morning, advice, clock, span,
};
use littleguy_core::plural::counted;
use serde::Deserialize;

use super::{Answer, Request, ask, bar, note, page, signed, unread, window};

/// The lengths that the page offers, in days.
const LENGTHS: [u32; 3] = [14, DEFAULT_DAYS, MAX_DAYS];

/// The query of the page.
#[derive(Debug, Deserialize)]
pub(super) struct Length {
    /// The days.
    #[serde(default, deserialize_with = "window::or_default")]
    days: Option<u32>,
}

/// How long the brief waited for the owner.
#[get("/brief-wait")]
pub(super) async fn brief_wait_page(
    State(state): State<AppState>,
    session: Session,
    csrf: CsrfToken,
    Query(length): Query<Length>,
) -> Response {
    let web = match signed(&state, &session, false).await {
        Ok(web) => web,
        Err(refused) => return *refused,
    };
    let answer = ask(&web, Request::BriefWait { days: length.days }).await;
    let count = unread::count(&web).await;
    let body = html! {
        (bar(csrf.token(), "/brief-wait", count))
        @if let Answer::BriefWait { days, partial, brief, wait, .. } = &answer {
            (brief_wait_body(*days, *partial, brief.as_ref(), wait))
        } @else {
            main { (note(&answer)) }
        }
    };
    page(
        &unread::titled("Brief wait", count),
        Some(csrf.token()),
        &body,
    )
    .into_response()
}

/// The wait of one morning, as the table cell shows it.
fn waited(wait: &BriefWait, morning: &Morning) -> String {
    match (morning.first, morning.waited()) {
        (None, _) => String::from(wait.no_turn(morning)),
        (Some(_), Some(waited)) => span(waited),
        (Some(_), None) => String::from("you wrote first"),
    }
}

/// The body of the Brief wait page.
fn brief_wait_body(days: u32, partial: bool, brief: Option<&Brief>, wait: &BriefWait) -> Markup {
    let advice = advice(wait, brief);
    html! {
        main #brief-wait {
            div.page-head {
                div {
                    h1 { "Brief wait" }
                    @if let Some(brief) = brief {
                        p {
                            "How long the brief waited before you first wrote, on each morning of the last "
                            (counted(days.into(), "day")) " when it ran. It runs at " code { (brief.schedule) }
                            " in " (brief.zone) " now."
                        }
                    }
                }
                nav aria-label="Days" {
                    @for length in LENGTHS {
                        a href={ "/brief-wait?days=" (length) }
                            aria-current=[(length == days).then_some("page")] { (length) " days" }
                        " "
                    }
                }
            }
            @if partial {
                p.muted #partial {
                    "Old runs or old briefs are gone, so mornings of the window may miss turns or be missing."
                }
            }
            @if brief.is_some() {
                p #tally {
                    (counted(u64::try_from(wait.mornings.len()).unwrap_or(u64::MAX), "morning"))
                    ": you wrote after the brief on " (wait.after)
                    ", before it on " (wait.before) ", and not at all on " (wait.silent) "."
                    @if wait.open.is_some() { " You did not write yet today." }
                    @if let Some(median) = wait.median_wait {
                        " The median wait is " (span(median)) "."
                    }
                }
            }
            @if !wait.mornings.is_empty() {
                div.table-wrap {
                    table.brief-wait {
                        thead { tr {
                            th scope="col" { "Morning" }
                            th scope="col" { "Brief" }
                            th scope="col" { "First turn" }
                            th scope="col" { "Wait" }
                        } }
                        tbody {
                            @for morning in &wait.mornings {
                                tr data-early=[(morning.first.is_some() && morning.waited().is_none()).then_some("true")] {
                                    th scope="row" { (morning.date) }
                                    td {
                                        (clock(morning.brief))
                                        @if morning.moved {
                                            " " span.muted { "(not the slot of today)" }
                                        }
                                    }
                                    td { (morning.first.map_or_else(|| String::from("-"), clock)) }
                                    td { (waited(wait, morning)) }
                                }
                            }
                        }
                    }
                }
            }
            p #advice { (advice.text()) }
            @if let Some(snippet) = advice.snippet() {
                pre #snippet { code { (snippet) } }
            }
            @if cfg!(feature = "rhythm") {
                p.muted { a href="/rhythm" { "When you write, by weekday and hour" } }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use littleguy_core::brief_wait::{Day, tally};

    use super::*;

    fn brief() -> Brief {
        Brief {
            schedule: String::from("30 7 * * 1-5"),
            zone: String::from("Europe/Paris"),
        }
    }

    #[test]
    fn the_body_lists_each_morning_and_the_line_to_paste() {
        let mut days: Vec<Day> = (1..=5)
            .map(|n| Day {
                date: format!("2026-12-0{n}"),
                brief: 450,
                moved: false,
                turns: vec![550],
            })
            .collect();
        days.push(Day {
            date: String::from("2026-12-08"),
            brief: 435,
            moved: true,
            turns: vec![400],
        });
        let html = brief_wait_body(28, true, Some(&brief()), &tally(&days)).into_string();
        assert_eq!(
            html.matches("<tr").count(),
            7,
            "a head row and six mornings"
        );
        assert_eq!(html.matches("data-early=\"true\"").count(), 1);
        assert!(html.contains("<td>1h 40m</td>"));
        assert!(html.contains("you wrote first"));
        assert_eq!(html.matches("(not the slot of today)").count(), 1);
        assert!(html.contains("id=\"partial\""));
        assert!(html.contains("The median wait is 1h 40m."));
        assert!(html.contains("<code>schedule = &quot;55 8 * * 1-5&quot;</code>"));
        assert!(html.contains("in the [brief] section of lg.toml"));
        assert!(
            html.contains("aria-current=\"page\" href=\"/brief-wait?days=28\"")
                || html.contains("href=\"/brief-wait?days=28\" aria-current=\"page\"")
        );
    }

    #[test]
    fn one_open_morning_is_singular_and_not_silent() {
        let day = Day {
            date: String::from("2026-12-08"),
            brief: 450,
            moved: false,
            turns: Vec::new(),
        };
        let wait = tally(&[day]).on("2026-12-08");
        let html = brief_wait_body(1, false, Some(&brief()), &wait).into_string();
        assert!(html.contains("of the last 1 day when it ran."), "{html}");
        assert!(html.contains("1 morning: you wrote"), "{html}");
        assert!(html.contains("not at all on 0. You did not write yet today."));
        assert!(html.contains("<td>no turn yet</td>"));
    }

    #[test]
    fn no_brief_shows_no_table_and_says_so() {
        let html = brief_wait_body(14, false, None, &tally(&[])).into_string();
        assert!(!html.contains("<table"));
        assert!(!html.contains("id=\"tally\""));
        assert!(!html.contains("id=\"snippet\""));
        assert!(html.contains("lg.toml has no [brief]"));
    }
}
