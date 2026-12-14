//! The metaskill item of the Skills tab (ADR `a-metaskill-writes-the-skill`).
//!
//! The item shows the guide that a task skill is written from, in a form
//! that the owner edits. A save sends the whole text. The daemon checks it,
//! keeps the last version in the retired folder, and answers with the
//! listing. A refused text comes back in the form with each problem, so
//! the owner loses no edit.

use autumn_web::AppState;
use autumn_web::prelude::*;
use autumn_web::reexports::axum::response::{IntoResponse, Response};
use autumn_web::session::Session;
use maud::{Markup, html};
use serde::Deserialize;

use super::{Answer, Counts, Request, Tab, ask, note, signed, skills_view, tabs};
use crate::protocol::MetaskillEntry;

/// The id that opens the metaskill. No draft has a negative id.
pub(super) const METASKILL_ID: i64 = -3;

/// The words of where the text in use comes from.
const fn source(metaskill: &MetaskillEntry) -> &'static str {
    if metaskill.shipped {
        "starting text"
    } else if metaskill.problems.is_empty() {
        "edited"
    } else {
        "refused"
    }
}

/// The label of the item in the list of the tab.
pub(super) fn label(metaskill: &MetaskillEntry) -> Markup {
    html! {
        span.path { "Metaskill" }
        span.size { (source(metaskill)) }
    }
}

/// The document of the metaskill: where its text comes from, its version,
/// the problems of a refused file, and the form.
pub(super) fn doc(metaskill: &MetaskillEntry) -> Markup {
    let version: String = metaskill.digest.chars().take(12).collect();
    html! {
        article.doc {
            header { h2 { "Metaskill" } }
            p.meta {
                @if metaskill.problems.is_empty() {
                    span.tag.active { (source(metaskill)) }
                } @else {
                    span.tag { (source(metaskill)) }
                }
                " · version " code { (version) }
            }
            p {
                "The guide that littleguy writes a fresh skill from, for one task at a time. "
                "The skill is dropped after the task, so a detail of one task never reaches the next. "
                "Keep the guide true for every task: it never names a file, a path, a column or a person."
            }
            @if !metaskill.problems.is_empty() {
                p.note { "The file is refused, so littleguy uses the starting text until it is fixed:" }
                ul.problems { @for problem in &metaskill.problems { li { (problem) } } }
            }
            (task_skills(metaskill))
            form.skill-form hx-post="/skills/metaskill" hx-target="#plan-view" hx-swap="outerHTML" {
                label {
                    span { "METASKILL.md" }
                    textarea name="text" rows="30" spellcheck="true" { (metaskill.text) }
                }
                p.meta {
                    "A `# ` title, then these sections, in this order, each with at most "
                    (metaskill.max_section_chars) " characters: "
                    (metaskill.sections.join(", ")) "."
                }
                div.actions {
                    button type="submit" { "Save metaskill" }
                    span.meta { "The last version goes to the retired folder." }
                }
            }
        }
    }
}

/// The mode, and the newest task skills that the metaskill wrote, each
/// with its outcome and its text.
fn task_skills(metaskill: &MetaskillEntry) -> Markup {
    html! {
        section.task-skills {
            h3 { "Task skills" }
            @if metaskill.mode == "metaskill" {
                p.meta {
                    "On: littleguy writes a skill for each task with steps that no kept skill covers. "
                    "Each one is a model call, shown on the Spend tab as \"(task skills)\"."
                }
            } @else {
                p.meta {
                    "Off: the skills mode is " code { (metaskill.mode) } ". "
                    "Set " code { "[skills] mode = \"metaskill\"" } " on the Config tab to turn task skills on."
                }
            }
            @if metaskill.task_skills.is_empty() {
                p.meta { "No task skill yet." }
            } @else {
                ul.task-skills {
                    @for skill in &metaskill.task_skills {
                        li {
                            details {
                                summary {
                                    "#" (skill.id) " · " (skill.source) " · "
                                    (skill.outcome.as_deref().unwrap_or("no outcome")) " · version "
                                    code { (skill.metaskill.chars().take(12).collect::<String>()) }
                                    " · " (skill.model)
                                }
                                pre { (skill.text) }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The text of the form.
#[derive(Debug, Deserialize)]
pub(super) struct MetaskillForm {
    text: String,
}

/// Writes the metaskill of the owner's form. Answers with the skills tab,
/// the metaskill open, and on a refusal the text that the owner sent with
/// each problem.
#[post("/skills/metaskill")]
pub(super) async fn set_metaskill(
    State(state): State<AppState>,
    session: Session,
    Form(form): Form<MetaskillForm>,
) -> Response {
    let web = match signed(&state, &session, true).await {
        Ok(web) => web,
        Err(refused) => return *refused,
    };
    let answer = ask(
        &web,
        Request::SetMetaskill {
            text: form.text.clone(),
        },
    )
    .await;
    let (skills, notice) = if matches!(answer, Answer::Skills { .. }) {
        (answer, None)
    } else {
        (ask(&web, Request::Skills).await, Some(note(&answer)))
    };
    let shown = refused_text(skills.clone(), notice.is_some().then_some(form.text));
    let view = skills_view(&shown, Some(METASKILL_ID), None, notice, None);
    let counts = Counts {
        skills,
        ..Counts::of(&web).await
    };
    html! { (view) (tabs(Tab::Skills, &counts, true)) }.into_response()
}

/// `skills` with `text` in place of the metaskill text, so a refused form
/// shows what the owner sent.
fn refused_text(mut skills: Answer, text: Option<String>) -> Answer {
    if let (
        Answer::Skills {
            metaskill: Some(metaskill),
            ..
        },
        Some(text),
    ) = (&mut skills, text)
    {
        metaskill.text = text;
    }
    skills
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(problems: Vec<String>) -> MetaskillEntry {
        MetaskillEntry {
            text: String::from("# Metaskill\n\n## Read the task\n\nRead <it>.\n"),
            shipped: false,
            digest: String::from("0123456789abcdef"),
            problems,
            sections: vec![String::from("Read the task"), String::from("Repair once")],
            max_section_chars: 1500,
            mode: String::from("shelf"),
            task_skills: Vec::new(),
        }
    }

    #[test]
    fn the_doc_shows_the_mode_and_each_task_skill() {
        let off = doc(&entry(Vec::new())).into_string();
        assert!(off.contains("Off: the skills mode is <code>shelf</code>"));
        assert!(off.contains("No task skill yet."));
        let mut on = entry(Vec::new());
        on.mode = String::from("metaskill");
        on.task_skills = vec![crate::protocol::TaskSkillEntry {
            id: 4,
            source: String::from("gate"),
            metaskill: String::from("abcdef0123456789"),
            text: String::from("1. Read <mail>."),
            outcome: Some(String::from("answered")),
            model: String::from("vendor/model"),
            cost_usd_micros: Some(30),
            at_ms: 1,
        }];
        let page = doc(&on).into_string();
        assert!(page.contains("On: littleguy writes a skill"));
        assert!(page.contains("#4 · gate · answered · version <code>abcdef012345</code>"));
        assert!(
            page.contains("1. Read &lt;mail&gt;."),
            "the text is escaped"
        );
    }

    #[test]
    fn the_doc_holds_the_text_in_a_form_and_names_each_problem() {
        let page = doc(&entry(Vec::new())).into_string();
        assert!(page.contains(r#"hx-post="/skills/metaskill""#));
        assert!(page.contains("Read &lt;it&gt;."), "the text is escaped");
        assert!(page.contains("<code>0123456789ab</code>"));
        assert!(page.contains("Read the task, Repair once"));
        assert!(!page.contains("is refused"));

        let refused = doc(&entry(vec![String::from(
            "the section \"Repair once\" is empty",
        )]));
        let page = refused.into_string();
        assert!(page.contains("littleguy uses the starting text"));
        assert!(page.contains("is empty"));
        assert!(label(&entry(Vec::new())).into_string().contains("edited"));
    }

    #[test]
    fn a_refused_form_shows_the_text_that_the_owner_sent() {
        let listed: Answer = serde_json::from_value(serde_json::json!({
            "kind": "skills", "skills": [], "invalid": [], "drafts": [],
            "metaskill": {"text": "old", "shipped": true, "digest": "d",
                          "sections": [], "max_section_chars": 1500},
        }))
        .unwrap();
        let text = |answer: &Answer| match answer {
            Answer::Skills {
                metaskill: Some(found),
                ..
            } => found.text.clone(),
            _ => String::new(),
        };
        assert_eq!(text(&refused_text(listed.clone(), None)), "old");
        let shown = refused_text(listed, Some(String::from("sent")));
        assert_eq!(text(&shown), "sent");
    }
}
