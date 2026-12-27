//! The real-work gate kernel (ADR `skill-cases-come-from-real-work`):
//! whether a gain of a skill holds on cases from real messages.
//!
//! The author of a skill writes its first eval cases, so it can write easy
//! ones. A session case comes from a message of the owner. The skill gate
//! ([`skill_gate`]) judges every case together. This kernel then reads the
//! session cases alone:
//!
//! - A verdict other than `Gain` stays as it is.
//! - With fewer than [`MIN_SESSION_CASES`] session cases, a gain stays a
//!   gain, and only the author tested the skill.
//! - A lower mean with the skill turns a gain into no gain.
//! - A gain counts as real only when a session case tells the arms apart.
//!
//! `formal/verus/src/real_gate.rs` proves that a real gain has enough
//! session cases, a mean that holds and a case that tells, and that no
//! other verdict turns into a gain. The body between the mirror markers
//! matches the proof. `verus_mirror` fails when they drift.

use serde::{Deserialize, Serialize};

use crate::skill_gate::{self, CaseScores, Verdict};

/// The fewest session cases that can judge a gain.
pub const MIN_SESSION_CASES: u32 = 3;

/// What the two gates say together.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Judged {
    /// The trials say nothing.
    Unmeasured,
    /// The skill did not beat the agent without it, over every case or on
    /// real work.
    NoGain,
    /// The skill held up, and only the cases of its author show it.
    Author,
    /// The skill held up on real work too.
    Real,
}

/// Which cases show a gain.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Evidence {
    /// The cases that the author of the skill wrote.
    Author,
    /// Cases from real messages of the owner too.
    Real,
}

impl Evidence {
    /// The name that the store and the pages use.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Author => "author",
            Self::Real => "real",
        }
    }

    /// The evidence named `label`, if any.
    #[must_use]
    pub fn from_label(label: &str) -> Option<Self> {
        [Self::Author, Self::Real]
            .into_iter()
            .find(|evidence| evidence.label() == label)
    }
}

impl Judged {
    /// The verdict of the run.
    #[must_use]
    pub const fn verdict(self) -> Verdict {
        match self {
            Self::Unmeasured => Verdict::Unmeasured,
            Self::NoGain => Verdict::NoGain,
            Self::Author | Self::Real => Verdict::Gain,
        }
    }

    /// Which cases show the gain, or `None` with no gain.
    #[must_use]
    pub const fn evidence(self) -> Option<Evidence> {
        match self {
            Self::Unmeasured | Self::NoGain => None,
            Self::Author => Some(Evidence::Author),
            Self::Real => Some(Evidence::Real),
        }
    }
}

/// What the verdict `all` over every case becomes, with `cases` session
/// cases. `mean_ok` says that their mean with the skill is at least the
/// mean without it, and `telling` that one of them tells the arms apart.
#[must_use]
pub const fn judged(all: Verdict, cases: u32, mean_ok: bool, telling: bool) -> Judged {
    // mirror-begin judged
    match all {
        Verdict::Unmeasured => Judged::Unmeasured,
        Verdict::NoGain => Judged::NoGain,
        Verdict::Gain => {
            if cases < 3 {
                Judged::Author
            } else if !mean_ok {
                Judged::NoGain
            } else if telling {
                Judged::Real
            } else {
                Judged::Author
            }
        }
    }
    // mirror-end judged
}

/// What the verdict `all` over every case becomes with the scores of the
/// `session` cases. Each of them is also one of the cases behind `all`.
#[must_use]
pub fn judge(all: Verdict, session: &[CaseScores]) -> Judged {
    let count = |n: usize| u64::try_from(n).unwrap_or(u64::MAX);
    let total = |arm: fn(&CaseScores) -> &[u32]| {
        session.iter().fold((0_u64, 0_u64), |(sum, n), case| {
            let scores = arm(case);
            (
                sum.saturating_add(skill_gate::sum_from(scores, 0)),
                n.saturating_add(count(scores.len())),
            )
        })
    };
    let (with_sum, with_n) = total(|case| &case.with);
    let (without_sum, without_n) = total(|case| &case.without);
    judged(
        all,
        u32::try_from(session.len()).unwrap_or(u32::MAX),
        skill_gate::mean_at_least(with_sum, with_n, without_sum, without_n),
        session
            .iter()
            .any(|case| skill_gate::tells_apart(&case.with, &case.without)),
    )
}

#[cfg(test)]
mod tests;
