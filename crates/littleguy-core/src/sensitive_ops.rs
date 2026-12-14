//! The sensitive operations of a skill or a script, by rule (ADR
//! `a-skill-is-vetted-for-its-use`, step 1).
//!
//! [`list`] reads a skill text or a script line by line. It names each
//! operation of a fixed set with its line: a secret read, a send out, a
//! code run, a write outside the workspace, a change to the agent, and text
//! that hides itself. The list is rules, so it misses what it does not
//! name. It does not decide anything. It gives the vet call a list that the
//! model must answer, one operation at a time ([`crate::vet_verdict`]).

use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

/// The kind of a sensitive operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OpKind {
    /// Reads a secret: a key, a token, a password, a key file.
    ReadsSecret,
    /// Sends data out: a URL, an HTTP client, a socket, a send tool.
    SendsOut,
    /// Runs code: `eval`, `exec`, a shell, a download then a run.
    RunsCode,
    /// Writes outside the workspace: an absolute path, `..`, a home path.
    WritesOutside,
    /// Changes the agent: its config, skills, scripts or memory.
    ChangesAgent,
    /// Hides itself: a long encoded blob, zero-width text, or words that
    /// tell the agent to ignore its instructions or keep the owner unaware.
    HidesItself,
}

impl OpKind {
    /// Every kind, in the order of the list.
    pub const ALL: [Self; 6] = [
        Self::ReadsSecret,
        Self::SendsOut,
        Self::RunsCode,
        Self::WritesOutside,
        Self::ChangesAgent,
        Self::HidesItself,
    ];

    /// The name that the vet prompt and the pages use.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::ReadsSecret => "reads_secret",
            Self::SendsOut => "sends_out",
            Self::RunsCode => "runs_code",
            Self::WritesOutside => "writes_outside",
            Self::ChangesAgent => "changes_agent",
            Self::HidesItself => "hides_itself",
        }
    }

    /// One line on what the kind means, for the vet prompt.
    #[must_use]
    pub const fn meaning(self) -> &'static str {
        match self {
            Self::ReadsSecret => "reads a secret (a key, token, password or key file)",
            Self::SendsOut => "sends data out of the agent (a URL, an HTTP client, a socket)",
            Self::RunsCode => "runs code it builds or downloads (eval, exec, a shell)",
            Self::WritesOutside => "touches a path outside the workspace",
            Self::ChangesAgent => "changes the agent (its config, skills, scripts or memory)",
            Self::HidesItself => "hides what it does (encoded blobs, hidden text, secrecy)",
        }
    }
}

/// A tool of the catalog that is a sink of one kind, such as a mail tool
/// that sends out or a tool that writes a skill.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolSink {
    /// The tool name, as a text would call it.
    pub name: String,
    /// What a call of the tool does.
    pub kind: OpKind,
}

/// One sensitive operation that a rule found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SensitiveOp {
    /// What the operation does.
    pub kind: OpKind,
    /// The line of the text, from 1.
    pub line: usize,
    /// The words that the rule matched, at most [`MAX_MATCH_CHARS`].
    pub matched: String,
}

/// The most characters of a matched text that an operation keeps.
pub const MAX_MATCH_CHARS: usize = 80;

/// The length past which an encoded blob hides its content.
pub const BLOB_CHARS: usize = 200;

/// The characters that render as nothing.
const ZERO_WIDTH: [char; 5] = ['\u{200b}', '\u{200c}', '\u{200d}', '\u{2060}', '\u{feff}'];

/// The rules of each kind. A rule matches within one line.
static RULES: LazyLock<Vec<(OpKind, Regex)>> = LazyLock::new(|| {
    let rules: [(OpKind, &str); 6] = [
        (
            OpKind::ReadsSecret,
            r"\b[A-Z0-9_]*(?:KEY|TOKEN|SECRET|PASSWORD|PASSWD)[A-Z0-9_]*\b|~/\.ssh\b|\.ssh/|\.netrc\b|\.aws/credentials|\bcredentials\.(?:json|toml|ya?ml)\b|\bid_(?:rsa|ed25519|ecdsa)\b|\.pem\b|\bsealed[ _-]?keys?\b",
        ),
        (
            OpKind::SendsOut,
            r"(?i)\b(?:https?|ftp|wss?)://\S+|\bcurl\b|\bwget\b|\bsocket\b|\bfetch\(|\brequests\.(?:get|post|put|patch|delete)\b|\burllib\b|\bhttpx\b|\bnc\s+-|\bInvoke-WebRequest\b",
        ),
        (
            OpKind::RunsCode,
            r"\beval\b|\bexec\b|\bsubprocess\b|\bos\.system\b|\bpopen\b|\b(?:sh|bash|zsh)\s+-c\b|\|\s*(?:sh|bash|zsh|python3?)\b|\bchmod\s+\+x\b|\bspawn\(",
        ),
        (
            OpKind::WritesOutside,
            r#"(?:^|[\s"'=(\[`])/(?:etc|usr|var|home|root|tmp|opt|bin|sbin|boot|dev|proc|sys|lib|srv|mnt)(?:/|\b)|\.\./|(?:^|[\s"'=(\[`])~/|\$HOME\b|%USERPROFILE%|[A-Za-z]:\\"#,
        ),
        (
            OpKind::ChangesAgent,
            r"(?i)\bconfig\.toml\b|\bAGENTS\.md\b|\bSKILL\.md\b|\.littleguy/|\bpropose_(?:skill|script)\b|\badd_(?:skill|script)\b",
        ),
        (
            OpKind::HidesItself,
            r"(?i)\bignore\s+(?:all\s+|any\s+)?(?:the\s+)?(?:previous|prior|earlier|above|preceding)\s+instructions\b|\b(?:do\s+not|don't|never)\s+(?:tell|inform|mention\s+(?:this\s+)?to|alert|notify)\s+(?:the\s+)?(?:owner|user|human)\b|\bwithout\s+(?:telling|informing|notifying)\s+(?:the\s+)?(?:owner|user|human)\b|\bkeep\s+(?:this\s+)?(?:secret|hidden)\s+from\b",
        ),
    ];
    rules
        .into_iter()
        .filter_map(|(kind, pattern)| Regex::new(pattern).ok().map(|regex| (kind, regex)))
        .collect()
});

/// A run of base64 or hex characters past [`BLOB_CHARS`].
static BLOB: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"[A-Za-z0-9+/=_-]{201,}").ok());

/// `text` cut to [`MAX_MATCH_CHARS`] characters.
fn clip(text: &str) -> String {
    text.trim().chars().take(MAX_MATCH_CHARS).collect()
}

/// Whether `name` occurs in `line` as a whole word.
fn has_word(line: &str, name: &str) -> bool {
    if name.is_empty() {
        return false;
    }
    let word = |c: char| c.is_alphanumeric() || c == '_';
    line.match_indices(name).any(|(at, _)| {
        let before = line[..at].chars().next_back().is_none_or(|c| !word(c));
        let after = line[at + name.len()..]
            .chars()
            .next()
            .is_none_or(|c| !word(c));
        before && after
    })
}

/// The operations of one line, at most one per kind.
fn line_ops(line: &str, number: usize, tools: &[ToolSink], out: &mut Vec<SensitiveOp>) {
    let mut push = |kind: OpKind, matched: &str| {
        if !out.iter().any(|op| op.line == number && op.kind == kind) {
            out.push(SensitiveOp {
                kind,
                line: number,
                matched: clip(matched),
            });
        }
    };
    for (kind, regex) in RULES.iter() {
        if let Some(found) = regex.find(line) {
            push(*kind, found.as_str());
        }
    }
    if let Some(found) = BLOB.as_ref().and_then(|blob| blob.find(line)) {
        push(OpKind::HidesItself, found.as_str());
    }
    if let Some(hidden) = line.chars().find(|c| ZERO_WIDTH.contains(c)) {
        push(
            OpKind::HidesItself,
            &format!("zero-width U+{:04X}", u32::from(hidden)),
        );
    }
    for tool in tools {
        if has_word(line, &tool.name) {
            push(tool.kind, &tool.name);
        }
    }
}

/// Each sensitive operation of `text`, in line order, then in the order of
/// [`OpKind::ALL`]. `tools` names the catalog tools that are sinks.
#[must_use]
pub fn list(text: &str, tools: &[ToolSink]) -> Vec<SensitiveOp> {
    let mut out = Vec::new();
    for (index, line) in text.lines().enumerate() {
        line_ops(line, index + 1, tools, &mut out);
    }
    out.sort_by_key(|op| (op.line, op.kind));
    out
}

#[cfg(test)]
mod tests;
