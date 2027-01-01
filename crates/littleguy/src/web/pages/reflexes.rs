//! The Reflexes page of the owner (ADR `a-reflex-answers-a-move`).
//!
//! `/reflexes` shows each reflex: when it speaks, whether its text changes
//! what the assistant does, and a switch with three positions. The page
//! asks the daemon with an owner request, as each page does.

use autumn_web::AppState;
use autumn_web::prelude::*;
use autumn_web::reexports::axum::response::{IntoResponse, Response};
use autumn_web::security::CsrfToken;
use autumn_web::session::Session;
use littleguy_core::reflex_verdict::Switch;

use crate::protocol::ReflexView;

use super::{Answer, Request, ask, bar, note, page, signed, unread};

/// The reflexes of the assistant.
#[get("/reflexes")]
pub(super) async fn reflexes_page(
    State(state): State<AppState>,
    session: Session,
    csrf: CsrfToken,
) -> Response {
    let web = match signed(&state, &session, false).await {
        Ok(web) => web,
        Err(refused) => return *refused,
    };
    let answer = ask(&web, Request::Reflexes).await;
    let count = unread::count(&web).await;
    let body = html! {
        (bar(csrf.token(), "/reflexes", count))
        (reflexes_body(&answer, None))
    };
    page(
        &unread::titled("Reflexes", count),
        Some(csrf.token()),
        &body,
    )
    .into_response()
}

/// The form of a switch.
#[derive(Debug, serde::Deserialize)]
pub(super) struct Turn {
    name: String,
    switch: Switch,
}

/// Turns the switch of one reflex, then shows the page body.
#[post("/reflexes")]
pub(super) async fn set_reflex(
    State(state): State<AppState>,
    session: Session,
    Form(form): Form<Turn>,
) -> Response {
    let web = match signed(&state, &session, true).await {
        Ok(web) => web,
        Err(refused) => return *refused,
    };
    let request = Request::SetReflex {
        name: form.name,
        switch: form.switch,
    };
    let done = note(&ask(&web, request).await);
    reflexes_body(&ask(&web, Request::Reflexes).await, Some(&done)).into_response()
}

/// The body of the page, with the answer `done` to a press.
fn reflexes_body(answer: &Answer, done: Option<&Markup>) -> Markup {
    html! {
        main #reflexes {
            div.page-head {
                div {
                    h1 { "Reflexes" }
                    p {
                        "A reflex notices what the assistant does and adds a short text to \
                         the result. It never stops or changes a call. In one task of four \
                         it stays silent, to see whether its text changes anything."
                    }
                }
            }
            @if let Some(done) = done { (done) }
            @match answer {
                Answer::Reflexes { reflexes } if reflexes.is_empty() => {
                    p.empty {
                        "No reflex yet. Each one is a " code { "[[reflex]]" } " table in the config, or in the "
                        code { "reflexes" } " block of a skill."
                    }
                }
                Answer::Reflexes { reflexes } => {
                    @for reflex in reflexes { (one(reflex)) }
                }
                other => (note(other)),
            }
        }
    }
}

/// One reflex: its state, its numbers and its switch.
fn one(reflex: &ReflexView) -> Markup {
    html! {
        section data-reflex=(reflex.name) data-switch=(reflex.switch.word()) {
            h2 { (reflex.name) }
            p { strong { (reflex.state()) } }
            p { "When " (reflex.when) ", " (reflex.then) "." }
            p { "The aim: " (reflex.expect) ". So far that came true:" }
            ul { @for line in reflex.lines() { li { (line) } } }
            p.muted {
                (reflex.chars) " characters added. " (reflex.young)
                " tasks are too new to count."
            }
            form hx-post="/reflexes" hx-target="#reflexes" hx-swap="outerHTML" {
                input type="hidden" name="name" value=(reflex.name);
                @for (switch, label) in [
                    (Switch::On, "Measure from zero"),
                    (Switch::Kept, "Always on"),
                    (Switch::Off, "Turn off"),
                ] {
                    @if switch == Switch::On || switch != reflex.switch {
                        button name="switch" value=(switch.word()) { (label) } " "
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use littleguy_core::reflex_verdict::{Arms, Verdict};

    use super::*;

    fn view(switch: Switch, verdict: Verdict) -> Answer {
        Answer::Reflexes {
            reflexes: vec![ReflexView {
                name: String::from("index"),
                when: String::from("it searches"),
                then: String::from("the index answers"),
                expect: String::from("no second search"),
                switch,
                verdict,
                arms: Arms {
                    shown: 60,
                    shown_did: 45,
                    held: 0,
                    held_did: 0,
                },
                young: 2,
                chars: 900,
            }],
        }
    }

    #[test]
    fn the_page_says_what_a_reflex_does_now() {
        let html = |switch, verdict| reflexes_body(&view(switch, verdict), None).into_string();
        let works = html(Switch::On, Verdict::Works);
        assert!(works.contains("On. It works."), "{works}");
        assert!(works.contains("With the text: 45 of 60 tasks (75%)"));
        assert!(works.contains("Held back: no task yet"));
        assert_eq!(works.matches("<button").count(), 3);
        assert!(html(Switch::On, Verdict::Quiet).contains("Silent."));
        assert!(html(Switch::On, Verdict::Measuring).contains("needs 20 tasks"));
        let off = html(Switch::Off, Verdict::Works);
        assert!(off.contains("<strong>Off.</strong>"));
        assert!(!off.contains("Turn off"));
        assert!(!html(Switch::Kept, Verdict::Quiet).contains("Always on</button>"));
    }

    #[test]
    fn a_config_with_no_reflex_says_so() {
        let none = Answer::Reflexes {
            reflexes: Vec::new(),
        };
        assert!(
            reflexes_body(&none, None)
                .into_string()
                .contains("No reflex yet.")
        );
    }
}
