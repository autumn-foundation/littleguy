use std::path::Path;
use std::sync::Mutex;

use autumn_harvest_agent::{
    AgentError, AgentModel, ChatRequest, ChatResponse, ContentPart, StopReason, TokenUsage,
};
use littleguy_core::session_case::Kind;
use littleguy_core::skill_gate::Check;
use littleguy_core::{Config, OwnerName, RefineConfig};
use littleguy_stores::session_cases::{CaseOf, NewSessionCase};

use super::*;

const UID: u32 = 1000;

/// A model that gives each reply once. A reply that starts with `call:`
/// calls that tool.
#[derive(Debug, Default)]
struct Script(Mutex<Vec<String>>);

impl AgentModel for Script {
    fn chat<'a>(&'a self, _: &'a ChatRequest) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        let reply = self.0.lock().unwrap().remove(0);
        Box::pin(async move {
            let called = reply.strip_prefix("call:").map(str::to_owned);
            let stop_reason = if called.is_some() {
                StopReason::ToolUse
            } else {
                StopReason::EndTurn
            };
            let part = called.map_or(ContentPart::Text(reply), |name| ContentPart::ToolCall {
                id: String::from("c1"),
                name,
                arguments: serde_json::json!({}),
            });
            Ok(ChatResponse {
                content: vec![part],
                stop_reason,
                usage: TokenUsage::new(1, 1),
            })
        })
    }
}

fn id_of(id: &str) -> MessageId {
    MessageId::new(id).unwrap()
}

fn open(dir: &Path, refine: bool, replies: &[&str]) -> Daemon {
    let mut config = Config::for_owner(OwnerName::new("mark").unwrap());
    config.refine = refine.then(RefineConfig::default);
    let replies = replies.iter().map(|&reply| reply.to_owned()).collect();
    let model: Arc<dyn AgentModel> = Arc::new(Script(Mutex::new(replies)));
    Daemon::open(&dir.join("lg.db"), &config, model, UID, false).unwrap()
}

async fn say(daemon: &mut Daemon, id: &str, text: &str) {
    let chat = Request::Chat {
        message_id: id.to_owned(),
        text: text.to_owned(),
    };
    let answer = daemon.handle_request(UID, chat).await;
    assert!(
        matches!(answer, Response::Reply { .. }),
        "{id} got no reply"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_past_work_is_what_the_owner_said_and_got() {
    let dir = tempfile::tempdir().unwrap();
    let read = "list_plans";
    let mut daemon = open(
        dir.path(),
        true,
        &[
            "Many exciting things.",
            "What changed: tests.",
            "call:list_plans",
            "You have no plans.",
            "call:no_such_tool",
            "I tried.",
            "hello, boss",
            "ok",
        ],
    );
    assert!(daemon.kit.read_tools.contains(read), "{read} only reads");
    say(&mut daemon, "cli-1", "Write the release note.").await;
    say(&mut daemon, "zerg-2", "Too long. Start with what changed.").await;
    say(&mut daemon, "cli-3", "What are my plans?").await;
    say(&mut daemon, "cli-4", "Now do it.").await;
    let colleague = Request::ChatFrom {
        message_id: String::from("zerg-5"),
        from: String::from("agent:mark.boss"),
        text: String::from("hi"),
    };
    daemon.handle_request(UID, colleague).await;
    say(&mut daemon, "cli-6", "bye").await;

    let source = daemon.past_work();
    let work = source.get().unwrap();
    let said = work.said().unwrap();
    let ids: Vec<&str> = said.iter().map(|said| said.id.as_str()).collect();
    assert_eq!(ids, ["cli-1", "zerg-2", "cli-3", "cli-4", "cli-6"]);
    assert_eq!(said[0].text, "Write the release note.");

    let first = work.exchange(&id_of("cli-1")).unwrap().unwrap();
    assert_eq!(first.earlier, Vec::<String>::new());
    assert_eq!(first.message, "Write the release note.");
    assert_eq!(first.reply, "Many exciting things.");
    assert_eq!(first.next_id.as_str(), "zerg-2");
    assert_eq!(first.next, "Too long. Start with what changed.");

    // An op that only read gives its last text, with what came before it.
    let third = work.exchange(&id_of("cli-3")).unwrap().unwrap();
    assert_eq!(third.reply, "You have no plans.");
    assert_eq!(
        third.earlier,
        [
            "Write the release note.",
            "Many exciting things.",
            "Too long. Start with what changed.",
            "What changed: tests."
        ]
    );
    // Another call, a message of a colleague and the last message give no
    // case.
    for id in ["cli-4", "zerg-5", "cli-6", "slack:1"] {
        assert_eq!(work.exchange(&id_of(id)).unwrap(), None, "{id}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_before_one_of_a_colleague_gives_no_case() {
    let dir = tempfile::tempdir().unwrap();
    let mut daemon = open(dir.path(), true, &["one", "two"]);
    say(&mut daemon, "cli-1", "Write it.").await;
    let colleague = Request::ChatFrom {
        message_id: String::from("zerg-2"),
        from: String::from("agent:mark.boss"),
        text: String::from("too long"),
    };
    daemon.handle_request(UID, colleague).await;
    let source = daemon.past_work();
    assert_eq!(
        source.get().unwrap().exchange(&id_of("cli-1")).unwrap(),
        None
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn with_no_refine_section_there_is_no_past_work() {
    let dir = tempfile::tempdir().unwrap();
    let daemon = open(dir.path(), false, &[]);
    assert!(daemon.past_work().get().is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_catalog_call_reads_when_the_tool_that_it_names_does() {
    let dir = tempfile::tempdir().unwrap();
    let daemon = open(dir.path(), true, &[]);
    let work = PastWork {
        runtime: Arc::clone(&daemon.owner_reads),
        assistant: daemon.assistant().clone(),
        refine: daemon.refine.clone().unwrap(),
        secrets: Vec::new(),
        reads: BTreeSet::from([String::from("list_plans")]),
    };
    let reads = |tool: &str, arguments: &str| {
        work.only_reads(&PastCall {
            tool: tool.to_owned(),
            arguments: arguments.to_owned(),
            result: None,
        })
    };
    assert!(reads("list_plans", "{}"));
    assert!(reads("load_skill", "{}") && reads(DISCOVER_SKILLS, "{}"));
    assert!(!reads("memory", "{}"));
    assert!(reads(EXECUTE_TOOL, r#"{"name": "list_plans"}"#));
    assert!(!reads(EXECUTE_TOOL, r#"{"name": "add_goal"}"#));
    assert!(!reads(EXECUTE_TOOL, "{}"));
}

/// The window drops the start of a long op. Its first calls are then
/// gone, and one of them can have written.
#[tokio::test(flavor = "multi_thread")]
async fn an_op_that_lost_its_start_gives_no_answer() {
    let dir = tempfile::tempdir().unwrap();
    let mut daemon = open(dir.path(), true, &["Here it is.", "ok"]);
    say(&mut daemon, "cli-1", "Write it.").await;
    say(&mut daemon, "cli-2", "Thanks.").await;
    let work = PastWork {
        runtime: Arc::clone(&daemon.owner_reads),
        assistant: daemon.assistant().clone(),
        refine: daemon.refine.clone().unwrap(),
        secrets: Vec::new(),
        reads: BTreeSet::new(),
    };
    let agent = history::agent(&work.assistant);
    let found = conversations::exchange(work.runtime.as_ref(), agent, "cli-1").unwrap();
    let mut op = found.unwrap().op;
    assert_eq!(work.answer(&op).unwrap().as_deref(), Some("Here it is."));
    let mut state: AgentState = serde_json::from_str(op.after.as_deref().unwrap()).unwrap();
    state
        .transcript
        .retain(|message| message.role != ChatRole::User);
    assert_eq!(state.last_answer.as_deref(), Some("Here it is."));
    op.after = Some(serde_json::to_string(&state).unwrap());
    assert_eq!(work.answer(&op).unwrap(), None);
}

fn case(message: &str, check: &str) -> NewSessionCase {
    NewSessionCase {
        message: id_of(message),
        next: id_of("cli-9"),
        kind: Kind::Correction,
        task: String::from("Write the note."),
        checks: vec![Check::Contains(check.to_owned())],
        quote: Some(String::from("start with what changed")),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_owner_lists_changes_and_drops_the_cases() {
    let dir = tempfile::tempdir().unwrap();
    let mut daemon = open(dir.path(), true, &[]);
    let stores = daemon.kit.stores().unwrap();
    for (skill, message) in [("note", "cli-1"), ("brief", "cli-2")] {
        stores
            .join_session_case(CaseOf::Skill(skill), &case(message, "what changed"), 5)
            .unwrap();
    }
    let cases = |answer: Response| match answer {
        Response::SessionCases { cases } => cases,
        // Print no whole answer: a response type can carry OAuth data.
        _ => panic!("the answer is not the session cases"),
    };
    let list = |name: Option<&str>| Request::SessionCases {
        name: name.map(str::to_owned),
    };
    let all = cases(daemon.handle_request(UID, list(None)).await);
    let skills: Vec<&str> = all.iter().map(|case| case.skill.as_str()).collect();
    assert_eq!(skills, ["brief", "note"]);
    let note = cases(daemon.handle_request(UID, list(Some("note"))).await);
    assert_eq!(note.len(), 1);
    assert_eq!(note[0].kind, "correction");
    assert_eq!(note[0].quote.as_deref(), Some("start with what changed"));

    let edit = |id, checks| Request::EditSessionCase {
        id,
        task: String::from(" Write a short note. "),
        checks,
    };
    let id = note[0].id;
    let good = vec![Check::Absent(String::from("exciting"))];
    let after = cases(daemon.handle_request(UID, edit(id, good.clone())).await);
    assert_eq!(after[1].task, "Write a short note.");
    assert_eq!(after[1].checks, good);
    assert_eq!(after[1].side, note[0].side);
    for (why, request) in [
        ("a case with no check", edit(id, Vec::new())),
        ("an unknown case", edit(SessionCaseId::new(999), good)),
        (
            "an unknown drop",
            Request::DropSessionCase {
                id: SessionCaseId::new(999),
            },
        ),
    ] {
        let answer = daemon.handle_request(UID, request).await;
        assert!(matches!(answer, Response::Error { .. }), "{why}");
    }
    let left = cases(
        daemon
            .handle_request(UID, Request::DropSessionCase { id })
            .await,
    );
    assert_eq!(left.len(), 1);
    let other = daemon.handle_request(UID + 1, list(None)).await;
    assert!(matches!(other, Response::Error { message } if message.contains("only the owner")));
}
