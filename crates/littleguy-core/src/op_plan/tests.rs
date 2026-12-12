use proptest::prelude::*;
use serde_json::json;

use super::*;

fn step(text: &str, status: Status) -> Step {
    Step {
        text: text.to_owned(),
        status,
    }
}

#[test]
fn an_input_becomes_a_plan() {
    let plan = Plan::from_input(&json!({"steps": [
        {"step": "Read the failing test", "status": "done"},
        {"step": " Fix the parser ", "status": "doing"},
        {"step": "Run the tests", "status": "todo"},
    ]}))
    .unwrap();
    assert_eq!(
        plan.lines(),
        "- [done] Read the failing test\n- [doing] Fix the parser\n- [todo] Run the tests"
    );
}

#[test]
fn a_bad_input_says_why() {
    assert_eq!(Plan::from_input(&json!({})), Err(PlanError::NoSteps));
    assert_eq!(
        Plan::from_input(&json!({"steps": []})),
        Err(PlanError::Empty)
    );
    assert_eq!(
        Plan::from_input(&json!({"steps": [{"step": "a", "status": "later"}]})),
        Err(PlanError::BadStep(1))
    );
    assert_eq!(
        Plan::from_input(&json!({"steps": [{"step": "a\nb", "status": "todo"}]})),
        Err(PlanError::BadText(1))
    );
    assert_eq!(
        Plan::from_input(&json!({"steps": [{"step": "  ", "status": "todo"}]})),
        Err(PlanError::BadText(1))
    );
    assert_eq!(
        Plan::from_input(&json!({"steps": [
            {"step": "a", "status": "doing"},
            {"step": "b", "status": "doing"},
        ]})),
        Err(PlanError::TwoDoing)
    );
}

#[test]
fn a_plan_over_the_bound_is_refused() {
    let long = "x".repeat(MAX_PLAN_BYTES);
    assert!(matches!(
        Plan::new(vec![step(&long, Status::Todo)]),
        Err(PlanError::TooLong(_))
    ));
    // Exactly at the bound passes.
    let fits = "x".repeat(MAX_PLAN_BYTES - "- [todo] ".len());
    assert!(Plan::new(vec![step(&fits, Status::Todo)]).is_ok());
}

#[test]
fn the_block_shows_the_plan_or_asks_for_one() {
    let plan = Plan::new(vec![step("a", Status::Doing)]).unwrap();
    let shown = block(Some(&plan));
    assert!(is_block(&shown));
    assert!(shown.ends_with("\n- [doing] a"));
    let ask = block(None);
    assert!(is_block(&ask));
    assert!(!ask.contains('\n'), "the ask is one line");
}

#[test]
fn the_plan_comes_back_from_the_notes() {
    let plan = Plan::new(vec![step("a", Status::Done), step("b", Status::Todo)]).unwrap();
    let notes = format!(
        "Found the bug in lexer.rs.\n{PLAN_MARK}\n{}\nTrailing words.",
        plan.lines()
    );
    assert_eq!(Plan::from_notes(&notes), Some(plan));
    assert_eq!(Plan::from_notes("no plan here"), None);
    assert_eq!(Plan::from_notes(&format!("{PLAN_MARK}\n")), None);
}

#[test]
fn the_save_hint_ends_in_a_section_that_reads_back() {
    let plan = Plan::new(vec![step("a", Status::Doing)]).unwrap();
    assert_eq!(Plan::from_notes(&save_hint(&plan)), Some(plan));
}

fn arb_step() -> impl Strategy<Value = Step> {
    (
        "[a-zA-Z0-9][a-zA-Z0-9 .,]{0,40}[a-zA-Z0-9]",
        prop_oneof![Just(Status::Todo), Just(Status::Done)],
    )
        .prop_map(|(text, status)| Step { text, status })
}

proptest! {
    #[test]
    fn a_plan_survives_the_notes(steps in prop::collection::vec(arb_step(), 1..20), notes in "[a-z ]{0,80}") {
        let plan = Plan::new(steps).unwrap();
        let written = format!("{notes}\n{PLAN_MARK}\n{}", plan.lines());
        prop_assert_eq!(Plan::from_notes(&written), Some(plan));
    }

    #[test]
    fn a_plan_never_passes_its_bound(steps in prop::collection::vec(arb_step(), 1..200)) {
        if let Ok(plan) = Plan::new(steps) {
            prop_assert!(plan.lines().len() <= MAX_PLAN_BYTES);
        }
    }
}

#[test]
fn before_tail_drops_only_a_trailing_block() {
    let user = ChatMessage::text(ChatRole::User, "hi");
    let tail = ChatMessage::text(ChatRole::User, block(None));
    let with = [user.clone(), tail.clone()];
    assert_eq!(before_tail(&with), std::slice::from_ref(&user));
    let without = [user.clone()];
    assert_eq!(before_tail(&without), &without[..]);
    let early = [tail, user];
    assert_eq!(before_tail(&early), &early[..]);
}

#[test]
fn without_blocks_drops_every_block() {
    let user = ChatMessage::text(ChatRole::User, "hi");
    let tail = ChatMessage::text(ChatRole::User, block(None));
    let both = [tail.clone(), user.clone(), tail];
    assert_eq!(without_blocks(&both), vec![user]);
}

#[test]
fn the_budget_is_a_share_of_the_cap() {
    assert_eq!(budget(0), 0);
    assert_eq!(budget(100), BUDGET_PERCENT);
    assert_eq!(budget(600_000), 30_000);
    assert_eq!(
        budget(u64::MAX),
        u64::MAX / 100 * BUDGET_PERCENT + 15 * BUDGET_PERCENT / 100
    );
}

#[test]
fn an_unchanged_block_is_short_and_counts_the_done_steps() {
    let plan = Plan::new(vec![
        step("a", Status::Done),
        step(&"b".repeat(200), Status::Doing),
    ])
    .unwrap();
    let line = unchanged(&plan);
    assert!(is_block(&line));
    assert!(line.contains("1 of 2 steps done"));
    assert!(line.len() < 120);
}
