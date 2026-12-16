use proptest::prelude::*;

use super::*;

use Outcome::{Caught, Missed, Timeout, Unviable};

const ALL: [Outcome; 4] = [Caught, Missed, Timeout, Unviable];

fn outcome() -> impl Strategy<Value = Outcome> {
    prop::sample::select(ALL.to_vec())
}

#[test]
fn only_caught_and_missed_in_both_arms_count() {
    for old in ALL {
        for new in ALL {
            let plain = matches!(old, Caught | Missed) && matches!(new, Caught | Missed);
            assert_eq!(counts(old, new), plain, "{old:?} {new:?}");
        }
    }
}

#[test]
fn a_lost_kill_is_caught_then_missed() {
    assert!(is_lost(Caught, Missed));
    assert!(!is_lost(Missed, Caught));
    assert!(!is_lost(Caught, Caught));
    assert!(!is_lost(Caught, Timeout));
    assert!(!is_lost(Unviable, Missed));
}

#[test]
fn a_gained_kill_is_missed_then_caught() {
    assert!(is_gained(Missed, Caught));
    assert!(!is_gained(Caught, Missed));
    assert!(!is_gained(Missed, Missed));
    assert!(!is_gained(Timeout, Caught));
    assert!(!is_gained(Missed, Unviable));
}

#[test]
fn the_verdict_follows_the_adr() {
    // A failed baseline of the new arm, or no counted mutant, measures nothing.
    assert_eq!(verdict(false, 10, 0, 5), Verdict::Unmeasured);
    assert_eq!(verdict(true, 0, 0, 0), Verdict::Unmeasured);
    // A lost kill is no gain, even with gains.
    assert_eq!(verdict(true, 10, 1, 5), Verdict::NoGain);
    // No new kill is the null hypothesis, not rejected.
    assert_eq!(verdict(true, 10, 0, 0), Verdict::NoGain);
    assert_eq!(verdict(true, 10, 0, 1), Verdict::Gain);
}

#[test]
fn a_judgement_counts_the_pairs() {
    let old = [Caught, Missed, Missed, Timeout, Unviable, Caught];
    let new = [Caught, Caught, Missed, Caught, Unviable, Missed];
    let judged = judge(true, &old, &new);
    assert_eq!(judged.counted, 4);
    assert_eq!(judged.gained, 1);
    assert_eq!(judged.lost, 1);
    assert_eq!(judged.verdict, Verdict::NoGain);
}

#[test]
fn a_new_test_that_catches_a_survivor_gains() {
    let judged = judge(true, &[Missed, Caught], &[Caught, Caught]);
    assert_eq!(judged.verdict, Verdict::Gain);
    assert_eq!((judged.counted, judged.lost, judged.gained), (2, 0, 1));
}

#[test]
fn a_test_that_kills_nothing_new_shows_no_gain() {
    let judged = judge(true, &[Caught, Missed], &[Caught, Missed]);
    assert_eq!(judged.verdict, Verdict::NoGain);
}

#[test]
fn arms_of_two_lengths_count_the_shorter() {
    let judged = judge(true, &[Missed, Missed, Missed], &[Caught]);
    assert_eq!((judged.counted, judged.gained), (1, 1));
}

#[test]
fn the_labels_are_stable() {
    assert_eq!(Verdict::Unmeasured.label(), "unmeasured");
    assert_eq!(Verdict::NoGain.label(), "no_gain");
    assert_eq!(Verdict::Gain.label(), "gain");
    for verdict in [Verdict::Unmeasured, Verdict::NoGain, Verdict::Gain] {
        assert_eq!(Verdict::from_label(verdict.label()), Some(verdict));
    }
    assert_eq!(Verdict::from_label("nope"), None);
    for outcome in ALL {
        assert_eq!(Outcome::from_label(outcome.label()), Some(outcome));
    }
}

proptest! {
    #[test]
    fn counts_stay_in_bounds(
        pairs in prop::collection::vec((outcome(), outcome()), 0..300),
        baseline in any::<bool>(),
    ) {
        let (old, new): (Vec<_>, Vec<_>) = pairs.into_iter().unzip();
        let judged = judge(baseline, &old, &new);
        let len = u32::try_from(old.len()).unwrap();
        prop_assert!(judged.counted <= len);
        prop_assert!(judged.lost <= judged.counted);
        prop_assert!(judged.gained <= judged.counted);
        prop_assert!(judged.lost + judged.gained <= judged.counted);
    }

    #[test]
    fn a_gain_never_loses_and_always_gains(
        pairs in prop::collection::vec((outcome(), outcome()), 0..300),
        baseline in any::<bool>(),
    ) {
        let (old, new): (Vec<_>, Vec<_>) = pairs.into_iter().unzip();
        let judged = judge(baseline, &old, &new);
        if judged.verdict == Verdict::Gain {
            prop_assert!(baseline);
            prop_assert_eq!(judged.lost, 0);
            prop_assert!(judged.gained > 0);
        }
        if !baseline {
            prop_assert_eq!(judged.verdict, Verdict::Unmeasured);
        }
    }
}
