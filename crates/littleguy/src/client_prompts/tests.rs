use super::*;

fn run(state: &str, version: Option<u64>) -> PromptRunEntry {
    PromptRunEntry {
        skill: None,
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

/// ADR `a-kept-skill-improves`.
#[test]
fn an_improve_run_names_its_skill_its_draft_and_what_it_dropped() {
    let run = PromptRunEntry {
        kind: String::from("improve"),
        skill: Some(String::from("note")),
        ..run("gain", Some(4))
    };
    let report = r#"{"hypotheses": [{"label": "too long", "cause": "c", "kind": "rule"}],
        "candidates": [{"arm": "c0", "train_mean": 900, "passed": true}],
        "dropped": [{"hypothesis": 0, "reason": "it does not hold"}]}"#;
    let text = render_run(&run, report, &[]);
    assert!(text.contains("#7 improve note gain (owner)"), "{text}");
    assert!(text.contains("waits as skill draft 4"), "{text}");
    assert!(!text.contains("overlay"), "{text}");
    assert!(text.contains("c0: train mean 900, went on"), "{text}");
    assert!(
        text.contains("no more edits for \"too long\": it does not hold"),
        "{text}"
    );
}

#[test]
fn the_skills_to_improve_say_their_cost_and_what_blocks_them() {
    let mut skill = SkillImproveEntry {
        name: String::from("note"),
        train: 4,
        held_out: 3,
        new_corrections: 2,
        has_run: true,
        trials: 195,
        max_trials: Some(100),
        mean_trial_usd_micros: Some(10_000),
        blocked: Some(String::from("a draft waits")),
        uses: vec![crate::protocol::CaseUse {
            case: littleguy_core::SessionCaseId::new(3),
            runs: 2,
        }],
    };
    let text = render_improvements(std::slice::from_ref(&skill), &[run("no_gain", None)]);
    for wanted in [
        "note: 4 cases from your messages to learn from and 3 to judge it",
        "2 corrections since the last run",
        "up to 195 trials, about $1.95, capped at 100",
        "it cannot start yet: a draft waits",
        "case #3 judged 2 runs",
        "#7 optimize no_gain (owner)",
    ] {
        assert!(text.contains(wanted), "{wanted}: {text}");
    }
    skill.uses[0].runs = 1;
    let text = render_improvements(&[skill], &[]);
    assert!(text.ends_with("case #3 judged 1 run"), "{text}");
    assert_eq!(render_improvements(&[], &[]), "no kept skill");
}

#[test]
fn an_edit_waits_for_its_train_mean_before_it_can_fail() {
    let report = r#"{"candidates":[{"arm":"c0","train_mean":null,"passed":false},
        {"arm":"c1","train_mean":0,"passed":false}]}"#;
    let text = render_run(&run("running", None), report, &[]);
    assert!(text.contains("c0: not yet screened"), "{text}");
    assert!(text.contains("c1: train mean 0, screened out"), "{text}");
}
