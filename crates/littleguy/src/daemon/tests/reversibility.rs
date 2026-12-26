//! Write reversibility in shadow, end to end on the daemon (ADR
//! `write-reversibility-in-shadow`).

use autumn_harvest_agent::{
    AgentError, BoxFuture, ChatRequest, ChatResponse, ContentPart, StopReason, TokenUsage,
};
use littleguy_core::{ReversibilityConfig, ReversibilityMode};

use super::*;

/// Calls one tool once in each op, then answers: each odd call of the
/// model asks for the tool, and each even call answers.
#[derive(Debug)]
struct OneCall {
    name: &'static str,
    arguments: serde_json::Value,
    chats: std::sync::atomic::AtomicUsize,
}

impl OneCall {
    fn new(name: &'static str, arguments: serde_json::Value) -> Arc<Self> {
        Arc::new(Self {
            name,
            arguments,
            chats: std::sync::atomic::AtomicUsize::new(0),
        })
    }
}

impl AgentModel for OneCall {
    fn chat<'a>(
        &'a self,
        request: &'a ChatRequest,
    ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        let _ = request;
        let after_tool = self.chats.fetch_add(1, std::sync::atomic::Ordering::SeqCst) % 2 == 1;
        let (content, stop_reason) = if after_tool {
            (
                vec![ContentPart::Text(String::from("Done."))],
                StopReason::EndTurn,
            )
        } else {
            (
                vec![ContentPart::ToolCall {
                    id: String::from("t-1"),
                    name: String::from(self.name),
                    arguments: self.arguments.clone(),
                }],
                StopReason::ToolUse,
            )
        };
        Box::pin(async move {
            Ok(ChatResponse {
                content,
                stop_reason,
                usage: TokenUsage::new(1, 1),
            })
        })
    }
}

/// A daemon in `mode` whose model writes one workspace file in each op.
fn writer(dir: &Path, mode: Option<ReversibilityMode>) -> Daemon {
    let mut config = config();
    config.reversibility = mode.map(|mode| ReversibilityConfig { mode });
    let model = OneCall::new(
        "write_file",
        serde_json::json!({"path": "todo.md", "text": "tea"}),
    );
    Daemon::open(&dir.join("lg.db"), &config, model, UID, false).unwrap()
}

/// The roles and texts of the transcript of `state`, which the engine
/// fills the same way in each mode.
fn transcript(state: &autumn_harvest_agent::AgentState) -> Vec<String> {
    state
        .transcript
        .iter()
        .map(|message| format!("{:?}: {}", message.role, message_text(message)))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_op_in_shadow_counts_each_call_and_what_enforce_would_do() {
    let dir = tempfile::tempdir().unwrap();
    let mut daemon = writer(dir.path(), Some(ReversibilityMode::Shadow));
    let answer = daemon.handle_request(UID, request("r-1", "note tea")).await;
    assert_eq!(reply_text(&answer), "Done.");

    let state = sqlite::state(&daemon.rt, daemon.assistant())
        .await
        .unwrap()
        .unwrap();
    let counters = state.reversibility.expect("an op in shadow keeps counters");
    assert_eq!(counters.shadow_starts, 1);
    assert_eq!(counters.enforce_starts, 0);
    // The tool takes back its own write, so it declares a clean class and
    // `enforce` runs it with no ask. A shadow run holds no undo token, and
    // the engine would count an ask there. The waiver of the tool keeps the
    // count at none (ADR `a-file-write-takes-back-itself`).
    assert_eq!(counters.calls.declared.write_clean, 1, "{counters:?}");
    assert_eq!(counters.attended_calls.declared.write_clean, 1);
    assert_eq!(counters.would_ask.write_irreversible, 0);
    assert_eq!(counters.units, 1);
    let tally = littleguy_core::reversibility::Tally::of(&counters);
    assert_eq!((tally.calls, tally.attended, tally.stopped), (1, 1, 0));
    assert_eq!(tally.stopped_per_mille, 0);

    // A second op adds to the same counters.
    daemon
        .handle_request(UID, request("r-2", "note milk"))
        .await;
    let looped = daemon.handle_request(UID, Request::Reversibility).await;
    let Response::Reversibility { mode, counters, .. } = looped.clone() else {
        panic!("the read gives no counters");
    };
    assert_eq!(mode, "shadow");
    let counters = counters.expect("the counters of two ops");
    assert_eq!(counters.shadow_starts, 2);
    assert_eq!(counters.calls.declared.write_clean, 2);

    // The read beside the loop gives the same answer.
    daemon.publish();
    let beside = daemon.reads().answer(UID, &Request::Reversibility).await;
    assert_eq!(beside, Some(looped));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_of_an_unknown_tool_counts_as_external_and_irreversible() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = config();
    config.reversibility = Some(ReversibilityConfig {
        mode: ReversibilityMode::Shadow,
    });
    // The model names a tool that the daemon does not have.
    let model = OneCall::new("no_such_tool", serde_json::json!({}));
    let mut daemon = Daemon::open(&dir.path().join("lg.db"), &config, model, UID, false).unwrap();
    daemon.handle_request(UID, request("r-1", "go")).await;
    let state = sqlite::state(&daemon.rt, daemon.assistant())
        .await
        .unwrap()
        .unwrap();
    let counters = state.reversibility.expect("counters");
    assert_eq!(counters.shadow_starts, 1);
    assert_eq!(
        counters.calls.declared.external_irreversible, 1,
        "{counters:?}"
    );
    assert_eq!(counters.would_ask.external_irreversible, 1);
    assert_eq!(counters.unclassified_outcomes, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn off_and_no_section_keep_no_counters() {
    for mode in [None, Some(ReversibilityMode::Off)] {
        let dir = tempfile::tempdir().unwrap();
        let mut daemon = writer(dir.path(), mode);
        daemon.handle_request(UID, request("r-1", "note tea")).await;
        let state = sqlite::state(&daemon.rt, daemon.assistant())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(state.reversibility, None, "{mode:?}");
        assert_eq!(
            daemon.handle_request(UID, Request::Reversibility).await,
            Response::Reversibility {
                mode: String::from("off"),
                counters: None,
                demoted: Vec::new(),
            }
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn shadow_runs_the_same_calls_as_off() {
    let mut seen = Vec::new();
    for mode in [ReversibilityMode::Off, ReversibilityMode::Shadow] {
        let dir = tempfile::tempdir().unwrap();
        let mut daemon = writer(dir.path(), Some(mode));
        daemon.handle_request(UID, request("r-1", "note tea")).await;
        let state = sqlite::state(&daemon.rt, daemon.assistant())
            .await
            .unwrap()
            .unwrap();
        seen.push(transcript(&state));
    }
    assert_eq!(seen[0], seen[1]);
    assert!(
        seen[0].iter().any(|line| line.starts_with("Tool")),
        "{seen:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_owner_reads_the_counters() {
    let dir = tempfile::tempdir().unwrap();
    let mut daemon = writer(dir.path(), Some(ReversibilityMode::Shadow));
    assert!(matches!(
        daemon.handle_request(UID + 1, Request::Reversibility).await,
        Response::Error { message } if message == "only the owner of the daemon may do that"
    ));
}

/// The tally of a daemon in `mode` after the owner sent `messages`, where
/// each op calls `name` once.
#[cfg(feature = "notes")]
async fn tally_after(
    mode: ReversibilityMode,
    name: &'static str,
    arguments: serde_json::Value,
    messages: u32,
) -> littleguy_core::reversibility::Tally {
    let dir = tempfile::tempdir().unwrap();
    let mut config = config();
    config.tools.catalog = Some(false);
    config.reversibility = Some(ReversibilityConfig { mode });
    let model = OneCall::new(name, arguments);
    let mut daemon = Daemon::open(&dir.path().join("lg.db"), &config, model, UID, false).unwrap();
    for number in 0..messages {
        let answer = daemon
            .handle_request(UID, request(&format!("r-{number}"), "go"))
            .await;
        assert_eq!(reply_text(&answer), "Done.", "{name} under {mode:?}");
    }
    let state = sqlite::state(&daemon.rt, daemon.assistant())
        .await
        .unwrap()
        .unwrap();
    littleguy_core::reversibility::Tally::of(&state.reversibility.unwrap())
}

/// `shadow` counts the stops that `enforce` makes: none for a tool that
/// takes back its own write, and none for a read (issues #555 and #556).
#[cfg(feature = "notes")]
#[tokio::test(flavor = "multi_thread")]
async fn a_note_write_and_a_read_count_no_stop_in_shadow_as_under_enforce() {
    let write = serde_json::json!({"action": "write", "name": "todo", "text": "buy milk"});
    let add = serde_json::json!({"action": "add", "block": "memory", "text": "Mark likes tea"});
    let calls = [
        ("note", write),
        ("memory", add),
        ("read_note", serde_json::json!({})),
        (
            "write_file",
            serde_json::json!({"path": "a.md", "text": "tea"}),
        ),
        ("delete_file", serde_json::json!({"path": "a.md"})),
    ];
    for (name, arguments) in calls {
        for mode in [ReversibilityMode::Shadow, ReversibilityMode::Enforce] {
            let tally = Box::pin(tally_after(mode, name, arguments.clone(), 2)).await;
            assert_eq!((tally.calls, tally.stopped), (2, 0), "{name} {mode:?}");
            assert_eq!(tally.violations, 0, "{name} {mode:?}");
        }
    }
}

/// The engine keeps a note write as a point of no return in a shadow run,
/// so a later call of the same op counts as an ask of the pivot rule.
/// Under `enforce` it asks nothing. When this fails after an engine
/// upgrade, drop the limit from ADR `a-note-takes-back-its-own-write`.
#[cfg(feature = "notes")]
#[tokio::test(flavor = "multi_thread")]
async fn a_second_note_write_of_one_op_still_counts_a_pivot_ask_in_shadow() {
    let mut pivots = Vec::new();
    for mode in [ReversibilityMode::Shadow, ReversibilityMode::Enforce] {
        let dir = tempfile::tempdir().unwrap();
        let mut config = config();
        config.tools.catalog = Some(false);
        config.reversibility = Some(ReversibilityConfig { mode });
        let model = undo::Scripted::new([
            undo::write("n1", "tea"),
            undo::write("n2", "coffee"),
            undo::done(),
        ]);
        let mut daemon =
            Daemon::open(&dir.path().join("lg.db"), &config, model, UID, false).unwrap();
        daemon.handle_request(UID, request("r-1", "go")).await;
        let state = sqlite::state(&daemon.rt, daemon.assistant())
            .await
            .unwrap()
            .unwrap();
        let tally = littleguy_core::reversibility::Tally::of(&state.reversibility.unwrap());
        assert_eq!((tally.calls, tally.would_ask.len()), (2, 0), "{mode:?}");
        pivots.push(tally.pivot_asks);
    }
    assert_eq!(pivots, [1, 0]);
}

/// Under `shadow`, a tool that takes back its own write gets a waiver of its
/// own cell. A tool that only claims a class, with no undo, gets none.
#[cfg(feature = "notes")]
#[test]
fn each_mode_waives_only_what_enforce_would_run() {
    use crate::daemon::reversibility::waived_tools;
    use autumn_harvest_agent::ToolEffect;

    let stores = Arc::new(SqliteStores::open_in_memory().unwrap());
    let mut tools = crate::notes::tools(&stores, None);
    tools.extend(littleguy_tools::file_tools());
    tools.push(Arc::new(
        autumn_harvest_agent::FnTool::new(
            "draft",
            "Saves a draft.",
            serde_json::json!({"type": "object"}),
            |_input| async { Ok(serde_json::json!({})) },
        )
        .effect(ToolEffect::Internal)
        .reversibility(autumn_harvest_agent::reversibility::Reversibility::Clean),
    ));
    let mut config = config();
    let mut waived = |mode| {
        config.reversibility = Some(ReversibilityConfig { mode });
        waived_tools(&config, &tools)
    };
    assert!(waived(ReversibilityMode::Off).is_empty());
    let enforce = waived(ReversibilityMode::Enforce);
    assert_eq!(enforce.get("read_note"), Some(&ToolEffect::Internal));
    assert_eq!(enforce.get("read_file"), Some(&ToolEffect::Internal));
    assert!(
        !enforce.contains_key("note"),
        "enforce reads the lifted class"
    );
    let mut shadow = waived(ReversibilityMode::Shadow);
    assert_eq!(shadow.remove("note"), Some(ToolEffect::Internal));
    // The stores take back an edit.
    assert_eq!(shadow.remove("memory"), Some(ToolEffect::Internal));
    assert_eq!(shadow.remove("write_file"), Some(ToolEffect::Write));
    assert_eq!(shadow.remove("delete_file"), Some(ToolEffect::Write));
    assert_eq!(shadow, enforce, "a claim with no undo gets no waiver");
}
