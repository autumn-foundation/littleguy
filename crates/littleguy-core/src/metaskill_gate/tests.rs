use super::*;
use proptest::prelude::*;

fn case(with: &[u32], without: &[u32]) -> CaseScores {
    CaseScores {
        with: with.to_vec(),
        without: without.to_vec(),
    }
}

#[test]
fn a_case_is_fixed_only_past_the_margin() {
    // 800 against 500, a margin of 200: fixed.
    assert_eq!(mark(4000, 5, 2500, 5, 200), Mark::Fixed);
    // 700 against 500 is exactly the margin: it holds.
    assert_eq!(mark(3500, 5, 2500, 5, 200), Mark::Held);
    // 200 against 500: broken.
    assert_eq!(mark(1000, 5, 2500, 5, 200), Mark::Broken);
    // An empty side has no mean, so nothing moved.
    assert_eq!(mark(0, 0, 2500, 5, 0), Mark::Held);
}

#[test]
fn a_gain_needs_more_than_twice_as_many_fixed_as_broken() {
    assert!(ratio_holds(1, 0));
    assert!(ratio_holds(3, 1));
    assert!(!ratio_holds(2, 1), "twice as many is not more than twice");
    assert!(!ratio_holds(0, 0), "a gain needs one fixed case");
    assert!(ratio_holds(u32::MAX, u32::MAX / 2));
    assert!(!ratio_holds(u32::MAX, u32::MAX));
}

#[test]
fn an_edit_that_fixes_three_and_breaks_one_gains() {
    let fixed = case(&[1000; 5], &[0; 5]);
    let broken = case(&[0; 5], &[1000; 5]);
    let held = case(&[500; 5], &[500; 5]);
    let judged = judge(&[fixed.clone(), fixed.clone(), fixed, broken, held], 5, 100);
    assert_eq!(judged.verdict, Verdict::Gain);
    assert_eq!((judged.fixed, judged.broken, judged.held), (3, 1, 1));
    assert_eq!(judged.note(), "fixed 3, broken 1, held 1 of 5 cases");
    assert_eq!(judged.with_mean, Some(700));
    assert_eq!(judged.without_mean, Some(300));
}

#[test]
fn an_edit_that_fixes_two_and_breaks_one_is_no_gain() {
    let fixed = case(&[1000; 5], &[0; 5]);
    let broken = case(&[0; 5], &[1000; 5]);
    let judged = judge(&[fixed.clone(), fixed, broken], 5, 100);
    assert_eq!(judged.verdict, Verdict::NoGain);
    assert_eq!((judged.fixed, judged.broken), (2, 1));
}

#[test]
fn an_edit_that_moves_nothing_is_no_gain() {
    let judged = judge(&[case(&[500; 5], &[500; 5])], 5, 0);
    assert_eq!(judged.verdict, Verdict::NoGain);
    assert_eq!(judged.held, 1);
}

#[test]
fn too_few_trials_are_unmeasured() {
    let fixed = case(&[1000; 4], &[0; 4]);
    assert_eq!(
        judge(std::slice::from_ref(&fixed), 4, 0).verdict,
        Verdict::Unmeasured
    );
    assert_eq!(
        judge(&[fixed], 5, 0).verdict,
        Verdict::Unmeasured,
        "a case with fewer trials than asked"
    );
    assert_eq!(judge(&[], 5, 0).verdict, Verdict::Unmeasured);
}

proptest! {
    #[test]
    fn a_mark_is_the_plain_reading_of_the_means(
        a_sum in 0_u64..=20_000,
        a_n in 0_u32..=20,
        b_sum in 0_u64..=20_000,
        b_n in 0_u32..=20,
        margin in 0_u32..=1000,
    ) {
        let above = |x: u64, xn: u32, y: u64, yn: u32| {
            xn > 0 && yn > 0 && {
                let (x, xn, y, yn, m) = (
                    i128::from(x), i128::from(xn), i128::from(y), i128::from(yn), i128::from(margin),
                );
                x * yn - y * xn > m * xn * yn
            }
        };
        let got = mark(a_sum, a_n, b_sum, b_n, margin);
        let want = if above(a_sum, a_n, b_sum, b_n) {
            Mark::Fixed
        } else if above(b_sum, b_n, a_sum, a_n) {
            Mark::Broken
        } else {
            Mark::Held
        };
        prop_assert_eq!(got, want);
        // A case is never both fixed and broken.
        prop_assert!(!(above(a_sum, a_n, b_sum, b_n) && above(b_sum, b_n, a_sum, a_n)));
    }

    #[test]
    fn a_gain_always_means_the_ratio(
        scores in proptest::collection::vec(
            (proptest::collection::vec(0_u32..=1000, 5), proptest::collection::vec(0_u32..=1000, 5)),
            1..15,
        ),
        margin in 0_u32..=300,
    ) {
        let cases: Vec<CaseScores> = scores
            .into_iter()
            .map(|(with, without)| CaseScores { with, without })
            .collect();
        let judged = judge(&cases, 5, margin);
        prop_assert_eq!(
            usize::try_from(judged.fixed + judged.broken + judged.held).unwrap_or(usize::MAX),
            cases.len()
        );
        if judged.verdict == Verdict::Gain {
            prop_assert!(judged.fixed >= 1);
            prop_assert!(judged.fixed > 2 * judged.broken);
        }
    }
}
