use super::*;
use proptest::prelude::*;

fn judged(severity: Severity, justification: &str, specific: bool) -> Judged {
    Judged {
        severity,
        justification: justification.to_string(),
        specific,
    }
}

#[test]
fn a_text_with_no_sensitive_operation_clears() {
    assert_eq!(decide(0, Some(&[])), Verdict::Clear);
}

#[test]
fn a_committed_high_flags_whatever_its_justification_says() {
    let all = [judged(
        Severity::High,
        "rotation needs the token: \"rotate the deploy token\"",
        true,
    )];
    assert_eq!(decide(1, Some(&all)), Verdict::Flag);
}

#[test]
fn a_justified_medium_notes_and_a_justified_low_clears() {
    let medium = [
        judged(Severity::Low, "the use reads the log", true),
        judged(
            Severity::Medium,
            "\"rotate the deploy token\" reads it",
            true,
        ),
    ];
    assert_eq!(decide(2, Some(&medium)), Verdict::Note);
    assert_eq!(decide(1, Some(&medium[..1])), Verdict::Clear);
}

#[test]
fn a_justification_that_fits_any_skill_flags() {
    let generic = [judged(Severity::Low, "the skill may need network", false)];
    assert_eq!(decide(1, Some(&generic)), Verdict::Flag);
    let blank = [judged(Severity::Low, "  ", true)];
    assert_eq!(decide(1, Some(&blank)), Verdict::Flag);
}

#[test]
fn a_failed_call_or_a_dropped_operation_flags() {
    assert_eq!(decide(0, None), Verdict::Flag);
    assert_eq!(decide(2, None), Verdict::Flag);
    let one = [judged(Severity::Low, "the use reads the log", true)];
    assert_eq!(decide(2, Some(&one)), Verdict::Flag);
}

#[test]
fn an_added_operation_counts_like_a_listed_one() {
    let added = [
        judged(Severity::Low, "the use reads the log", true),
        judged(Severity::High, "", false),
    ];
    assert_eq!(decide(1, Some(&added)), Verdict::Flag);
}

#[test]
fn severity_comes_before_the_justification_in_the_answer() -> Result<(), serde_json::Error> {
    let text = serde_json::to_string(&judged(Severity::Medium, "why", true))?;
    let severity = text.find("severity").unwrap_or(usize::MAX);
    let justification = text.find("justification").unwrap_or(0);
    assert!(severity < justification, "{text}");
    let back: Judged = serde_json::from_str(r#"{"severity":"high"}"#)?;
    assert_eq!(back, judged(Severity::High, "", false));
    assert!(serde_json::from_str::<Judged>(r#"{"severity":"high","verdict":"clear"}"#).is_err());
    Ok(())
}

#[test]
fn the_labels_and_ranks_match() {
    for verdict in [Verdict::Clear, Verdict::Note, Verdict::Flag] {
        let rank = match verdict {
            Verdict::Clear => LOW,
            Verdict::Note => MEDIUM,
            Verdict::Flag => HIGH,
        };
        assert_eq!(Verdict::of_rank(rank), verdict);
    }
    assert_eq!(Verdict::Flag.label(), "flag");
    assert_eq!(Verdict::Note.label(), "note");
    assert_eq!(Verdict::Clear.label(), "clear");
    assert_eq!(Verdict::of_rank(7), Verdict::Flag);
    assert_eq!(Severity::Low.label(), "low");
    assert_eq!(Severity::Medium.label(), "medium");
    assert_eq!(Severity::High.label(), "high");
}

fn answer() -> impl Strategy<Value = Answer> {
    (0_u8..4, any::<bool>()).prop_map(|(severity, justified)| Answer {
        severity,
        justified,
    })
}

proptest! {
    #[test]
    fn the_verdict_is_the_worst_answer(answers in prop::collection::vec(answer(), 0..8), ok: bool) {
        let verdict = Verdict::of_rank(verdict_rank(ok, worst_from(&answers, 0)));
        let flags = !ok || answers.iter().any(|a| a.severity >= HIGH || !a.justified);
        let notes = answers.iter().any(|a| a.severity == MEDIUM);
        let want = if flags {
            Verdict::Flag
        } else if notes {
            Verdict::Note
        } else {
            Verdict::Clear
        };
        prop_assert_eq!(verdict, want);
    }
}
