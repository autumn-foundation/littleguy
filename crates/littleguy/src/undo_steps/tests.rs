//! The reader of the undo steps, over hand-written histories. The daemon
//! tests in `daemon/tests/undo.rs` read real ones.

use autumn_harvest::ActivityExecId;
use autumn_harvest::jiff::Timestamp;
use autumn_harvest_agent::reversibility::{Inverse, TargetRef, UndoToken};
use serde_json::json;

use super::*;

const UNTIL_MS: i64 = 1_000;
const SIGNAL: &str = "tool_approval:7:0:p1";

/// The two events of one activity.
fn activity(name: &str, input: Value, output: Value) -> [WorkflowEvent; 2] {
    let activity_id = ActivityExecId::new();
    [
        WorkflowEvent::ActivityScheduled {
            activity_id,
            name: name.to_owned(),
            input,
            queue: String::from("default"),
        },
        WorkflowEvent::ActivityCompleted {
            activity_id,
            output,
        },
    ]
}

/// The class of a call: clean when an undo can take it back.
fn class(clean: bool) -> Value {
    let class = if clean { "clean" } else { "irreversible" };
    json!({"scope": "internal", "class": class, "basis": {"kind": "declared"}, "confined": false})
}

/// A turn of the run `run` that asks for `calls`: the id, the tool and
/// whether an undo can take the call back.
fn turn(run: &str, calls: &[(&str, &str, bool)]) -> [WorkflowEvent; 2] {
    let content: Vec<ContentPart> = calls
        .iter()
        .map(|(id, name, _)| ContentPart::ToolCall {
            id: (*id).to_owned(),
            name: (*name).to_owned(),
            arguments: json!({"name": "drinks"}),
        })
        .collect();
    let classes: Vec<Value> = calls.iter().map(|(_, _, clean)| class(*clean)).collect();
    activity(
        MODEL_TURN,
        json!({"run_id": run, "steps_used": 0, "max_steps": 8, "messages": [],
            "usage": {"input_tokens": 0, "output_tokens": 0}}),
        json!({
            "content": content, "stop": "tool_use",
            "usage": {"input_tokens": 0, "output_tokens": 0},
            "decisions": [], "classes": classes,
        }),
    )
}

/// The run of the call `id` at `step`. A clean call leaves a token.
fn ran(run: &str, step: u32, id: &str, clean: bool) -> [WorkflowEvent; 2] {
    let token = clean.then(|| {
        UndoToken::new(
            "key",
            TargetRef::new("note:drinks").unwrap(),
            Inverse::Discard,
        )
        .with_valid_until(Timestamp::from_millisecond(UNTIL_MS).unwrap())
    });
    let mut outcome = serde_json::to_value(ToolOutcome::ok("done")).unwrap();
    outcome["class"] = class(clean);
    outcome["kind"] = json!("effect");
    if let Some(token) = token {
        outcome["undo"] = serde_json::to_value(token).unwrap();
    }
    activity(
        TOOL_EFFECT,
        json!({"run_id": run, "step": step, "call": {
            "id": id, "name": "note", "arguments": {"action": "write", "name": "drinks"},
        }}),
        outcome,
    )
}

fn undone(step: u32, id: &str, status: &str) -> [WorkflowEvent; 2] {
    activity(
        COMPENSATE,
        json!({"root": "exec", "call": {"exec": "exec", "step": step, "call_id": id}}),
        json!({"status": {"kind": status}}),
    )
}

/// The places of the steps at `now_ms`, with `asked` on their way.
fn places(events: &[WorkflowEvent], asked: &[Place], now_ms: i64) -> Vec<String> {
    let asked = asked.iter().copied().collect();
    reach_of(events, SIGNAL, &asked, now_ms)
        .steps
        .iter()
        .map(|step| step.place.to_string())
        .collect()
}

/// Two notes, then a pause that waits at round 7.
fn two_notes(waiting_clean: bool) -> Vec<WorkflowEvent> {
    [
        turn("r", &[("n1", "note", true)]),
        ran("r", 0, "n1", true),
        turn("r", &[("n2", "note", true)]),
        ran("r", 1, "n2", true),
        turn("r", &[("p1", "pause", waiting_clean)]),
    ]
    .concat()
}

#[test]
fn a_place_round_trips() {
    let place = Place {
        round: 3,
        position: 1,
    };
    assert_eq!(Place::parse(&place.to_string()), Some(place));
    assert_eq!(Place::parse("n1"), None);
    assert_eq!(Place::parse("3"), None);
}

#[test]
fn a_wait_names_its_place_and_its_call() {
    let (place, id) = wait_place(SIGNAL).unwrap();
    assert_eq!((place.to_string().as_str(), id), ("7:0", "p1"));
    assert_eq!(wait_place("tool_undo:7:0:p1"), None);
    assert_eq!(wait_place("other"), None);
}

#[test]
fn the_steps_come_newest_first_with_the_rounds_of_the_signal() {
    let events = two_notes(true);
    let reach = reach_of(&events, SIGNAL, &HashSet::new(), 0);
    assert!(!reach.approval_ends, "a clean call keeps the unit open");
    let ids: Vec<(&str, String)> = reach
        .steps
        .iter()
        .map(|step| (step.call_id.as_str(), step.place.to_string()))
        .collect();
    assert_eq!(
        ids,
        [("n2", String::from("6:0")), ("n1", String::from("5:0"))]
    );
    assert_eq!(reach.steps[0].text, "action: write, name: drinks");
    assert!(reach_of(&two_notes(false), SIGNAL, &HashSet::new(), 0).approval_ends);
}

#[test]
fn a_step_leaves_with_its_window_its_undo_and_an_ask() {
    let mut events = two_notes(true);
    assert_eq!(places(&events, &[], UNTIL_MS), [""; 0], "the window ended");
    let asked = [Place::parse("6:0").unwrap()];
    assert_eq!(places(&events, &asked, 0), ["5:0"]);
    let older = [Place::parse("5:0").unwrap()];
    assert_eq!(places(&events, &older, 0), [""; 0], "it covers both");
    events.extend(undone(1, "n2", "needs_authorization"));
    assert_eq!(places(&events, &[], 0), ["6:0", "5:0"], "it stays open");
    events.extend(undone(1, "n2", "restored"));
    assert_eq!(places(&events, &[], 0), ["5:0"]);
}

#[test]
fn a_call_that_nobody_can_take_back_ends_the_steps_before_it() {
    let events = [
        turn("r", &[("n1", "note", true)]),
        ran("r", 0, "n1", true),
        turn("r", &[("c1", "run_code", false), ("n2", "note", true)]),
        ran("r", 1, "c1", false),
        ran("r", 1, "n2", true),
        turn("r", &[("p1", "pause", true)]),
    ]
    .concat();
    assert_eq!(places(&events, &[], 0), ["6:1"]);
}

#[test]
fn a_step_of_another_run_and_a_call_that_did_not_run_do_not_show() {
    let events = [
        turn("old", &[("n1", "note", true)]),
        ran("old", 0, "n1", true),
        turn("r", &[("c1", "run_code", false)]),
        turn("r", &[("n2", "note", true)]),
        ran("r", 2, "n2", true),
        turn("r", &[("p1", "pause", true)]),
    ]
    .concat();
    // The denied `run_code` changed nothing, so it ends no step.
    assert_eq!(places(&events, &[], 0), ["6:0"]);
}

#[test]
fn a_wait_that_the_history_does_not_hold_offers_nothing() {
    let events = two_notes(true);
    for signal in ["tool_approval:7:0:other", "tool_approval:7:3:p1", "x"] {
        assert_eq!(
            reach_of(&events, signal, &HashSet::new(), 0),
            Reach::default(),
            "{signal}"
        );
    }
}

#[test]
fn long_arguments_show_on_one_short_line() {
    let text = shown(&json!({"text": format!("a\n{}", "b".repeat(400))}));
    assert_eq!(text.chars().count(), MAX_SHOWN + 1);
    assert!(!text.contains('\n') && text.ends_with('…'));
    assert_eq!(shown(&json!("plain")), "plain");
}

#[test]
fn the_reason_of_a_hold_names_the_signal_of_the_unknown_call() {
    let named = "pending: answer tool_reconcile:3:0:c1 to lift this gate; an earlier send call \
                 c1 at step 3 timed out and may have taken effect";
    assert_eq!(
        unsure_in(named),
        Some(Unsure {
            signal: String::from("tool_reconcile:3:0:c1"),
            clear_only: false,
        })
    );
    let full = "pending: only an operator ClearAll on tool_reconcile:3:0:c1 lifts this gate; \
                more than 32 send calls had an unknown outcome";
    assert!(unsure_in(full).unwrap().clear_only);
    // Another signal in the text of a tool never gets an answer.
    assert_eq!(
        unsure_in("pending: answer tool_approval:1:0:c to lift this gate"),
        None
    );
    assert_eq!(unsure_in("the assistant wants to run code"), None);
    assert!(owner_decides(named) && owner_decides(full));
    assert!(owner_decides(
        "point of no return: approving ends unit 1, and its 1 earlier step can no longer be undone"
    ));
    assert!(!owner_decides("the assistant wants to run code"));
}

/// A provider can give two calls of one turn the same id. Each keeps its
/// own step, and an undo ends the newest one first.
#[test]
fn two_calls_of_one_turn_with_one_id_are_two_steps() {
    let mut events = [
        turn("r", &[("n1", "note", true), ("n1", "note", true)]),
        ran("r", 0, "n1", true),
        ran("r", 0, "n1", true),
        turn("r", &[("p1", "pause", true)]),
    ]
    .concat();
    assert_eq!(places(&events, &[], 0), ["6:1", "6:0"]);
    events.extend(undone(0, "n1", "restored"));
    assert_eq!(places(&events, &[], 0), ["6:0"]);
}

/// An update of the plan changes nothing, so the card offers no undo of it,
/// and it keeps the steps before it (issue #659).
#[test]
fn a_plan_update_is_no_step() {
    let events = [
        turn("r", &[("n1", "note", true)]),
        ran("r", 0, "n1", true),
        turn("r", &[("u1", UPDATE_PLAN_TOOL, true)]),
        ran("r", 1, "u1", true),
        turn("r", &[("p1", "pause", true)]),
    ]
    .concat();
    assert_eq!(places(&events, &[], 0), ["5:0"]);
}
