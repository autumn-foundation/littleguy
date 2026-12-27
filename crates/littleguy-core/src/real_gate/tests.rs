use proptest::prelude::*;

use super::*;
use crate::skill_gate::Verdict;

fn case(with: u32, without: u32) -> CaseScores {
    CaseScores {
        with: vec![with; 5],
        without: vec![without; 5],
    }
}

#[test]
fn a_loss_on_real_work_beats_easy_cases_of_the_author() {
    let real = [case(0, 1000), case(500, 500), case(500, 500)];
    assert_eq!(judge(Verdict::Gain, &real), Judged::NoGain);
    assert_eq!(judge(Verdict::Gain, &real).verdict(), Verdict::NoGain);
}

#[test]
fn a_gain_on_real_work_is_real_evidence() {
    let real = [case(1000, 0), case(500, 500), case(500, 500)];
    let judged = judge(Verdict::Gain, &real);
    assert_eq!(judged, Judged::Real);
    assert_eq!(judged.verdict(), Verdict::Gain);
    assert_eq!(judged.evidence(), Some(Evidence::Real));
}

#[test]
fn real_cases_that_never_move_leave_the_evidence_with_the_author() {
    let real = vec![case(1000, 1000); 4];
    let judged = judge(Verdict::Gain, &real);
    assert_eq!(judged, Judged::Author);
    assert_eq!(judged.evidence(), Some(Evidence::Author));
}

#[test]
fn too_few_real_cases_judge_nothing() {
    assert_eq!(judge(Verdict::Gain, &[]), Judged::Author);
    let loss = [case(0, 1000), case(0, 1000)];
    assert_eq!(judge(Verdict::Gain, &loss), Judged::Author);
}

#[test]
fn the_label_of_the_evidence_reads_back() {
    for evidence in [Evidence::Author, Evidence::Real] {
        assert_eq!(Evidence::from_label(evidence.label()), Some(evidence));
    }
    assert_eq!(Evidence::from_label("owner"), None);
}

proptest! {
    #[test]
    fn no_other_verdict_turns_into_a_gain(
        cases in 0_u32..8,
        mean_ok: bool,
        telling: bool,
    ) {
        for all in [Verdict::Unmeasured, Verdict::NoGain] {
            let judged = judged(all, cases, mean_ok, telling);
            prop_assert_eq!(judged.verdict(), all);
            prop_assert_eq!(judged.evidence(), None);
        }
    }

    #[test]
    fn a_real_gain_has_three_cases_and_a_mean_that_holds(
        scores in prop::collection::vec((0_u32..=1000, 0_u32..=1000), 0..7),
    ) {
        let cases: Vec<CaseScores> = scores.iter().map(|&(w, o)| case(w, o)).collect();
        if judge(Verdict::Gain, &cases) == Judged::Real {
            prop_assert!(cases.len() >= 3);
            let with: u32 = scores.iter().map(|s| s.0).sum();
            let without: u32 = scores.iter().map(|s| s.1).sum();
            prop_assert!(with >= without);
        }
    }
}
