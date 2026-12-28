use littleguy_stores::SqliteStores;
use proptest::prelude::*;

use super::super::tests::{Fake, Mind, RULE, add_cases, drive, ids, optimize, settings};
use super::*;

const BOUNDS: Bounds = Bounds { edits: 4, tries: 3 };

/// A report with a cause of each of `kinds`.
fn report(kinds: &[Kind]) -> Report {
    Report {
        hypotheses: kinds
            .iter()
            .map(|&kind| Hypothesis {
                label: String::from("l"),
                cause: String::from("c"),
                kind,
                trials: Vec::new(),
            })
            .collect(),
        ..Report::default()
    }
}

/// An edit of the cause `cause`: not run yet, failed or passed.
fn edit(cause: usize, passed: Option<bool>) -> Candidate {
    Candidate {
        arm: String::from("c"),
        hypothesis: Some(cause),
        text: ArmText {
            overlay: String::from("{}"),
            chars: 2,
        },
        train_mean: passed.map(|_| 0),
        passed: passed.unwrap_or_default(),
        stopped_early: false,
    }
}

#[test]
fn a_cause_keeps_its_turn_until_a_pass_a_drop_or_its_last_try() {
    let mut found = report(&[Kind::Knowledge, Kind::Rule, Kind::Format]);
    assert_eq!(next(&found, BOUNDS), Next::Write(1), "knowledge gets none");
    found.candidates.push(edit(1, None));
    assert_eq!(next(&found, BOUNDS), Next::Screen(0));
    found.candidates[0] = edit(1, Some(false));
    assert_eq!(next(&found, BOUNDS), Next::Write(1), "the same cause again");
    let mut dropped = found.clone();
    dropped.dropped.push(Dropped {
        hypothesis: 1,
        reason: String::from("it does not hold"),
    });
    assert_eq!(next(&dropped, BOUNDS), Next::Write(2));
    let mut passed = found.clone();
    passed.candidates.push(edit(1, Some(true)));
    assert_eq!(next(&passed, BOUNDS), Next::Write(2));
    passed.candidates.push(edit(2, Some(true)));
    assert_eq!(next(&passed, BOUNDS), Next::Done, "two passed");
    found.candidates.push(edit(1, Some(false)));
    found.candidates.push(edit(1, Some(false)));
    assert_eq!(next(&found, BOUNDS), Next::Write(2), "three tries");
    found.candidates.push(edit(2, Some(false)));
    assert_eq!(next(&found, BOUNDS), Next::Done, "four edits");
}

/// A run that an older build left has all its edits written and none run.
#[test]
fn the_edits_of_an_older_build_run_one_after_the_other() {
    let mut found = report(&[Kind::Rule, Kind::Rule]);
    found.candidates = vec![edit(0, None), edit(1, None)];
    assert_eq!(next(&found, BOUNDS), Next::Screen(0));
    found.candidates[0] = edit(0, Some(false));
    assert_eq!(next(&found, BOUNDS), Next::Screen(1));
}

proptest! {
    /// Each search ends inside its bounds, whatever the edits do.
    #[test]
    fn a_search_ends_inside_its_bounds(
        causes in 0_usize..6,
        edits in 1_u32..13,
        tries in 1_u32..6,
        outcomes in prop::collection::vec(0_u8..3, 80),
    ) {
        let bounds = Bounds { edits, tries };
        let mut found = report(&vec![Kind::Rule; causes]);
        let mut done = false;
        for outcome in outcomes {
            match next(&found, bounds) {
                Next::Screen(n) => {
                    found.candidates[n].train_mean = Some(0);
                    found.candidates[n].passed = outcome == 0;
                }
                Next::Write(n) if outcome == 1 => found.dropped.push(Dropped {
                    hypothesis: n,
                    reason: String::new(),
                }),
                Next::Write(n) => found.candidates.push(edit(n, None)),
                Next::Done => {
                    done = true;
                    break;
                }
            }
        }
        prop_assert!(done);
        prop_assert!(found.candidates.len() <= edits as usize);
        for cause in 0..causes {
            let of_cause = found.candidates.iter().filter(|c| c.hypothesis == Some(cause));
            prop_assert!(of_cause.count() <= tries as usize);
        }
        prop_assert!(found.candidates.iter().filter(|c| c.passed).count() <= MAX_SURVIVORS);
    }
}

#[tokio::test]
async fn a_second_try_at_the_same_cause_can_win() {
    let stores = SqliteStores::open_in_memory().unwrap();
    add_cases(&stores, 3, 3);
    let mind = Mind::new(
        r#"{"system": "Be kind."}"#,
        RULE,
        &[
            r#"{"system": "Be kind and long winded."}"#,
            r#"{"system": "Be kind. Say good."}"#,
        ],
    );
    optimize(&stores);
    let run = drive(&stores, &settings(), Some(&mind), &Fake::new("good")).await;
    assert_eq!(run.state, "gain", "{run:?}");
    let report: Report = serde_json::from_str(&run.report).unwrap();
    assert_eq!(report.winner.as_deref(), Some("c1"));
    let causes: Vec<_> = report.candidates.iter().map(|c| c.hypothesis).collect();
    assert_eq!(causes, [Some(0), Some(0)]);
    // The second brief shows the edit that failed, and what it did.
    let briefs = mind.briefs.lock().unwrap().clone();
    assert!(!briefs[1].contains("last edit"), "{}", briefs[1]);
    assert!(
        briefs[2].contains("Be kind and long winded."),
        "{}",
        briefs[2]
    );
    assert!(
        briefs[2].contains("Does the cause still hold?"),
        "{}",
        briefs[2]
    );
}

#[tokio::test]
async fn a_dropped_cause_keeps_its_reason() {
    let stores = SqliteStores::open_in_memory().unwrap();
    add_cases(&stores, 3, 3);
    // The model writes one bad edit, then no more.
    let mind = Mind::new(
        r#"{"system": "Be kind."}"#,
        RULE,
        &[r#"{"system": "Be kind and long winded."}"#],
    );
    optimize(&stores);
    let run = drive(&stores, &settings(), Some(&mind), &Fake::new("good")).await;
    assert_eq!(run.state, "no_gain");
    let report: Report = serde_json::from_str(&run.report).unwrap();
    assert_eq!(report.candidates.len(), 1);
    assert_eq!(report.dropped.len(), 1);
    assert_eq!(report.dropped[0].reason, "the proposer kept the prompt");
    let view = report.train_view().to_string();
    assert!(view.contains("the proposer kept the prompt"), "{view}");
}

/// The base does two of three train tasks, and the edit none.
#[tokio::test]
async fn an_edit_that_cannot_pass_any_more_stops() {
    let stores = SqliteStores::open_in_memory().unwrap();
    add_cases(&stores, 3, 3);
    let mind = Mind::new(
        r#"{"system": "Be kind."}"#,
        RULE,
        &[r#"{"system": "Be kind and long winded."}"#],
    );
    let trials = Fake {
        hard: format!("task of {}", ids(Side::Train, 1)[0]),
        ..Fake::new("Be kind.\"")
    };
    optimize(&stores);
    let run = drive(&stores, &settings(), Some(&mind), &trials).await;
    let report: Report = serde_json::from_str(&run.report).unwrap();
    assert!(report.candidates[0].stopped_early, "{report:?}");
    assert!(!report.candidates[0].passed);
    // The base failed 5 of 15. So the edit is lost at its fifth miss: ten
    // full scores can only tie, and it is not shorter.
    let of_edit = stores.prompt_trials(run.id).unwrap();
    assert_eq!(of_edit.iter().filter(|trial| trial.arm == "c0").count(), 5);
    // The diagnosis read what works beside what fails.
    let briefs = mind.briefs.lock().unwrap().clone();
    let brief: serde_json::Value = serde_json::from_str(&briefs[0]).unwrap();
    assert_eq!(brief["failed_trials"].as_array().unwrap().len(), 5);
    assert_eq!(brief["best_trials"].as_array().unwrap().len(), 5);
    assert_eq!(brief["best_trials"][0]["score"], FULL);
}
