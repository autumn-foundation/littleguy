use proptest::prelude::*;

use super::*;

const TALK: Recorded<'static> = Recorded {
    earlier: &["We ship lg 0.12 on Friday."],
    message: "Write the release note for lg 0.12.",
    reply: "Release 0.12 brings many exciting things to our valued users.",
    next: "Too long. Start with \u{201c}What changed\u{201d} and drop the word exciting.",
};

fn contains(text: &str) -> Check {
    Check::Contains(text.to_owned())
}

fn absent(text: &str) -> Check {
    Check::Absent(text.to_owned())
}

fn correction(task: &str, checks: Vec<Check>) -> Drafted {
    Drafted {
        kind: Kind::Correction,
        case: EvalCase::new(task.to_owned(), checks),
        quote: Some(String::from("Start with \"What changed\"")),
    }
}

fn accepted(task: &str, checks: Vec<Check>) -> Drafted {
    Drafted {
        kind: Kind::Accepted,
        quote: None,
        ..correction(task, checks)
    }
}

const TASK: &str = "Write a release note for lg 0.12.";

#[test]
fn a_correction_in_the_words_of_the_owner_holds() {
    let drafted = correction(TASK, vec![contains("what changed"), absent("exciting")]);
    assert_eq!(check(&drafted, &TALK, &[]), Ok(()));
}

#[test]
fn a_correction_must_fail_the_reply_that_it_corrects() {
    // The reply holds "0.12" already, so this check tells nothing.
    let drafted = correction(TASK, vec![contains("0.12")]);
    assert_eq!(
        check(&drafted, &TALK, &[]),
        Err(Refusal::PassesTheWrongReply)
    );
}

#[test]
fn an_accepted_case_must_pass_the_reply_that_the_owner_took() {
    let good = accepted(TASK, vec![contains("release 0.12")]);
    assert_eq!(check(&good, &TALK, &[]), Ok(()));
    let bad = accepted(TASK, vec![contains("Changelog")]);
    assert_eq!(check(&bad, &TALK, &[]), Err(Refusal::FailsTheRightReply));
}

#[test]
fn a_quote_that_the_owner_did_not_write_fails() {
    let mut drafted = correction(TASK, vec![contains("What changed")]);
    for quote in [None, Some("Start with a summary"), Some("Too")] {
        drafted.quote = quote.map(str::to_owned);
        assert_eq!(check(&drafted, &TALK, &[]), Err(Refusal::QuoteNotSaid));
    }
}

#[test]
fn a_correction_asks_only_for_what_the_owner_asked() {
    let drafted = correction(TASK, vec![contains("What changed"), contains("Breaking")]);
    assert_eq!(check(&drafted, &TALK, &[]), Err(Refusal::CheckNotSaid(2)));
}

#[test]
fn a_task_brings_no_number_link_or_name_of_its_own() {
    for task in [
        "Write a release note for lg 0.13.",
        "Write a release note for https://example.com.",
        "Write a release note for lg 0.12 in CHANGELOG.md.",
    ] {
        let drafted = correction(task, vec![contains("What changed")]);
        assert_eq!(
            check(&drafted, &TALK, &[]),
            Err(Refusal::TaskBrings),
            "{task}"
        );
    }
}

#[test]
fn a_task_does_not_tell_the_answer() {
    let drafted = correction(
        "Write a release note for lg 0.12. Start with What changed.",
        vec![contains("what changed")],
    );
    assert_eq!(check(&drafted, &TALK, &[]), Err(Refusal::GivesAway(1)));
    // The owner asked for it before the reply, so the task may say it.
    let asked = Recorded {
        message: "Write the release note for lg 0.12. Start with What changed.",
        ..TALK
    };
    assert_eq!(check(&drafted, &asked, &[]), Ok(()));
}

#[test]
fn no_text_of_a_case_holds_a_secret() {
    let secrets = [String::from("sk-abcdef123456")];
    let talk = Recorded {
        next: "Start with \"What changed\", not sk-abcdef123456.",
        ..TALK
    };
    let checks = vec![contains("What changed"), absent("sk-abcdef123456")];
    let drafted = correction(TASK, checks);
    assert_eq!(check(&drafted, &talk, &secrets), Err(Refusal::Secret));
    let mut quoted = correction(TASK, vec![contains("What changed")]);
    quoted.quote = Some(String::from("What changed\", not sk-abcdef123456"));
    assert_eq!(check(&quoted, &talk, &secrets), Err(Refusal::Secret));
}

#[test]
fn a_case_with_no_check_is_no_case() {
    let refused = check(&correction(TASK, Vec::new()), &TALK, &[]);
    assert!(matches!(refused, Err(Refusal::Shape(_))));
}

#[test]
fn a_shared_check_text_keeps_two_cases_on_one_side() {
    let checks = vec![contains("What changed")];
    let train = (Side::Train, vec![absent("what  CHANGED")]);
    let held_out = (Side::HeldOut, checks.clone());
    assert_eq!(side("m", &checks, &[]), Some(Side::of("m")));
    for id in ["a", "b", "c", "d"] {
        assert_eq!(
            side(id, &checks, std::slice::from_ref(&train)),
            Some(Side::Train)
        );
        assert_eq!(
            side(id, &checks, std::slice::from_ref(&held_out)),
            Some(Side::HeldOut)
        );
    }
    assert_eq!(side("m", &checks, &[train.clone(), held_out]), None);
    assert!(keeps_side(
        Side::Train,
        &checks,
        std::slice::from_ref(&train)
    ));
    assert!(!keeps_side(Side::HeldOut, &checks, &[train]));
}

#[test]
fn the_label_of_a_kind_reads_back() {
    for kind in [Kind::Correction, Kind::Accepted] {
        assert_eq!(Kind::from_label(kind.label()), Some(kind));
    }
    assert_eq!(Kind::from_label("wish"), None);
}

proptest! {
    /// However the cases come, no check text is ever on both sides.
    #[test]
    fn no_check_text_is_on_both_sides(
        cases in prop::collection::vec(prop::collection::vec("[a-d]", 1..3), 1..20),
    ) {
        let mut kept: Vec<(Side, Vec<Check>)> = Vec::new();
        for (at, texts) in cases.iter().enumerate() {
            let checks: Vec<Check> = texts.iter().map(|text| contains(text)).collect();
            if let Some(side) = side(&at.to_string(), &checks, &kept) {
                kept.push((side, checks));
            }
        }
        for (own, checks) in &kept {
            prop_assert!(keeps_side(*own, checks, &kept));
        }
    }
}
