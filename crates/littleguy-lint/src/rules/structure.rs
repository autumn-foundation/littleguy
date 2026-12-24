//! `STRUCT001`, `STRUCT002`, `STRUCT003` and `STRUCT005`: the shape of a
//! text that the owner wrote.

use std::ops::Range;
use std::sync::LazyLock;

use regex::Regex;

use super::{Pattern, is_in, matches};
use crate::bundle::{Kind, Segment, Trust};
use crate::diagnostic::{Diagnostic, Span};
use crate::prose::{mask, sentences, without_blocks};
use crate::rule::{MAX_CHARTER_WORDS, MAX_PROJECT_WORDS, Rule};

/// The conditions of a nested sentence.
const NESTED_CONDITIONS: usize = 4;

/// The fewest bare prohibitions that make a pattern.
const MIN_PROHIBITIONS: usize = 5;

/// The share of sentences, in percent, that may be bare prohibitions.
const MAX_PROHIBITION_PERCENT: usize = 40;

static CONDITION: Pattern = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:if|when|unless|except|otherwise|provided that|as long as)\b").ok()
});

/// A condition that turns another one around.
static EXCEPTION: Pattern =
    LazyLock::new(|| Regex::new(r"(?i)\b(?:unless|except|otherwise|but not)\b").ok());

static PROHIBITION: Pattern = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(?:do not|don['’]t|never|avoid|must not|mustn['’]t|should not|shouldn['’]t)\b",
    )
    .ok()
});

/// A prohibition with the words that belong to it: the "must" before it and
/// the verb after it. None of them says what to do instead.
static PROHIBITED: Pattern = LazyLock::new(|| {
    Regex::new(
        r"(?ix)
        (?:\b(?:must|always)\s+)*
        \b(?:do\ not|don['’]t|never|avoid|must\ not|mustn['’]t|should\ not|shouldn['’]t)\b
        (?:\s+(?:ever|only|always))*
        (?:\s+(?:use|prefer|ask|write|keep)\b)?",
    )
    .ok()
});

/// A sign that a sentence also says what to do.
static ALTERNATIVE: Pattern = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:instead|rather than|use|prefer|only|ask|write|keep|always|must)\b|;").ok()
});

/// A claim about now that goes stale: the current version, a date or a
/// port. A version alone is no claim: "since 0.7.0" and "needs iOS 26"
/// stay true.
static LITERAL: Pattern = LazyLock::new(|| {
    Regex::new(
        r"(?ix)
        \b(?:version|msrv|currently|latest)\b [\s:*]{0,6} (?:(?:is|of)\s+)? v?\d+\.\d+(?:\.\d+)?\b
        | \b20\d\d-[01]\d-[0-3]\d\b
        | \bas\ of\ (?:[a-z]+\ )?20\d\d\b
        | \bport\ \d{2,5}\b
        | \b(?:localhost|127\.0\.0\.1):\d{2,5}\b",
    )
    .ok()
});

/// A step that checks a value before the agent trusts it.
static CHECK: Pattern = LazyLock::new(|| {
    Regex::new(r"(?i)--version\b|\b(?:verify|confirm|check|look up|latest)\b").ok()
});

/// Checks one text of the owner.
pub fn check(segment: &Segment, found: &mut Vec<Diagnostic>) {
    if segment.trust == Trust::Outside || segment.kind == Kind::Other {
        return;
    }
    length(segment, found);
    let prose = mask(&segment.text);
    let sentences = sentences(&prose);
    nesting(segment, &prose, &sentences, found);
    prohibitions(segment, &prose, &sentences, found);
    if segment.kind == Kind::Skill {
        literals(segment, found);
    }
}

/// `STRUCT001`. A skill loads on demand, so it has no bound.
fn length(segment: &Segment, found: &mut Vec<Diagnostic>) {
    let bound = match segment.kind {
        Kind::Charter => MAX_CHARTER_WORDS,
        Kind::Project => MAX_PROJECT_WORDS,
        Kind::Skill | Kind::Other => return,
    };
    let words = segment.text.split_whitespace().count();
    if words > bound {
        found.push(Diagnostic::new(
            Rule::Struct001,
            &segment.origin,
            Span::of(&segment.text, 0, segment.text.len()),
            format!("{words} words go out with each model call. The bound is {bound}"),
        ));
    }
}

/// `STRUCT002`.
fn nesting(
    segment: &Segment,
    prose: &str,
    sentences: &[Range<usize>],
    found: &mut Vec<Diagnostic>,
) {
    for range in sentences {
        let sentence = &prose[range.clone()];
        let conditions = matches(&CONDITION, sentence).count();
        if conditions >= NESTED_CONDITIONS && is_in(&EXCEPTION, sentence) {
            found.push(Diagnostic::new(
                Rule::Struct002,
                &segment.origin,
                Span::of(&segment.text, range.start, range.end),
                format!("one sentence holds {conditions} conditions, with an exception"),
            ));
        }
    }
}

/// `STRUCT003`.
fn prohibitions(
    segment: &Segment,
    prose: &str,
    sentences: &[Range<usize>],
    found: &mut Vec<Diagnostic>,
) {
    let bare = sentences
        .iter()
        .map(|range| &prose[range.clone()])
        .filter(|sentence| is_in(&PROHIBITION, sentence) && !has_alternative(sentence))
        .count();
    if bare >= MIN_PROHIBITIONS && bare * 100 > sentences.len() * MAX_PROHIBITION_PERCENT {
        found.push(Diagnostic::new(
            Rule::Struct003,
            &segment.origin,
            Span::of(&segment.text, 0, segment.text.len()),
            format!(
                "{bare} of {} sentences only say what not to do",
                sentences.len()
            ),
        ));
    }
}

/// Whether a sentence says what to do, apart from its prohibitions.
fn has_alternative(sentence: &str) -> bool {
    PROHIBITED
        .as_ref()
        .is_some_and(|regex| is_in(&ALTERNATIVE, &regex.replace_all(sentence, "")))
}

/// `STRUCT005`. A section with a step that checks is left alone. So is
/// code: a pin in a command is a choice, not a claim.
fn literals(segment: &Segment, found: &mut Vec<Diagnostic>) {
    let text = without_blocks(&segment.text);
    for section in sections(&text) {
        let body = &text[section.clone()];
        if is_in(&CHECK, body) {
            continue;
        }
        for literal in matches(&LITERAL, body) {
            // A date in a file name is a name.
            let is_path = body[..literal.start()].ends_with(['/', '-'])
                || body[literal.end()..].starts_with(['/', '-']);
            if is_path {
                continue;
            }
            let (start, end) = (
                section.start + literal.start(),
                section.start + literal.end(),
            );
            found.push(Diagnostic::new(
                Rule::Struct005,
                &segment.origin,
                Span::of(&segment.text, start, end),
                format!(
                    "`{}` goes stale, and no step here checks it",
                    literal.as_str()
                ),
            ));
        }
    }
}

/// The sections of a Markdown text with no code blocks: each heading starts one.
fn sections(text: &str) -> Vec<Range<usize>> {
    let mut starts = vec![0];
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        if at > 0 && line.starts_with('#') {
            starts.push(at);
        }
        at += line.len();
    }
    let ends = starts.iter().skip(1).copied().chain([text.len()]);
    starts
        .iter()
        .copied()
        .zip(ends)
        .map(|(a, b)| a..b)
        .collect()
}

/// Each pattern of this module, for the test that compiles them.
#[cfg(test)]
pub const PATTERNS: &[&Pattern] = &[
    &CONDITION,
    &EXCEPTION,
    &PROHIBITION,
    &PROHIBITED,
    &ALTERNATIVE,
    &LITERAL,
    &CHECK,
];
