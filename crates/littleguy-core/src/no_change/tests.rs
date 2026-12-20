use super::*;
use proptest::prelude::*;
use serde_json::json;

fn good() -> Value {
    json!({
        "project": "egregore",
        "subject": {"issue": 412},
        "reason": "already_fixed",
        "evidence": [{"commit": "1F3C9E2"}, {"path": "/src/fs.rs", "line": 120}, {"pull": 398}],
        "remaining": [],
        "summary": "The timeout guard of #398 covers the report.",
    })
}

#[test]
fn a_full_call_reads() {
    let call = parse(&good()).unwrap();
    assert_eq!(call.project, "egregore");
    assert_eq!(call.subject, Subject::Issue(412));
    assert_eq!(call.subject.line(), "issue 412");
    assert_eq!(call.reason, Reason::AlreadyFixed);
    assert_eq!(
        call.evidence,
        [
            Handle::Commit("1f3c9e2".into()),
            Handle::Path {
                path: "src/fs.rs".into(),
                line: Some(120)
            },
            Handle::Pull(398),
        ]
    );
    assert_eq!(call.remaining, Vec::<String>::new());
}

#[test]
fn remaining_is_required_and_a_part_refuses() {
    let mut input = good();
    input.as_object_mut().unwrap().remove("remaining");
    assert!(
        parse(&input)
            .unwrap_err()
            .contains("`remaining` is required")
    );
    input["remaining"] = json!(["the retry path still drops the error"]);
    let call = parse(&input).unwrap();
    assert_eq!(decide(call.remaining.len(), 3, 3), Decision::Remains);
}

#[test]
fn each_subject_reads_and_a_wrong_one_does_not() {
    for (subject, kind) in [
        (json!({"issue": 1}), "issue"),
        (json!({"pull": 2}), "pull"),
        (json!({"post": "post-77"}), "post"),
        (json!({"idea": 3}), "idea"),
    ] {
        let mut input = good();
        input["subject"] = subject;
        assert_eq!(parse(&input).unwrap().subject.kind(), kind);
    }
    for subject in [
        json!({"issue": 0}),
        json!({"issue": 1, "pull": 2}),
        json!({"post": "a b"}),
        json!({"branch": "x"}),
        json!(5),
    ] {
        let mut input = good();
        input["subject"] = subject.clone();
        assert!(parse(&input).is_err(), "{subject}");
    }
}

#[test]
fn a_wrong_handle_is_refused() {
    for handle in [
        json!({"commit": "abc"}),
        json!({"commit": "zzzzzzz"}),
        json!({"path": "../etc/passwd"}),
        json!({"path": ".git/config"}),
        json!({"path": "src/a.rs", "line": 0}),
        json!({"path": "src/a.rs", "commit": "1234567"}),
        json!({"issue": -1}),
        json!({"file": "x"}),
    ] {
        let mut input = good();
        input["evidence"] = json!([handle.clone()]);
        assert!(parse(&input).is_err(), "{handle}");
    }
}

#[test]
fn too_much_evidence_is_refused() {
    let mut input = good();
    input["evidence"] = json!(vec![json!({"pull": 1}); MAX_EVIDENCE + 1]);
    assert_eq!(
        parse(&input).unwrap_err(),
        Decision::EvidenceCount.refusal().unwrap()
    );
}

#[test]
fn the_summary_is_needed_and_bounded() {
    let mut input = good();
    input["summary"] = json!("  ");
    assert!(parse(&input).is_err());
    input["summary"] = json!("é".repeat(MAX_SUMMARY));
    assert!(parse(&input).is_ok());
    input["summary"] = json!("é".repeat(MAX_SUMMARY + 1));
    assert!(parse(&input).is_err());
}

#[test]
fn a_reason_reads_by_its_name() {
    for reason in Reason::ALL {
        assert_eq!(Reason::of(reason.as_str()), Some(reason));
    }
    assert_eq!(Reason::of("partly_fixed"), None);
}

#[test]
fn only_commits_and_paths_are_checkable() {
    assert!(Handle::Commit("1234567".into()).checkable());
    assert!(
        Handle::Path {
            path: "a".into(),
            line: None
        }
        .checkable()
    );
    assert!(!Handle::Issue(1).checkable());
    assert!(!Handle::Pull(1).checkable());
}

#[test]
fn the_decisions() {
    assert_eq!(decide(0, 1, 1), Decision::Concluded);
    assert_eq!(decide(0, MAX_EVIDENCE, 1), Decision::Concluded);
    assert_eq!(decide(1, 3, 3), Decision::Remains);
    assert_eq!(decide(0, 0, 0), Decision::EvidenceCount);
    assert_eq!(decide(0, MAX_EVIDENCE + 1, 1), Decision::EvidenceCount);
    assert_eq!(decide(0, 2, 0), Decision::Unchecked);
    assert_eq!(decide(0, 2, 3), Decision::Unchecked);
    assert!(Decision::Concluded.refusal().is_none());
}

#[test]
fn clip_takes_out_control_characters() {
    assert_eq!(clip("a\u{0}b\nc", 10), "a b c");
    assert_eq!(clip("abcdef", 3), "abc");
}

proptest! {
    /// No call with a remaining part, or with no checked handle, ever
    /// concludes.
    #[test]
    fn a_conclusion_needs_nothing_remaining_and_a_checked_handle(
        remaining in 0usize..20,
        handles in 0usize..20,
        checked in 0usize..20,
    ) {
        let decision = decide(remaining, handles, checked);
        if decision == Decision::Concluded {
            prop_assert_eq!(remaining, 0);
            prop_assert!(checked >= 1 && checked <= handles);
            prop_assert!(handles <= MAX_EVIDENCE);
        }
        if remaining > 0 {
            prop_assert_eq!(decision, Decision::Remains);
        }
    }

    /// A parsed call keeps every part of `remaining`, so a list never reads
    /// as empty.
    #[test]
    fn parse_keeps_each_remaining_part(parts in proptest::collection::vec(".{0,40}", 0..30)) {
        let empty = parts.is_empty();
        let mut input = good();
        input["remaining"] = json!(parts);
        let call = parse(&input).unwrap();
        prop_assert_eq!(call.remaining.is_empty(), empty);
    }
}
