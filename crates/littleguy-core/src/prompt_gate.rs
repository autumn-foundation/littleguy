//! The prompt gate kernel (ADR `a-prompt-edit-proves-itself`): whether a
//! prompt edit beat the prompt that runs now, on held-out cases.
//!
//! Each held-out case runs in fresh trials, some under the candidate
//! overlay and some under the base. Each trial scores from 0 to
//! [`FULL`](crate::skill_gate::FULL). The kernel decides from the scores
//! and the prompt lengths alone, with no model:
//!
//! - `Unmeasured` when a case has fewer scores than the trials asked, or
//!   the trials asked are under [`MIN_TRIALS`](crate::skill_gate::MIN_TRIALS).
//! - `NoGain` when a do-no-harm case is broken, whatever the other cases
//!   say (ADR `a-kept-skill-improves`).
//! - `Gain` when at least one case is fixed and the fixed cases are more
//!   than twice the broken ones. A case is fixed when its candidate mean is
//!   above its base mean by more than the margin. It is broken when it is
//!   below by more than the margin.
//! - `Trim` when no case is broken and the candidate prompt is at most 90%
//!   as long as the base prompt. The length is its own verdict, not a
//!   weight on the score.
//! - `NoGain` otherwise.
//!
//! Each comparison is exact integer arithmetic in `u128`, as in
//! [`skill_gate`](crate::skill_gate).
//!
//! `formal/verus/src/prompt_gate.rs` proves that each function is the plain
//! reading of its rule, that a `Gain` always means the ratio, that a `Trim`
//! always means no broken case and the length bound, and that `Unmeasured`
//! comes first. Each body between the mirror markers matches the proof.
//! `verus_mirror` fails when they drift.

use serde::{Deserialize, Serialize};

use crate::skill_gate::{FULL, MIN_TRIALS, sum_from};

/// What the gate says of a prompt edit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// Too few trials to say anything.
    Unmeasured,
    /// The edit did not beat the base.
    NoGain,
    /// The edit broke no case and made the prompt shorter.
    Trim,
    /// The edit fixed more than twice as many cases as it broke.
    Gain,
}

impl Verdict {
    /// The name that the store and the pages use.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Unmeasured => "unmeasured",
            Self::NoGain => "no_gain",
            Self::Trim => "trim",
            Self::Gain => "gain",
        }
    }

    /// The verdict of `label`, or `None`.
    #[must_use]
    pub fn from_label(label: &str) -> Option<Self> {
        match label {
            "unmeasured" => Some(Self::Unmeasured),
            "no_gain" => Some(Self::NoGain),
            "trim" => Some(Self::Trim),
            "gain" => Some(Self::Gain),
            _ => None,
        }
    }

    /// Whether the owner may activate an edit with this verdict.
    #[must_use]
    pub const fn adoptable(self) -> bool {
        matches!(self, Self::Gain | Self::Trim)
    }
}

/// Whether the candidate mean `c_sum / c_n` is above the base mean
/// `b_sum / b_n` by more than `margin`. An empty side is never fixed.
#[must_use]
pub const fn fixed(c_sum: u64, c_n: u32, b_sum: u64, b_n: u32, margin: u32) -> bool {
    // mirror-begin fixed
    c_n > 0
        && b_n > 0
        && (c_sum as u128) * (b_n as u128)
            > ((b_sum as u128) + (margin as u128) * (b_n as u128)) * (c_n as u128)
    // mirror-end fixed
}

/// Whether the candidate mean `c_sum / c_n` is below the base mean
/// `b_sum / b_n` by more than `margin`. An empty side is never broken.
#[must_use]
pub const fn broken(c_sum: u64, c_n: u32, b_sum: u64, b_n: u32, margin: u32) -> bool {
    // mirror-begin broken
    c_n > 0
        && b_n > 0
        && ((c_sum as u128) + (margin as u128) * (c_n as u128)) * (b_n as u128)
            < (b_sum as u128) * (c_n as u128)
    // mirror-end broken
}

/// Whether a prompt of `candidate` characters is at most 90% as long as
/// one of `base` characters.
#[must_use]
pub const fn shorter(candidate: u64, base: u64) -> bool {
    // mirror-begin shorter
    (candidate as u128) * 10 <= (base as u128) * 9
    // mirror-end shorter
}

/// Whether a candidate passes the train screen: its mean is above the
/// base mean, or equal to it with a `shorter` prompt.
#[must_use]
pub const fn passes_screen(c_sum: u64, c_n: u64, b_sum: u64, b_n: u64, shorter: bool) -> bool {
    // mirror-begin passes_screen
    c_n > 0
        && b_n > 0
        && ((c_sum as u128) * (b_n as u128) > (b_sum as u128) * (c_n as u128)
            || (shorter && (c_sum as u128) * (b_n as u128) == (b_sum as u128) * (c_n as u128)))
    // mirror-end passes_screen
}

/// The verdict from its facts: whether every case was measured, whether a
/// do-no-harm case is broken, the count of fixed and of broken cases, and
/// whether the candidate is `shorter`.
#[must_use]
pub const fn verdict(
    measured: bool,
    harmed: bool,
    fixed: u32,
    broken: u32,
    shorter: bool,
) -> Verdict {
    // mirror-begin verdict
    if !measured {
        Verdict::Unmeasured
    } else if harmed {
        Verdict::NoGain
    } else if fixed > 0 && (fixed as u64) > 2 * (broken as u64) {
        Verdict::Gain
    } else if broken == 0 && shorter {
        Verdict::Trim
    } else {
        Verdict::NoGain
    }
    // mirror-end verdict
}

/// The scores of one case under the candidate and under the base.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CaseScores {
    /// The trials under the candidate overlay.
    pub candidate: Vec<u32>,
    /// The trials under the base overlay.
    pub base: Vec<u32>,
    /// Whether the case tests that a skill does no harm. The candidate may
    /// never break it.
    pub no_harm: bool,
}

/// The verdict of a candidate, with its counts and means.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Judgement {
    /// What the gate says.
    pub verdict: Verdict,
    /// The cases that the candidate fixed.
    pub fixed: u32,
    /// The cases that the candidate broke.
    pub broken: u32,
    /// Whether one of the broken cases is a do-no-harm case.
    pub harmed: bool,
    /// The mean of every candidate trial, or `None` with none.
    pub candidate_mean: Option<u32>,
    /// The mean of every base trial, or `None` with none.
    pub base_mean: Option<u32>,
}

impl Judgement {
    /// The rank of a candidate among others with a verdict that the owner
    /// may adopt: the most fixed minus broken first.
    #[must_use]
    pub fn net(&self) -> i64 {
        i64::from(self.fixed) - i64::from(self.broken)
    }
}

fn count(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

fn count32(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

fn mean(sum: u64, n: u64) -> Option<u32> {
    sum.checked_div(n)
        .map(|mean| u32::try_from(mean).unwrap_or(u32::MAX))
}

/// The judgement of the held-out `cases`, each asked for `trials` trials
/// per arm, with a `margin` in the units of a full score. `candidate_chars`
/// and `base_chars` are the lengths of the two prompt texts.
#[must_use]
pub fn judge(
    cases: &[CaseScores],
    trials: u32,
    margin: u32,
    candidate_chars: u64,
    base_chars: u64,
) -> Judgement {
    let want = usize::try_from(trials).unwrap_or(usize::MAX);
    let measured = trials >= MIN_TRIALS
        && !cases.is_empty()
        && cases
            .iter()
            .all(|case| case.candidate.len() >= want && case.base.len() >= want);
    let (mut fixed_n, mut broken_n, mut harmed) = (0_u32, 0_u32, false);
    let (mut c_all, mut c_all_n, mut b_all, mut b_all_n) = (0_u64, 0_u64, 0_u64, 0_u64);
    for case in cases {
        let (c_sum, c_n) = (sum_from(&case.candidate, 0), count32(case.candidate.len()));
        let (b_sum, b_n) = (sum_from(&case.base, 0), count32(case.base.len()));
        if fixed(c_sum, c_n, b_sum, b_n, margin) {
            fixed_n = fixed_n.saturating_add(1);
        }
        if broken(c_sum, c_n, b_sum, b_n, margin) {
            broken_n = broken_n.saturating_add(1);
            harmed = harmed || case.no_harm;
        }
        c_all = c_all.saturating_add(c_sum);
        c_all_n = c_all_n.saturating_add(u64::from(c_n));
        b_all = b_all.saturating_add(b_sum);
        b_all_n = b_all_n.saturating_add(u64::from(b_n));
    }
    Judgement {
        verdict: verdict(
            measured,
            harmed,
            fixed_n,
            broken_n,
            shorter(candidate_chars, base_chars),
        ),
        fixed: fixed_n,
        broken: broken_n,
        harmed,
        candidate_mean: mean(c_all, c_all_n),
        base_mean: mean(b_all, b_all_n),
    }
}

/// Whether a candidate with the train scores `candidate` passes the screen
/// against the base train scores `base`, each flat over every train case.
#[must_use]
pub fn screen(candidate: &[u32], base: &[u32], candidate_chars: u64, base_chars: u64) -> bool {
    passes_screen(
        sum_from(candidate, 0),
        count(candidate.len()),
        sum_from(base, 0),
        count(base.len()),
        shorter(candidate_chars, base_chars),
    )
}

/// Whether a candidate can still pass the screen: with full credit in each
/// of the `left` trials after its train scores `candidate`, it would pass
/// against the base train scores `base`.
///
/// The proof `lemma_screen_keeps_a_higher_sum` says that a higher sum never
/// loses a pass. So a `false` here never stops a candidate that could pass.
#[must_use]
pub fn can_pass(
    candidate: &[u32],
    left: usize,
    base: &[u32],
    candidate_chars: u64,
    base_chars: u64,
) -> bool {
    let full = count(left).saturating_mul(u64::from(FULL));
    passes_screen(
        sum_from(candidate, 0).saturating_add(full),
        count(candidate.len()).saturating_add(count(left)),
        sum_from(base, 0),
        count(base.len()),
        shorter(candidate_chars, base_chars),
    )
}

/// The side of a prompt case: one in three cases is held out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    /// The optimizer reads the case and its trials.
    Train,
    /// Only the verdict reads the case. The optimizer never sees it.
    HeldOut,
}

impl Side {
    /// The name that the store and the pages use.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Train => "train",
            Self::HeldOut => "held_out",
        }
    }

    /// The side named `label`, if any.
    #[must_use]
    pub fn from_label(label: &str) -> Option<Self> {
        match label {
            "train" => Some(Self::Train),
            "held_out" => Some(Self::HeldOut),
            _ => None,
        }
    }

    /// The fixed side of the case `id`: a hash of the id, so a case never
    /// changes side. FNV-1a keeps it stable across builds and platforms.
    #[must_use]
    pub fn of(id: &str) -> Self {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for byte in id.bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
        if hash.is_multiple_of(3) {
            Self::HeldOut
        } else {
            Self::Train
        }
    }
}

/// The fewest cases on each side before a run starts.
pub const MIN_CASES_PER_SIDE: usize = 3;

/// Why a run cannot start with `train` and `held_out` cases, or `None`.
#[must_use]
pub fn too_few(train: usize, held_out: usize) -> Option<String> {
    if train >= MIN_CASES_PER_SIDE && held_out >= MIN_CASES_PER_SIDE {
        return None;
    }
    Some(format!(
        "a run needs at least {MIN_CASES_PER_SIDE} train cases and {MIN_CASES_PER_SIDE} held-out \
         cases. It has {train} train and {held_out} held out. Add cases, or mark a wrong reply"
    ))
}

/// Why a measure of an edit that the owner wrote cannot start with
/// `held_out` cases, or `None`. No step of a measure reads a train case.
#[must_use]
pub fn too_few_held_out(held_out: usize) -> Option<String> {
    (held_out < MIN_CASES_PER_SIDE).then(|| {
        format!(
            "a measure needs at least {MIN_CASES_PER_SIDE} held-out cases. It has {held_out}. Add \
             cases: about one in three is held out"
        )
    })
}

#[cfg(test)]
mod tests;
