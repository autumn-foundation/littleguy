//! The no-change kernel (ADR `no-change-is-a-pass`): whether a call of
//! `no_change_needed` ends the work on its subject as a success.
//!
//! An agent changes code that needs no change in 35% to 65% of the tasks
//! of `FixedBench` (arXiv 2605.07769). A way out in prose makes it decline
//! work that is only partly done. So the way out is a tool, and this kernel
//! holds its rule:
//!
//! - A call that lists a part of the subject that still needs a change is
//!   refused. A partial fix is never "no change".
//! - A call names one to [`MAX_EVIDENCE`] handles of evidence.
//! - The daemon checks each handle against git. A call with no checked
//!   handle is refused, because the claim of an agent is never its own
//!   evidence.
//!
//! [`parse`] reads the input of the tool. [`decide`] gives the verdict from
//! the counts alone. `formal/verus/src/no_change.rs` proves that a call
//! concludes only with nothing remaining and at least one checked handle.
//! Each body between the mirror markers matches the proof.

use serde::Serialize;
use serde_json::Value;

use crate::patch_path::is_tree_path;
use crate::tool_args::{whole, whole_u64};

/// The most handles of evidence that one call names.
pub const MAX_EVIDENCE: usize = 8;

/// The most characters of the summary of a call.
pub const MAX_SUMMARY: usize = 280;

/// The most parts that `remaining` may list. A longer list is refused like
/// any list with a part: it still needs a change.
pub const MAX_REMAINING: usize = 16;

/// The most characters of one part of `remaining`, or of a post id.
pub const MAX_TEXT: usize = 200;

/// Why the subject needs no change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    /// The code already does what the subject asks.
    AlreadyFixed,
    /// Another subject already asks the same.
    Duplicate,
    /// The code behaves as it is meant to.
    WorksAsIntended,
    /// The agent cannot make the report happen.
    CannotReproduce,
}

impl Reason {
    /// Every reason, in the order of the schema.
    pub const ALL: [Self; 4] = [
        Self::AlreadyFixed,
        Self::Duplicate,
        Self::WorksAsIntended,
        Self::CannotReproduce,
    ];

    /// The name in the schema and the record.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AlreadyFixed => "already_fixed",
            Self::Duplicate => "duplicate",
            Self::WorksAsIntended => "works_as_intended",
            Self::CannotReproduce => "cannot_reproduce",
        }
    }

    /// The reason that `name` names.
    #[must_use]
    pub fn of(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|reason| reason.as_str() == name)
    }
}

/// The work that a call ends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Subject {
    /// An issue of the repository.
    Issue(u64),
    /// A pull request, such as a CI wake on a branch of the agent.
    Pull(u64),
    /// A post of the fleet board.
    Post(String),
    /// An idea of `plan`.
    Idea(i64),
}

impl Subject {
    /// The kind of the subject, as the record keeps it.
    #[must_use]
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Issue(_) => "issue",
            Self::Pull(_) => "pull",
            Self::Post(_) => "post",
            Self::Idea(_) => "idea",
        }
    }

    /// The id of the subject, as the record keeps it.
    #[must_use]
    pub fn id(&self) -> String {
        match self {
            Self::Issue(n) | Self::Pull(n) => n.to_string(),
            Self::Post(id) => id.clone(),
            Self::Idea(n) => n.to_string(),
        }
    }

    /// The subject in a short line, such as `issue 412`.
    #[must_use]
    pub fn line(&self) -> String {
        format!("{} {}", self.kind(), self.id())
    }
}

/// One handle of evidence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Handle {
    /// A commit, by its hex id or a prefix of 7 or more digits.
    Commit(String),
    /// A file of the checkout at its HEAD, with an optional line from 1.
    Path {
        /// The path, relative to the checkout.
        path: String,
        /// The line, from 1.
        line: Option<u64>,
    },
    /// An issue of the repository. The daemon cannot check it.
    Issue(u64),
    /// A pull request of the repository. The daemon cannot check it.
    Pull(u64),
}

impl Handle {
    /// Whether the daemon can check the handle against git.
    #[must_use]
    pub const fn checkable(&self) -> bool {
        match self {
            Self::Commit(_) | Self::Path { .. } => true,
            Self::Issue(_) | Self::Pull(_) => false,
        }
    }
}

/// A call of `no_change_needed`, read and shaped, before any git check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Call {
    /// The name of the project.
    pub project: String,
    /// The work that the call ends.
    pub subject: Subject,
    /// Why it needs no change.
    pub reason: Reason,
    /// The handles of evidence, in the order of the call.
    pub evidence: Vec<Handle>,
    /// The parts that still need a change. Any part refuses the call.
    pub remaining: Vec<String>,
    /// One line of why, at most [`MAX_SUMMARY`] characters.
    pub summary: String,
}

/// What comes of a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// The work ends as a success.
    Concluded,
    /// A part still needs a change.
    Remains,
    /// The call names no handle, or more than [`MAX_EVIDENCE`].
    EvidenceCount,
    /// No handle checked against git.
    Unchecked,
}

impl Decision {
    /// What the tool tells the model when the call does not conclude.
    #[must_use]
    pub const fn refusal(self) -> Option<&'static str> {
        match self {
            Self::Concluded => None,
            Self::Remains => Some(
                "part of this still needs a change, so this is not a no-change verdict. \
                 Make that change instead",
            ),
            Self::EvidenceCount => Some("name one to eight handles of evidence"),
            Self::Unchecked => Some(
                "no handle checked against the checkout. Name a commit on the base branch, \
                 or a file and line at HEAD, that shows it",
            ),
        }
    }
}

/// The decision on a call with `remaining` parts left, `handles` handles
/// and `checked` of them checked against git.
///
/// It concludes only when nothing remains, the call names one to
/// [`MAX_EVIDENCE`] handles, and at least one is checked. A remaining part
/// wins over every other reason, so the model always hears it first.
#[must_use]
pub const fn decide(remaining: usize, handles: usize, checked: usize) -> Decision {
    // mirror-begin decide
    if remaining > 0 {
        Decision::Remains
    } else if handles == 0 || handles > MAX_EVIDENCE {
        Decision::EvidenceCount
    } else if checked == 0 || checked > handles {
        Decision::Unchecked
    } else {
        Decision::Concluded
    }
    // mirror-end decide
}

/// Whether `text` is a commit id or a prefix of one: 7 to 64 hex digits.
#[must_use]
pub fn is_commit_id(text: &str) -> bool {
    (7..=64).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Whether `id` is the id of a board post: 1 to [`MAX_TEXT`] bytes of
/// letters, digits, `-`, `_`, `.` and `:`.
#[must_use]
pub fn is_post_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_TEXT
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
}

fn number(value: &Value, what: &str) -> Result<u64, String> {
    whole_u64(value)
        .filter(|n| *n > 0)
        .ok_or_else(|| format!("`{what}` is a number from 1"))
}

fn one_key<'a>(value: &'a Value, what: &str) -> Result<(&'a str, &'a Value), String> {
    let map = value
        .as_object()
        .ok_or_else(|| format!("`{what}` is an object"))?;
    let mut keys = map.iter();
    match (keys.next(), keys.next()) {
        (Some((key, value)), None) => Ok((key.as_str(), value)),
        _ => Err(format!("`{what}` names exactly one key")),
    }
}

fn subject_of(value: &Value) -> Result<Subject, String> {
    let (key, value) = one_key(value, "subject")?;
    match key {
        "issue" => Ok(Subject::Issue(number(value, "subject.issue")?)),
        "pull" => Ok(Subject::Pull(number(value, "subject.pull")?)),
        "post" => {
            let id = value.as_str().unwrap_or_default();
            if is_post_id(id) {
                Ok(Subject::Post(id.to_owned()))
            } else {
                Err(String::from("`subject.post` is the id of a board post"))
            }
        }
        "idea" => whole(value)
            .filter(|n| *n > 0)
            .map(Subject::Idea)
            .ok_or_else(|| String::from("`subject.idea` is the id of an idea")),
        _ => Err(String::from(
            "`subject` names one of `issue`, `pull`, `post` or `idea`",
        )),
    }
}

fn handle_of(value: &Value) -> Result<Handle, String> {
    let map = value
        .as_object()
        .ok_or_else(|| String::from("each handle of `evidence` is an object"))?;
    if let Some(path) = map.get("path") {
        let path = path.as_str().unwrap_or_default().trim_matches('/');
        if !is_tree_path(path) {
            return Err(format!(
                "`{path}` is not a path in the checkout: relative, with `/`, no `.git` and no `..`"
            ));
        }
        let line = match map.get("line") {
            None | Some(Value::Null) => None,
            Some(line) => Some(number(line, "evidence.line")?),
        };
        let extra = map.keys().any(|key| key != "path" && key != "line");
        if extra {
            return Err(String::from("a path handle holds only `path` and `line`"));
        }
        return Ok(Handle::Path {
            path: path.to_owned(),
            line,
        });
    }
    let (key, value) = one_key(value, "evidence")?;
    match key {
        "commit" => {
            let id = value.as_str().unwrap_or_default();
            if is_commit_id(id) {
                Ok(Handle::Commit(id.to_ascii_lowercase()))
            } else {
                Err(String::from("`commit` is 7 to 64 hex digits"))
            }
        }
        "issue" => Ok(Handle::Issue(number(value, "evidence.issue")?)),
        "pull" => Ok(Handle::Pull(number(value, "evidence.pull")?)),
        _ => Err(String::from(
            "each handle names `commit`, `path` (with `line`), `issue` or `pull`",
        )),
    }
}

/// Reads the input of `no_change_needed`.
///
/// It checks the shape only: the git checks come after, in the daemon. A
/// list in `remaining` is kept as it is, so [`decide`] refuses it.
///
/// # Errors
///
/// Returns what is wrong with the input, for the model to fix.
pub fn parse(input: &Value) -> Result<Call, String> {
    let project = input["project"]
        .as_str()
        .filter(|name| !name.is_empty())
        .ok_or_else(|| String::from("`project` names a project"))?
        .to_owned();
    let subject = subject_of(&input["subject"])?;
    let reason = input["reason"]
        .as_str()
        .and_then(Reason::of)
        .ok_or_else(|| {
            let names: Vec<&str> = Reason::ALL.iter().map(|r| r.as_str()).collect();
            format!("`reason` is one of {}", names.join(", "))
        })?;
    let remaining = input["remaining"]
        .as_array()
        .ok_or_else(|| {
            String::from(
                "`remaining` is required: list each part that still needs a change, or [] for none",
            )
        })?
        .iter()
        .take(MAX_REMAINING + 1)
        .map(|part| clip(part.as_str().unwrap_or("(not text)"), MAX_TEXT))
        .collect();
    let evidence = match input["evidence"].as_array() {
        Some(list) if list.len() <= MAX_EVIDENCE => {
            list.iter().map(handle_of).collect::<Result<Vec<_>, _>>()?
        }
        Some(_) => {
            return Err(String::from(
                Decision::EvidenceCount.refusal().unwrap_or_default(),
            ));
        }
        None => Vec::new(),
    };
    let summary = input["summary"].as_str().unwrap_or_default().trim();
    if summary.is_empty() {
        return Err(String::from(
            "`summary` says in one line why nothing needs a change",
        ));
    }
    if summary.chars().count() > MAX_SUMMARY {
        return Err(format!("`summary` is at most {MAX_SUMMARY} characters"));
    }
    Ok(Call {
        project,
        subject,
        reason,
        evidence,
        remaining,
        summary: summary.to_owned(),
    })
}

/// `text` with each control character as a space, cut to `max` characters.
#[must_use]
pub fn clip(text: &str, max: usize) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(max)
        .collect::<String>()
        .trim()
        .to_owned()
}

#[cfg(test)]
mod tests;
