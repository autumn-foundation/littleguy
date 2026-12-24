//! The skill gate kernel (ADR `a-skill-proves-its-gain`): whether a drafted
//! skill beat the agent without it.
//!
//! The daemon runs each eval case of a draft in fresh trials, some with the
//! skill and some without it. Each trial scores from 0 to [`FULL`]. The
//! kernel decides from the scores alone, with no model:
//!
//! - `Unmeasured` when a case has fewer scores than the trials asked, or
//!   the trials asked are under [`MIN_TRIALS`]. Also when no case tells the
//!   arms apart: each one scores the same in every trial of both arms. Also
//!   when both rules below hold, but no do-no-harm case could show harm.
//! - `Gain` when the mean of the `with` trials is at least the mean of the
//!   `without` trials, and in each case no `with` trial falls more than the
//!   margin below the `without` mean of that case.
//! - `NoGain` otherwise.
//!
//! A mean compares as exact integers: `a / n >= b / m` is `a * m >= b * n`,
//! in `u128`, so no product overflows.
//!
//! `formal/verus/src/skill_gate.rs` proves that a score never passes
//! [`FULL`], that the sums and the comparisons are the plain reading, and
//! that a `Gain` always means that a case tells, that harm could show and that both rules hold. Each
//! body between the mirror markers matches the proof. `verus_mirror` fails when they drift.

use serde::{Deserialize, Serialize};

/// The score of a trial whose checks all pass.
pub const FULL: u32 = 1000;

/// The fewest trials per arm per case. reSolve measured that a quarter of
/// tasks change their reward across trials, so fewer prove nothing.
pub const MIN_TRIALS: u32 = 5;

/// The most trials per arm per case.
pub const MAX_TRIALS: u32 = 20;

/// The most eval cases of one draft.
pub const MAX_CASES: usize = 5;

/// The most checks of one case.
pub const MAX_CHECKS: usize = 5;

/// What the gate says of a skill.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// Too few trials, or no case that tells the arms apart.
    Unmeasured,
    /// The skill did not beat the agent without it.
    NoGain,
    /// The skill held up against the agent without it.
    Gain,
}

impl Verdict {
    /// The name that the store and the pages use.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Unmeasured => "unmeasured",
            Self::NoGain => "no_gain",
            Self::Gain => "gain",
        }
    }
}

/// The score of one trial: the share of `passed` checks of `total`, from 0
/// to [`FULL`]. A trial that did not end with an answer (`ok` false) and a
/// case with no checks score 0.
#[must_use]
#[expect(
    clippy::cast_possible_truncation,
    reason = "the share is at most 1000, so it fits a u32"
)]
pub const fn score(passed: u32, total: u32, ok: bool) -> u32 {
    // mirror-begin score
    if !ok || total == 0 {
        0
    } else if passed >= total {
        1000
    } else {
        ((passed as u64 * 1000) / (total as u64)) as u32
    }
    // mirror-end score
}

/// The sum of `scores` from `i` to the end.
#[must_use]
#[expect(clippy::cast_lossless, reason = "Verus reads only `as` casts")]
pub fn sum_from(scores: &[u32], i: usize) -> u64 {
    // mirror-begin sum_from
    if i >= scores.len() {
        0
    } else {
        let rest = sum_from(scores, i + 1);
        let s = scores[i] as u64;
        if rest > u64::MAX - s {
            u64::MAX
        } else {
            rest + s
        }
    }
    // mirror-end sum_from
}

/// Whether the mean `a_sum / a_n` is at least the mean `b_sum / b_n`. An
/// empty side has no mean: `false`.
#[must_use]
pub const fn mean_at_least(a_sum: u64, a_n: u64, b_sum: u64, b_n: u64) -> bool {
    // mirror-begin mean_at_least
    a_n > 0 && b_n > 0 && (a_sum as u128) * (b_n as u128) >= (b_sum as u128) * (a_n as u128)
    // mirror-end mean_at_least
}

/// Whether one `with` trial `score` falls at most `margin` below the mean
/// `without_sum / without_n`.
#[must_use]
pub const fn within_margin(score: u32, margin: u32, without_sum: u64, without_n: u64) -> bool {
    // mirror-begin within_margin
    without_n > 0
        && ((score as u128) + (margin as u128)) * (without_n as u128) >= (without_sum as u128)
    // mirror-end within_margin
}

/// Whether each `with` score from `i` to the end is within the margin.
#[must_use]
pub fn case_holds(with: &[u32], i: usize, margin: u32, without_sum: u64, without_n: u64) -> bool {
    // mirror-begin case_holds
    i >= with.len()
        || (within_margin(with[i], margin, without_sum, without_n)
            && case_holds(with, i + 1, margin, without_sum, without_n))
    // mirror-end case_holds
}

/// Whether each of `scores` from `i` to the end is `value`.
#[must_use]
pub fn all_same(scores: &[u32], i: usize, value: u32) -> bool {
    // mirror-begin all_same
    i >= scores.len() || (scores[i] == value && all_same(scores, i + 1, value))
    // mirror-end all_same
}

/// Whether a case can tell the arms apart: two of its trials score
/// differently. A case that scores the same in every trial of both arms
/// adds the same to both means, so its tie says nothing of the skill.
#[must_use]
#[expect(clippy::len_zero, reason = "Verus reads only `len`")]
pub fn tells_apart(with: &[u32], without: &[u32]) -> bool {
    // mirror-begin tells_apart
    with.len() > 0
        && without.len() > 0
        && !(all_same(with, 0, with[0]) && all_same(without, 0, with[0]))
    // mirror-end tells_apart
}

/// Whether the mean `sum / n` is above `margin`.
///
/// A trial can fall more than the margin below such a mean, so a case with it can show harm. A margin
/// of [`FULL`] sets no floor on purpose, so there each mean counts.
#[must_use]
pub const fn above_margin(sum: u64, n: u64, margin: u32) -> bool {
    // mirror-begin above_margin
    n > 0 && (margin >= 1000 || (sum as u128) > (margin as u128) * (n as u128))
    // mirror-end above_margin
}

/// The verdict from its five facts.
#[must_use]
#[expect(
    clippy::fn_params_excessive_bools,
    reason = "each fact is one input of the proof"
)]
pub const fn verdict(
    measured: bool,
    telling: bool,
    mean_ok: bool,
    cases_ok: bool,
    harm_checked: bool,
) -> Verdict {
    // mirror-begin verdict
    if !measured || !telling {
        Verdict::Unmeasured
    } else if !mean_ok || !cases_ok {
        Verdict::NoGain
    } else if !harm_checked {
        Verdict::Unmeasured
    } else {
        Verdict::Gain
    }
    // mirror-end verdict
}

/// The scores of one eval case.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CaseScores {
    /// The trials with the skill.
    pub with: Vec<u32>,
    /// The trials without it.
    pub without: Vec<u32>,
}

/// The verdict and the means of an eval run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Judgement {
    /// What the gate says.
    pub verdict: Verdict,
    /// The mean of the `with` trials, from 0 to [`FULL`]. `None` with no
    /// trial.
    pub with_mean: Option<u32>,
    /// The mean of the `without` trials.
    pub without_mean: Option<u32>,
    /// Whether a case tells the arms apart, or has a floor.
    pub telling: bool,
}

/// The mean of `sum / n`, rounded down. `None` for `n == 0`.
fn mean(sum: u64, n: u64) -> Option<u32> {
    sum.checked_div(n)
        .map(|mean| u32::try_from(mean).unwrap_or(u32::MAX))
}

/// The judgement of `cases`, each asked for `trials` trials per arm, with a
/// `margin` in the units of [`FULL`].
///
/// Each case keeps its own margin floor, from its own `without` mean, so a
/// hard case never hides a fall in an easy one.
#[must_use]
pub fn judge(cases: &[CaseScores], trials: u32, margin: u32) -> Judgement {
    judge_with_floors(cases, &[], &[], trials, margin)
}

/// The judgement of `cases` as [`judge`] gives it, where `floors` says
/// which cases have a floor from an earlier run, by index.
///
/// The cases of a merge come with the kept mean of their source. A trial
/// under that mean fails the merge, so a constant case with a floor is
/// still a measurement. A case past the end of `floors` has none.
///
/// `harms` says which cases check that the skill does no harm, by index.
/// Such a case fails to check it when both arms score at most the margin:
/// the agent fails the task anyway, so no fall could show. With such cases,
/// a gain needs one that could show harm. The mean of the `with` arm counts
/// too, since a revision may be the first text that obeys the request. A
/// run with no such case, such as one from before they were required, needs
/// none.
#[must_use]
pub fn judge_with_floors(
    cases: &[CaseScores],
    floors: &[bool],
    harms: &[bool],
    trials: u32,
    margin: u32,
) -> Judgement {
    let want = usize::try_from(trials).unwrap_or(usize::MAX);
    let measured = trials >= MIN_TRIALS
        && !cases.is_empty()
        && cases
            .iter()
            .all(|case| case.with.len() >= want && case.without.len() >= want);
    let telling = cases
        .iter()
        .zip(floors.iter().chain(std::iter::repeat(&false)))
        .any(|(case, &floor)| floor || tells_apart(&case.with, &case.without));
    let count = |n: usize| u64::try_from(n).unwrap_or(u64::MAX);
    let (mut with_sum, mut with_n, mut without_sum, mut without_n) = (0_u64, 0_u64, 0_u64, 0_u64);
    let mut cases_ok = true;
    let mut harm_checked = !harms.contains(&true);
    for (case, &harm) in cases
        .iter()
        .zip(harms.iter().chain(std::iter::repeat(&false)))
    {
        let case_without = sum_from(&case.without, 0);
        let case_without_n = count(case.without.len());
        cases_ok &= case_holds(&case.with, 0, margin, case_without, case_without_n);
        let case_with = sum_from(&case.with, 0);
        let case_with_n = count(case.with.len());
        harm_checked |= harm
            && (above_margin(case_with, case_with_n, margin)
                || above_margin(case_without, case_without_n, margin));
        with_sum = with_sum.saturating_add(case_with);
        with_n = with_n.saturating_add(case_with_n);
        without_sum = without_sum.saturating_add(case_without);
        without_n = without_n.saturating_add(case_without_n);
    }
    let mean_ok = mean_at_least(with_sum, with_n, without_sum, without_n);
    Judgement {
        verdict: verdict(measured, telling, mean_ok, cases_ok, harm_checked),
        with_mean: mean(with_sum, with_n),
        without_mean: mean(without_sum, without_n),
        telling,
    }
}

/// One check of an answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Check {
    /// The answer holds this text, in any case.
    Contains(String),
    /// The answer does not hold this text, in any case.
    Absent(String),
}

impl Check {
    /// Whether `answer` passes the check.
    #[must_use]
    pub fn passes(&self, answer: &str) -> bool {
        let answer = answer.to_lowercase();
        match self {
            Self::Contains(text) => answer.contains(&text.to_lowercase()),
            Self::Absent(text) => !answer.contains(&text.to_lowercase()),
        }
    }
}

/// One eval case of a draft: a task and the checks of its answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvalCase {
    /// One message to the agent.
    pub task: String,
    /// The checks of the answer.
    pub checks: Vec<Check>,
    /// For a do-no-harm case: how the request differs from what the skill
    /// does by default. The checks then hold what the request asks for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub differs: Option<String>,
}

/// The most characters of a task.
pub const MAX_TASK_CHARS: usize = 4_000;

/// The most characters of the text of a check.
pub const MAX_CHECK_CHARS: usize = 500;

/// The most characters of how a do-no-harm case differs from the skill.
pub const MAX_DIFFERS_CHARS: usize = 500;

/// The most characters of a null hypothesis.
pub const MAX_HYPOTHESIS_CHARS: usize = 2_000;

impl EvalCase {
    /// A case of `task` and `checks` that does not test for harm.
    #[must_use]
    pub const fn new(task: String, checks: Vec<Check>) -> Self {
        Self {
            task,
            checks,
            differs: None,
        }
    }

    /// The score of `answer`, for a trial that ended (`ok`) or not.
    #[must_use]
    pub fn score(&self, answer: &str, ok: bool) -> u32 {
        let passed = self
            .checks
            .iter()
            .filter(|check| check.passes(answer))
            .count();
        let to_u32 = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
        score(to_u32(passed), to_u32(self.checks.len()), ok)
    }
}

/// Why `hypothesis` and `cases` do not make an eval set, or `None`.
#[must_use]
pub fn refusal(hypothesis: &str, cases: &[EvalCase]) -> Option<String> {
    let hypothesis = hypothesis.trim();
    if hypothesis.is_empty() {
        return Some(String::from(
            "`null_hypothesis` is empty: say what you did before this skill existed, and what concretely changes with it",
        ));
    }
    if hypothesis.chars().count() > MAX_HYPOTHESIS_CHARS {
        return Some(format!(
            "`null_hypothesis` is over {MAX_HYPOTHESIS_CHARS} characters"
        ));
    }
    if cases.is_empty() || cases.len() > MAX_CASES {
        return Some(format!(
            "`evals` takes 1 to {MAX_CASES} cases: a task with checks on its answer"
        ));
    }
    for (n, case) in cases.iter().enumerate() {
        let n = n + 1;
        if case.task.trim().is_empty() || case.task.chars().count() > MAX_TASK_CHARS {
            return Some(format!(
                "the task of case {n} must hold 1 to {MAX_TASK_CHARS} characters"
            ));
        }
        if let Some(differs) = &case.differs
            && (differs.trim().is_empty() || differs.chars().count() > MAX_DIFFERS_CHARS)
        {
            return Some(format!(
                "`differs` of case {n} must hold 1 to {MAX_DIFFERS_CHARS} characters. Leave it out of a case that does not test for harm"
            ));
        }
        if case.checks.is_empty() || case.checks.len() > MAX_CHECKS {
            return Some(format!("case {n} takes 1 to {MAX_CHECKS} checks"));
        }
        for check in &case.checks {
            let (Check::Contains(text) | Check::Absent(text)) = check;
            if text.trim().is_empty() || text.chars().count() > MAX_CHECK_CHARS {
                return Some(format!(
                    "a check of case {n} must hold 1 to {MAX_CHECK_CHARS} characters"
                ));
            }
        }
        if let Some((required, forbidden)) = conflict(&case.checks) {
            return Some(format!(
                "case {n}: check {required} requires text forbidden by check {forbidden}, so no answer passes both"
            ));
        }
    }
    None
}

/// Why `hypothesis` and `cases` do not make the eval set of a skill draft,
/// or `None`.
///
/// Beside the rules of [`refusal`], a skill draft needs a
/// do-no-harm case: `SkillNet` (arXiv 2603.04448) saw skills override what
/// the task asked for.
#[must_use]
pub fn draft_refusal(hypothesis: &str, cases: &[EvalCase]) -> Option<String> {
    refusal(hypothesis, cases).or_else(|| {
        (!cases.iter().any(|case| case.differs.is_some())).then(|| {
            String::from(
                "no case of `evals` tests that the skill does no harm. Add one whose task asks for something other than what the skill does by default, such as another output format. Say how in its `differs`, and check that the answer does what the task asks",
            )
        })
    })
}

/// The 1-based indices of the first `contains` check and `absent` check of
/// `checks` that no answer passes together, or `None`.
///
/// An answer that holds the `contains` text also holds every part of it.
/// So when the `contains` text holds the `absent` text, in any case, the
/// two checks never pass together and no answer earns full credit. The
/// test uses the same lowercasing as [`Check::passes`], so it refuses only
/// pairs that the scorer itself can never pass. The message names the
/// checks by index and never echoes their text.
fn conflict(checks: &[Check]) -> Option<(usize, usize)> {
    checks.iter().enumerate().find_map(|(i, required)| {
        let Check::Contains(required) = required else {
            return None;
        };
        let required = required.to_lowercase();
        checks
            .iter()
            .enumerate()
            .find_map(|(j, forbidden)| match forbidden {
                Check::Absent(forbidden) if required.contains(&forbidden.to_lowercase()) => {
                    Some((i + 1, j + 1))
                }
                _ => None,
            })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn case(with: &[u32], without: &[u32]) -> CaseScores {
        CaseScores {
            with: with.to_vec(),
            without: without.to_vec(),
        }
    }

    #[test]
    fn a_score_is_the_share_of_checks_that_pass() {
        assert_eq!(score(2, 2, true), FULL);
        assert_eq!(score(1, 2, true), 500);
        assert_eq!(score(1, 3, true), 333);
        assert_eq!(score(0, 3, true), 0);
        assert_eq!(score(3, 3, false), 0, "a failed trial scores 0");
        assert_eq!(score(0, 0, true), 0, "a case with no checks scores 0");
    }

    #[test]
    fn a_better_skill_gains() {
        let judged = judge(&[case(&[1000; 5], &[0, 0, 1000, 0, 0])], 5, 200);
        assert_eq!(judged.verdict, Verdict::Gain);
        assert_eq!(judged.with_mean, Some(1000));
        assert_eq!(judged.without_mean, Some(200));
    }

    /// A tie of a case whose trials vary is a measurement: the skill does
    /// no harm where harm could show.
    #[test]
    fn a_tie_gains() {
        let mixed = [1000, 500, 1000, 500, 1000];
        let judged = judge(&[case(&mixed, &mixed)], 5, 500);
        assert_eq!(judged.verdict, Verdict::Gain);
    }

    /// Issue #510: a case that scores the same in every trial of both arms
    /// says nothing about the skill, at full credit or at any other score.
    #[test]
    fn a_run_of_constant_cases_is_unmeasured() {
        for score in [FULL, 500, 0] {
            let judged = judge(&[case(&[score; 5], &[score; 5])], 5, 0);
            assert_eq!(judged.verdict, Verdict::Unmeasured, "{score}");
            assert_eq!(judged.with_mean, Some(score), "the means still show");
        }
        // Each case is constant, at its own score.
        let judged = judge(
            &[case(&[1000; 5], &[1000; 5]), case(&[500; 5], &[500; 5])],
            5,
            200,
        );
        assert_eq!(judged.verdict, Verdict::Unmeasured);
    }

    /// A constant case beside a case that tells the arms apart leaves the
    /// verdict to that case.
    #[test]
    fn a_constant_case_leaves_the_verdict_to_the_others() {
        let easy = case(&[1000; 5], &[1000; 5]);
        let better = case(&[1000; 5], &[0; 5]);
        let worse = case(&[0; 5], &[1000; 5]);
        assert_eq!(
            judge(&[easy.clone(), better], 5, 200).verdict,
            Verdict::Gain
        );
        assert_eq!(judge(&[easy, worse], 5, 200).verdict, Verdict::NoGain);
    }

    /// A constant case with a floor from an earlier run could have failed
    /// it, so a merge that holds its sources still gains.
    #[test]
    fn a_constant_case_with_a_floor_is_measured() {
        let cases = [case(&[1000; 5], &[1000; 5]), case(&[1000; 5], &[1000; 5])];
        let verdict = |floors: &[bool]| judge_with_floors(&cases, floors, &[], 5, 200).verdict;
        assert_eq!(verdict(&[true, false]), Verdict::Gain);
        assert_eq!(verdict(&[true]), Verdict::Gain);
        assert_eq!(verdict(&[false, false]), Verdict::Unmeasured);
        assert_eq!(verdict(&[]), Verdict::Unmeasured);
    }

    /// A do-no-harm case that both arms fail could not show harm, so the
    /// gain of another case is not enough.
    #[test]
    fn a_gain_needs_a_case_that_could_show_harm() {
        let better = case(&[1000; 5], &[0; 5]);
        let verdict = |harm: CaseScores, margin: u32| {
            judge_with_floors(&[better.clone(), harm], &[], &[false, true], 5, margin).verdict
        };
        assert_eq!(
            verdict(case(&[1000; 5], &[1000; 5]), 200),
            Verdict::Gain,
            "both arms obey the request"
        );
        assert_eq!(
            verdict(case(&[0; 5], &[1000; 5]), 200),
            Verdict::NoGain,
            "the skill overrides the request"
        );
        assert_eq!(verdict(case(&[0; 5], &[0; 5]), 200), Verdict::Unmeasured);
        assert_eq!(
            verdict(case(&[200; 5], &[200; 5]), 200),
            Verdict::Unmeasured,
            "no trial can fall more than the margin below a mean at the margin"
        );
        assert_eq!(
            verdict(case(&[1000; 5], &[0; 5]), 200),
            Verdict::Gain,
            "a revision that first obeys the request"
        );
        assert_eq!(
            verdict(case(&[0; 5], &[0; 5]), FULL),
            Verdict::Gain,
            "a full margin turns the floor off"
        );
    }

    /// One do-no-harm case that could show harm is enough, and a loss stays
    /// a loss when none could.
    #[test]
    fn one_case_that_could_show_harm_is_enough() {
        let better = case(&[1000; 5], &[0; 5]);
        let vacuous = case(&[0; 5], &[0; 5]);
        let holds = case(&[1000; 5], &[1000; 5]);
        let harms = [false, true, true];
        let judged = judge_with_floors(&[better, vacuous.clone(), holds], &[], &harms, 5, 200);
        assert_eq!(judged.verdict, Verdict::Gain);
        let worse = case(&[0; 5], &[1000; 5]);
        let judged = judge_with_floors(&[worse, vacuous], &[], &[false, true], 5, 200);
        assert_eq!(judged.verdict, Verdict::NoGain);
    }

    #[test]
    fn a_skill_draft_needs_a_do_no_harm_case() {
        let plain = checked(vec![contains("x")]);
        assert_eq!(refusal("h", &plain), None, "only a skill draft needs one");
        assert!(draft_refusal("h", &plain).is_some_and(|why| why.contains("does no harm")));
        let mut both = plain.clone();
        both.push(EvalCase {
            differs: Some(String::from("It asks for one line, not a table.")),
            ..plain[0].clone()
        });
        assert_eq!(draft_refusal("h", &both), None);
        assert!(draft_refusal(" ", &both).is_some(), "the other rules hold");
        for bad in [String::from(" "), "x".repeat(MAX_DIFFERS_CHARS + 1)] {
            both[1].differs = Some(bad);
            assert!(refusal("h", &both).is_some_and(|why| why.contains("`differs` of case 2")));
        }
    }

    /// A stored case from before the field reads, and writes back the same
    /// bytes, so the kept evals of a skill keep their validation.
    #[test]
    fn a_case_with_no_differs_keeps_its_json() {
        let old = r#"{"task":"t","checks":[{"contains":"x"}]}"#;
        let case: EvalCase = serde_json::from_str(old).unwrap();
        assert_eq!(case.differs, None);
        assert_eq!(serde_json::to_string(&case).unwrap(), old);
    }

    #[test]
    fn a_worse_mean_does_not_gain() {
        let judged = judge(&[case(&[500; 5], &[600; 5])], 5, 1000);
        assert_eq!(judged.verdict, Verdict::NoGain);
    }

    /// A higher mean with one trial past the margin is bimodal: the skill
    /// sometimes breaks the task.
    #[test]
    fn one_trial_past_the_margin_does_not_gain() {
        let judged = judge(&[case(&[1000, 1000, 1000, 1000, 0], &[700; 5])], 5, 200);
        assert_eq!(judged.with_mean, Some(800));
        assert_eq!(judged.verdict, Verdict::NoGain);
        // The same trials pass with a margin that covers the fall.
        let wide = judge(&[case(&[1000, 1000, 1000, 1000, 0], &[700; 5])], 5, 700);
        assert_eq!(wide.verdict, Verdict::Gain);
    }

    /// The margin of a case comes from its own `without` mean, so a gain in
    /// a hard case never hides a fall in an easy one.
    #[test]
    fn each_case_keeps_its_own_floor() {
        let judged = judge(
            &[
                case(&[1000; 5], &[0; 5]),
                case(&[0, 1000, 1000, 1000, 1000], &[1000; 5]),
            ],
            5,
            200,
        );
        assert_eq!(judged.verdict, Verdict::NoGain);
    }

    #[test]
    fn too_few_trials_are_unmeasured() {
        assert_eq!(
            judge(&[case(&[1000; 4], &[0; 5])], 5, 200).verdict,
            Verdict::Unmeasured
        );
        assert_eq!(
            judge(&[case(&[1000; 4], &[0; 4])], 4, 200).verdict,
            Verdict::Unmeasured,
            "fewer than five trials prove nothing"
        );
        assert_eq!(judge(&[], 5, 200).verdict, Verdict::Unmeasured);
    }

    #[test]
    fn checks_ignore_case() {
        let case = EvalCase {
            task: String::from("t"),
            checks: vec![
                Check::Contains(String::from("Paris")),
                Check::Absent(String::from("LONDON")),
            ],
            differs: None,
        };
        assert_eq!(case.score("the capital is paris", true), FULL);
        assert_eq!(case.score("paris, not london", true), 500);
        assert_eq!(case.score("paris", false), 0);
    }

    #[test]
    fn a_case_reads_from_json() {
        let cases: Vec<EvalCase> = serde_json::from_str(
            r#"[{"task": "Name the capital of France.", "checks": [{"contains": "Paris"}, {"absent": "London"}]}]"#,
        )
        .unwrap();
        assert_eq!(cases[0].checks.len(), 2);
        assert!(
            serde_json::from_str::<Vec<EvalCase>>(r#"[{"task": "t", "checks": [{"regex": "x"}]}]"#)
                .is_err()
        );
    }

    #[test]
    fn an_eval_set_needs_a_hypothesis_and_checked_cases() {
        let good = vec![EvalCase {
            task: String::from("t"),
            checks: vec![Check::Contains(String::from("x"))],
            differs: None,
        }];
        assert_eq!(refusal("I searched by hand.", &good), None);
        assert!(refusal(" ", &good).is_some());
        assert!(refusal("h", &[]).is_some());
        assert!(refusal("h", &vec![good[0].clone(); MAX_CASES + 1]).is_some());
        let unchecked = vec![EvalCase {
            task: String::from("t"),
            checks: Vec::new(),
            differs: None,
        }];
        assert!(refusal("h", &unchecked).is_some());
        let blank = vec![EvalCase {
            task: String::from("t"),
            checks: vec![Check::Absent(String::from(" "))],
            differs: None,
        }];
        assert!(refusal("h", &blank).is_some());
    }

    fn checked(checks: Vec<Check>) -> Vec<EvalCase> {
        vec![EvalCase {
            task: String::from("Reply OK"),
            checks,
            differs: None,
        }]
    }

    fn contains(text: &str) -> Check {
        Check::Contains(String::from(text))
    }

    fn absent(text: &str) -> Check {
        Check::Absent(String::from(text))
    }

    /// The case that scores every answered trial 500: `OK` passes the
    /// first check and fails the second, `no` does the reverse.
    #[test]
    fn opposite_checks_score_a_constant_half() {
        let case = &checked(vec![contains("OK"), absent("ok")])[0];
        for answer in ["OK", "ok then", "no", "nothing"] {
            assert_eq!(case.score(answer, true), 500, "{answer}");
        }
    }

    #[test]
    fn checks_that_never_pass_together_are_refused() {
        for checks in [
            vec![contains("OK"), absent("ok")],
            vec![absent("ok"), contains("OK")],
            vec![contains("ok"), absent("OK")],
            vec![contains("OK"), absent("K")],
            vec![absent("K"), contains("OK")],
            vec![contains("Paris"), absent("London"), absent("ari")],
        ] {
            let why = refusal("h", &checked(checks.clone()));
            assert!(
                why.as_deref()
                    .is_some_and(|why| why.contains("requires text forbidden")),
                "{checks:?}: {why:?}"
            );
        }
        let why = refusal(
            "h",
            &checked(vec![absent("x"), contains("OK"), absent("k")]),
        );
        assert_eq!(
            why.as_deref(),
            Some("case 1: check 2 requires text forbidden by check 3, so no answer passes both")
        );
    }

    #[test]
    fn checks_that_can_pass_together_are_kept() {
        for checks in [
            vec![contains("K"), absent("OK")],
            vec![contains("Paris"), absent("London")],
            vec![contains("OK"), contains("ok")],
            vec![absent("OK"), absent("ok")],
        ] {
            assert_eq!(refusal("h", &checked(checks.clone())), None, "{checks:?}");
        }
        let split = vec![
            EvalCase {
                task: String::from("Reply OK"),
                checks: vec![contains("OK")],
                differs: None,
            },
            EvalCase {
                task: String::from("Reply no"),
                checks: vec![absent("ok")],
                differs: None,
            },
        ];
        assert_eq!(refusal("h", &split), None, "opposites in two cases");
    }

    /// The case refused for a later conflict names its own number.
    #[test]
    fn a_conflict_names_its_case() {
        let mut cases = checked(vec![contains("x")]);
        cases.extend(checked(vec![contains("OK"), absent("ok")]));
        assert!(refusal("h", &cases).is_some_and(|why| why.starts_with("case 2:")));
    }

    /// Short texts from a small alphabet, so that conflicts are common.
    fn small_text() -> impl Strategy<Value = String> {
        "[aAbB ]{0,4}[aAbB]"
    }

    /// A check of [`small_text`].
    fn small_check() -> impl Strategy<Value = Check> {
        prop_oneof![
            small_text().prop_map(Check::Contains),
            small_text().prop_map(Check::Absent),
        ]
    }

    /// `text` with the case of each letter flipped where `flips` says so.
    fn flipped(text: &str, flips: &[bool]) -> String {
        text.chars()
            .zip(flips.iter().chain(std::iter::repeat(&false)))
            .map(|(c, &flip)| {
                if flip && c.is_lowercase() {
                    c.to_uppercase().collect::<String>()
                } else if flip {
                    c.to_lowercase().collect::<String>()
                } else {
                    c.to_string()
                }
            })
            .collect()
    }

    proptest! {
        /// Sound, on answers that hold the required text: a random answer
        /// seldom does, so it seldom tests anything. Half the time the
        /// forbidden text is a part of the required one in another case,
        /// so a refusal is common.
        #[test]
        fn a_refused_pair_fails_every_answer_that_holds_its_text(
            required in "\\PC{1,8}",
            cut in (0_usize..8, 0_usize..8),
            flips in prop::collection::vec(any::<bool>(), 8),
            prefix in "\\PC{0,6}",
            suffix in "\\PC{0,6}",
            other in "\\PC{1,4}",
            take_part in any::<bool>(),
        ) {
            let chars: Vec<char> = required.chars().collect();
            let (a, b) = (cut.0.min(chars.len() - 1), cut.1.min(chars.len() - 1));
            let part: String = chars[a.min(b)..=a.max(b)].iter().collect();
            let forbidden = if take_part { flipped(&part, &flips) } else { other };
            prop_assume!(!required.trim().is_empty() && !forbidden.trim().is_empty());
            let checks = vec![Check::Contains(required.clone()), Check::Absent(forbidden)];
            let answer = format!("{prefix}{}{suffix}", flipped(&required, &flips));
            if refusal("h", &checked(checks.clone())).is_some() {
                prop_assert!(!checks.iter().all(|check| check.passes(&answer)));
            }
        }

        /// Complete for a case of up to five checks: when `refusal` keeps
        /// it, one answer passes every check. That answer is each required
        /// text, joined by a character that no check holds. So three
        /// checks never conflict unless two of them do.
        #[test]
        fn a_kept_case_has_an_answer_that_scores_full(
            checks in prop::collection::vec(small_check(), 1..=MAX_CHECKS),
        ) {
            let cases = checked(checks);
            let witness = cases[0]
                .checks
                .iter()
                .filter_map(|check| match check {
                    Check::Contains(text) => Some(text.as_str()),
                    Check::Absent(_) => None,
                })
                .collect::<Vec<_>>()
                .join("|");
            match refusal("h", &cases) {
                None => prop_assert_eq!(cases[0].score(&witness, true), FULL),
                Some(why) => {
                    prop_assert!(why.contains("requires text forbidden"), "{}", why);
                    prop_assert!(cases[0].score(&witness, true) < FULL);
                }
            }
        }

        /// Sound for a case: a refused case caps every answer below full.
        #[test]
        fn a_refused_case_never_scores_full(
            checks in prop::collection::vec(small_check(), 1..=MAX_CHECKS),
            answer in "[aAbB |]{0,24}",
        ) {
            let cases = checked(checks);
            if refusal("h", &cases).is_some() {
                prop_assert!(cases[0].score(&answer, true) < FULL);
            }
        }
    }

    proptest! {
        /// A refused pair never passes together, and a kept pair passes
        /// together on the answer that is its `contains` text.
        #[test]
        fn a_conflict_is_exactly_a_pair_that_never_passes(
            required in "[a-zA-Z ]{1,6}",
            forbidden in "[a-zA-Z ]{1,3}",
            answer in "[a-zA-Z ]{0,12}",
        ) {
            prop_assume!(!required.trim().is_empty() && !forbidden.trim().is_empty());
            let checks = vec![Check::Contains(required.clone()), Check::Absent(forbidden)];
            let refused = refusal("h", &checked(checks.clone())).is_some();
            if refused {
                prop_assert!(!checks.iter().all(|check| check.passes(&answer)));
            } else {
                prop_assert!(checks.iter().all(|check| check.passes(&required)));
            }
        }

        #[test]
        fn a_score_never_passes_full(passed in any::<u32>(), total in any::<u32>(), ok in any::<bool>()) {
            prop_assert!(score(passed, total, ok) <= FULL);
        }

        /// A gain always means both rules hold, read the plain way with
        /// floats.
        #[test]
        fn a_gain_means_both_rules_hold(
            cases in prop::collection::vec(
                (prop::collection::vec(0_u32..=FULL, 5..8), prop::collection::vec(0_u32..=FULL, 5..8)),
                1..4,
            ),
            margin in 0_u32..=FULL,
            harms in prop::collection::vec(any::<bool>(), 4),
        ) {
            let cases: Vec<CaseScores> = cases
                .into_iter()
                .map(|(with, without)| CaseScores { with, without })
                .collect();
            let harms = &harms[..cases.len()];
            let judged = judge_with_floors(&cases, &[], harms, 5, margin);
            let mean = |scores: &[u32]| {
                scores.iter().map(|&s| f64::from(s)).sum::<f64>()
                    / f64::from(u32::try_from(scores.len()).unwrap_or(u32::MAX))
            };
            let all_with: Vec<u32> = cases.iter().flat_map(|c| c.with.clone()).collect();
            let all_without: Vec<u32> = cases.iter().flat_map(|c| c.without.clone()).collect();
            let mean_ok = mean(&all_with) >= mean(&all_without) - 1e-9;
            let floor_ok = cases.iter().all(|c| {
                let floor = mean(&c.without) - f64::from(margin);
                c.with.iter().all(|&s| f64::from(s) >= floor - 1e-9)
            });
            let telling = cases.iter().any(|c| {
                c.with.iter().chain(&c.without).any(|s| *s != c.with[0])
            });
            let above = |scores: &[u32]| {
                margin == FULL
                    || scores.iter().sum::<u32>()
                        > margin * u32::try_from(scores.len()).unwrap_or(u32::MAX)
            };
            let harm_checked = !harms.contains(&true)
                || cases
                    .iter()
                    .zip(harms)
                    .any(|(c, &harm)| harm && (above(&c.with) || above(&c.without)));
            let holds = mean_ok && floor_ok;
            prop_assert_eq!(
                judged.verdict == Verdict::Gain,
                telling && holds && harm_checked
            );
            prop_assert_eq!(
                judged.verdict == Verdict::Unmeasured,
                !telling || (holds && !harm_checked)
            );
        }

        /// Leaving out the constant cases never changes the verdict, since
        /// each arm runs a case the same number of times.
        #[test]
        fn a_constant_case_adds_nothing(
            cases in prop::collection::vec(
                (prop::collection::vec(0_u32..=2, 5), prop::collection::vec(0_u32..=2, 5)),
                1..4,
            ),
            constants in prop::collection::vec(0_u32..=2, 0..3),
            margin in 0_u32..=FULL,
        ) {
            let half = |scores: Vec<u32>| scores.into_iter().map(|s| s * 500).collect();
            let mut cases: Vec<CaseScores> = cases
                .into_iter()
                .map(|(with, without)| CaseScores { with: half(with), without: half(without) })
                .collect();
            let alone = judge(&cases, 5, margin).verdict;
            cases.extend(constants.into_iter().map(|s| case(&[s * 500; 5], &[s * 500; 5])));
            prop_assert_eq!(judge(&cases, 5, margin).verdict, alone);
        }
    }
}
