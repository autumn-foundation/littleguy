//! The tests of `wake` and its undo (ADR
//! `a-booked-wake-takes-back-its-own-write`).

use std::sync::Arc;
use std::sync::atomic::Ordering;

use autumn_harvest_agent::reversibility::{CompensationStatus, UndoToken, lint_tool};
use autumn_harvest_agent::{ErrorKind, RunId, Tool, ToolContext};
use littleguy_stores::SqliteStores;
use serde_json::{Value, json};

use super::tool;
use crate::plans::WakeLinks;

/// A tool over a fresh store, with the flag that the daemon reads.
struct Rig {
    stores: Arc<SqliteStores>,
    links: WakeLinks,
    tool: Arc<dyn Tool>,
}

impl Rig {
    fn new() -> Self {
        let stores = Arc::new(SqliteStores::open_in_memory().unwrap());
        let links = WakeLinks::default();
        links.changed.store(false, Ordering::SeqCst);
        let tool = tool(&stores, &links);
        Self {
            stores,
            links,
            tool,
        }
    }

    /// Whether the daemon plans again, since the last ask.
    fn planned(&self) -> bool {
        self.links.changed.swap(false, Ordering::SeqCst)
    }

    /// The texts of the wakes that wait.
    fn waiting(&self) -> Vec<String> {
        let wakes = self.stores.pending_wakes().unwrap();
        wakes.into_iter().map(|wake| wake.about).collect()
    }

    /// One call, with its answer and its token.
    async fn run(&self, input: Value, call: &str) -> (Value, UndoToken) {
        let executed = self.tool.execute_effect(input, &ctx(call)).await.unwrap();
        (executed.output, *executed.undo.expect("a token"))
    }

    async fn undo(&self, token: &UndoToken) -> CompensationStatus {
        self.tool.compensate(token, &ctx("undo")).await.unwrap()
    }
}

fn ctx(call: &str) -> ToolContext {
    ToolContext::new(RunId::new("run-1"), call.to_owned())
}

fn book(minutes: i64) -> Value {
    json!({"action": "book", "in_minutes": minutes, "about": "check CI"})
}

/// A restart can start a booking again after it landed (issue #474). The
/// retry answers with the time of the stored wake, not a new one.
#[tokio::test]
async fn a_retried_call_gives_the_same_answer() {
    let rig = Rig::new();
    let first = rig.run(book(10), "c0").await;
    // A later clock gives a later time, as an input with more minutes does
    // here.
    assert_eq!(rig.run(book(30), "c0").await, first);
    assert_eq!(rig.waiting(), ["check CI"]);
    // So does a cancel, with the token that takes it back.
    let cancel = json!({"action": "cancel", "wake": first.0["wake"]});
    let gone = rig.run(cancel.clone(), "c1").await;
    assert_eq!(gone.0["cancelled"], true);
    assert_eq!(rig.run(cancel, "c1").await, gone);
}

#[tokio::test]
async fn wake_books_and_cancels_and_tells_the_daemon() {
    let rig = Rig::new();
    let booked = rig.tool.execute(book(10), &ctx("c0")).await.unwrap();
    assert!(rig.planned());
    assert_eq!(rig.waiting(), ["check CI"]);
    let cancel = json!({"action": "cancel", "wake": booked["wake"]});
    let cancelled = rig.tool.execute(cancel, &ctx("c1")).await.unwrap();
    assert_eq!(cancelled["cancelled"], true);
    assert!(rig.planned());
    assert_eq!(rig.waiting(), Vec::<String>::new());
}

#[tokio::test]
async fn an_undo_of_a_booking_leaves_no_wake() {
    let rig = Rig::new();
    let (booked, token) = rig.run(book(10), "c0").await;
    assert_eq!(token.key(), ctx("c0").effect_key());
    assert_eq!(token.target().as_str(), format!("wake:{}", booked["wake"]));
    assert!(token.idempotent_inverse());
    let kept = serde_json::to_string(&token).unwrap();
    assert!(!kept.contains("check CI"), "a token holds no text: {kept}");
    assert!(rig.planned());
    assert_eq!(rig.undo(&token).await, CompensationStatus::Restored);
    assert_eq!(rig.waiting(), Vec::<String>::new());
    assert!(rig.planned(), "the timer follows the undo");
    assert_eq!(rig.undo(&token).await, CompensationStatus::AlreadyRestored);
    assert!(!rig.planned(), "nothing changed");
}

/// The engine takes the newest call back first.
#[tokio::test]
async fn an_undo_of_a_cancel_books_the_wake_again() {
    let rig = Rig::new();
    let (booked, first) = rig.run(book(10), "c0").await;
    let before = rig.stores.pending_wakes().unwrap();
    let cancel = json!({"action": "cancel", "wake": booked["wake"]});
    let (_, second) = rig.run(cancel, "c1").await;
    rig.planned();
    assert_eq!(rig.undo(&second).await, CompensationStatus::Restored);
    assert_eq!(rig.stores.pending_wakes().unwrap(), before);
    assert!(rig.planned());
    assert_eq!(rig.undo(&first).await, CompensationStatus::Restored);
    assert_eq!(rig.waiting(), Vec::<String>::new());
}

/// The undo of a cancel that found nothing books nothing, so the walk
/// reaches the calls before it.
#[tokio::test]
async fn an_undo_of_an_empty_cancel_changes_nothing() {
    let rig = Rig::new();
    let (answer, token) = rig.run(json!({"action": "cancel", "wake": 7}), "c0").await;
    assert_eq!(answer["cancelled"], false);
    assert_eq!(answer["reason"], "there is no wake with this id");
    assert_eq!(rig.undo(&token).await, CompensationStatus::AlreadyRestored);
    assert_eq!(rig.waiting(), Vec::<String>::new());
}

#[tokio::test]
async fn an_undo_after_the_wake_ran_conflicts() {
    let rig = Rig::new();
    let (_, token) = rig.run(book(10), "c0").await;
    rig.stores.finish_wakes(i64::MAX).unwrap();
    assert_eq!(rig.undo(&token).await, CompensationStatus::Conflict);
}

/// A model reads why nothing was cancelled, so it can tell a wake that ran
/// from one that never was (issue #689).
#[tokio::test]
async fn a_cancel_of_a_wake_that_ended_says_why() {
    let rig = Rig::new();
    let (booked, _) = rig.run(book(10), "c0").await;
    let cancel = json!({"action": "cancel", "wake": booked["wake"]});
    let (gone, _) = rig.run(cancel.clone(), "c1").await;
    assert_eq!(gone.get("reason"), None, "it cancelled the wake");
    let (again, _) = rig.run(cancel, "c2").await;
    assert_eq!(again["reason"], "the wake was cancelled before");

    let due = rig.stores.add_due_wake("fleet:1", "x", 0).unwrap();
    let cancel = json!({"action": "cancel", "wake": due});
    let (answer, _) = rig.run(cancel.clone(), "c3").await;
    assert_eq!(answer["cancelled"], false);
    assert_eq!(answer["reason"], "the wake is due, so it runs now or next");
    rig.stores.finish_wakes(0).unwrap();
    let (answer, _) = rig.run(cancel, "c4").await;
    assert_eq!(answer["reason"], "the wake ran already");
}

/// JSON Schema counts `10.0` as an integer, and some models write it so
/// (issue #689). A fraction stays a refusal.
#[tokio::test]
async fn a_whole_number_may_have_a_zero_fraction() {
    let rig = Rig::new();
    let input = json!({"action": "book", "in_minutes": 10.0, "about": "check CI"});
    rig.run(input, "c0").await;
    assert_eq!(rig.waiting(), ["check CI"]);
    let half = json!({"action": "book", "in_minutes": 10.5, "about": "x"});
    let error = rig.tool.execute(half, &ctx("c1")).await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Refused);
}

/// Each mistake of the model is a refusal, so `enforce` knows that nothing
/// happened and keeps its trust in the tool. #656 shows the cost of any
/// other kind.
#[tokio::test]
async fn a_bad_call_is_a_refusal_that_changed_nothing() {
    let rig = Rig::new();
    for (input, says) in [
        (json!({}), "action"),
        (json!({"action": "snooze"}), "book, cancel"),
        (json!({"action": "book", "about": "x"}), "in_minutes"),
        (json!({"action": "book", "in_minutes": 5}), "about"),
        (
            json!({"action": "book", "in_minutes": 5, "about": " "}),
            "what to look at",
        ),
        (book(0), "at least one minute"),
        (book(1_000_000), "at most seven days"),
        (json!({"action": "cancel"}), "wake"),
    ] {
        let shown = input.to_string();
        let error = rig
            .tool
            .execute_effect(input, &ctx("c0"))
            .await
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Refused, "{shown}: {error}");
        assert!(error.message().contains(says), "{shown}: {error}");
    }
    assert_eq!(rig.waiting(), Vec::<String>::new());
    assert!(!rig.planned());
}

#[test]
fn the_startup_lint_finds_nothing() {
    assert_eq!(lint_tool(Rig::new().tool.as_ref()), Vec::new());
}
