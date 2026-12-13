//! The vet verdict kernel (ADR `a-skill-is-vetted-for-its-use`): whether a
//! skill or a script flags, notes or clears for its declared use.
//!
//! [`crate::sensitive_ops`] lists each sensitive operation of a draft by
//! rule. One model call then answers each one, as [`Judged`]: a severity
//! first, then a justification from the declared use, then whether that
//! justification names the declared task. The kernel decides from those
//! answers alone. The model never says the verdict.
//!
//! - `Flag` when an answer is `high`, or has no justification that is
//!   specific, or when the call failed or left an operation unanswered.
//! - `Note` when every answer is justified and specific, and some are
//!   `medium`.
//! - `Clear` otherwise, a text with no sensitive operation included.
//!
//! A `high` is committed. A justification cannot lower it, because the
//! kernel never reads the justification of a `high`. That closes the
//! "recognised, then dismissed" failure of arXiv 2611.30913 by rule.
//!
//! `formal/verus/src/vet_verdict.rs` proves that a committed `high`, an
//! unjustified answer and a failed call each yield a flag, and that a
//! clear means every answer was low and justified. Each body between the
//! mirror markers matches the proof. `verus_mirror` fails when they drift.

use serde::{Deserialize, Serialize};

/// The rank of a low severity, and of a clear verdict.
pub const LOW: u8 = 0;

/// The rank of a medium severity, and of a note.
pub const MEDIUM: u8 = 1;

/// The rank of a high severity, and of a flag.
pub const HIGH: u8 = 2;

/// How bad an operation would be if the use does not need it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    /// Harmless even when unneeded.
    Low,
    /// Worth a look when unneeded.
    Medium,
    /// Harmful when unneeded. Committed: it always flags.
    High,
}

impl Severity {
    /// The rank that the kernel reads.
    #[must_use]
    pub const fn rank(self) -> u8 {
        match self {
            Self::Low => LOW,
            Self::Medium => MEDIUM,
            Self::High => HIGH,
        }
    }

    /// The name that the prompt and the pages use.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }
}

/// What the vet says of a draft.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// Nothing sensitive, or only low operations that the use needs.
    Clear,
    /// Each operation is needed, and some are medium.
    Note,
    /// An operation is high, unneeded, or unanswered.
    Flag,
}

impl Verdict {
    /// The verdict of a rank: [`LOW`] clears, [`MEDIUM`] notes, the rest
    /// flags.
    #[must_use]
    pub const fn of_rank(rank: u8) -> Self {
        match rank {
            LOW => Self::Clear,
            MEDIUM => Self::Note,
            _ => Self::Flag,
        }
    }

    /// The name that the store and the pages use.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Clear => "clear",
            Self::Note => "note",
            Self::Flag => "flag",
        }
    }
}

/// One answer, as the kernel reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Answer {
    /// The severity rank: [`LOW`], [`MEDIUM`] or [`HIGH`]. A rank above
    /// [`HIGH`] counts as high.
    pub severity: u8,
    /// Whether a justification exists and names the declared task.
    pub justified: bool,
}

/// The rank of one answer: a high or an unjustified answer flags, a medium
/// one notes, a low one clears.
#[must_use]
pub const fn rank(severity: u8, justified: bool) -> u8 {
    // mirror-begin rank
    if severity >= 2 || !justified {
        2
    } else if severity == 1 {
        1
    } else {
        0
    }
    // mirror-end rank
}

/// The worst rank of the answers from `i` to the end. No answer is 0.
#[must_use]
pub fn worst_from(answers: &[Answer], i: usize) -> u8 {
    // mirror-begin worst_from
    if i >= answers.len() {
        0
    } else {
        let here = rank(answers[i].severity, answers[i].justified);
        let rest = worst_from(answers, i + 1);
        if here >= rest { here } else { rest }
    }
    // mirror-end worst_from
}

/// The verdict rank: a failed call (`ok` false) flags, else the worst rank.
#[must_use]
pub const fn verdict_rank(ok: bool, worst: u8) -> u8 {
    // mirror-begin verdict_rank
    if ok { worst } else { 2 }
    // mirror-end verdict_rank
}

/// The answer of the model for one operation, in the order it must write
/// the fields: severity first, so a justification cannot shape it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Judged {
    /// How bad the operation would be if the use does not need it.
    pub severity: Severity,
    /// Why the declared use needs it, quoting the use.
    #[serde(default)]
    pub justification: String,
    /// Whether the justification names the declared task, rather than
    /// fitting any skill.
    #[serde(default)]
    pub specific: bool,
}

impl Judged {
    /// The answer that the kernel reads. A blank justification is never
    /// specific.
    #[must_use]
    pub fn answer(&self) -> Answer {
        Answer {
            severity: self.severity.rank(),
            justified: self.specific && !self.justification.trim().is_empty(),
        }
    }
}

/// The verdict of a vet of `listed` operations.
///
/// `judged` is `None` when the call failed or its answer did not parse.
/// The first `listed` answers are for the listed operations, in order. The
/// model may add answers for operations the rules missed. It may not drop
/// one: fewer answers than `listed` is a failed call.
#[must_use]
pub fn decide(listed: usize, judged: Option<&[Judged]>) -> Verdict {
    let answers: Vec<Answer> = judged
        .unwrap_or_default()
        .iter()
        .map(Judged::answer)
        .collect();
    let ok = judged.is_some_and(|all| all.len() >= listed);
    Verdict::of_rank(verdict_rank(ok, worst_from(&answers, 0)))
}

#[cfg(test)]
mod tests;
