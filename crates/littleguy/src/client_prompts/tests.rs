use super::*;

fn run(state: &str, version: Option<u64>) -> PromptRunEntry {
    PromptRunEntry {
        id: 7,
        kind: String::from("optimize"),
        reason: String::from("owner"),
        state: state.to_owned(),
        trials: 5,
        margin: 100,
        k: 3,
        note: None,
        version,
        created_ms: 1,
        finished_ms: Some(2),
    }
}

#[test]
fn the_listing_shows_sides_runs_and_the_size_of_a_run() {
    let cases = vec![PromptCaseEntry {
        id: String::from("case-1"),
        task: String::from("Say hi."),
        checks: vec![Check::Contains(String::from("hi"))],
        side: String::from("train"),
        source: String::from("owner"),
        read_only: false,
    }];
    let estimate = PromptEstimate {
        train: 1,
        held_out: 0,
        trials: 20,
        mean_trial_usd_micros: Some(5_000),
        max_trials: Some(100),
        blocked: Some(String::from("too few")),
        measure_trials: 30,
        measure_blocked: None,
    };
    let text = render_cases(&cases, &[run("gain", Some(4))], &estimate);
    assert!(
        text.contains("case-1\ttrain\towner\tSay hi.\thas \"hi\""),
        "{text}"
    );
    assert!(
        text.contains("up to 20 trials, about $0.10, capped at 100"),
        "{text}"
    );
    assert!(text.contains("it cannot start yet: too few"), "{text}");
    assert!(text.contains("#7 optimize gain (owner)"), "{text}");
    assert!(text.contains("prompt makes 30 trials"), "{text}");
}

#[test]
fn a_measure_says_where_the_better_text_goes() {
    let report = r#"{"candidates": [{"arm": "edit", "train_mean": null, "passed": true}],
        "held_out": [{"arm": "edit", "verdict": "gain", "fixed": 2, "broken": 0}]}"#;
    let measured = |state: &str| PromptRunEntry {
        kind: String::from("measure"),
        ..run(state, None)
    };
    let text = render_run(&measured("gain"), report, &[]);
    assert!(text.contains("Put it in `system`"), "{text}");
    assert!(
        text.contains("- edit: gain, fixed 2 and broke 0 cases"),
        "{text}"
    );
    assert!(!text.contains("train mean"), "{text}");
    let text = render_run(&measured("no_gain"), report, &[]);
    assert!(!text.contains("Put it in"), "{text}");
}

#[test]
fn a_run_shows_its_causes_edits_and_verdicts() {
    let report = r#"{"hypotheses": [{"label": "terse", "cause": "Too long.", "kind": "format"},
        {"label": "date", "cause": "No date.", "kind": "knowledge"}],
        "candidates": [{"arm": "c0", "train_mean": 900, "passed": true}],
        "held_out": [{"arm": "c0", "verdict": "gain", "fixed": 2, "broken": 0}]}"#;
    let trials = vec![PromptTrialEntry {
        case_id: String::from("k0"),
        arm: String::from("c0"),
        side: String::from("held_out"),
        round: 0,
        score: 1000,
        status: 0,
        ms: 5,
    }];
    let text = render_run(&run("gain", Some(4)), report, &trials);
    assert!(text.contains("overlay version 4"), "{text}");
    assert!(text.contains("- [format] terse: Too long."), "{text}");
    assert!(
        text.contains("No date. (teach this as a memory fact)"),
        "{text}"
    );
    assert!(text.contains("- c0: train mean 900, went on"), "{text}");
    assert!(
        text.contains("- c0: gain, fixed 2 and broke 0 cases"),
        "{text}"
    );
    assert!(text.contains("- held_out c0: 1000 over 1"), "{text}");
}

#[test]
fn a_draft_is_not_saved() {
    let text = render_draft("Hi", &[Check::Absent(String::from("bye"))]);
    assert!(text.contains("Nothing is saved"));
    assert!(text.contains("lacks \"bye\""));
}
