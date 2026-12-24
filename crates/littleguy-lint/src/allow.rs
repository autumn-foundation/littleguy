//! The inline opt-out: `<!-- lg-lint: allow(STRUCT001) -->`.
//!
//! The comment covers its own line and the next line with text. A rule
//! about the whole text, such as its length, has no line, so the comment
//! covers it from anywhere in the text.

use std::sync::LazyLock;

use regex::Regex;

use crate::bundle::{PromptBundle, Trust};
use crate::diagnostic::Diagnostic;

static ALLOW: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"<!--\s*lg-lint:\s*allow\(([A-Z0-9,\s]*)\)\s*-->").ok());

/// The rules that one comment allows, and the lines it covers.
struct Allowed<'a> {
    rules: Vec<&'a str>,
    first: usize,
    last: usize,
}

/// The allow comments of `text`.
fn comments(text: &str) -> Vec<Allowed<'_>> {
    let Some(allow) = ALLOW.as_ref() else {
        return Vec::new();
    };
    text.lines()
        .enumerate()
        .flat_map(|(index, line)| allow.captures_iter(line).map(move |found| (index, found)))
        .filter_map(|(index, found)| {
            let next = text
                .lines()
                .skip(index + 1)
                .position(|line| !line.trim().is_empty());
            Some(Allowed {
                rules: found.get(1)?.as_str().split(',').map(str::trim).collect(),
                first: index + 1,
                last: next.map_or(index + 1, |gap| index + 2 + gap),
            })
        })
        .collect()
}

/// `found` without the findings that the owner allows. Outside text allows
/// nothing: its writer is not the owner.
pub fn filter(bundle: &PromptBundle, found: Vec<Diagnostic>) -> Vec<Diagnostic> {
    let allowed: Vec<(&str, Vec<Allowed<'_>>)> = bundle
        .segments
        .iter()
        .chain(&bundle.skills)
        .filter(|segment| segment.trust == Trust::Owner)
        .map(|segment| (segment.origin.as_str(), comments(&segment.text)))
        .collect();
    let is_allowed = |finding: &Diagnostic| {
        allowed
            .iter()
            .filter(|(origin, _)| *origin == finding.origin)
            .flat_map(|(_, comments)| comments)
            .filter(|comment| comment.rules.contains(&finding.rule.id()))
            .any(|comment| {
                finding.rule.is_whole_text()
                    || (comment.first..=comment.last).contains(&finding.span.line)
            })
    };
    found
        .into_iter()
        .filter(|finding| !is_allowed(finding))
        .collect()
}
