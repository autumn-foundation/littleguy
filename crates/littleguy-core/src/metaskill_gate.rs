//! The metaskill gate kernel (ADR `a-metaskill-writes-the-skill`): whether
//! an edit of one section of the metaskill fixed more than it broke.
//!
//! The daemon runs each eval case in fresh trials. The `with` arm writes
//! its task skills from the edited metaskill, and the `without` arm from
//! the metaskill in use. Each trial scores from 0 to
//! [`skill_gate::FULL`]. The kernel decides from the scores alone:
//!
//! - A case is fixed when its `with` mean is above its `without` mean by
//!   more than the margin, and broken when it is below by more than the
//!   margin. Otherwise it holds.
//! - `Unmeasured` when a case has fewer scores than the trials asked, or
//!   the trials asked are under [`skill_gate::MIN_TRIALS`].
//! - `Gain` when more than twice as many cases are fixed as broken, and at
//!   least one case is fixed. This is the rule of the GSO paper (arXiv
//!   2609.39148).
//! - `NoGain` otherwise.
//!
//! A mean compares as exact integers: `a / an > b / bn + m` is
//! `a * bn > b * an + m * an * bn`. The counts are `u32` and the sums
//! `u64`, so each product fits in `u128`.
//!
//! `formal/verus/src/metaskill_gate.rs` proves that the comparisons are
//! the plain reading of the means, that no case is both fixed and broken,
//! and that a `Gain` always means that the ratio holds. Each body between
//! the mirror markers matches the proof. `verus_mirror` fails when they
//! drift.

use crate::skill_gate::{self, CaseScores, Verdict};

/// The most eval cases of an edit that the agent writes.
pub const MAX_OWN_CASES: usize = skill_gate::MAX_CASES;

/// The most kept cases of `skill_evals` that an edit runs too. They are
/// the held-out set: the agent did not write them for this edit.
pub const MAX_KEPT_CASES: usize = 10;

/// The most kept cases that a comparison of the skill modes runs. Each
/// case costs a trial per arm per round, so the bound keeps one
/// comparison inside a day of trials.
pub const MAX_COMPARED_CASES: usize = 30;

/// What one case says of an edit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    /// The edit raised the mean of the case by more than the margin.
    Fixed,
    /// The edit lowered the mean of the case by more than the margin.
    Broken,
    /// The edit moved the mean of the case by the margin or less.
    Held,
}

/// Whether the mean `a_sum / a_n` is above the mean `b_sum / b_n` by more
/// than `margin`. An empty side has no mean: `false`.
#[must_use]
pub const fn above_by(a_sum: u64, a_n: u32, b_sum: u64, b_n: u32, margin: u32) -> bool {
    // mirror-begin above_by
    a_n > 0
        && b_n > 0
        && (a_sum as u128) * (b_n as u128)
            > (b_sum as u128) * (a_n as u128) + (margin as u128) * (a_n as u128) * (b_n as u128)
    // mirror-end above_by
}

/// The mark of one case from its sums and counts.
#[must_use]
pub const fn mark(
    with_sum: u64,
    with_n: u32,
    without_sum: u64,
    without_n: u32,
    margin: u32,
) -> Mark {
    // mirror-begin mark
    if above_by(with_sum, with_n, without_sum, without_n, margin) {
        Mark::Fixed
    } else if above_by(without_sum, without_n, with_sum, with_n, margin) {
        Mark::Broken
    } else {
        Mark::Held
    }
    // mirror-end mark
}

/// Whether `fixed` and `broken` make a gain: at least one fixed case, and
/// more than twice as many fixed cases as broken ones.
#[must_use]
pub const fn ratio_holds(fixed: u32, broken: u32) -> bool {
    // mirror-begin ratio_holds
    fixed >= 1 && (fixed as u64) > 2 * (broken as u64)
    // mirror-end ratio_holds
}

/// The verdict from whether the edit was measured, and its counts.
#[must_use]
pub const fn verdict(measured: bool, fixed: u32, broken: u32) -> Verdict {
    // mirror-begin verdict
    if !measured {
        Verdict::Unmeasured
    } else if ratio_holds(fixed, broken) {
        Verdict::Gain
    } else {
        Verdict::NoGain
    }
    // mirror-end verdict
}

/// The verdict of an edit, its counts and its means.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Judgement {
    /// What the gate says.
    pub verdict: Verdict,
    /// The cases that the edit fixed.
    pub fixed: u32,
    /// The cases that the edit broke.
    pub broken: u32,
    /// The cases that held.
    pub held: u32,
    /// The mean of the `with` trials over every case, from 0 to
    /// [`skill_gate::FULL`]. `None` with no trial.
    pub with_mean: Option<u32>,
    /// The mean of the `without` trials.
    pub without_mean: Option<u32>,
}

impl Judgement {
    /// The note of the run, for the owner: the counts of the cases.
    #[must_use]
    pub fn note(&self) -> String {
        format!(
            "fixed {}, broken {}, held {} of {} cases",
            self.fixed,
            self.broken,
            self.held,
            self.fixed
                .saturating_add(self.broken)
                .saturating_add(self.held)
        )
    }
}

/// The judgement of `cases`, each asked for `trials` trials per arm, with
/// a `margin` in the units of [`skill_gate::FULL`].
#[must_use]
pub fn judge(cases: &[CaseScores], trials: u32, margin: u32) -> Judgement {
    let want = usize::try_from(trials).unwrap_or(usize::MAX);
    let measured = trials >= skill_gate::MIN_TRIALS
        && !cases.is_empty()
        && cases
            .iter()
            .all(|case| case.with.len() >= want && case.without.len() >= want);
    let count = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
    let (mut fixed, mut broken, mut held) = (0_u32, 0_u32, 0_u32);
    let (mut with_sum, mut with_n, mut without_sum, mut without_n) = (0_u64, 0_u64, 0_u64, 0_u64);
    for case in cases {
        let case_with = skill_gate::sum_from(&case.with, 0);
        let case_without = skill_gate::sum_from(&case.without, 0);
        let (wn, on) = (count(case.with.len()), count(case.without.len()));
        match mark(case_with, wn, case_without, on, margin) {
            Mark::Fixed => fixed = fixed.saturating_add(1),
            Mark::Broken => broken = broken.saturating_add(1),
            Mark::Held => held = held.saturating_add(1),
        }
        with_sum = with_sum.saturating_add(case_with);
        with_n = with_n.saturating_add(u64::from(wn));
        without_sum = without_sum.saturating_add(case_without);
        without_n = without_n.saturating_add(u64::from(on));
    }
    let mean = |sum: u64, n: u64| {
        sum.checked_div(n)
            .map(|mean| u32::try_from(mean).unwrap_or(u32::MAX))
    };
    Judgement {
        verdict: verdict(measured, fixed, broken),
        fixed,
        broken,
        held,
        with_mean: mean(with_sum, with_n),
        without_mean: mean(without_sum, without_n),
    }
}

#[cfg(test)]
mod tests;
