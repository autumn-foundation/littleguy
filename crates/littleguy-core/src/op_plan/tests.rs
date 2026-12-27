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
fn the_share_is_a_percent_of_the_cap() {
    assert_eq!(share(0), 0);
    assert_eq!(share(100), BUDGET_PERCENT);
    assert_eq!(share(600_000), 30_000);
    assert_eq!(
        share(u64::MAX),
        u64::MAX / 100 * BUDGET_PERCENT + 15 * BUDGET_PERCENT / 100
    );
}

/// A plan whose lines take exactly [`MAX_PLAN_BYTES`].
fn largest_plan() -> Plan {
    let text = "a".repeat(MAX_PLAN_BYTES - "- [todo] ".len());
    let plan = Plan::new(vec![step(&text, Status::Todo)]).unwrap();
    assert_eq!(plan.lines().len(), MAX_PLAN_BYTES);
    plan
}

#[test]
fn the_save_hint_room_holds_the_largest_hint() {
    let room = usize::try_from(SAVE_HINT_ROOM).unwrap();
    assert_eq!(save_hint(&largest_plan()).len(), room);
    let small = Plan::new(vec![step("a", Status::Todo)]).unwrap();
    assert!(save_hint(&small).len() < room);
}

#[test]
fn the_budget_is_the_share_and_the_hint_room() {
    // The blocks keep the whole share, and the hint gets its own room.
    assert_eq!(budget(600_000), 30_000 + SAVE_HINT_ROOM);
    assert_eq!(block_room(budget(600_000)), share(600_000));
    assert_eq!(budget(u64::MAX), share(u64::MAX) + SAVE_HINT_ROOM);
    // A small cap keeps the share alone, so the engine keeps most of it.
    assert_eq!(budget(0), 0);
    assert_eq!(budget(100), share(100));
    assert_eq!(budget(4_000), share(4_000));
    assert_eq!(budget(SAVE_HINT_ROOM), share(SAVE_HINT_ROOM));
    // The room comes in at the first cap that keeps half for the engine.
    assert_eq!(budget(9_375), share(9_375));
    assert_eq!(budget(9_376), share(9_376) + SAVE_HINT_ROOM);
}

proptest! {
    /// The engine keeps at least half of each cap, and a cap of one byte
    /// or more never becomes a cap of zero.
    #[test]
    fn the_engine_keeps_half_of_the_cap(cap in prop_oneof![0..40_000u64, any::<u64>()]) {
        let budget = budget(cap);
        prop_assert!(budget == share(cap) || budget == share(cap) + SAVE_HINT_ROOM);
        prop_assert!(budget <= cap / 2);
    }
}

#[test]
fn the_blocks_leave_the_hint_room_free() {
    assert_eq!(block_room(0), 0);
    assert_eq!(block_room(SAVE_HINT_ROOM - 1), 0);
    assert_eq!(block_room(SAVE_HINT_ROOM), 0);
    assert_eq!(block_room(SAVE_HINT_ROOM + 7), 7);
    assert_eq!(block_room(u64::MAX), u64::MAX - SAVE_HINT_ROOM);
}

#[test]
fn a_text_fits_only_inside_its_room() {
    assert!(fits(0, 0, 0));
    assert!(fits(3, 7, 10));
    assert!(!fits(3, 8, 10));
    // Spent past the room: nothing fits, and nothing overflows.
    assert!(!fits(11, 0, 10));
    assert!(!fits(1, u64::MAX, u64::MAX));
    assert!(fits(0, u64::MAX, u64::MAX));
}

proptest! {
    /// Blocks that [`take`] spends leave the hint room free: a hint of at
    /// most that room always fits after them.
    #[test]
    fn a_hint_always_fits_after_the_blocks(
        budget in prop_oneof![0..SAVE_HINT_ROOM, 0..20_000u64],
        blocks in proptest::collection::vec(0..3_000u64, 0..40),
        hint in 0..=SAVE_HINT_ROOM,
    ) {
        let mut spent = 0;
        for len in blocks {
            spent = take(spent, len, budget, false).unwrap_or(spent);
        }
        prop_assert!(spent <= block_room(budget));
        let hint = hint.min(budget - block_room(budget));
        prop_assert_eq!(take(spent, hint, budget, true), Some(spent + hint));
    }
}

#[test]
fn a_take_adds_the_text_or_refuses_it() {
    let budget = SAVE_HINT_ROOM + 10;
    assert_eq!(take(0, 10, budget, false), Some(10));
    assert_eq!(take(0, 11, budget, false), None);
    assert_eq!(take(10, SAVE_HINT_ROOM, budget, true), Some(budget));
    assert_eq!(take(10, SAVE_HINT_ROOM + 1, budget, true), None);
    assert_eq!(take(u64::MAX, u64::MAX, u64::MAX, true), None);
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

/// An update in a turn of its own costs a whole model call.
#[test]
fn both_blocks_ask_for_the_update_beside_another_call() {
    let plan = Plan::new(vec![Step {
        text: String::from("Read the log."),
        status: Status::Doing,
    }])
    .unwrap();
    for text in [block(None), block(Some(&plan))] {
        assert!(text.contains("in the same turn as"), "{text}");
    }
}
