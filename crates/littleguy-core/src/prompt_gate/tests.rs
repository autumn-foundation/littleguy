use super::*;
use proptest::prelude::*;

fn case(candidate: &[u32], base: &[u32]) -> CaseScores {
    CaseScores {
        candidate: candidate.to_vec(),
        base: base.to_vec(),
        no_harm: false,
    }
}

const MARGIN: u32 = 100;

#[test]
fn an_edit_that_fixes_a_case_and_breaks_none_gains() {
    let cases = [
        case(&[1000; 5], &[0; 5]),
        case(&[500; 5], &[500; 5]),
        case(&[700; 5], &[700; 5]),
    ];
    let judged = judge(&cases, 5, MARGIN, 900, 1000);
    assert_eq!(judged.verdict, Verdict::Gain);
    assert_eq!((judged.fixed, judged.broken), (1, 0));
}

#[test]
fn a_broken_do_no_harm_case_is_no_gain_whatever_the_others_say() {
    let fixed = || case(&[1000; 5], &[0; 5]);
    let broken = case(&[0; 5], &[1000; 5]);
    let mut cases = vec![fixed(), fixed(), fixed(), broken];
    let judged = judge(&cases, 5, MARGIN, 500, 1000);
    assert_eq!((judged.verdict, judged.harmed), (Verdict::Gain, false));
    cases[3].no_harm = true;
    let judged = judge(&cases, 5, MARGIN, 500, 1000);
    assert_eq!((judged.verdict, judged.harmed), (Verdict::NoGain, true));
    // A do-no-harm case that holds stops nothing.
    cases[3].candidate = vec![1000; 5];
    let judged = judge(&cases, 5, MARGIN, 500, 1000);
    assert_eq!((judged.verdict, judged.harmed), (Verdict::Gain, false));
}

#[test]
fn two_fixed_against_one_broken_is_no_gain() {
    // The rule needs more than twice as many fixed as broken.
    let cases = [
        case(&[1000; 5], &[0; 5]),
        case(&[1000; 5], &[0; 5]),
        case(&[0; 5], &[1000; 5]),
    ];
    let judged = judge(&cases, 5, MARGIN, 1000, 1000);
    assert_eq!((judged.fixed, judged.broken), (2, 1));
    assert_eq!(judged.verdict, Verdict::NoGain);
}

#[test]
fn three_fixed_against_one_broken_gains() {
    let cases = [
        case(&[1000; 5], &[0; 5]),
        case(&[1000; 5], &[0; 5]),
        case(&[1000; 5], &[0; 5]),
        case(&[0; 5], &[1000; 5]),
    ];
    assert_eq!(judge(&cases, 5, MARGIN, 1000, 1000).verdict, Verdict::Gain);
}

#[test]
fn a_shorter_prompt_that_breaks_nothing_is_a_trim() {
    let cases = [case(&[800; 5], &[800; 5]), case(&[600; 5], &[650; 5])];
    let judged = judge(&cases, 5, MARGIN, 900, 1000);
    assert_eq!(judged.verdict, Verdict::Trim);
    assert!(judged.verdict.adoptable());
}

#[test]
fn a_trim_must_cut_a_tenth() {
    let cases = [case(&[800; 5], &[800; 5])];
    assert_eq!(judge(&cases, 5, MARGIN, 901, 1000).verdict, Verdict::NoGain);
}

#[test]
fn a_shorter_prompt_that_breaks_a_case_is_no_trim() {
    let cases = [case(&[0; 5], &[1000; 5])];
    assert_eq!(judge(&cases, 5, MARGIN, 100, 1000).verdict, Verdict::NoGain);
}

#[test]
fn too_few_trials_is_unmeasured() {
    let cases = [case(&[1000; 4], &[0; 5])];
    assert_eq!(
        judge(&cases, 5, MARGIN, 1000, 1000).verdict,
        Verdict::Unmeasured
    );
    let cases = [case(&[1000; 4], &[0; 4])];
    assert_eq!(
        judge(&cases, 4, MARGIN, 1000, 1000).verdict,
        Verdict::Unmeasured,
        "under five trials per arm proves nothing"
    );
    assert_eq!(
        judge(&[], 5, MARGIN, 1000, 1000).verdict,
        Verdict::Unmeasured
    );
}

#[test]
fn a_change_inside_the_margin_is_neither_fixed_nor_broken() {
    assert!(!fixed(550, 1, 500, 1, 100));
    assert!(!broken(450, 1, 500, 1, 100));
    assert!(fixed(601, 1, 500, 1, 100));
    assert!(broken(399, 1, 500, 1, 100));
    assert!(
        !fixed(600, 1, 500, 1, 100),
        "exactly the margin is not more"
    );
}

#[test]
fn the_screen_takes_a_higher_mean_or_a_tie_that_is_shorter() {
    assert!(screen(&[600, 600], &[500, 500], 1000, 1000));
    assert!(!screen(&[500, 500], &[500, 500], 1000, 1000));
    assert!(screen(&[500, 500], &[500, 500], 900, 1000));
    assert!(!screen(&[400, 400], &[500, 500], 100, 1000));
    assert!(!screen(&[], &[500], 100, 1000));
}

#[test]
fn a_side_never_changes_and_about_a_third_is_held_out() {
    assert_eq!(Side::of("case-1"), Side::of("case-1"));
    let held = (0..3000)
        .filter(|n| Side::of(&format!("case-{n}")) == Side::HeldOut)
        .count();
    assert!((800..1200).contains(&held), "held out: {held}");
}

#[test]
fn a_run_needs_three_cases_on_each_side() {
    assert!(too_few(3, 3).is_none());
    assert!(too_few(2, 3).is_some());
    assert!(too_few(5, 1).is_some_and(|why| why.contains("1 held out")));
}

#[test]
fn a_measure_needs_three_held_out_cases_only() {
    assert_eq!(too_few_held_out(3), None);
    assert!(too_few_held_out(2).is_some_and(|why| why.contains("It has 2.")));
}

#[test]
fn a_label_reads_back() {
    for verdict in [
        Verdict::Unmeasured,
        Verdict::NoGain,
        Verdict::Trim,
        Verdict::Gain,
    ] {
        assert_eq!(Verdict::from_label(verdict.label()), Some(verdict));
    }
    assert_eq!(Verdict::from_label("maybe"), None);
}

proptest! {
    #[test]
    fn a_gain_always_means_the_ratio(
        measured: bool,
        harmed: bool,
        fixed_n in 0_u32..50,
        broken_n in 0_u32..50,
        short: bool,
    ) {
        let v = verdict(measured, harmed, fixed_n, broken_n, short);
        if v == Verdict::Gain {
            prop_assert!(measured && fixed_n > 0 && fixed_n > 2 * broken_n);
        }
        if v == Verdict::Trim {
            prop_assert!(measured && broken_n == 0 && short);
        }
        if !measured {
            prop_assert_eq!(v, Verdict::Unmeasured);
        } else if harmed {
            prop_assert_eq!(v, Verdict::NoGain);
        }
    }

    #[test]
    fn fixed_and_broken_never_both_hold(
        c in proptest::collection::vec(0_u32..=1000, 1..20),
        b in proptest::collection::vec(0_u32..=1000, 1..20),
        margin in 0_u32..=1000,
    ) {
        let cs = sum_from(&c, 0);
        let bs = sum_from(&b, 0);
        let (cn, bn) = (u32::try_from(c.len()).unwrap(), u32::try_from(b.len()).unwrap());
        prop_assert!(!(fixed(cs, cn, bs, bn, margin) && broken(cs, cn, bs, bn, margin)));
    }

    #[test]
    fn swapping_the_arms_swaps_fixed_and_broken(
        c in proptest::collection::vec(0_u32..=1000, 1..20),
        b in proptest::collection::vec(0_u32..=1000, 1..20),
        margin in 0_u32..=1000,
    ) {
        let cs = sum_from(&c, 0);
        let bs = sum_from(&b, 0);
        let (cn, bn) = (u32::try_from(c.len()).unwrap(), u32::try_from(b.len()).unwrap());
        prop_assert_eq!(fixed(cs, cn, bs, bn, margin), broken(bs, bn, cs, cn, margin));
    }
}

#[test]
fn a_candidate_that_can_only_tie_stops_unless_it_is_shorter() {
    let base = [1000, 1000, 0];
    assert!(can_pass(&[], 3, &base, 1000, 1000));
    assert!(can_pass(&[1000], 2, &base, 1000, 1000));
    // Two full scores tie the base.
    assert!(!can_pass(&[0], 2, &base, 1000, 1000));
    assert!(can_pass(&[0], 2, &base, 900, 1000));
    assert!(!can_pass(&[0, 0], 1, &base, 900, 1000));
}

proptest! {
    /// A stop never loses a candidate that would pass.
    #[test]
    fn a_stopped_candidate_never_passes(
        scores in prop::collection::vec(prop::sample::select(vec![0_u32, 333, 500, 1000]), 1..12),
        base in prop::collection::vec(prop::sample::select(vec![0_u32, 333, 500, 1000]), 1..12),
        ran in 0_usize..12,
        chars in 800_u64..1100,
    ) {
        let ran = ran.min(scores.len());
        if screen(&scores, &base, chars, 1000) {
            prop_assert!(can_pass(&scores[..ran], scores.len() - ran, &base, chars, 1000));
        }
    }
}
