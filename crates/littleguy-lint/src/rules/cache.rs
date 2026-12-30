//! `CACHE001` and `CACHE002`: a stable prefix.
//!
//! A provider cache matches a request from its first byte. The tools come
//! first, then the parts in order. So one byte that changes makes every
//! later byte a miss.

use std::sync::LazyLock;

use super::{Pattern, hole, matches};
use crate::bundle::{Kind, PromptBundle, Stability, Tool};
use crate::diagnostic::{Diagnostic, Span};
use crate::prose::without_blocks;
use crate::rule::Rule;

/// A hole of a template that takes another value on each request.
static VOLATILE_HOLE: Pattern = LazyLock::new(|| {
    hole(
        "now|clock|(?:current_)?(?:date|time|datetime|timestamp)|today|uuid|nonce|request_id|session_id|memory|memories|plan",
    )
});

/// Text that changes and comes before text that does not.
pub fn order(bundle: &PromptBundle, found: &mut Vec<Diagnostic>) {
    let last_static = bundle
        .segments
        .iter()
        .rposition(|segment| segment.stability == Stability::Static && !segment.text.is_empty());
    let Some(last_static) = last_static else {
        return;
    };
    for (index, segment) in bundle.segments.iter().enumerate() {
        if segment.stability == Stability::Volatile && index < last_static {
            let after = &bundle.segments[last_static].origin;
            found.push(Diagnostic::new(
                Rule::Cache001,
                &segment.origin,
                Span::of(&segment.text, 0, segment.text.len()),
                format!("this part can change on each request, and the static part `{after}` comes after it"),
            ));
        }
        // Only a charter is a template. No program fills a brace in an
        // AGENTS.md or a skill, so a brace there is an example.
        if segment.stability != Stability::Static || segment.kind != Kind::Charter {
            continue;
        }
        // A hole in a code block can be an example, so it proves nothing.
        for hole in matches(&VOLATILE_HOLE, &without_blocks(&segment.text)) {
            let has_static_after =
                index < last_static || !segment.text[hole.end()..].trim().is_empty();
            if has_static_after {
                found.push(Diagnostic::new(
                    Rule::Cache001,
                    &segment.origin,
                    Span::of(&segment.text, hole.start(), hole.end()),
                    format!(
                        "`{}` changes on each request, and static text comes after it",
                        hole.as_str()
                    ),
                ));
            }
        }
    }
}

/// The first place where the names that both lists have come in another
/// order: the old name there, then the new one.
///
/// A name that comes or goes is a real change of the prompt, not an
/// unstable order. The order of the rest still counts.
fn moved(old: &[String], new: &[String]) -> Option<(String, String)> {
    old.iter()
        .filter(|name| new.contains(name))
        .zip(new.iter().filter(|name| old.contains(name)))
        .find(|(was, is)| was != is)
        .map(|(was, is)| (was.clone(), is.clone()))
}

/// The names of the static parts, in order.
fn static_parts(bundle: &PromptBundle) -> Vec<String> {
    bundle
        .segments
        .iter()
        .filter(|segment| segment.stability == Stability::Static)
        .map(|segment| segment.origin.clone())
        .collect()
}

/// What differs between two renders of one prompt.
pub fn drift(first: &PromptBundle, second: &PromptBundle, found: &mut Vec<Diagnostic>) {
    tools_drift(&first.tools, &second.tools, found);
    if let Some((was, is)) = moved(&static_parts(first), &static_parts(second)) {
        found.push(Diagnostic::new(
            Rule::Cache001,
            &is,
            Span::of("", 0, 0),
            format!("the order of the static parts changed: `{is}` is where `{was}` was"),
        ));
    }
    for segment in &second.segments {
        let before = first
            .segments
            .iter()
            .find(|other| other.origin == segment.origin);
        let Some(before) = before else { continue };
        if segment.stability != Stability::Static {
            continue;
        }
        if before.role != segment.role {
            found.push(Diagnostic::new(
                Rule::Cache001,
                &segment.origin,
                Span::of(&segment.text, 0, segment.text.len()),
                format!(
                    "this part is static, but its role changed from `{}` to `{}`",
                    before.role, segment.role
                ),
            ));
        }
        if before.text == segment.text {
            continue;
        }
        let same = common_prefix(&before.text, &segment.text);
        found.push(Diagnostic::new(
            Rule::Cache001,
            &segment.origin,
            Span::of(&segment.text, same, segment.text.len()),
            String::from("this part is static, but its text changed between the two renders"),
        ));
    }
}

/// The tools that both renders have, in another order or as other bytes.
fn tools_drift(first: &[Tool], second: &[Tool], found: &mut Vec<Diagnostic>) {
    let names =
        |tools: &[Tool]| -> Vec<String> { tools.iter().map(|tool| tool.name.clone()).collect() };
    if let Some((was, is)) = moved(&names(first), &names(second)) {
        found.push(Diagnostic::new(
            Rule::Cache002,
            "tools",
            Span::of("", 0, 0),
            format!("the order of the tools changed: `{is}` is where `{was}` was"),
        ));
    }
    for tool in second {
        let Some(before) = first.iter().find(|other| other.name == tool.name) else {
            continue;
        };
        let same_value = before.schema() == tool.schema();
        if same_value && before.input_schema.get() != tool.input_schema.get() {
            found.push(Diagnostic::new(
                Rule::Cache002,
                &tool.origin(),
                Span::of("", 0, 0),
                String::from("the schema means the same, but its bytes changed"),
            ));
        } else if !same_value || before.description != tool.description {
            found.push(Diagnostic::new(
                Rule::Cache002,
                &tool.origin(),
                Span::of("", 0, 0),
                String::from("the definition of the tool changed between the two renders"),
            ));
        }
    }
}

/// The length of the longest common prefix that ends between characters.
fn common_prefix(a: &str, b: &str) -> usize {
    a.char_indices()
        .zip(b.chars())
        .find(|((_, left), right)| left != right)
        .map_or_else(|| a.len().min(b.len()), |((at, _), _)| at)
}

/// Each pattern of this module, for the test that compiles them.
#[cfg(test)]
pub const PATTERNS: &[&Pattern] = &[&VOLATILE_HOLE];
