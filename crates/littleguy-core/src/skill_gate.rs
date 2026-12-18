//! The skill gate kernel (ADR `a-skill-proves-its-gain`): whether a drafted
//! skill beat the agent without it.
//!
//! The daemon runs each eval case of a draft in fresh trials, some with the
//! skill and some without it. Each trial scores from 0 to [`FULL`]. The
//! kernel decides from the scores alone, with no model:
//!
//! - `Unmeasured` when a case has fewer scores than the trials asked, or
//!   the trials asked are under [`MIN_TRIALS`].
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
//! that a `Gain` always means that both rules hold. Each body between the
//! mirror markers matches the proof. `verus_mirror` fails when they drift.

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
    /// Too few trials to say anything.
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

/// The verdict from its three facts.
#[must_use]
pub const fn verdict(measured: bool, mean_ok: bool, cases_ok: bool) -> Verdict {
    // mirror-begin verdict
    if !measured {
        Verdict::Unmeasured
    } else if mean_ok && cases_ok {
        Verdict::Gain
    } else {
        Verdict::NoGain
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
    let want = usize::try_from(trials).unwrap_or(usize::MAX);
    let measured = trials >= MIN_TRIALS
        && !cases.is_empty()
        && cases
            .iter()
            .all(|case| case.with.len() >= want && case.without.len() >= want);
    let count = |n: usize| u64::try_from(n).unwrap_or(u64::MAX);
    let (mut with_sum, mut with_n, mut without_sum, mut without_n) = (0_u64, 0_u64, 0_u64, 0_u64);
    let mut cases_ok = true;
    for case in cases {
        let case_without = sum_from(&case.without, 0);
        let case_without_n = count(case.without.len());
        cases_ok &= case_holds(&case.with, 0, margin, case_without, case_without_n);
        with_sum = with_sum.saturating_add(sum_from(&case.with, 0));
        with_n = with_n.saturating_add(count(case.with.len()));
        without_sum = without_sum.saturating_add(case_without);
        without_n = without_n.saturating_add(case_without_n);
    }
    let mean_ok = mean_at_least(with_sum, with_n, without_sum, without_n);
    Judgement {
        verdict: verdict(measured, mean_ok, cases_ok),
        with_mean: mean(with_sum, with_n),
        without_mean: mean(without_sum, without_n),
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
}

/// The most characters of a task.
pub const MAX_TASK_CHARS: usize = 4_000;

/// The most characters of the text of a check.
pub const MAX_CHECK_CHARS: usize = 500;

/// The most characters of a null hypothesis.
pub const MAX_HYPOTHESIS_CHARS: usize = 2_000;

impl EvalCase {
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

/// Whether a `Contains(required)` check and an `Absent(forbidden)` check
/// never pass together. The test is the one that [`Check::passes`] makes:
/// both texts in lower case, then a substring test.
///
/// It is exact for a pair. When it holds, an answer that holds `required`
/// holds `forbidden` too, since a part of a part is a part. When it does
/// not hold, the answer `required` passes both checks.
fn conflicts(required: &str, forbidden: &str) -> bool {
    required.to_lowercase().contains(&forbidden.to_lowercase())
}

/// The 1-based positions of the first `Contains` check of `checks` and an
/// `Absent` check that it conflicts with, or `None`.
///
/// No answer passes every check of a case exactly when such a pair exists.
/// Join each required text with a character that no forbidden text holds:
/// a forbidden text in that answer then lies inside one required text.
fn conflict(checks: &[Check]) -> Option<(usize, usize)> {
    checks.iter().enumerate().find_map(|(i, check)| {
        let Check::Contains(required) = check else {
            return None;
        };
        checks
            .iter()
            .enumerate()
            .find_map(|(j, other)| match other {
                Check::Absent(forbidden) if conflicts(required, forbidden) => Some((i + 1, j + 1)),
                _ => None,
            })
    })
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
        // Such a case caps every answer below full credit, and an equal
        // pair scores the same on every answer. That tie reads as a gain,
        // so the case never reaches a trial. The texts stay out of the
        // reason: the author has them in the draft.
        if let Some((i, j)) = conflict(&case.checks) {
            return Some(format!(
                "case {n}: check {i} requires text forbidden by check {j}, so no answer passes both"
            ));
        }
    }
    None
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

    #[test]
    fn a_tie_gains() {
        let judged = judge(&[case(&[1000; 5], &[1000; 5])], 5, 0);
        assert_eq!(judged.verdict, Verdict::Gain);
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
        }];
        assert_eq!(refusal("I searched by hand.", &good), None);
        assert!(refusal(" ", &good).is_some());
        assert!(refusal("h", &[]).is_some());
        assert!(refusal("h", &vec![good[0].clone(); MAX_CASES + 1]).is_some());
        let unchecked = vec![EvalCase {
            task: String::from("t"),
            checks: Vec::new(),
        }];
        assert!(refusal("h", &unchecked).is_some());
        let blank = vec![EvalCase {
            task: String::from("t"),
            checks: vec![Check::Absent(String::from(" "))],
        }];
        assert!(refusal("h", &blank).is_some());
    }

    fn checked(checks: Vec<Check>) -> Vec<EvalCase> {
        vec![EvalCase {
            task: String::from("Reply OK"),
            checks,
        }]
    }

    fn contains(text: &str) -> Check {
        Check::Contains(text.to_owned())
    }

    fn absent(text: &str) -> Check {
        Check::Absent(text.to_owned())
    }

    /// The case that scored 500 on every answer and tied its way to a
    /// gain: `OK` earns the first check, any other answer the second.
    #[test]
    fn reply_ok_with_contains_ok_and_absent_ok_is_refused() {
        let cases = checked(vec![contains("OK"), absent("ok")]);
        assert_eq!(
            refusal("h", &cases).as_deref(),
            Some("case 1: check 1 requires text forbidden by check 2, so no answer passes both")
        );
    }

    #[test]
    fn a_check_that_needs_forbidden_text_is_refused() {
        let refused = [
            ("equal", contains("OK"), absent("OK")),
            ("mixed case", contains("OK"), absent("ok")),
            ("nested", contains("OK"), absent("K")),
        ];
        for (name, required, forbidden) in refused {
            let forward = refusal("h", &checked(vec![required.clone(), forbidden.clone()]));
            assert_eq!(
                forward.as_deref(),
                Some(
                    "case 1: check 1 requires text forbidden by check 2, so no answer passes both"
                ),
                "{name}"
            );
            let swapped = refusal("h", &checked(vec![forbidden, required]));
            assert_eq!(
                swapped.as_deref(),
                Some(
                    "case 1: check 2 requires text forbidden by check 1, so no answer passes both"
                ),
                "{name}, swapped"
            );
        }
    }

    #[test]
    fn checks_that_one_answer_passes_together_are_kept() {
        let kept = [
            ("reverse nesting", contains("K"), absent("OK")),
            ("unrelated", contains("OK"), absent("error")),
        ];
        for (name, required, forbidden) in kept {
            assert_eq!(
                refusal("h", &checked(vec![required.clone(), forbidden.clone()])),
                None,
                "{name}"
            );
            assert_eq!(
                refusal("h", &checked(vec![forbidden, required])),
                None,
                "{name}, swapped"
            );
        }
    }

    /// Opposite checks in two cases are two questions, not a contradiction.
    #[test]
    fn checks_are_compared_only_within_a_case() {
        let cases = vec![
            EvalCase {
                task: String::from("Reply OK"),
                checks: vec![contains("OK")],
            },
            EvalCase {
                task: String::from("Reply no"),
                checks: vec![absent("ok")],
            },
        ];
        assert_eq!(refusal("h", &cases), None);
    }

    /// The refusal names positions and never the text of a check.
    #[test]
    fn a_contradiction_names_its_case_and_checks_only() {
        let cases = vec![
            EvalCase {
                task: String::from("t"),
                checks: vec![contains("fine")],
            },
            EvalCase {
                task: String::from("t"),
                checks: vec![
                    absent("secret-a"),
                    contains("Paris"),
                    contains("token secret-a here"),
                    absent("london"),
                ],
            },
        ];
        let refused = refusal("h", &cases).unwrap();
        assert_eq!(
            refused,
            "case 2: check 3 requires text forbidden by check 1, so no answer passes both"
        );
        for text in ["secret-a", "Paris", "token", "london"] {
            assert!(!refused.contains(text), "{refused} echoes {text}");
        }
    }

    /// Short texts from a small alphabet, so that conflicts are common.
    fn small_text() -> impl Strategy<Value = String> {
        "[aAbB ]{1,4}[aAbB]"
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
        /// Sound: when `conflicts` holds, no answer that holds the
        /// required text passes both checks, as the scorer reads them.
        #[test]
        fn a_conflict_means_no_answer_passes_both(
            required in "\\PC{1,8}",
            cut in (0_usize..8, 0_usize..8),
            flips in prop::collection::vec(any::<bool>(), 8),
            prefix in "\\PC{0,6}",
            suffix in "\\PC{0,6}",
            other in "\\PC{1,4}",
            take_part in any::<bool>(),
        ) {
            // Half the time the forbidden text is a part of the required
            // text in another case, so a conflict is common.
            let chars: Vec<char> = required.chars().collect();
            let (a, b) = (cut.0.min(chars.len() - 1), cut.1.min(chars.len() - 1));
            let part: String = chars[a.min(b)..=a.max(b)].iter().collect();
            let forbidden = if take_part { flipped(&part, &flips) } else { other };
            let answer = format!("{prefix}{}{suffix}", flipped(&required, &flips));
            if conflicts(&required, &forbidden) {
                let both = Check::Contains(required).passes(&answer)
                    && Check::Absent(forbidden).passes(&answer);
                prop_assert!(!both);
            }
        }

        /// Complete for a pair: when `conflicts` does not hold, the
        /// required text itself passes both checks.
        #[test]
        fn no_conflict_means_the_required_text_passes_both(
            required in "\\PC{1,8}",
            forbidden in "\\PC{1,8}",
        ) {
            if !conflicts(&required, &forbidden) {
                prop_assert!(Check::Contains(required.clone()).passes(&required));
                prop_assert!(Check::Absent(forbidden).passes(&required));
            }
        }

        /// Complete for a case: when `refusal` keeps a case, one answer
        /// passes every check of it. That answer is each required text,
        /// joined by a character that no check holds. So three checks
        /// never conflict unless two of them do.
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
                Some(reason) => {
                    prop_assert!(reason.contains("requires text forbidden"), "{}", reason);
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
        ) {
            let cases: Vec<CaseScores> = cases
                .into_iter()
                .map(|(with, without)| CaseScores { with, without })
                .collect();
            let judged = judge(&cases, 5, margin);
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
            prop_assert_eq!(judged.verdict == Verdict::Gain, mean_ok && floor_ok);
            prop_assert_ne!(judged.verdict, Verdict::Unmeasured);
        }
    }
}
