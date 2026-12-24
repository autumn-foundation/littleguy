//! `TOOL001`: a tool whose schema does not say what its text says.

use std::collections::BTreeSet;
use std::ops::Range;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use super::{Pattern, is_in};
use crate::bundle::{Kind, Segment, Tool, Trust};
use crate::diagnostic::{Diagnostic, Span};
use crate::prose::without_blocks;
use crate::rule::Rule;

/// A closed list of choices in prose: "one of `a`, `b`" or "`a` or `b`".
static CHOICES: Pattern = LazyLock::new(|| {
    Regex::new(
        r#"(?i)\b(?:one of|either)\b:?\s*[`"'][\w-]+[`"']|[`"'][\w-]+[`"'](?:,\s*[`"'][\w-]+[`"'])*,?\s*(?:or|\|)\s*[`"'][\w-]+[`"']"#,
    )
    .ok()
});

/// A list that names only some choices.
static OPEN_LIST: Pattern =
    LazyLock::new(|| Regex::new(r"(?i)\b(?:such as|e\.g\.|for example|like)").ok());

/// A property that its text calls required.
static REQUIRED: Pattern = LazyLock::new(|| Regex::new(r"(?i)\A\s*\(?required\b").ok());

/// A name that the text says is a tool.
static NAMED: Pattern = LazyLock::new(|| Regex::new(r"(?i)`([a-z]+(?:_[a-z]+)+)`\s+tool\b").ok());

/// A name that the text says to call.
static CALLED: Pattern =
    LazyLock::new(|| Regex::new(r"(?i)\bcall\s+(?:the\s+)?`([a-z]+(?:_[a-z]+)+)`").ok());

/// Checks the schema of each tool.
pub fn schemas(tools: &[Tool], found: &mut Vec<Diagnostic>) {
    for tool in tools {
        let origin = tool.origin();
        let mut report = |message: String| {
            let span = Span::of("", 0, 0);
            found.push(Diagnostic::new(Rule::Tool001, &origin, span, message));
        };
        object(&tool.schema(), "", &mut report);
    }
}

/// Checks one object schema and the objects inside it.
fn object(schema: &Value, path: &str, report: &mut impl FnMut(String)) {
    let empty = serde_json::Map::new();
    let properties = schema["properties"].as_object().unwrap_or(&empty);
    let required: BTreeSet<&str> = schema["required"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    for name in &required {
        if !properties.contains_key(*name) && !properties.is_empty() {
            report(format!(
                "`{path}{name}` is required, but no property has that name"
            ));
        }
    }
    for (name, property) in properties {
        let description = property["description"].as_str().unwrap_or_default();
        if is_in(&REQUIRED, description) && !required.contains(name.as_str()) {
            report(format!(
                "the text says `{path}{name}` is required, but the schema does not"
            ));
        }
        if is_free_string(property)
            && is_in(&CHOICES, description)
            && !is_in(&OPEN_LIST, description)
        {
            report(format!(
                "the text lists the choices of `{path}{name}`, but the schema takes any string"
            ));
        }
        object(property, &format!("{path}{name}."), report);
        object(&property["items"], &format!("{path}{name}[]."), report);
    }
}

/// Whether `property` takes any string. A composed schema or a reference
/// can hold the choices elsewhere, so it does not count.
fn is_free_string(property: &Value) -> bool {
    property["type"] == "string"
        && [
            "enum", "const", "pattern", "format", "anyOf", "oneOf", "allOf", "not", "if", "$ref",
        ]
        .iter()
        .all(|key| property.get(key).is_none())
}

/// Finds the name of a tool that the catalog does not have. A bundle with
/// no tools has no catalog to check.
pub fn references(segment: &Segment, tools: &[Tool], found: &mut Vec<Diagnostic>) {
    if tools.is_empty() || segment.trust == Trust::Outside || segment.kind == Kind::Other {
        return;
    }
    let names: BTreeSet<&str> = tools.iter().map(|tool| tool.name.as_str()).collect();
    // A masked text has no code span, so the search reads the text without
    // its blocks. A skill also says to call the functions of a library, so
    // only the word "tool" counts there.
    let text = without_blocks(&segment.text);
    let called = CALLED.iter().filter(|_| segment.kind == Kind::Charter);
    let mut places: Vec<Range<usize>> = NAMED
        .iter()
        .chain(called)
        .flat_map(|pattern| pattern.captures_iter(&text))
        .filter_map(|found| found.get(1).map(|name| name.range()))
        .filter(|place| !names.contains(&text[place.clone()]))
        .collect();
    places.sort_by_key(|place| place.start);
    places.dedup();
    for place in places {
        found.push(Diagnostic::new(
            Rule::Tool001,
            &segment.origin,
            Span::of(&segment.text, place.start, place.end),
            format!(
                "the text names the tool `{}`, which the model does not have",
                &text[place]
            ),
        ));
    }
}

/// Each pattern of this module, for the test that compiles them.
#[cfg(test)]
pub const PATTERNS: &[&Pattern] = &[&CHOICES, &OPEN_LIST, &REQUIRED, &NAMED, &CALLED];
