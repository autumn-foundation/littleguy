//! The Ahead page of the owner (ADR `the-owner-looks-ahead`).
//!
//! `/ahead` lists what wakes the assistant next: the wakes that it booked,
//! the goal checks, the brief slots and the armed heartbeat, the soonest
//! first. The heartbeat row says whether its precheck lets it spend a
//! model call. The page asks the daemon with an owner request, as each
//! page does, and changes nothing.

use autumn_web::AppState;
use autumn_web::prelude::*;
use autumn_web::reexports::axum::response::{IntoResponse, Response};
use autumn_web::security::CsrfToken;
use autumn_web::session::Session;
use littleguy_core::ahead::{DEFAULT_HOURS, Entry, MAX_HOURS, until};
use serde::Deserialize;

use super::{Answer, Request, ask, bar, marked, note, page, signed, unread, when};
use crate::protocol::AheadBeat;

/// The windows that the page offers, in hours.
const WINDOWS: [u32; 4] = [6, 24, DEFAULT_HOURS, MAX_HOURS];

/// The query of the page.
#[derive(Debug, Deserialize)]
pub(super) struct Window {
    /// The window in hours. An empty value gives the default window.
    #[serde(default, deserialize_with = "hours_or_default")]
    hours: Option<u32>,
}

/// Reads `hours`. An empty value gives `None`, so the daemon applies the
/// default window. Text that is not a number fails the request.
fn hours_or_default<'de, D>(deserializer: D) -> Result<Option<u32>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let text = String::deserialize(deserializer)?;
    if text.is_empty() {
        return Ok(None);
    }
    text.parse().map(Some).map_err(serde::de::Error::custom)
}

/// What wakes the assistant next.
#[get("/ahead")]
pub(super) async fn ahead_page(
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
        Request::Ahead {
            hours: window.hours,
        },
    )
    .await;
    let count = unread::count(&web).await;
    let body = html! {
        (bar(csrf.token(), "/ahead", count))
        @if let Answer::Ahead { now_ms, hours, timer_ms, heartbeat, entries, .. } = &answer {
            (ahead_body(*now_ms, *hours, *timer_ms, heartbeat.as_ref(), entries))
        } @else {
            main { (note(&answer)) }
        }
    };
    page(&unread::titled("Ahead", count), Some(csrf.token()), &body).into_response()
}

/// The Ahead list as an iCalendar file, for a calendar to import (ADR
/// `the-owner-adds-ahead-to-a-calendar`). It takes the session of the
/// owner, as each page does, so it serves no calendar app that subscribes.
#[cfg(feature = "ahead-ics")]
#[get("/ahead.ics")]
pub(super) async fn ahead_calendar(
    State(state): State<AppState>,
    session: Session,
    Query(window): Query<Window>,
) -> Response {
    use autumn_web::reexports::axum::http::{StatusCode, header};

    use crate::ahead_ics::{FILE_NAME, MEDIA_TYPE, calendar};

    let web = match signed(&state, &session, false).await {
        Ok(web) => web,
        Err(refused) => return *refused,
    };
    let answer = ask(
        &web,
        Request::Ahead {
            hours: window.hours,
        },
    )
    .await;
    let Answer::Ahead {
        now_ms,
        entries,
        cancelled,
        calendar: id,
        ..
    } = &answer
    else {
        return (StatusCode::SERVICE_UNAVAILABLE, note(&answer)).into_response();
    };
    let disposition = format!("attachment; filename=\"{FILE_NAME}\"");
    (
        [
            (header::CONTENT_TYPE, String::from(MEDIA_TYPE)),
            (header::CONTENT_DISPOSITION, disposition),
        ],
        calendar(*now_ms, id.as_deref(), entries, cancelled),
    )
        .into_response()
}

/// The body of the Ahead page.
fn ahead_body(
    now_ms: i64,
    hours: u32,
    timer_ms: Option<i64>,
    heartbeat: Option<&AheadBeat>,
    entries: &[Entry],
) -> Markup {
    html! {
        main #ahead {
            div.page-head {
                div {
                    h1 { "Ahead" }
                    p {
                        "What wakes littleguy on its own in the next " (hours)
                        @if hours == 1 { " hour, " } @else { " hours, " }
                        "the soonest first. A heartbeat skips with no model call when no goal "
                        "is due and no idea waits."
                    }
                }
                nav aria-label="Window" {
                    @for window in WINDOWS {
                        a href={ "/ahead?hours=" (window) }
                            aria-current=[(window == hours).then_some("page")] { (window) " h" }
                        " "
                    }
                    @if cfg!(feature = "ahead-ics") {
                        a #calendar href={ "/ahead.ics?hours=" (hours) } download {
                            "Add to a calendar"
                        }
                    }
                }
            }
            @if let Some(beat) = heartbeat {
                p.muted #beat {
                    "The heartbeat wakes every " (beat.every_minutes) " minutes"
                    @if let Some(quiet) = &beat.quiet {
                        ", quiet " (quiet) " " (beat.timezone)
                    }
                    @if beat.research { ", and researches an idea when no goal is due" }
                    "."
                }
            }
            @if let Some(timer) = timer_ms {
                p.muted #timer {
                    "The engine timer fires " (when(timer)) " (" (until(timer, now_ms)) ")."
                }
            }
            @if entries.is_empty() {
                p.empty { "Nothing wakes littleguy in this window." }
            } @else {
                div.table-wrap {
                    table {
                        thead { tr {
                            th { "When" } th { "In" } th { "Why" } th { "What" } th { "Forecast" }
                        } }
                        tbody {
                            @for entry in entries {
                                tr data-reason=(entry.reason.as_str()) {
                                    td { (when(entry.at_ms)) }
                                    td { (until(entry.at_ms, now_ms)) }
                                    td {
                                        (entry.reason.label())
                                        @if let Some(id) = entry.id { " " (id) }
                                    }
                                    // The model writes the text of a wake. A
                                    // hidden character shows as a mark, and
                                    // `bdi` isolates the direction of the text.
                                    td {
                                        @if !entry.about.is_empty() {
                                            bdi { (marked(&entry.about)) }
                                        }
                                    }
                                    td { @if let Some(forecast) = entry.forecast() { (forecast) } }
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
    use littleguy_core::ahead::Reason;

    use super::*;

    /// 2026-11-09T06:00:00Z.
    const NOW: i64 = 1_794_204_000_000;

    /// Issue 237: the model writes the text of a booked wake. A bidi
    /// override in it shows as a mark, and the text stays in its cell.
    #[test]
    fn a_hidden_character_of_a_wake_shows_as_a_mark() {
        let entries = [Entry {
            at_ms: NOW + 60_000,
            reason: Reason::Booked,
            id: Some(1),
            slot: None,
            about: String::from("check \u{202e}ih"),
            spends: None,
        }];
        let html = ahead_body(NOW, 48, None, None, &entries).into_string();
        assert!(!html.contains('\u{202e}'), "{html}");
        assert!(
            html.contains("<td><bdi>check <span class=\"hidden-char\""),
            "{html}"
        );
        assert!(
            html.contains("&lt;U+202E&gt;</span>ih</bdi></td>"),
            "{html}"
        );
    }

    #[test]
    fn one_hour_is_one_hour() {
        let one = ahead_body(NOW, 1, None, None, &[]).into_string();
        assert!(one.contains("in the next 1 hour,"), "{one}");
        let two = ahead_body(NOW, 2, None, None, &[]).into_string();
        assert!(two.contains("in the next 2 hours,"), "{two}");
    }
}
