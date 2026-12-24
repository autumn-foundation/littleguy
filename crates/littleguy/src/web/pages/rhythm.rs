//! The Rhythm page of the owner (ADR `the-owner-sees-when-they-write`).
//!
//! `/rhythm` shows the turns of the web and the CLI on a grid of seven
//! local weekdays by 24 hours, each cell shaded by its share of the
//! busiest one. Under the grid, it names the longest stretch of hours
//! when the owner never wrote, and the `[heartbeat] quiet` line that keeps
//! the heartbeat still then. The page asks the daemon with an owner
//! request, as each page does, and changes nothing.

use autumn_web::AppState;
use autumn_web::prelude::*;
use autumn_web::reexports::axum::response::{IntoResponse, Response};
use autumn_web::security::CsrfToken;
use autumn_web::session::Session;
use littleguy_core::plural::counted;
use littleguy_core::rhythm::{
    DEFAULT_DAYS, HOURS, Heartbeat, MAX_DAYS, Rhythm, WEEKDAY_NAMES, advice,
};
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

/// When the owner writes.
#[get("/rhythm")]
pub(super) async fn rhythm_page(
    State(state): State<AppState>,
    session: Session,
    csrf: CsrfToken,
    Query(length): Query<Length>,
) -> Response {
    let web = match signed(&state, &session, false).await {
        Ok(web) => web,
        Err(refused) => return *refused,
    };
    let answer = ask(&web, Request::Rhythm { days: length.days }).await;
    let count = unread::count(&web).await;
    let body = html! {
        (bar(csrf.token(), "/rhythm", count))
        @if let Answer::Rhythm { zone, days, partial, rhythm, heartbeat, .. } = &answer {
            (rhythm_body(zone, *days, *partial, rhythm, heartbeat.as_ref()))
        } @else {
            main { (note(&answer)) }
        }
    };
    page(&unread::titled("Rhythm", count), Some(csrf.token()), &body).into_response()
}

/// The body of the Rhythm page.
fn rhythm_body(
    zone: &str,
    days: u32,
    partial: bool,
    rhythm: &Rhythm,
    heartbeat: Option<&Heartbeat>,
) -> Markup {
    let advice = advice(rhythm, zone, heartbeat);
    let quiet = rhythm.quiet;
    let in_quiet = |hour: usize| {
        quiet.is_some_and(|quiet| {
            (hour + HOURS - usize::from(quiet.start)) % HOURS < usize::from(quiet.hours)
        })
    };
    html! {
        main #rhythm {
            div.page-head {
                div {
                    h1 { "Rhythm" }
                    p {
                        "When you wrote on the web and in the CLI, by weekday and hour in "
                        (zone) ": " (counted(rhythm.turns, "turn")) " in the last "
                        (counted(days.into(), "day")) ". "
                        "A darker cell holds more turns."
                    }
                }
                nav aria-label="Days" {
                    @for length in LENGTHS {
                        a href={ "/rhythm?days=" (length) }
                            aria-current=[(length == days).then_some("page")] { (length) " days" }
                        " "
                    }
                }
            }
            @if partial {
                p.muted #partial {
                    "The runtime keeps the runs of [runs] keep_days only, so older turns may be gone."
                }
            }
            div.table-wrap {
                table.rhythm {
                    thead { tr {
                        th { "Day" }
                        @for hour in 0..HOURS {
                            th scope="col" data-quiet=[in_quiet(hour).then_some("true")] {
                                (format!("{hour:02}"))
                            }
                        }
                    } }
                    tbody {
                        @for (name, row) in WEEKDAY_NAMES.iter().zip(&rhythm.grid) {
                            tr {
                                th scope="row" { (name) }
                                @for (hour, &turns) in row.iter().enumerate() {
                                    td.heat data-level=(rhythm.level(turns))
                                        title=(format!("{name} {hour:02}:00, {}", counted(turns, "turn"))) {
                                        @if turns > 0 { (turns) }
                                    }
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
            @if cfg!(feature = "ahead") {
                p.muted { a href="/ahead" { "What wakes littleguy next" } }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use littleguy_core::rhythm::tally;

    use super::*;

    #[test]
    fn the_body_shades_each_cell_and_marks_the_quiet_hours() {
        let moments: Vec<(usize, usize)> =
            (7..23).flat_map(|hour| [(0, hour), (0, hour)]).collect();
        let rhythm = tally(&moments, 7);
        let beat = Heartbeat {
            quiet: None,
            zone: String::from("Europe/Paris"),
        };
        let html = rhythm_body("Europe/Paris", 28, true, &rhythm, Some(&beat)).into_string();
        assert_eq!(html.matches("<td class=\"heat\"").count(), 7 * HOURS);
        assert_eq!(html.matches("data-level=\"4\"").count(), 16);
        // From 23:00 to 07:00: eight quiet hours in the head.
        assert_eq!(html.matches("data-quiet=\"true\"").count(), 8);
        assert!(html.contains("title=\"Mon 09:00, 2 turns\""));
        assert!(html.contains("32 turns in the last 28 days"));
        assert!(html.contains("id=\"partial\""));
        assert!(html.contains("<code>quiet = &quot;23:00-07:00&quot;</code>"));
        assert!(html.contains("in the [heartbeat] section of lg.toml"));
        assert!(
            html.contains("aria-current=\"page\" href=\"/rhythm?days=28\"")
                || html.contains("href=\"/rhythm?days=28\" aria-current=\"page\"")
        );
    }

    #[test]
    fn few_turns_show_no_line_to_paste() {
        let html = rhythm_body("UTC", 14, false, &tally(&[(2, 9)], 1), None).into_string();
        assert!(html.contains("1 turn on 1 day is too few"));
        assert!(!html.contains("id=\"snippet\""));
        assert!(!html.contains("data-quiet"));
        assert!(!html.contains("id=\"partial\""));
    }
}
