//! `[reversibility] mode = "enforce"`, end to end on the daemon: the owner
//! undoes a step from an approval, and answers what the engine holds (ADR
//! `the-owner-undoes-a-step`).

use std::collections::VecDeque;
use std::sync::Mutex;

use autumn_harvest::jiff::{SignedDuration, Timestamp as EngineTime};
use autumn_harvest_agent::reversibility::{
    CompensationStatus, Executed, Inverse, Reversibility, TargetRef, UNDO_NOTE_HEAD, UndoToken,
    UnknownCounts,
};
use autumn_harvest_agent::{
    AgentError, BoxFuture, ChatMessage, ChatRequest, ChatResponse, ContentPart, ErrorKind,
    StopReason, TokenUsage, Tool, ToolContext, ToolEffect,
};
use littleguy_core::{ReversibilityConfig, ReversibilityMode};
use serde_json::{Value, json};

use super::*;
use crate::protocol::{ApprovalEntry, Happened};

/// A model that answers from a script and keeps each request.
#[derive(Debug, Default)]
pub(super) struct Scripted {
    replies: Mutex<VecDeque<ChatResponse>>,
    requests: Mutex<Vec<ChatRequest>>,
}

impl Scripted {
    pub(super) fn new(replies: impl IntoIterator<Item = ChatResponse>) -> Arc<Self> {
        Arc::new(Self {
            replies: Mutex::new(replies.into_iter().collect()),
            requests: Mutex::default(),
        })
    }

    /// How many requests the model got.
    pub(super) fn asked(&self) -> usize {
        self.requests.lock().unwrap().len()
    }

    /// The messages of the last request.
    fn last_messages(&self) -> Vec<ChatMessage> {
        let requests = self.requests.lock().unwrap();
        requests.last().unwrap().messages.clone()
    }

    /// Whether a tool result of the last request holds `text`.
    pub(super) fn answered(&self, text: &str) -> bool {
        let messages = self.last_messages();
        messages.iter().flat_map(|message| &message.content).any(
            |part| matches!(part, ContentPart::ToolResult { content, .. } if content.contains(text)),
        )
    }

    /// The undo note that ends the history of the last request. `lg` puts
    /// its own lines after it, such as the plan.
    fn undo_note(&self) -> String {
        let messages = self.last_messages();
        messages
            .iter()
            .map(message_text)
            .rfind(|text| text.starts_with(UNDO_NOTE_HEAD))
            .unwrap_or_else(|| panic!("no undo note: {messages:?}"))
    }
}

impl AgentModel for Scripted {
    fn chat<'a>(
        &'a self,
        request: &'a ChatRequest,
    ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        self.requests.lock().unwrap().push(request.clone());
        let reply = self.replies.lock().unwrap().pop_front();
        Box::pin(std::future::ready(Ok(reply.unwrap_or_else(done))))
    }
}

pub(super) fn call(id: &str, name: &str, arguments: Value) -> ChatResponse {
    ChatResponse {
        content: vec![ContentPart::ToolCall {
            id: id.to_owned(),
            name: name.to_owned(),
            arguments,
        }],
        stop_reason: StopReason::ToolUse,
        usage: TokenUsage::new(1, 0),
    }
}

pub(super) fn write(id: &str, text: &str) -> ChatResponse {
    call(
        id,
        "note",
        json!({"action": "write", "name": "drinks", "text": text}),
    )
}

pub(super) fn done() -> ChatResponse {
    ChatResponse {
        content: vec![ContentPart::Text(String::from("Done."))],
        stop_reason: StopReason::EndTurn,
        usage: TokenUsage::new(1, 0),
    }
}

/// How a run of [`Pause`] ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ends {
    Well,
    /// With an error, after the call went out.
    Unsure,
    /// With no token, so the tool broke its class.
    NoToken,
}

/// A tool that a flow rule holds: its labels and its effect complete the
/// Rule of Two. With `clean`, it can take its call back, so an approval of
/// it keeps the unit of the earlier steps open. Else it ends the unit.
#[derive(Debug)]
struct Pause {
    clean: bool,
    ends: Ends,
    labels: Vec<String>,
}

impl Pause {
    fn new(clean: bool) -> Self {
        use autumn_harvest_agent::flow::labels;
        Self {
            clean,
            ends: Ends::Well,
            labels: vec![
                String::from(labels::UNTRUSTED_INPUT),
                String::from(labels::PRIVATE_DATA),
            ],
        }
    }

    fn run(&self) -> Result<Value, AgentError> {
        if self.ends == Ends::Unsure {
            return Err(AgentError::new(ErrorKind::Tool, "the peer went away"));
        }
        Ok(json!("resumed"))
    }
}

impl Tool for Pause {
    fn name(&self) -> &'static str {
        "pause"
    }

    fn description(&self) -> &'static str {
        "Wait for a person."
    }

    fn input_schema(&self) -> Value {
        json!({"type": "object"})
    }

    fn effect(&self) -> ToolEffect {
        ToolEffect::External
    }

    fn labels(&self) -> &[String] {
        &self.labels
    }

    fn reversibility(&self) -> Reversibility {
        if self.clean {
            Reversibility::Clean
        } else {
            Reversibility::Irreversible
        }
    }

    fn compensates(&self) -> bool {
        self.clean
    }

    fn execute<'a>(
        &'a self,
        _input: Value,
        _ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<Value, AgentError>> {
        Box::pin(std::future::ready(self.run()))
    }

    fn execute_effect<'a>(
        &'a self,
        _input: Value,
        ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<Executed, AgentError>> {
        let mut executed = match self.run() {
            Ok(output) => Executed::new(output),
            Err(error) => return Box::pin(std::future::ready(Err(error))),
        };
        if self.clean && self.ends == Ends::Well {
            let until = EngineTime::now() + SignedDuration::from_hours(1);
            let target = TargetRef::new("pause").unwrap();
            executed = executed.with_undo(
                UndoToken::new(ctx.effect_key(), target, Inverse::Discard).with_valid_until(until),
            );
        }
        Box::pin(std::future::ready(Ok(executed)))
    }

    fn compensate<'a>(
        &'a self,
        _token: &'a UndoToken,
        _ctx: &'a ToolContext,
    ) -> BoxFuture<'a, Result<CompensationStatus, AgentError>> {
        Box::pin(std::future::ready(Ok(CompensationStatus::Restored)))
    }
}

/// A config in `mode` with the notes on and each tool in the tool list.
fn undo_config(mode: ReversibilityMode) -> Config {
    let mut config = config();
    config.tools.files = true;
    config.tools.catalog = Some(false);
    config.reversibility = Some(ReversibilityConfig { mode });
    config
}

fn open_paused(dir: &Path, config: &Config, model: &Arc<Scripted>, clean: bool) -> Daemon {
    open_with_pause(dir, config, model, Pause::new(clean))
}

fn open_with_pause(dir: &Path, config: &Config, model: &Arc<Scripted>, pause: Pause) -> Daemon {
    let extras = Extras {
        mcp: vec![Arc::new(pause)],
        ..Extras::default()
    };
    let model = Arc::clone(model) as Arc<dyn AgentModel>;
    let daemon = Daemon::open_with(&dir.join("lg.db"), config, model, UID, false, extras).unwrap();
    let stores = daemon.kit.stores.as_ref().unwrap();
    stores.write_note("drinks", "green tea", 1).unwrap();
    daemon
}

fn drinks(daemon: &Daemon) -> String {
    let stores = daemon.kit.stores.as_ref().unwrap();
    stores.note("drinks").unwrap().unwrap().text
}

/// The one call that waits, as the loop and the read beside it list it.
async fn waiting(daemon: &mut Daemon) -> ApprovalEntry {
    let looped = daemon.handle_request(UID, Request::Approvals).await;
    daemon.publish();
    let beside = daemon.reads().answer(UID, &Request::Approvals).await;
    assert_eq!(beside.as_ref(), Some(&looped));
    let Response::Approvals { mut entries } = looped else {
        panic!("no listing");
    };
    assert_eq!(entries.len(), 1);
    entries.remove(0)
}

fn undo(call: &str) -> Request {
    Request::Undo {
        id: None,
        call: String::from(call),
    }
}

/// The acceptance of issue #478.
#[tokio::test(flavor = "multi_thread")]
async fn the_owner_undoes_a_note_while_a_later_call_waits() {
    let dir = tempfile::tempdir().unwrap();
    let model = Scripted::new([
        // An op of its own first, so the round of the signals is not the
        // step in the run.
        write("n0", "milk"),
        done(),
        write("n1", "coffee"),
        call("p1", "pause", json!({})),
        done(),
    ]);
    let config = undo_config(ReversibilityMode::Enforce);
    let mut daemon = open_paused(dir.path(), &config, &model, true);
    let first = daemon.handle_request(UID, request("u-0", "milk")).await;
    assert_eq!(reply_text(&first), "Done.");
    let paused = daemon.handle_request(UID, request("u-1", "note it")).await;
    assert_eq!(
        paused,
        Response::Waiting {
            approval: 1,
            connect: None
        }
    );
    assert_eq!(drinks(&daemon), "coffee");

    let entry = waiting(&mut daemon).await;
    assert_eq!(entry.undo.len(), 1, "only the live op: {entry:?}");
    assert_eq!(entry.undo[0].tool, "note");
    assert!(entry.undo[0].text.contains("coffee"));
    assert!(!entry.approval_ends_undo);

    // A colleague or another user never sends one.
    let stranger = daemon
        .handle_request(UID + 1, undo(&entry.undo[0].call))
        .await;
    assert!(matches!(stranger, Response::Error { message } if message.contains("only the owner")));
    let unknown = daemon.handle_request(UID, undo("n0")).await;
    assert!(matches!(unknown, Response::Error { message } if message.contains("no step")));

    let asked = daemon.handle_request(UID, undo(&entry.undo[0].call)).await;
    let Response::Noted { text } = asked else {
        panic!("the undo did not go through");
    };
    assert!(text.contains("approve or deny request #1"));
    assert_eq!(drinks(&daemon), "coffee", "it runs before the next turn");
    let left = waiting(&mut daemon).await;
    assert!(left.undo.is_empty(), "it is asked");
    // The card keeps the ask in sight (issue #659).
    assert_eq!(left.undo_asked.as_ref(), entry.undo.first());
    assert!(!left.approval_ends_undo);
    let again = daemon.handle_request(UID, undo("n1")).await;
    assert!(matches!(again, Response::Error { .. }));

    let answer = daemon.handle_request(UID, Request::Approve { id: 1 }).await;
    assert_eq!(reply_text(&answer), "Done.");
    assert_eq!(drinks(&daemon), "milk", "the note is back");
    let note = model.undo_note();
    assert!(note.contains("n1"), "{note}");
    // A harness with no undo source refuses each undo with this code, so
    // this line guards the install in `daemon::opted_in`.
    assert!(!note.contains("undo_source_missing"), "{note}");
    assert!(!note.contains("mark"), "the model never reads who asked");
}

/// The owner takes back a wake that the assistant booked, and one that it
/// cancelled (ADR `a-booked-wake-takes-back-its-own-write`). The plan of
/// the daemon follows both.
#[cfg(feature = "followups")]
#[tokio::test(flavor = "multi_thread")]
async fn the_owner_undoes_a_booked_and_a_cancelled_wake() {
    let dir = tempfile::tempdir().unwrap();
    let cancel = json!({"action": "cancel", "wake": 1});
    let book = json!({"action": "book", "in_minutes": 30, "about": "the new look"});
    let model = Scripted::new([
        call("w0", "wake", cancel),
        call("w1", "wake", book),
        call("p1", "pause", json!({})),
        done(),
    ]);
    let mut config = undo_config(ReversibilityMode::Enforce);
    config.tools.plans = true;
    let mut daemon = open_paused(dir.path(), &config, &model, true);
    let stores = Arc::clone(daemon.kit.stores.as_ref().unwrap());
    let now = jiff::Timestamp::now().as_millisecond();
    let at = now + 60 * 60_000;
    stores.add_wake("old", at, "the deploy", now).unwrap();
    let texts = || -> Vec<String> {
        let wakes = stores.pending_wakes().unwrap();
        wakes.into_iter().map(|wake| wake.about).collect()
    };
    let paused = daemon
        .handle_request(UID, request("u-1", "look later"))
        .await;
    assert!(
        matches!(paused, Response::Waiting { approval: 1, .. }),
        "neither wake call asks"
    );
    assert_eq!(texts(), ["the new look"]);
    let steps = waiting(&mut daemon).await.undo;
    let calls: Vec<&str> = steps.iter().map(|step| step.call.as_str()).collect();
    assert_eq!(steps.len(), 2, "{steps:?}");
    // The undo of the older step takes the newer one back too.
    let asked = daemon.handle_request(UID, undo(calls[1])).await;
    assert!(matches!(asked, Response::Noted { .. }));
    daemon.handle_request(UID, Request::Approve { id: 1 }).await;
    assert_eq!(texts(), ["the deploy"]);
    let note = model.undo_note();
    // The pause goes back too, as the newest call of the unit.
    assert_eq!(note.matches(": restored;").count(), 3, "{note}");
    daemon.tick().await.unwrap();
    let state = sqlite::state(&daemon.rt, daemon.assistant()).await;
    let state = state.unwrap().unwrap();
    // The engine counts from its own clock, so the timer is near the wake.
    let off = state.next_heartbeat_ms.map(|next| (next - at).abs());
    assert!(off.is_some_and(|off| off < 60_000), "the timer: {off:?}");
}

/// The owner takes back what the assistant did to its ideas and goals
/// (ADR `a-plan-write-takes-back-itself`). An undo of the first call takes
/// each later one back too, the newest first.
#[cfg(feature = "plans")]
#[tokio::test(flavor = "multi_thread")]
async fn the_owner_undoes_the_writes_of_a_plan() {
    let dir = tempfile::tempdir().unwrap();
    let model = Scripted::new([
        call(
            "p0",
            "plan",
            json!({"action": "conclude_idea", "idea": 1, "note": "No."}),
        ),
        call(
            "p1",
            "plan",
            json!({"action": "goal_progress", "goal": 1, "note": "Done.", "finished": true}),
        ),
        call(
            "p2",
            "plan",
            json!({"action": "add_idea", "title": "New", "body": "why"}),
        ),
        call(
            "p3",
            "plan",
            json!({"action": "research_idea", "idea": 2, "note": "More."}),
        ),
        call(
            "p4",
            "plan",
            json!({"action": "propose_goal", "title": "Go", "why": "w", "from_idea": 2}),
        ),
        call("q1", "pause", json!({})),
        done(),
    ]);
    let mut config = undo_config(ReversibilityMode::Enforce);
    config.tools.plans = true;
    let mut daemon = open_paused(dir.path(), &config, &model, true);
    let stores = Arc::clone(daemon.kit.stores.as_ref().unwrap());
    let now = jiff::Timestamp::now().as_millisecond();
    stores.add_idea("i", "Old", "why", now).unwrap();
    let goal = stores
        .propose_goal("g", "Watch", "why", Some(3600), None, now)
        .unwrap();
    stores.accept_goal(goal, now).unwrap();
    let before = stores.plans().unwrap();
    let paused = daemon.handle_request(UID, request("u-1", "plan it")).await;
    assert!(
        matches!(paused, Response::Waiting { approval: 1, .. }),
        "no plan call asks"
    );
    let after = stores.plans().unwrap();
    assert_eq!(after.ideas[0].title, "New");
    assert_eq!(after.goals[0].title, "Go");
    let steps = waiting(&mut daemon).await.undo;
    assert_eq!(steps.len(), 5, "{steps:?}");
    let first = steps.last().unwrap().call.clone();
    let asked = daemon.handle_request(UID, undo(&first)).await;
    assert!(matches!(asked, Response::Noted { .. }));
    daemon.handle_request(UID, Request::Approve { id: 1 }).await;
    assert_eq!(stores.plans().unwrap(), before);
    let note = model.undo_note();
    // The pause goes back too, as the newest call of the unit.
    assert_eq!(note.matches(": restored;").count(), 6, "{note}");
}

/// The entries of the `memory` block of the assistant.
async fn facts(stores: &SqliteStores) -> Vec<String> {
    use autumn_harvest_agent::memory::MemoryStore;

    let scope = crate::memory::assistant_scope("mark");
    let blocks = MemoryStore::load(stores, &scope).await.unwrap();
    let block = blocks.into_iter().find(|block| block.label == "memory");
    block.unwrap().entries
}

/// Issue #658: a memory edit asks nothing, keeps the undo of the note
/// before it, and goes back with it.
#[tokio::test(flavor = "multi_thread")]
async fn the_owner_undoes_a_memory_edit_and_the_note_before_it() {
    let dir = tempfile::tempdir().unwrap();
    let add = json!({"action": "add", "block": "memory", "text": "Mark likes tea"});
    let model = Scripted::new([
        write("n1", "coffee"),
        call("m1", "memory", add),
        call("p1", "pause", json!({})),
        done(),
    ]);
    let config = undo_config(ReversibilityMode::Enforce);
    let mut daemon = open_paused(dir.path(), &config, &model, false);
    let stores = Arc::clone(daemon.kit.stores.as_ref().unwrap());
    let paused = daemon.handle_request(UID, request("u-1", "note it")).await;
    assert!(matches!(paused, Response::Waiting { approval: 1, .. }));
    let entry = waiting(&mut daemon).await;
    assert_eq!(entry.tool, "pause", "the memory edit does not ask");
    let tools: Vec<&str> = entry.undo.iter().map(|step| step.tool.as_str()).collect();
    assert_eq!(tools, ["memory", "note"]);
    assert_eq!(facts(&stores).await.len(), 1);

    let asked = daemon.handle_request(UID, undo("n1")).await;
    assert!(matches!(asked, Response::Noted { .. }));
    let deny = Request::Deny {
        id: 1,
        reason: None,
    };
    daemon.handle_request(UID, deny).await;
    assert_eq!(facts(&stores).await, Vec::<String>::new());
    assert_eq!(drinks(&daemon), "green tea");
    let note = model.undo_note();
    assert_eq!(note.matches(": restored;").count(), 2, "{note}");
}

/// A `write_file` of `text` at `path`.
fn file(id: &str, path: &str, text: &str) -> ChatResponse {
    call(id, "write_file", json!({"path": path, "text": text}))
}

/// A `delete_file` at `path`.
fn delete(id: &str, path: &str) -> ChatResponse {
    call(id, "delete_file", json!({"path": path}))
}

/// The files of the workspace, with their text, as the owner reads them.
async fn files(daemon: &mut Daemon) -> Vec<(String, String)> {
    let Response::Workspace { files } = daemon.handle_request(UID, Request::Workspace).await else {
        panic!("no listing");
    };
    let mut read = Vec::new();
    for file in files {
        let path = file.path.clone();
        let ask = Request::WorkspaceFile { path: file.path };
        let Response::WorkspaceFile { text, .. } = daemon.handle_request(UID, ask).await else {
            panic!("a listed file does not read");
        };
        read.push((path, text.unwrap()));
    }
    read
}

/// The list of `files`, for a compare.
fn held<const N: usize>(files: [(&str, &str); N]) -> Vec<(String, String)> {
    let own = |(path, text): (&str, &str)| (path.to_owned(), text.to_owned());
    files.into_iter().map(own).collect()
}

/// A file write and a delete ask nothing, and the owner takes both back
/// with the note between them (ADR `a-file-write-takes-back-itself`). The
/// next op, also after a restart, works on the files that came back.
#[tokio::test(flavor = "multi_thread")]
async fn the_owner_undoes_file_writes_and_a_delete() {
    let dir = tempfile::tempdir().unwrap();
    let config = undo_config(ReversibilityMode::Enforce);
    let model = Scripted::new([
        file("f0", "todo.md", "buy tea"),
        done(),
        file("f1", "todo.md", "buy coffee"),
        write("n1", "coffee"),
        file("f2", "plan/new.md", "a plan"),
        delete("d1", "todo.md"),
        call("p1", "pause", json!({})),
        done(),
    ]);
    let mut daemon = open_paused(dir.path(), &config, &model, false);
    let first = daemon.handle_request(UID, request("u-0", "a list")).await;
    assert_eq!(reply_text(&first), "Done.", "a file write does not ask");
    let paused = daemon.handle_request(UID, request("u-1", "redo it")).await;
    assert!(matches!(paused, Response::Waiting { approval: 1, .. }));
    let entry = waiting(&mut daemon).await;
    assert_eq!(entry.tool, "pause", "no file call asks");
    let tools: Vec<&str> = entry.undo.iter().map(|step| step.tool.as_str()).collect();
    assert_eq!(tools, ["delete_file", "write_file", "note", "write_file"]);

    let asked = daemon.handle_request(UID, undo("f1")).await;
    assert!(matches!(asked, Response::Noted { .. }));
    let deny = Request::Deny {
        id: 1,
        reason: None,
    };
    daemon.handle_request(UID, deny).await;
    let note = model.undo_note();
    assert_eq!(note.matches(": restored;").count(), 4, "{note}");
    assert_eq!(files(&mut daemon).await, held([("todo.md", "buy tea")]));
    assert_eq!(drinks(&daemon), "green tea");
    drop(daemon);

    let model = Scripted::new([
        // The write comes first: the engine asks for a write after a read
        // (autumn-harvest#3191).
        file("f3", "more.md", "milk"),
        call("r1", "read_file", json!({"path": "todo.md"})),
        done(),
    ]);
    let mut daemon = open_paused(dir.path(), &config, &model, false);
    let went = daemon.handle_request(UID, request("u-2", "go on")).await;
    assert_eq!(reply_text(&went), "Done.");
    assert!(model.answered("buy tea"), "the next op reads the old text");
    let both = held([("more.md", "milk"), ("todo.md", "buy tea")]);
    assert_eq!(files(&mut daemon).await, both);
}

/// The first file of a workspace has nothing before it, so its undo leaves
/// no file. The undo of the newer step alone keeps the older one.
#[tokio::test(flavor = "multi_thread")]
async fn an_undo_keeps_the_file_writes_before_it() {
    for (back_to, left) in [("f2", held([("a.md", "one")])), ("f1", held([]))] {
        let dir = tempfile::tempdir().unwrap();
        let model = Scripted::new([
            file("f1", "a.md", "one"),
            file("f2", "a.md", "two"),
            call("p1", "pause", json!({})),
            done(),
        ]);
        let config = undo_config(ReversibilityMode::Enforce);
        let mut daemon = open_paused(dir.path(), &config, &model, true);
        daemon.handle_request(UID, request("u-1", "note it")).await;
        daemon.handle_request(UID, undo(back_to)).await;
        daemon.handle_request(UID, Request::Approve { id: 1 }).await;
        assert_eq!(files(&mut daemon).await, left, "back to {back_to}");
    }
}

/// A file call that the workspace refuses changed nothing. So it leaves no
/// unknown outcome, asks nothing, and keeps the undo of the steps before
/// it. A delete of no file has an undo that moves nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_refused_file_call_keeps_the_undo_of_the_steps_before_it() {
    let dir = tempfile::tempdir().unwrap();
    let model = Scripted::new([
        file("f1", "a.md", "one"),
        file("f2", "../escape", "two"),
        call("f3", "write_file", json!({"path": "b.md"})),
        delete("d1", "none.md"),
        file("f4", "b.md", "three"),
        call("p1", "pause", json!({})),
        done(),
    ]);
    let config = undo_config(ReversibilityMode::Enforce);
    let mut daemon = open_paused(dir.path(), &config, &model, false);
    daemon.handle_request(UID, request("u-1", "note it")).await;
    let entry = waiting(&mut daemon).await;
    assert_eq!(entry.tool, "pause", "no later file call is held");
    assert_eq!(entry.undo.len(), 3, "{:?}", entry.undo);
    let asked = daemon.handle_request(UID, undo("f1")).await;
    assert!(matches!(asked, Response::Noted { .. }));
    let deny = Request::Deny {
        id: 1,
        reason: None,
    };
    daemon.handle_request(UID, deny).await;
    assert_eq!(files(&mut daemon).await, held([]));
}

/// A `note` call that breaks a rule changed nothing. So it leaves no
/// unknown outcome, demotes nothing and holds no later call, and the model
/// reads what was wrong. A note with a very long name keeps its undo.
#[tokio::test(flavor = "multi_thread")]
async fn a_refused_note_call_demotes_nothing_and_holds_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let long = "n".repeat(600);
    let model = Scripted::new([
        call("n1", "note", json!({"action": "write", "text": "buy milk"})),
        call(
            "n2",
            "note",
            json!({"action": "write", "name": "  ", "text": "x"}),
        ),
        call(
            "n3",
            "note",
            json!({"action": "write", "name": "two\nlines", "text": "x"}),
        ),
        call(
            "n4",
            "note",
            json!({"action": "write", "name": long, "text": "x"}),
        ),
        write("n5", "coffee"),
        call("p1", "pause", json!({})),
        done(),
    ]);
    let config = undo_config(ReversibilityMode::Enforce);
    let mut daemon = open_paused(dir.path(), &config, &model, true);
    daemon.handle_request(UID, request("u-1", "note it")).await;
    let entry = waiting(&mut daemon).await;
    assert_eq!(entry.tool, "pause", "no later note call is held");
    assert_eq!(entry.undo.len(), 2, "{:?}", entry.undo);
    for reason in ["`name` is missing", "is not empty", "is one line"] {
        assert!(model.answered(reason), "{reason}");
    }
    assert!(!model.answered("may have taken effect"));
    assert_eq!(drinks(&daemon), "coffee");

    let asked = daemon.handle_request(UID, undo("n4")).await;
    assert!(matches!(asked, Response::Noted { .. }));
    daemon.handle_request(UID, Request::Approve { id: 1 }).await;
    let stores = Arc::clone(daemon.kit.stores.as_ref().unwrap());
    assert_eq!(stores.note(&long).unwrap(), None, "the long note is gone");

    let listed = daemon.handle_request(UID, Request::Reversibility).await;
    let Response::Reversibility {
        demoted, counters, ..
    } = listed
    else {
        panic!("no counters");
    };
    assert_eq!(demoted, []);
    let unknown = counters.expect("counters").unknown;
    assert_eq!(unknown, UnknownCounts::default());
}

/// An approval of a call that nobody can take back commits the unit. So an
/// undo that was asked before it comes too late, and the note says so.
#[tokio::test(flavor = "multi_thread")]
async fn an_undo_in_a_committed_unit_moves_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let model = Scripted::new([
        write("n1", "coffee"),
        call("p1", "pause", json!({})),
        done(),
    ]);
    let config = undo_config(ReversibilityMode::Enforce);
    let mut daemon = open_paused(dir.path(), &config, &model, false);
    daemon.handle_request(UID, request("u-1", "note it")).await;
    let entry = waiting(&mut daemon).await;
    assert!(entry.approval_ends_undo);
    let asked = daemon.handle_request(UID, undo("n1")).await;
    assert!(matches!(&asked, Response::Noted { text } if text.contains("Now deny request #1")));
    let left = waiting(&mut daemon).await;
    assert_eq!(left.undo_asked.as_ref(), entry.undo.first());
    assert!(left.approval_ends_undo, "an approval makes it too late");
    daemon.handle_request(UID, Request::Approve { id: 1 }).await;
    assert_eq!(drinks(&daemon), "coffee", "nothing moved");
    let note = model.undo_note();
    assert!(note.contains("unit_committed"), "{note}");
}

/// The plan line asks for an `update_plan` after each step. The call
/// changes nothing outside the op, so it keeps the undo of the steps before
/// it, and it is no step of its own (issue #659).
#[cfg(feature = "op-plan")]
#[tokio::test(flavor = "multi_thread")]
async fn a_plan_update_keeps_the_undo_of_the_steps_before_it() {
    let plan = |id: &str, status: &str| {
        let steps = json!({"steps": [{"step": "write the note", "status": status}]});
        call(id, "update_plan", steps)
    };
    let dir = tempfile::tempdir().unwrap();
    let model = Scripted::new([
        write("n1", "coffee"),
        // A mistake changes nothing, so it holds no later call.
        plan("u0", "pending"),
        plan("u1", "doing"),
        write("n2", "water"),
        plan("u2", "done"),
        call("p1", "pause", json!({})),
        done(),
    ]);
    let config = undo_config(ReversibilityMode::Enforce);
    let mut daemon = open_paused(dir.path(), &config, &model, true);
    let paused = daemon.handle_request(UID, request("u-1", "note it")).await;
    assert!(matches!(paused, Response::Waiting { approval: 1, .. }));
    let entry = waiting(&mut daemon).await;
    assert_eq!(entry.tool, "pause", "no plan update asks: {entry:?}");
    let tools: Vec<&str> = entry.undo.iter().map(|step| step.tool.as_str()).collect();
    assert_eq!(tools, ["note", "note"]);

    daemon.handle_request(UID, undo("n1")).await;
    daemon.handle_request(UID, Request::Approve { id: 1 }).await;
    assert_eq!(drinks(&daemon), "green tea");
    let note = model.undo_note();
    assert!(note.contains("n1"), "the walk passed each plan: {note}");
}

/// The way to undo before such a call: ask, then deny.
#[tokio::test(flavor = "multi_thread")]
async fn an_undo_then_a_denial_puts_the_note_back() {
    let dir = tempfile::tempdir().unwrap();
    let model = Scripted::new([
        write("n1", "coffee"),
        write("n2", "water"),
        call("p1", "pause", json!({})),
        done(),
    ]);
    let config = undo_config(ReversibilityMode::Enforce);
    let mut daemon = open_paused(dir.path(), &config, &model, false);
    daemon.handle_request(UID, request("u-1", "note it")).await;
    let steps = waiting(&mut daemon).await.undo;
    assert_eq!(steps.len(), 2);
    assert!(steps[0].text.contains("water"), "newest first: {steps:?}");
    // The undo of the older step takes the newer one back too.
    daemon.handle_request(UID, undo(&steps[1].call)).await;
    let deny = Request::Deny {
        id: 1,
        reason: None,
    };
    daemon.handle_request(UID, deny).await;
    assert_eq!(drinks(&daemon), "green tea");
    assert!(!model.undo_note().contains("conflict"));
}

#[tokio::test(flavor = "multi_thread")]
async fn in_shadow_the_card_offers_no_undo() {
    let dir = tempfile::tempdir().unwrap();
    let model = Scripted::new([write("n1", "coffee"), call("p1", "pause", json!({}))]);
    let config = undo_config(ReversibilityMode::Shadow);
    let mut daemon = open_paused(dir.path(), &config, &model, true);
    daemon.handle_request(UID, request("u-1", "note it")).await;
    let entry = waiting(&mut daemon).await;
    assert!(entry.undo.is_empty() && entry.happened.is_empty());
    let refused = daemon.handle_request(UID, undo("n1")).await;
    assert!(matches!(refused, Response::Error { message } if message.contains("undo is off")));
}

/// The steps of a wait outlive a restart, and so does an ask.
#[tokio::test(flavor = "multi_thread")]
async fn an_undo_outlives_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let config = undo_config(ReversibilityMode::Enforce);
    let model = Scripted::new([write("n1", "coffee"), call("p1", "pause", json!({}))]);
    {
        let mut daemon = open_paused(dir.path(), &config, &model, true);
        daemon.handle_request(UID, request("u-1", "note it")).await;
        daemon.handle_request(UID, undo("n1")).await;
    }
    let extras = Extras {
        mcp: vec![Arc::new(Pause::new(true))],
        ..Extras::default()
    };
    let mut daemon = Daemon::open_with(
        &dir.path().join("lg.db"),
        &config,
        Arc::clone(&model) as Arc<dyn AgentModel>,
        UID,
        false,
        extras,
    )
    .unwrap();
    assert!(waiting(&mut daemon).await.undo.is_empty(), "it is asked");
    daemon.handle_request(UID, Request::Approve { id: 1 }).await;
    assert_eq!(drinks(&daemon), "green tea");
}

#[cfg(feature = "discord")]
#[tokio::test(flavor = "multi_thread")]
async fn the_approver_undoes_a_step_with_a_button() {
    let fake = littleguy_channels::testing::FakeDiscord::start()
        .await
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut config = undo_config(ReversibilityMode::Enforce);
    config.approvals.approver = Some(littleguy_core::discord_sender("42").unwrap());
    let model = Scripted::new([write("n1", "coffee"), call("p1", "pause", json!({}))]);
    let mut daemon = open_paused(dir.path(), &config, &model, true);
    daemon
        .chats
        .set_discord(DiscordRest::new(fake.api_base.clone(), "token"));
    daemon.handle_request(UID, request("u-1", "note it")).await;
    let sent = fake.sent()[0].clone();
    assert_eq!(sent.buttons.len(), 3, "{sent:?}");
    let button = sent.buttons[2].clone();
    assert!(button.starts_with("lg:undo:1:"), "{button}");

    let stranger = littleguy_core::discord_sender("43").unwrap();
    let (answer, _) = daemon.press(&stranger, &button);
    assert!(
        matches!(answer, gate::PressAnswer::Private(text) if text.contains("Only the approver"))
    );
    let approver = littleguy_core::discord_sender("42").unwrap();
    let (answer, record) = daemon.press(&approver, &button);
    assert!(
        matches!(&answer, gate::PressAnswer::Private(text) if text.contains("before my next turn")),
        "the buttons stay: {answer:?}"
    );
    assert!(record.is_none(), "the run still waits");
    let (_, record) = daemon.press(&approver, "lg:approve:1");
    daemon
        .resume_after_press(&record.unwrap(), Service::Discord, "dm42")
        .await;
    assert_eq!(drinks(&daemon), "green tea");
}

/// The owner clears the demotion of a tool by the count that they saw.
#[tokio::test(flavor = "multi_thread")]
async fn a_clear_of_a_trusted_tool_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let config = undo_config(ReversibilityMode::Enforce);
    let mut daemon = open_paused(dir.path(), &config, &Scripted::new([]), true);
    let clear = Request::ReversibilityClear {
        tool: String::from("note"),
    };
    let answer = daemon.handle_request(UID, clear).await;
    assert!(matches!(&answer, Response::Error { message } if message.contains("nothing to clear")));
}

/// An answer about an unknown outcome needs a request that one holds.
#[tokio::test(flavor = "multi_thread")]
async fn an_answer_needs_an_unknown_outcome() {
    let dir = tempfile::tempdir().unwrap();
    let config = undo_config(ReversibilityMode::Enforce);
    let model = Scripted::new([call("p1", "pause", json!({}))]);
    let mut daemon = open_paused(dir.path(), &config, &model, true);
    daemon.handle_request(UID, request("u-1", "go")).await;
    let answer = Request::Reconcile {
        id: 1,
        happened: Happened::Ran,
    };
    let refused = daemon.handle_request(UID, answer).await;
    assert!(
        matches!(&refused, Response::Error { message } if message.contains("no unknown outcome"))
    );
}

/// A missing file explains the workspace and leaves the next read free (#711).
#[tokio::test(flavor = "multi_thread")]
async fn a_missing_file_holds_no_read() {
    let dir = tempfile::tempdir().unwrap();
    let config = undo_config(ReversibilityMode::Enforce);
    let model = Scripted::new([
        file("f1", "todo.md", "buy tea"),
        call("r1", "read_file", json!({"path": "absent.md"})),
        done(),
        call("r2", "read_file", json!({"path": "todo.md"})),
        done(),
    ]);
    let mut daemon = open_paused(dir.path(), &config, &model, false);
    daemon.handle_request(UID, request("u-1", "go")).await;
    assert!(model.answered("no file at `absent.md`"));
    assert!(model.answered("The workspace is a store of its own"));
    assert!(!model.answered("outcome_unknown"));
    let next = daemon.handle_request(UID, request("u-2", "read")).await;
    assert_eq!(reply_text(&next), "Done.");
    assert!(model.answered("buy tea"));
}

/// A read with a bad argument, then a good read of the same tool in the next
/// message, with the catalog on or off. No call waits, and the model reads
/// `says`.
async fn a_bad_read_holds_nothing(
    catalog: bool,
    extras: Extras,
    (tool, bad, good, says): (&str, Value, Value, &str),
) {
    let dir = tempfile::tempdir().unwrap();
    let mut config = undo_config(ReversibilityMode::Enforce);
    config.tools.catalog = Some(catalog);
    let model = Scripted::new([
        call("r1", tool, bad),
        done(),
        call("r2", tool, good),
        done(),
    ]);
    let brain = Arc::clone(&model) as Arc<dyn AgentModel>;
    let db = dir.path().join("lg.db");
    let mut daemon = Daemon::open_with(&db, &config, brain, UID, false, extras).unwrap();
    daemon.handle_request(UID, request("u-1", "go")).await;
    assert!(model.answered(says), "{tool}");
    assert!(!model.answered("outcome_unknown"), "{tool}");
    let next = daemon.handle_request(UID, request("u-2", "again")).await;
    assert_eq!(reply_text(&next), "Done.", "{tool}");
}

/// A search of the memory changes nothing, so a time or a view that it does
/// not know leaves the next search free (ADR `a-refused-call-holds-nothing`).
#[cfg(all(feature = "explore", feature = "semantic-reasoning"))]
#[tokio::test(flavor = "multi_thread")]
async fn a_bad_search_of_the_memory_holds_no_search() {
    for read in [
        (
            "recall",
            json!({"query": "tea", "as_of": "last week"}),
            json!({"query": "tea"}),
            "`as_of` must be a time",
        ),
        (
            "connect",
            json!({"topics": ["tea"]}),
            json!({"topics": ["tea", "milk"]}),
            "topics",
        ),
        (
            "explore",
            json!({"view": "nope"}),
            json!({"view": "stale"}),
            "`view` is one of",
        ),
    ] {
        let embedder = Arc::new(littleguy_core::embed::HashingEmbedder::default());
        let memory = littleguy_stores::aletheia::AletheiaStores::open_in_memory(embedder, 0)
            .await
            .unwrap();
        let extras = Extras {
            aletheia: Some(Arc::new(memory)),
            ..Extras::default()
        };
        Box::pin(a_bad_read_holds_nothing(false, extras, read)).await;
    }
}

/// The same for the search of the catalog. A hold on it would hide each tool
/// of the catalog until the owner looks.
#[tokio::test(flavor = "multi_thread")]
async fn a_bad_search_of_the_catalog_holds_no_search() {
    let read = (
        "discover_tools",
        json!({"query": "notes", "limit": 1000}),
        json!({"query": "notes"}),
        "`limit` must be from 1",
    );
    Box::pin(a_bad_read_holds_nothing(true, Extras::default(), read)).await;
}

/// The answer must survive the checkpoint even when the held call is the
/// last call of the op (#710).
#[tokio::test(flavor = "multi_thread")]
async fn reconciliation_survives_the_checkpoint() {
    let dir = tempfile::tempdir().unwrap();
    let (mut daemon, model) = Box::pin(held_probe(dir.path())).await;
    let answer = Request::Reconcile {
        id: 1,
        happened: Happened::Ran,
    };
    assert!(matches!(
        daemon.handle_request(UID, answer).await,
        Response::Noted { text } if !text.contains("until you approve")
    ));
    let end = daemon.handle_request(UID, Request::Approve { id: 1 }).await;
    assert_eq!(reply_text(&end), "Done.");
    let next = daemon
        .handle_request(UID, request("u-3", "read again"))
        .await;
    assert!(
        reply_text(&next) == "Done.",
        "expected completion after approval"
    );
    assert!(model.answered("reached"));
}

async fn held_probe(dir: &std::path::Path) -> (Daemon, Arc<Scripted>) {
    let config = undo_config(ReversibilityMode::Enforce);
    // A test tool returns an unknown outcome once. No other rule asks.
    let probe = autumn_harvest_agent::FnTool::new(
        "probe",
        "Probe.",
        json!({"type": "object"}),
        |input| async move {
            if input["fail"] == true {
                return Err(AgentError::new(ErrorKind::Tool, "lost reply"));
            }
            Ok(json!("reached"))
        },
    )
    .effect(ToolEffect::ReadOnly)
    .shared();
    let model = Scripted::new([
        call("p1", "probe", json!({"fail": true})),
        done(),
        call("p2", "probe", json!({})),
        done(),
        call("p3", "probe", json!({})),
        done(),
        call("p4", "probe", json!({})),
        done(),
        call("p5", "probe", json!({})),
        done(),
    ]);
    let extras = Extras {
        mcp: vec![probe],
        ..Extras::default()
    };
    let mut daemon = Daemon::open_with(
        &dir.join("lg.db"),
        &config,
        Arc::clone(&model) as Arc<dyn AgentModel>,
        UID,
        false,
        extras,
    )
    .unwrap();
    daemon.handle_request(UID, request("u-1", "go")).await;
    assert!(model.answered("outcome_unknown"));
    daemon.handle_request(UID, request("u-2", "read")).await;
    let initial = waiting(&mut daemon).await;
    assert!(initial.happened.contains(&Happened::Ran));
    assert!(!initial.text.contains("until you approve"));
    (daemon, model)
}

#[tokio::test(flavor = "multi_thread")]
async fn approving_the_held_call_after_clear_or_not_run_still_leaves_one_approval() {
    for happened in [Happened::Clear, Happened::NotRun] {
        let dir = tempfile::tempdir().unwrap();
        let (mut daemon, model) = Box::pin(held_probe(dir.path())).await;
        let answer = Request::Reconcile { id: 1, happened };
        daemon.handle_request(UID, answer).await;
        let end = daemon.handle_request(UID, Request::Approve { id: 1 }).await;
        assert_eq!(reply_text(&end), "Done.");
        assert!(model.answered("reached"));
        daemon
            .handle_request(UID, request("u-3", "read again"))
            .await;
        let entry = waiting(&mut daemon).await;
        assert_eq!(entry.id, 2);
        assert_eq!(entry.happened, [] as [Happened; 0]);
        assert!(entry.text.contains("until you approve"), "{}", entry.text);
    }
}

/// A denial does not consume the approval after a clear (#839).
#[tokio::test(flavor = "multi_thread")]
async fn clearing_an_outcome_still_needs_one_approval() {
    let dir = tempfile::tempdir().unwrap();
    let (mut daemon, model) = Box::pin(held_probe(dir.path())).await;
    let answer = Request::Reconcile {
        id: 1,
        happened: Happened::Clear,
    };
    let noted = daemon.handle_request(UID, answer).await;
    for id in 1..=2 {
        daemon
            .handle_request(UID, Request::Deny { id, reason: None })
            .await;
        daemon
            .handle_request(UID, request(&format!("retry-{id}"), "retry"))
            .await;
        let entry = waiting(&mut daemon).await;
        assert_eq!(entry.id, id + 1);
        assert!(entry.text.contains("until you approve"), "{}", entry.text);
        assert_eq!(entry.happened, [] as [Happened; 0]);
        assert!(!model.answered("reached"));
    }
    daemon.handle_request(UID, Request::Approve { id: 3 }).await;
    let next = daemon.handle_request(UID, request("last", "read")).await;
    assert_eq!(reply_text(&next), "Done.");
    assert!(model.answered("reached"));
    assert!(matches!(noted, Response::Noted { text } if text.contains("until you approve")));
}

/// A call that failed after it went out holds the next call of its tool.
/// The owner says what happened, then decides that call.
#[tokio::test(flavor = "multi_thread")]
async fn the_owner_answers_an_unknown_outcome() {
    let dir = tempfile::tempdir().unwrap();
    let config = undo_config(ReversibilityMode::Enforce);
    let model = Scripted::new([
        call("p1", "pause", json!({})),
        call("p2", "pause", json!({})),
        done(),
    ]);
    let pause = Pause {
        ends: Ends::Unsure,
        ..Pause::new(false)
    };
    let mut daemon = open_with_pause(dir.path(), &config, &model, pause);
    daemon.handle_request(UID, request("u-1", "go")).await;
    let next = daemon.handle_request(UID, Request::Approve { id: 1 }).await;
    assert_eq!(
        next,
        Response::Waiting {
            approval: 2,
            connect: None
        }
    );
    let stores = Arc::clone(daemon.kit.stores.as_ref().unwrap());
    let reason = stores.open_approvals().unwrap()[0].reason.clone();
    let entry = waiting(&mut daemon).await;
    assert_eq!(
        entry.happened,
        [Happened::Ran, Happened::NotRun],
        "{reason}"
    );
    let answer = |happened| Request::Reconcile { id: 2, happened };
    let noted = daemon.handle_request(UID, answer(Happened::NotRun)).await;
    assert!(
        matches!(&noted, Response::Noted { text } if text.contains("request #2") && text.contains("until you approve"))
    );
    assert_eq!(waiting(&mut daemon).await.happened, []);
    let twice = daemon.handle_request(UID, answer(Happened::Ran)).await;
    assert!(matches!(twice, Response::Error { .. }));
    let end = daemon.handle_request(UID, Request::Approve { id: 2 }).await;
    assert_eq!(reply_text(&end), "Done.");
}

/// A tool that breaks its class is demoted, and the owner trusts it again.
#[tokio::test(flavor = "multi_thread")]
async fn the_owner_clears_a_demotion() {
    let dir = tempfile::tempdir().unwrap();
    let config = undo_config(ReversibilityMode::Enforce);
    let model = Scripted::new([call("p1", "pause", json!({})), done()]);
    let pause = Pause {
        ends: Ends::NoToken,
        ..Pause::new(true)
    };
    let mut daemon = open_with_pause(dir.path(), &config, &model, pause);
    daemon.handle_request(UID, request("u-1", "go")).await;
    daemon.handle_request(UID, Request::Approve { id: 1 }).await;
    let demoted = |answer: Response| {
        let Response::Reversibility { demoted, .. } = answer else {
            panic!("no counters");
        };
        demoted
    };
    let listed = daemon.handle_request(UID, Request::Reversibility).await;
    let tools = demoted(listed);
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].tool, "pause");
    let clear = Request::ReversibilityClear {
        tool: String::from("pause"),
    };
    let cleared = daemon.handle_request(UID, clear).await;
    assert!(matches!(cleared, Response::Noted { .. }));
    // The clear applies at the start of the next op.
    daemon.handle_request(UID, request("u-2", "hi")).await;
    let after = daemon.handle_request(UID, Request::Reversibility).await;
    assert_eq!(demoted(after), []);
}

/// The turns of the chat page, by speaker and text.
async fn page(daemon: &mut Daemon) -> Vec<(Speaker, String)> {
    let (turns, _, _) = thread(daemon).await;
    turns
        .into_iter()
        .map(|turn| (turn.from, turn.text))
        .collect()
}

/// The note of the engine is for the model. The chat page never shows it as
/// words of the owner (issue #657).
#[tokio::test(flavor = "multi_thread")]
async fn the_chat_page_never_shows_the_undo_note() {
    let dir = tempfile::tempdir().unwrap();
    let model = Scripted::new([
        write("n1", "coffee"),
        call("p1", "pause", json!({})),
        done(),
    ]);
    let config = undo_config(ReversibilityMode::Enforce);
    let mut daemon = open_paused(dir.path(), &config, &model, true);
    daemon.handle_request(UID, request("u-1", "note it")).await;
    daemon.handle_request(UID, undo("n1")).await;
    daemon.handle_request(UID, Request::Approve { id: 1 }).await;
    assert!(model.undo_note().contains("n1"), "the model reads it");
    assert_eq!(
        page(&mut daemon).await,
        [
            (Speaker::Person, String::from("note it")),
            (Speaker::Assistant, String::from("Done.")),
        ]
    );
}

/// The news of a tick keeps its label and its badge after an undo (issue
/// #657).
#[cfg(all(feature = "followups", any(feature = "discord", feature = "sandbox")))]
#[tokio::test(flavor = "multi_thread")]
async fn news_after_an_undo_in_a_tick_still_counts() {
    let dir = tempfile::tempdir().unwrap();
    let model = Scripted::new([
        write("n1", "coffee"),
        call("p1", "pause", json!({})),
        done(),
    ]);
    let mut config = undo_config(ReversibilityMode::Enforce);
    config.tools.plans = true;
    config.permissions.tools.insert(String::from("pause"));
    let clock = HandClock::at("2026-11-14T12:00:00Z");
    let hand = clock.clone();
    let mut daemon = open_paused(dir.path(), &config, &model, true).with_clock(move || hand.now());
    let stores = Arc::clone(daemon.kit.stores.as_ref().unwrap());
    let at = |text: &str| text.parse::<Timestamp>().unwrap().as_millisecond();
    let (now, due) = (at("2026-11-14T12:00:00Z"), at("2026-11-14T12:30:00Z"));
    stores.add_wake("w-1", due, "the deploy", now).unwrap();
    daemon.tick().await.unwrap();
    clock.set("2026-11-14T12:30:01Z");
    tick_until(&mut daemon, || !stores.open_approvals().unwrap().is_empty()).await;
    assert_eq!(drinks(&daemon), "coffee");
    let entry = waiting(&mut daemon).await;
    daemon.handle_request(UID, undo(&entry.undo[0].call)).await;
    let deny = Request::Deny {
        id: entry.id,
        reason: None,
    };
    daemon.handle_request(UID, deny).await;
    tick_until(&mut daemon, || model.asked() == 3).await;
    assert!(model.undo_note().contains("n1"));
    assert_eq!(
        page(&mut daemon).await,
        [(Speaker::Unprompted, String::from("Done."))]
    );
    assert_eq!(unread_count(&mut daemon).await, 1);
}

/// Issue #688: the owner takes back a booked wake that is due already. The
/// timer still fires, but no wake is due, so the tick asks no model.
#[cfg(all(feature = "followups", any(feature = "discord", feature = "sandbox")))]
#[tokio::test(flavor = "multi_thread")]
async fn an_undone_wake_that_was_due_asks_no_model() {
    // The last runs are the control: a wake that nobody took back runs. A
    // restart before the tick changes neither answer.
    for (undone, restart, calls) in [
        (true, false, 0),
        (true, true, 0),
        (false, false, 1),
        (false, true, 1),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let book = json!({"action": "book", "in_minutes": 10, "about": "the deploy"});
        let model = Scripted::new([
            call("w1", "wake", book),
            call("p1", "pause", json!({})),
            done(),
        ]);
        let mut config = undo_config(ReversibilityMode::Enforce);
        config.tools.plans = true;
        // No nightly pass: on the wall clock, one can fall in this test.
        config.memory.enabled = false;
        // The tool reads the wall clock, so the daemon clock starts there.
        let start = Timestamp::now();
        let later = |minutes| crate::stamp::rfc3339(start + SignedDuration::from_mins(minutes));
        let clock = HandClock::at(&later(0));
        let open = || {
            let hand = clock.clone();
            open_paused(dir.path(), &config, &model, true).with_clock(move || hand.now())
        };
        let mut daemon = open();
        let mut stores = Arc::clone(daemon.kit.stores.as_ref().unwrap());
        daemon.handle_request(UID, request("u-1", "look")).await;
        daemon.tick().await.unwrap();
        clock.set(&later(11));
        daemon.tick().await.unwrap();
        assert_eq!(stores.pending_wakes().unwrap().len(), 1, "it waits, due");

        if undone {
            let entry = waiting(&mut daemon).await;
            let asked = daemon.handle_request(UID, undo(&entry.undo[0].call)).await;
            assert!(matches!(asked, Response::Noted { .. }));
        }
        daemon.handle_request(UID, Request::Approve { id: 1 }).await;
        let before = model.asked();
        if restart {
            drop((daemon, stores));
            daemon = open();
            stores = Arc::clone(daemon.kit.stores.as_ref().unwrap());
        }
        // The engine takes the arm when the op ends, so the timer counts its
        // ten minutes from there.
        for minutes in 11..25 {
            clock.set(&later(minutes));
            daemon.tick().await.unwrap();
        }
        assert_eq!(
            model.asked() - before,
            calls,
            "undone: {undone}, restart: {restart}"
        );
        assert_eq!(stores.pending_wakes().unwrap(), []);
        let state = sqlite::state(&daemon.rt, daemon.assistant()).await;
        let state = state.unwrap().unwrap();
        assert_eq!(state.next_heartbeat_ms, None, "the timer stops");
        #[cfg(feature = "self-debug")]
        {
            let ticks = stores.recent_ticks(5).unwrap();
            let rows: Vec<_> = ticks
                .iter()
                .map(|tick| (tick.kind.as_str(), tick.outcome.starts_with("skipped")))
                .collect();
            // A new daemon finds no wake to plan, so it stops the timer and
            // no tick comes.
            if undone && restart {
                assert_eq!(rows, []);
            } else {
                assert_eq!(rows, [("follow-up", undone)], "{ticks:?}");
            }
            if let Some(tick) = ticks.first().filter(|_| undone) {
                let why = "skipped by the precheck: no booked wake is due; no model call";
                assert_eq!(tick.outcome, why);
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_first_workspace_lost_during_approval_needs_only_one_restart() {
    let dir = tempfile::tempdir().unwrap();
    let config = undo_config(ReversibilityMode::Enforce);
    let model = Scripted::new([
        file("f1", "lost.md", "tea"),
        call("p1", "pause", json!({})),
        done(),
    ]);
    let mut daemon = open_paused(dir.path(), &config, &model, false);
    let paused = daemon.handle_request(UID, request("u-1", "save")).await;
    assert!(matches!(paused, Response::Waiting { approval: 1, .. }));
    drop(daemon);
    std::fs::remove_dir_all(crate::tools::workspace_for(&dir.path().join("lg.db"))).unwrap();

    let mut daemon = open_paused(dir.path(), &config, &model, false);
    daemon.know_marks().await.unwrap();
    daemon
        .handle_request(
            UID,
            Request::Deny {
                id: 1,
                reason: None,
            },
        )
        .await;
    *model.replies.lock().unwrap() = [file("f2", "new.md", "coffee"), done()].into();
    let saved = daemon
        .handle_request(UID, request("u-2", "save again"))
        .await;
    assert_eq!(reply_text(&saved), "Done.");
    assert_eq!(files(&mut daemon).await, held([("new.md", "coffee")]));
}
