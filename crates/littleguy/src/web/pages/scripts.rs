//! The Scripts tab of the workspace page (ADR 0046).
//!
//! Accepting code to run is a different promise from accepting prose, so
//! the scripts have their own tab. It lists the drafts that wait, then the
//! accepted scripts. The open item shows its code. A draft has Accept and
//! Decline, and Accept carries the digest of the draft on the page. A
//! script has Retire. The run log under both shows what ran and with what
//! arguments, so the one way a tick changes something stays visible.

use littleguy_core::code_text::{self, Piece};
use maud::{Markup, html};

use super::{Answer, Tab, note, when};
use crate::protocol::{ScriptDraftEntry, ScriptEntry, ScriptFault, ScriptRunEntry};

/// One item of the scripts tab.
enum Item<'a> {
    /// A draft that waits for the owner.
    Draft(&'a ScriptDraftEntry),
    /// An accepted script.
    Script(&'a ScriptEntry),
}

/// The short tag of `fault` in the list of the tab.
const fn fault_tag(fault: &ScriptFault) -> &'static str {
    match fault {
        ScriptFault::Missing { .. } => "missing",
        ScriptFault::Changed => "changed",
        ScriptFault::Unreadable { .. } => "unreadable",
        ScriptFault::NoFolder => "no folder",
    }
}

/// The URL of the scripts tab with the script `name` open.
pub(super) fn script_url(name: &str) -> String {
    let mut url = String::from("/workspace?tab=scripts&name=");
    url.extend(form_urlencoded::byte_serialize(name.as_bytes()));
    url
}

/// A button that sends the owner's script `action` on `target`, and swaps
/// the open view with the answer.
fn button(action: &str, target: &str, label: &str) -> Markup {
    let mut url = format!("/scripts/{action}/");
    url.extend(form_urlencoded::byte_serialize(target.as_bytes()));
    posts(&url, label)
}

/// A button that posts to `url`, and swaps the open view with the answer.
fn posts(url: &str, label: &str) -> Markup {
    html! {
        button hx-post=(url) hx-target="#plan-view" hx-swap="outerHTML" { (label) }
    }
}

/// `text` with each code point that does not show as a mark (issue 119).
/// A mark is a `span.hidden-char` with the text of `lg script show`. Its
/// style tells it from code that only looks like a mark.
fn marked(text: &str) -> Markup {
    html! {
        @for piece in code_text::pieces(text) {
            @match piece {
                Piece::Plain(plain) => (plain),
                Piece::Hidden(c) => {
                    @let point = format!("U+{:04X}", u32::from(c));
                    span.hidden-char title=(point) { "<" (point) ">" }
                }
            }
        }
    }
}

/// The warning for the marks in `description` and `code`, if any.
fn marks_warning(description: &str, code: &str) -> Option<Markup> {
    let count = code_text::hidden(description) + code_text::hidden(code);
    code_text::warning(count).map(|warning| html! { p.error.marks { (warning) } })
}

/// The document of one item.
fn doc(item: &Item<'_>, network: bool) -> Markup {
    let reach = if network {
        "runs with network access"
    } else {
        "runs with no network"
    };
    match item {
        Item::Draft(draft) => html! {
            article.doc {
                header {
                    h2 { (draft.name) }
                    div.actions {
                        (posts(&format!("/scripts/accept/{}/{}", draft.id, draft.digest), "Accept"))
                        (button("decline", &draft.id.to_string(), "Decline"))
                    }
                }
                p.meta {
                    span.tag { "waiting for you" }
                    " · proposed by littleguy " (when(draft.created_ms))
                    " · " code { (draft.runtime) }
                    @if draft.revises { " · " strong { "replaces the accepted script" } }
                }
                p.error {
                    "Once accepted, a heartbeat may run this code with any arguments, and what it "
                    "changes stays changed. It " (reach) "."
                }
                @if let Some(warning) = marks_warning(&draft.description, &draft.code) { (warning) }
                h3 { "Description" }
                p { (marked(&draft.description)) }
                h3 { "Code" }
                pre.diff { code { (marked(&draft.code)) } }
            }
        },
        Item::Script(script) => html! {
            article.doc {
                header {
                    h2 { (script.name) }
                    div.actions { (button("retire", &script.name, "Retire")) }
                }
                p.meta {
                    span.tag.active { "accepted " (when(script.accepted_ms)) }
                    " · " code { (script.runtime) }
                    " · " code { (script.path) }
                    " · " (reach)
                }
                @match &script.fault {
                    Some(ScriptFault::Changed) => p.error {
                        "Its file no longer matches the hash that you accepted, so it does not "
                        "run. Retire it, or let littleguy propose it again."
                    },
                    Some(fault) => p.error { "It does not run: " (fault) "." },
                    None => {},
                }
                @if let Some(warning) = marks_warning(&script.description, script.code.as_deref().unwrap_or_default()) {
                    (warning)
                }
                h3 { "Description" }
                p { (marked(&script.description)) }
                h3 { "SHA-256" }
                p { code { (script.sha256) } }
                h3 { "Code" }
                @match &script.code {
                    Some(code) => pre.diff { code { (marked(code)) } },
                    None => p.note { "The file does not read." },
                }
            }
        },
    }
}

/// The argv of a run, with the text of `lg scripts` (issue 117). Each
/// entry is in a `bdi`, so right-to-left text in one entry does not change
/// the order of the entries.
fn argv(args: &[String]) -> Markup {
    html! {
        code.argv dir="ltr" {
            "["
            @for (index, arg) in args.iter().enumerate() {
                @if index > 0 { ", " }
                "\"" bdi { (littleguy_core::argv::entry(arg)) } "\""
            }
            "]"
        }
    }
}

/// The run log: what ran, when, with what arguments, and how it ended.
fn run_log(runs: &[ScriptRunEntry]) -> Markup {
    html! {
        section.runs aria-label="Script runs" {
            h3 { "Runs" }
            @if runs.is_empty() {
                p.note { "No script has run yet." }
            } @else {
                table {
                    thead { tr { th { "When" } th { "Script" } th { "Arguments" } th { "Stdin" } th { "Outcome" } } }
                    tbody {
                        @for run in runs {
                            tr {
                                td { (when(run.at_ms)) }
                                td { a href=(script_url(&run.name)) { (run.name) } }
                                td { (argv(&run.args)) }
                                td {
                                    @match &run.stdin {
                                        Some(stdin) => details { summary { (stdin.chars().count()) " chars" } pre { (marked(stdin)) } },
                                        None => span.note { "none" },
                                    }
                                }
                                td { (run.outcome) @if run.duration_ms > 0 { " · " (run.duration_ms) " ms" } }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The scripts tab: the drafts that wait first, then the scripts, with
/// the draft `id` or the script `name` open, or the first item. The run
/// log goes under both. `notice` goes on top of the open item.
pub(super) fn view(
    answer: &Answer,
    id: Option<i64>,
    name: Option<&str>,
    notice: Option<Markup>,
) -> Markup {
    let Answer::Scripts {
        dir,
        network,
        drafts,
        scripts,
        runs,
    } = answer
    else {
        return html! {
            div #plan-view.split {
                section #file.wide { @if let Some(notice) = notice { (notice) } (note(answer)) }
            }
        };
    };
    let items: Vec<(String, Item<'_>)> = drafts
        .iter()
        .map(|draft| (Tab::Scripts.url(Some(draft.id)), Item::Draft(draft)))
        .chain(
            scripts
                .iter()
                .map(|script| (script_url(&script.name), Item::Script(script))),
        )
        .collect();
    let chosen = |item: &Item<'_>| match item {
        Item::Draft(draft) => id == Some(draft.id),
        Item::Script(script) => name == Some(script.name.as_str()),
    };
    let open = items
        .iter()
        .position(|(_, item)| chosen(item))
        .or_else(|| (!items.is_empty()).then_some(0));
    html! {
        div #plan-view.split {
            nav.files aria-label="Scripts" {
                @if items.is_empty() {
                    p.note { "No scripts in " code { (dir) } " yet. littleguy proposes one with propose_script." }
                }
                ul {
                    @for (index, (url, item)) in items.iter().enumerate() {
                        @let current = (open == Some(index)).then_some("page");
                        li {
                            a href=(url) aria-current=[current]
                                hx-get=(url) hx-select="#plan-view" hx-target="#plan-view"
                                hx-swap="outerHTML" hx-push-url="true" {
                                @match item {
                                    Item::Draft(draft) => {
                                        span.path { (draft.name) }
                                        span.dot title="waiting for you" {}
                                    }
                                    Item::Script(script) => {
                                        span.path { (script.name) }
                                        @if let Some(fault) = &script.fault {
                                            span.size { (fault_tag(fault)) }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            section #file {
                @if let Some(notice) = notice { (notice) }
                @match open.and_then(|index| items.get(index)) {
                    Some((_, item)) => (doc(item, *network)),
                    None => p.note { "Nothing to open." },
                }
            }
            (run_log(runs))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_fault_has_its_own_tag() {
        let tags = [
            ScriptFault::Missing {
                dir: String::from("/s"),
            },
            ScriptFault::Changed,
            ScriptFault::Unreadable {
                error: String::from("denied"),
            },
            ScriptFault::NoFolder,
        ]
        .map(|fault| fault_tag(&fault));
        assert_eq!(tags, ["missing", "changed", "unreadable", "no folder"]);
    }
}
