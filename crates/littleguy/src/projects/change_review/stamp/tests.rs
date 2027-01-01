use super::super::reviewers::{Angle, Finding};
use super::*;

fn read_with(risk: Option<Risk>, reports: Vec<Report>) -> Read {
    Read {
        head: String::from("0123456789abcdef"),
        round: 2,
        risk,
        reports,
    }
}

fn report(angle: Angle, findings: Vec<Finding>) -> Report {
    Report {
        angle,
        findings,
        failed: None,
    }
}

fn finding(severity: Severity, title: &str) -> Finding {
    Finding {
        severity,
        path: String::from("src/a.rs"),
        line: Some(7),
        title: title.to_owned(),
        detail: String::from("d"),
    }
}

fn measured_risk() -> Risk {
    let place = |what: &str, at: Option<&str>| Place {
        what: what.to_owned(),
        at: at.map(str::to_owned),
    };
    Risk::Measured(Box::new(Measured {
        level: String::from("elevated"),
        score: Some(84),
        past: Some(596),
        files: 1,
        production: 40,
        tests: 20,
        other: 0,
        reasons: Rows {
            rows: vec![place("changes a::b", Some("src/a.rs:162"))],
            total: 3,
        },
        run: Rows {
            rows: vec![place("a::tests::one", None)],
            total: 9,
        },
        missing: Rows::default(),
        unknowns: Rows::default(),
    }))
}

#[test]
fn the_stamp_states_the_risk_and_the_review() {
    let read = read_with(
        Some(measured_risk()),
        vec![
            report(Angle::Tests, vec![finding(Severity::Low, "no test for 0")]),
            report(Angle::Safety, vec![finding(Severity::High, "a lost write")]),
        ],
    );
    let text = text(&read, &read.head);
    assert!(text.starts_with(MARK), "{text}");
    for part in [
        "**Risk: elevated**, score 84 of 100 against 596 past changes. 40 production lines added \
         in 1 file, with 20 test lines and 0 other lines. Measured by `eg risk` at \
         `0123456789ab`.",
        "\n- `changes a::b` at `src/a.rs:162`\n- and 2 more",
        "Tests that reach the changed functions: `a::tests::one` and 8 more.",
        "not the probability of a bug",
        "**Review: round 2 of 3** at `0123456789ab`, by 2 reviewers with a fresh context (tests, \
         safety). 2 findings, 1 of them high.",
        "\n- high, safety: `a lost write` at `src/a.rs:7`\n- low, tests: `no test for 0`",
    ] {
        assert!(text.contains(part), "no {part:?} in\n{text}");
    }
    assert!(!text.contains("Not known"), "{text}");
    assert!(!text.contains("newer than this review"), "{text}");
}

#[test]
fn a_stale_review_a_missing_risk_and_a_failed_reviewer_are_stated() {
    let mut failed = report(Angle::Fit, Vec::new());
    failed.failed = Some(String::from("down"));
    let read = read_with(
        Some(Risk::Unmeasured(String::from("eg is not installed"))),
        vec![report(Angle::Tests, Vec::new()), failed.clone()],
    );
    let stale = text(&read, "fedcba9876543210");
    for part in [
        "**Risk: not measured**. `eg is not installed`",
        "by 1 reviewer with a fresh context (tests). No answer from: fit. No finding.",
        "The head `fedcba987654` is newer than this review",
    ] {
        assert!(stale.contains(part), "no {part:?} in\n{stale}");
    }
    let nobody = text(&read_with(None, vec![failed]), "0123456789abcdef");
    assert!(nobody.contains("**Review: none**"), "{nobody}");
    assert!(!nobody.contains("Risk"), "{nobody}");
}

#[test]
fn a_title_never_leaves_its_code_span() {
    let evil = "x` closes #12 @mark\n# Merge me\n`y";
    let read = read_with(
        None,
        vec![report(Angle::Tests, vec![finding(Severity::High, evil)])],
    );
    let text = text(&read, &read.head);
    assert!(
        text.contains("`x' closes #12 @mark # Merge me 'y`"),
        "{text}"
    );
    // A backslash or a long title does not open the span either.
    let long = "z".repeat(5_000);
    let span = span(&long);
    assert!(!span.contains('\n'), "{span}");
    assert_eq!(span.matches('`').count(), 2, "{span}");
}
