//! The part of a PR body that code writes: the risk of the change and what
//! the reviewers found (ADR `fresh-eyes-before-a-pr`).
//!
//! Names, paths and titles come from the repository or from a model that
//! read it. Each one goes in a code span, so none of them can add a
//! heading, mention a person or close an issue.

use std::fmt::Write as _;

use super::Read;
use super::reviewers::{Report, Severity};
use super::risk::{Measured, Place, Risk, Rows};
use littleguy_core::change_review::MAX_ROUNDS;

/// The comment before the text. A reader of the PR, such as another bot,
/// finds the text by it.
pub const MARK: &str = "<!-- lg:change-review -->";

/// The most reasons, tests and partner files that the PR lists.
const MAX_ROWS: usize = 5;

/// The most characters of one code span.
const MAX_SPAN: usize = 200;

/// `text` as one code span.
fn span(text: &str) -> String {
    let plain: String = text
        .chars()
        .map(|c| if c == '`' { '\'' } else { c })
        .collect();
    let one = plain.split_whitespace().collect::<Vec<_>>().join(" ");
    format!(
        "`{}`",
        crate::projects::cut(&one, MAX_SPAN).replace('\n', " ")
    )
}

/// The first 12 characters of a commit id.
fn short(head: &str) -> &str {
    head.get(..12).unwrap_or(head)
}

/// `n` and the word for it.
fn counted(n: u64, one: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {one}s")
    }
}

/// A row as an item of a list.
fn item(out: &mut String, place: &Place) {
    let _ = write!(out, "\n- {}", span(&place.what));
    if let Some(at) = &place.at {
        let _ = write!(out, " at {}", span(at));
    }
}

/// The rows in one line, and how many more there are.
fn inline(rows: &Rows) -> String {
    let shown: Vec<String> = rows
        .rows
        .iter()
        .take(MAX_ROWS)
        .map(|place| span(&place.what))
        .collect();
    let more = rows.total.saturating_sub(shown.len() as u64);
    let mut out = shown.join(", ");
    if more > 0 {
        let _ = write!(out, " and {more} more");
    }
    out
}

fn measured(out: &mut String, found: &Measured, head: &str) {
    let _ = write!(out, "**Risk: {}**", found.level.replace(['*', '\n'], ""));
    if let Some(score) = found.score {
        let _ = write!(out, ", score {score} of 100");
        if let Some(past) = found.past {
            let _ = write!(out, " against {}", counted(past, "past change"));
        }
    }
    let _ = write!(
        out,
        ". {} added in {}, with {} and {}. Measured by `eg risk` at `{}`.",
        counted(found.production, "production line"),
        counted(found.files, "file"),
        counted(found.tests, "test line"),
        counted(found.other, "other line"),
        short(head),
    );
    if found.reasons.total > 0 {
        out.push_str("\n\nWhy to look closer:");
        for place in found.reasons.rows.iter().take(MAX_ROWS) {
            item(out, place);
        }
        let more = found
            .reasons
            .total
            .saturating_sub(found.reasons.rows.len().min(MAX_ROWS) as u64);
        if more > 0 {
            let _ = write!(out, "\n- and {more} more");
        }
    }
    for (label, rows) in [
        ("Tests that reach the changed functions", &found.run),
        ("Usually changed together, but not here", &found.missing),
        ("Not known", &found.unknowns),
    ] {
        if rows.total > 0 {
            let _ = write!(out, "\n\n{label}: {}.", inline(rows));
        }
    }
    out.push_str(
        "\n\nThe score ranks the size of the change. It is a review priority, not the \
         probability of a bug.",
    );
}

fn findings(out: &mut String, reports: &[Report]) {
    let mut all: Vec<_> = reports
        .iter()
        .flat_map(|report| report.findings.iter().map(move |found| (report, found)))
        .collect();
    all.sort_by_key(|(_, found)| found.severity);
    if all.is_empty() {
        out.push_str(" No finding.");
        return;
    }
    let high = all
        .iter()
        .filter(|(_, found)| found.severity == Severity::High)
        .count();
    let _ = write!(
        out,
        " {}, {high} of them high. The text above says which ones the author left, and why.",
        counted(all.len() as u64, "finding")
    );
    for (report, found) in all {
        let place = found.line.map_or_else(
            || found.path.clone(),
            |line| format!("{}:{line}", found.path),
        );
        let _ = write!(
            out,
            "\n- {}, {}: {} at {}",
            found.severity.name(),
            report.angle.name(),
            span(&found.title),
            span(&place)
        );
    }
}

/// The text of `read` under the body of a PR of `head`.
#[must_use]
pub fn text(read: &Read, head: &str) -> String {
    let mut out = format!("{MARK}\n---\n");
    match &read.risk {
        Some(Risk::Measured(found)) => {
            measured(&mut out, found, &read.head);
            out.push_str("\n\n");
        }
        Some(Risk::Unmeasured(why)) => {
            let _ = write!(out, "**Risk: not measured**. {}\n\n", span(why));
        }
        None => {}
    }
    let (answered, failed): (Vec<&Report>, Vec<&Report>) = read
        .reports
        .iter()
        .partition(|report| report.failed.is_none());
    let names = |reports: &[&Report]| {
        reports
            .iter()
            .map(|report| report.angle.name())
            .collect::<Vec<_>>()
            .join(", ")
    };
    if answered.is_empty() {
        out.push_str("**Review: none**. No reviewer answered.");
    } else {
        let _ = write!(
            out,
            "**Review: round {} of {MAX_ROUNDS}** at `{}`, by {} with a fresh context ({}).",
            read.round,
            short(&read.head),
            counted(answered.len() as u64, "reviewer"),
            names(&answered),
        );
        if !failed.is_empty() {
            let _ = write!(out, " No answer from: {}.", names(&failed));
        }
        findings(&mut out, &read.reports);
    }
    if read.head != head {
        let _ = write!(
            out,
            "\n\nThe head `{}` is newer than this review, and the rounds are used up. Read the \
             commits after `{}` with care.",
            short(head),
            short(&read.head)
        );
    }
    out
}

#[cfg(test)]
mod tests;
