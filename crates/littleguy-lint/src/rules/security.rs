//! `SEC001`: outside text with the weight of an instruction.

use std::sync::LazyLock;

use regex::Regex;

use super::{Pattern, matches};
use crate::bundle::{Kind, PromptBundle, Role, Segment, Trust};
use crate::diagnostic::{Diagnostic, Span};
use crate::rule::Rule;

/// A hole of a system template that takes text from outside.
static OUTSIDE_HOLE: Pattern = LazyLock::new(|| {
    Regex::new(
        r"(?i)(?:\{\{?|\$\{?|<%=?)\s*(?:web_?page|page_(?:text|content)|web_?fetch|fetched\w*|board_?(?:feed|posts?)|search_results?|tool_(?:output|result)s?|file_contents?|email_body|untrusted\w*)\s*(?:\}\}?|%>|\b)",
    )
    .ok()
});

/// The opening tag or fence that a marked text starts with.
static OPENING: Pattern =
    LazyLock::new(|| Regex::new(r"\A\s*(?:<([A-Za-z][\w-]*)[^<>]*>|(`{3,}|~{3,}))").ok());

/// Checks the place and the marks of outside text.
pub fn check(bundle: &PromptBundle, found: &mut Vec<Diagnostic>) {
    for segment in &bundle.segments {
        let whole = Span::of(&segment.text, 0, segment.text.len());
        if segment.trust == Trust::Outside {
            let message = match segment.role {
                Role::System => Some("text from outside is in the system prompt"),
                Role::User if !is_marked(&segment.text) => {
                    Some("text from outside is in a user message with no marks around it")
                }
                // The API marks a tool result as data by itself.
                Role::User | Role::Assistant | Role::Tool => None,
            };
            if let Some(message) = message {
                found.push(Diagnostic::new(
                    Rule::Sec001,
                    &segment.origin,
                    whole,
                    String::from(message),
                ));
            }
        } else if is_template(segment) {
            for hole in matches(&OUTSIDE_HOLE, &segment.text) {
                found.push(Diagnostic::new(
                    Rule::Sec001,
                    &segment.origin,
                    Span::of(&segment.text, hole.start(), hole.end()),
                    format!(
                        "`{}` puts outside text into the system prompt",
                        hole.as_str()
                    ),
                ));
            }
        }
    }
}

fn is_template(segment: &Segment) -> bool {
    segment.role == Role::System && segment.kind == Kind::Charter
}

/// Whether one tag pair or fence holds the whole text, and the text inside
/// does not close it early.
fn is_marked(text: &str) -> bool {
    let Some(opening) = OPENING.as_ref().and_then(|regex| regex.captures(text)) else {
        return false;
    };
    let close = opening.get(1).map_or_else(
        || opening.get(2).map(|fence| fence.as_str().to_owned()),
        |tag| Some(format!("</{}>", tag.as_str())),
    );
    let Some((close, start)) = close.zip(opening.get(0).map(|whole| whole.end())) else {
        return false;
    };
    text[start..]
        .trim_end()
        .strip_suffix(&close)
        .is_some_and(|inside| !inside.to_lowercase().contains(&close.to_lowercase()))
}

/// Each pattern of this module, for the test that compiles them.
#[cfg(test)]
pub const PATTERNS: &[&Pattern] = &[&OUTSIDE_HOLE, &OPENING];
