//! One finding of the linter.

use std::fmt;

use serde::Serialize;

use crate::rule::Rule;

/// How sure a finding is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    /// A lead for the writer. The text may be right as it is.
    Warn,
    /// A bug that the text or the request proves. `lg-lint` exits with 1.
    Error,
}

impl fmt::Display for Severity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Warn => "warn",
            Self::Error => "error",
        })
    }
}

/// A byte range of the text that a finding is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Span {
    /// The first byte.
    pub start: usize,
    /// The byte after the last one.
    pub end: usize,
    /// The line of `start`, from 1.
    pub line: usize,
}

impl Span {
    /// The range `start..end` of `text`.
    pub(crate) fn of(text: &str, start: usize, end: usize) -> Self {
        let before = text.as_bytes().iter().take(start);
        Self {
            start,
            end,
            line: 1 + before.filter(|byte| **byte == b'\n').count(),
        }
    }
}

/// One finding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Diagnostic {
    /// The rule. Its id is stable.
    pub rule: Rule,
    /// How sure the finding is.
    pub severity: Severity,
    /// The file, the part of the request or the tool, such as `AGENTS.md`
    /// or `tool note`.
    pub origin: String,
    /// The place in the text of `origin`. The place in a tool is a place in
    /// its description, or 0 when the finding is about its schema.
    pub span: Span,
    /// What is wrong.
    pub message: String,
    /// What to do about it.
    pub hint: &'static str,
    /// Where the rule comes from.
    pub evidence: &'static str,
}

impl Diagnostic {
    pub(crate) fn new(rule: Rule, origin: &str, span: Span, message: String) -> Self {
        Self {
            rule,
            severity: rule.severity(),
            origin: origin.to_owned(),
            span,
            message,
            hint: rule.hint(),
            evidence: rule.evidence(),
        }
    }
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}:{}: {} [{}] {}\n    hint: {}\n    evidence: {}",
            self.origin,
            self.span.line,
            self.severity,
            self.rule,
            self.message,
            self.hint,
            self.evidence
        )
    }
}
