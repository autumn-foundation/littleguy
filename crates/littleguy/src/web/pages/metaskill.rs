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

use super::{Answer, Counts, Request, Tab, ask, note, signed, skill_button, skills_view, tabs};
use crate::protocol::{MetaskillEditEntry, MetaskillEntry, ModeComparison};

/// The action that accepts an edit with a gain.
pub(super) const ACCEPT_EDIT: &str = "metaskill-accept";

/// The action that accepts an edit with no gain.
pub(super) const ACCEPT_EDIT_ANYWAY: &str = "metaskill-accept-anyway";

/// The action that declines an edit.
pub(super) const DECLINE_EDIT: &str = "metaskill-decline";

/// The action that compares the skill modes.
pub(super) const COMPARE_MODES: &str = "metaskill-compare";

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
            (comparison(metaskill))
            (edits(&metaskill.edits))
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

/// The comparison of the skill modes: its verdict, the means of each case,
/// and a button that asks for a new one.
fn comparison(metaskill: &MetaskillEntry) -> Markup {
    let open = metaskill
        .comparison
        .as_ref()
        .is_some_and(|found| matches!(found.state.as_str(), "queued" | "running"));
    html! {
        section.mode-comparison {
            h3 { "Shelf or metaskill" }
            p.meta {
                "A comparison runs the kept eval cases of every skill twice: with the shelf of skills, "
                "and with a task skill from the metaskill and no procedure skills. "
                "The metaskill wins when it fixes more than twice as many cases as it breaks. "
                "The trials are read-only and count against the daily cap."
            }
            @if metaskill.procedure_skills.is_empty() {
                p.meta { "No kept skill names the scope procedure, so both arms keep every skill." }
            } @else {
                p.meta {
                    "The metaskill arm drops the procedure skills: "
                    (metaskill.procedure_skills.join(", ")) "."
                }
            }
            @match &metaskill.comparison {
                Some(found) => (comparison_result(found)),
                None => p.meta { "No comparison yet." },
            }
            div.actions {
                @if open {
                    span.meta { "A comparison runs now." }
                } @else {
                    (skill_button(COMPARE_MODES, "modes", "Compare the modes"))
                }
                span.meta {
                    "The mode is " code { (metaskill.mode) } ". "
                    "Switch it with " code { "[skills] mode" } " on the Config tab."
                }
            }
        }
    }
}

/// One comparison of the skill modes, with the means of each case.
fn comparison_result(found: &ModeComparison) -> Markup {
    let mean = |value: Option<u32>| value.map_or_else(|| String::from("-"), |n| n.to_string());
    let verdict = match found.state.as_str() {
        "gain" => "the metaskill wins",
        "no_gain" => "the metaskill does not win",
        other => other,
    };
    html! {
        p.meta {
            "#" (found.run) " · " (verdict)
            @if let (Some(metaskill), Some(shelf)) = (found.metaskill_mean, found.shelf_mean) {
                " · " (metaskill) " metaskill, " (shelf) " shelf, of 1000"
            }
        }
        @if let Some(note) = &found.note { p.meta { (note) } }
        @if !found.cases.is_empty() {
            table.mode-cases {
                thead { tr { th { "Case" } th { "Metaskill" } th { "Shelf" } } }
                tbody {
                    @for case in &found.cases {
                        tr {
                            td { (case.task) }
                            td { (mean(case.metaskill_mean)) }
                            td { (mean(case.shelf_mean)) }
                        }
                    }
                }
            }
        }
    }
}

/// The edits that the agent proposed, each with its verdict, and Accept
/// and Decline while it waits.
fn edits(edits: &[MetaskillEditEntry]) -> Markup {
    html! {
        section.metaskill-edits {
            h3 { "Edits" }
            p.meta {
                "The agent proposes a new text for one section with "
                code { "propose_metaskill_edit" } ". "
                "The harness runs each case with task skills from the edited metaskill and from the one in use. "
                "An edit gains when it fixes more than twice as many cases as it breaks."
            }
            @if edits.is_empty() {
                p.meta { "No edit yet." }
            }
            @for edit in edits {
                (edit_item(edit))
            }
        }
    }
}

/// One edit of the metaskill.
fn edit_item(edit: &MetaskillEditEntry) -> Markup {
    let waits = matches!(edit.status.as_str(), "draft" | "no_gain");
    let verdict = edit.verdict.as_deref().unwrap_or("not run");
    let id = edit.id.to_string();
    html! {
        details.metaskill-edit open[waits] {
            summary {
                "#" (edit.id) " · " (edit.section) " · " (edit.status) " · evals " (verdict)
                @if let (Some(with), Some(without)) = (edit.with_mean, edit.without_mean) {
                    " · " (with) " with, " (without) " without, of 1000"
                }
            }
            @if let Some(note) = &edit.note { p.meta { (note) } }
            p { strong { "Null hypothesis: " } (edit.null_hypothesis) }
            pre { (edit.body) }
            @if waits {
                div.actions {
                    @if verdict == "gain" {
                        (skill_button(ACCEPT_EDIT, &id, "Accept"))
                    } @else {
                        (skill_button(ACCEPT_EDIT_ANYWAY, &id, "Accept anyway"))
                    }
                    (skill_button(DECLINE_EDIT, &id, "Decline"))
                    span.meta { "An accept writes the edited metaskill. The last version goes to the retired folder." }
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
            edits: Vec::new(),
            comparison: None,
            procedure_skills: Vec::new(),
        }
    }

    #[test]
    fn a_comparison_shows_its_cases_and_hides_the_button_while_it_runs() {
        let mut found = entry(Vec::new());
        let page = doc(&found).into_string();
        assert!(page.contains("No comparison yet."), "{page}");
        assert!(page.contains(COMPARE_MODES), "{page}");
        found.procedure_skills = vec![String::from("fix-ci")];
        found.comparison = Some(ModeComparison {
            run: 4,
            state: String::from("running"),
            metaskill_mean: None,
            shelf_mean: None,
            note: None,
            cases: vec![crate::protocol::ModeCase {
                task: String::from("Ship <the> site."),
                metaskill_mean: Some(800),
                shelf_mean: None,
            }],
            created_ms: 1,
            finished_ms: None,
        });
        let page = doc(&found).into_string();
        assert!(
            page.contains("drops the procedure skills: fix-ci."),
            "{page}"
        );
        assert!(page.contains("Ship &lt;the&gt; site."), "{page}");
        assert!(page.contains("<td>800</td><td>-</td>"), "{page}");
        assert!(!page.contains(COMPARE_MODES), "{page}");
        if let Some(comparison) = found.comparison.as_mut() {
            comparison.state = String::from("gain");
            comparison.metaskill_mean = Some(800);
            comparison.shelf_mean = Some(500);
        }
        let page = doc(&found).into_string();
        assert!(
            page.contains("the metaskill wins · 800 metaskill, 500 shelf"),
            "{page}"
        );
        assert!(page.contains(COMPARE_MODES), "{page}");
    }

    fn edit(status: &str, verdict: Option<&str>) -> MetaskillEditEntry {
        MetaskillEditEntry {
            id: 7,
            section: String::from("Check the result"),
            body: String::from("Run each <check> twice."),
            null_hypothesis: String::from("Checks ran once."),
            status: status.to_owned(),
            verdict: verdict.map(str::to_owned),
            with_mean: Some(800),
            without_mean: Some(500),
            note: Some(String::from("fixed 3, broken 1, held 1 of 5 cases")),
            created_ms: 1,
        }
    }

    #[test]
    fn an_edit_with_a_gain_shows_accept_and_one_without_shows_accept_anyway() {
        let mut found = entry(Vec::new());
        found.edits = vec![edit("draft", Some("gain"))];
        let page = doc(&found).into_string();
        assert!(
            page.contains("#7 · Check the result · draft · evals gain · 800 with, 500 without")
        );
        assert!(page.contains("fixed 3, broken 1, held 1 of 5 cases"));
        assert!(
            page.contains("Run each &lt;check&gt; twice."),
            "the text is escaped"
        );
        assert!(page.contains(r#"hx-post="/skills/metaskill-accept/7""#));
        assert!(page.contains(r#"hx-post="/skills/metaskill-decline/7""#));
        assert!(!page.contains("Accept anyway"));
        found.edits = vec![edit("no_gain", Some("no_gain"))];
        let page = doc(&found).into_string();
        assert!(page.contains(r#"hx-post="/skills/metaskill-accept-anyway/7""#));
        found.edits = vec![edit("accepted", Some("gain"))];
        let page = doc(&found).into_string();
        assert!(
            !page.contains("metaskill-accept"),
            "a decided edit has no buttons"
        );
        assert!(
            doc(&entry(Vec::new()))
                .into_string()
                .contains("No edit yet.")
        );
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

    /// autumn-harvest issue #3163: the Skills page shows a failed sync on
    /// top, so the owner sees it without the log.
    #[test]
    fn the_skills_page_shows_a_failed_sync() {
        let listed: Answer = serde_json::from_value(serde_json::json!({
            "kind": "skills", "skills": [], "invalid": [], "drafts": [],
            "sync_failure": "the skills did not reach the assistant: too big",
        }))
        .unwrap();
        let page = super::super::skills_view(&listed, None, None, None, None).into_string();
        assert!(
            page.contains(
                r#"<p class="error">the skills did not reach the assistant: too big</p>"#
            ),
            "{page}"
        );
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
