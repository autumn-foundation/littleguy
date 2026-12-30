//! The mutant gate kernel (ADR `a-test-proves-its-kills`): whether the tests
//! of a branch catch a fault that the tests of its base miss.
//!
//! The daemon runs the same mutants of the code under test in two arms: the
//! `old` suite and the `new` suite. Each mutant ends with one [`Outcome`]
//! per arm. The kernel decides from the outcomes alone:
//!
//! - A mutant counts when both arms end it `caught` or `missed`.
//! - `lost`: the old suite catches it, and the new suite misses it.
//! - `gained`: the old suite misses it, and the new suite catches it.
//! - `Unmeasured` when the baseline of the new arm fails, or no mutant
//!   counts. `NoGain` when a kill is lost, or no kill is gained. `Gain`
//!   otherwise.
//!
//! `formal/verus/src/mutant_gate.rs` proves that `Gain` means `lost == 0`
//! and `gained > 0`, that `Unmeasured` comes first, and that no count
//! overflows. Each body between the mirror markers matches the proof.
//! `verus_mirror` fails when they drift.

use serde::{Deserialize, Serialize};

/// What one arm did with one mutant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// A test failed on the mutant.
    Caught,
    /// Each test passed on the mutant.
    Missed,
    /// The tests ran past the time limit.
    Timeout,
    /// The mutant did not build.
    Unviable,
}

impl Outcome {
    /// The name that the store and the tools use.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Caught => "caught",
            Self::Missed => "missed",
            Self::Timeout => "timeout",
            Self::Unviable => "unviable",
        }
    }

    /// The outcome of `label`.
    #[must_use]
    pub fn from_label(label: &str) -> Option<Self> {
        [Self::Caught, Self::Missed, Self::Timeout, Self::Unviable]
            .into_iter()
            .find(|outcome| outcome.label() == label)
    }
}

/// What the gate says of a branch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// The run measured nothing.
    Unmeasured,
    /// The tests lost a kill, or gained none.
    NoGain,
    /// The tests lost no kill and gained at least one.
    Gain,
}

impl Verdict {
    /// The name that the store and the tools use.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Unmeasured => "unmeasured",
            Self::NoGain => "no_gain",
            Self::Gain => "gain",
        }
    }

    /// The verdict of `label`.
    #[must_use]
    pub fn from_label(label: &str) -> Option<Self> {
        [Self::Unmeasured, Self::NoGain, Self::Gain]
            .into_iter()
            .find(|verdict| verdict.label() == label)
    }
}

/// Whether the mutant counts: both arms end it caught or missed.
#[must_use]
#[expect(clippy::match_like_matches_macro, reason = "Verus reads a plain match")]
pub const fn counts(old: Outcome, new: Outcome) -> bool {
    // mirror-begin counts
    let old_ok = match old {
        Outcome::Caught => true,
        Outcome::Missed => true,
        _ => false,
    };
    let new_ok = match new {
        Outcome::Caught => true,
        Outcome::Missed => true,
        _ => false,
    };
    old_ok && new_ok
    // mirror-end counts
}

/// Whether the new suite lost the kill of the old suite.
#[must_use]
#[expect(clippy::match_like_matches_macro, reason = "Verus reads a plain match")]
pub const fn is_lost(old: Outcome, new: Outcome) -> bool {
    // mirror-begin is_lost
    match (old, new) {
        (Outcome::Caught, Outcome::Missed) => true,
        _ => false,
    }
    // mirror-end is_lost
}

/// Whether the new suite gained a kill that the old suite missed.
#[must_use]
#[expect(clippy::match_like_matches_macro, reason = "Verus reads a plain match")]
pub const fn is_gained(old: Outcome, new: Outcome) -> bool {
    // mirror-begin is_gained
    match (old, new) {
        (Outcome::Missed, Outcome::Caught) => true,
        _ => false,
    }
    // mirror-end is_gained
}

/// The pairs from `i` to the end of the shorter arm that count.
#[must_use]
pub fn counted_from(old: &[Outcome], new: &[Outcome], i: usize) -> u32 {
    // mirror-begin counted_from
    if i >= old.len() || i >= new.len() {
        0
    } else {
        let rest = counted_from(old, new, i + 1);
        if counts(old[i], new[i]) && rest < u32::MAX {
            rest + 1
        } else {
            rest
        }
    }
    // mirror-end counted_from
}

/// The pairs from `i` to the end of the shorter arm that lost a kill.
#[must_use]
pub fn lost_from(old: &[Outcome], new: &[Outcome], i: usize) -> u32 {
    // mirror-begin lost_from
    if i >= old.len() || i >= new.len() {
        0
    } else {
        let rest = lost_from(old, new, i + 1);
        if is_lost(old[i], new[i]) && rest < u32::MAX {
            rest + 1
        } else {
            rest
        }
    }
    // mirror-end lost_from
}

/// The pairs from `i` to the end of the shorter arm that gained a kill.
#[must_use]
pub fn gained_from(old: &[Outcome], new: &[Outcome], i: usize) -> u32 {
    // mirror-begin gained_from
    if i >= old.len() || i >= new.len() {
        0
    } else {
        let rest = gained_from(old, new, i + 1);
        if is_gained(old[i], new[i]) && rest < u32::MAX {
            rest + 1
        } else {
            rest
        }
    }
    // mirror-end gained_from
}

/// The verdict from the baseline of the new arm and the three counts.
#[must_use]
pub const fn verdict(baseline_ok: bool, counted: u32, lost: u32, gained: u32) -> Verdict {
    // mirror-begin verdict
    if !baseline_ok || counted == 0 {
        Verdict::Unmeasured
    } else if lost > 0 || gained == 0 {
        Verdict::NoGain
    } else {
        Verdict::Gain
    }
    // mirror-end verdict
}

/// The verdict of a run that built only a part of the code.
///
/// A mutant in a part that no arm built ends as missed in both, and a kill
/// can come from a test that no arm built. So such a run can show a gain, and
/// it never holds a branch back.
#[must_use]
#[expect(
    clippy::match_wildcard_for_single_variants,
    reason = "Verus reads the same match"
)]
pub const fn part_verdict(baseline_ok: bool, counted: u32, lost: u32, gained: u32) -> Verdict {
    // mirror-begin part_verdict
    match verdict(baseline_ok, counted, lost, gained) {
        Verdict::Gain => Verdict::Gain,
        _ => Verdict::Unmeasured,
    }
    // mirror-end part_verdict
}

/// The verdict and the counts of a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Judgement {
    /// What the gate says.
    pub verdict: Verdict,
    /// The mutants that count.
    pub counted: u32,
    /// The kills that the new suite lost.
    pub lost: u32,
    /// The kills that the new suite gained.
    pub gained: u32,
}

/// The judgement of the paired outcomes `old[i]` and `new[i]`, when the
/// baseline of the new arm is `baseline_ok`. The judgement skips a pair
/// past the end of the shorter arm.
#[must_use]
pub fn judge(baseline_ok: bool, old: &[Outcome], new: &[Outcome]) -> Judgement {
    let counted = counted_from(old, new, 0);
    let lost = lost_from(old, new, 0);
    let gained = gained_from(old, new, 0);
    Judgement {
        verdict: verdict(baseline_ok, counted, lost, gained),
        counted,
        lost,
        gained,
    }
}

#[cfg(test)]
mod tests;
