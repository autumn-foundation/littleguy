use autumn_harvest_agent::{RunId, ToolContext};
use littleguy_stores::task_skills::{FROM_GATE, FROM_TOOL};

use super::*;
use crate::skill_vet::tests::Scripted;

fn context(call: &str) -> ToolContext {
    ToolContext::new(RunId::new("run-1"), call.to_owned())
}

/// A writer over a fresh skills folder with one kept skill.
fn writer(model: &Arc<Scripted>) -> (tempfile::TempDir, Arc<SqliteStores>, Writer) {
    let dir = tempfile::tempdir().unwrap();
    crate::skills::write(
        dir.path(),
        "triage-inbox",
        "Sort the inbox.",
        "\"x\"",
        "mark",
    )
    .unwrap();
    let skills = SkillsDir::default();
    skills.set(Some(dir.path().to_path_buf()));
    let stores = Arc::new(SqliteStores::open_in_memory().unwrap());
    let writer = Writer::new(
        Arc::clone(model) as Arc<dyn AgentModel>,
        Arc::clone(&stores),
        skills,
        true,
    );
    writer.set_tools(vec![(
        String::from("web_fetch"),
        String::from("Read a page."),
    )]);
    (dir, stores, writer)
}

#[test]
fn the_request_holds_the_metaskill_the_task_the_tools_and_the_kept_names() {
    let request = request(
        "## Read the task\n\nRead it.",
        "  Sort my inbox.  ",
        &[(String::from("gmail"), String::from("Read mail."))],
        &[String::from("triage-inbox")],
    );
    assert!(request.contains("# Metaskill\n\n## Read the task"));
    assert!(request.contains("# Task\n\nSort my inbox.\n"));
    assert!(request.contains("- gmail: Read mail."));
    assert!(request.contains("# Kept skills\n\ntriage-inbox"));
    let titled = super::request(crate::metaskill::STARTING, "t", &[], &[]);
    assert!(titled.starts_with("# Metaskill\n\n## Read the task\n"));
    assert_eq!(titled.matches("# Metaskill").count(), 1, "one title only");
    let empty = super::request("m", "t", &[], &[]);
    assert!(empty.contains("(none listed)") && empty.contains("(none)"));
}

#[test]
fn a_summary_is_the_first_sentence_cut_short() {
    assert_eq!(summary("Read a page. Then more."), "Read a page.");
    assert_eq!(summary(&"a".repeat(400)).chars().count(), MAX_TOOL_CHARS);
    let long = summary(&"abcdefghi ".repeat(40));
    assert!(long.ends_with(" abcdefghi…"), "{long}");
}

#[tokio::test]
async fn the_writer_keeps_a_row_and_a_retry_calls_no_model() {
    let model = Arc::new(Scripted::new(|_| {
        Some(String::from("1. Fetch.\n2. Check."))
    }));
    let (dir, stores, writer) = writer(&model);
    let text = writer
        .write("k1", FROM_GATE, "Sort my inbox.", 5)
        .await
        .unwrap();
    assert_eq!(text, "1. Fetch.\n2. Check.");
    let again = writer
        .write("k1", FROM_GATE, "Sort my inbox.", 6)
        .await
        .unwrap();
    assert_eq!(again, text);
    assert_eq!(model.seen.lock().unwrap().len(), 1);
    let seen = model.seen.lock().unwrap()[0].clone();
    assert!(
        seen.contains("## Read the task"),
        "the metaskill is in the request"
    );
    assert!(seen.contains("triage-inbox") && seen.contains("web_fetch"));
    let rows = stores.task_skills(5).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].source, FROM_GATE);
    assert_eq!(rows[0].model, "vetter-1");
    assert_eq!(rows[0].cost_usd_micros, Some(12));
    assert_eq!(rows[0].outcome, None);
    let shipped = crate::metaskill::load(dir.path()).unwrap();
    assert_eq!(rows[0].metaskill, shipped.digest);
}

#[tokio::test]
async fn a_failed_or_blank_answer_keeps_no_row() {
    let down = Arc::new(Scripted::new(|_| None));
    let (_dir, stores, writer) = writer(&down);
    assert!(writer.write("k", FROM_GATE, "t", 1).await.is_err());
    let blank = Arc::new(Scripted::new(|_| Some(String::from("  "))));
    let (_dir2, stores2, writer2) = super::tests::writer(&blank);
    assert!(writer2.write("k", FROM_GATE, "t", 1).await.is_err());
    assert_eq!(stores.task_skills(5).unwrap().len(), 0);
    assert_eq!(stores2.task_skills(5).unwrap().len(), 0);
}

#[tokio::test]
async fn the_tool_answers_with_the_skill_and_is_internal() {
    let model = Arc::new(Scripted::new(|_| Some(String::from("1. Do it."))));
    let (_dir, stores, writer) = writer(&model);
    let tool = tool(&writer);
    assert_eq!(tool.name(), TOOL);
    assert_eq!(tool.effect(), ToolEffect::Internal);
    let answer = tool
        .execute(json!({"task": "Sort my inbox."}), &context("c1"))
        .await
        .unwrap();
    assert_eq!(answer["task_skill"], "1. Do it.");
    assert_eq!(stores.task_skills(5).unwrap()[0].source, FROM_TOOL);
    let refused = tool
        .execute(json!({"task": " "}), &context("c2"))
        .await
        .unwrap_err();
    assert!(refused.message().contains("`task`"), "{refused}");
    assert_eq!(refused.kind(), autumn_harvest_agent::ErrorKind::Refused);
}

#[test]
fn the_listing_leaves_the_writer_out() {
    let model = Arc::new(Scripted::new(|_| None));
    let (_dir, _stores, writer) = writer(&model);
    let tools = vec![tool(&writer)];
    assert_eq!(listed(&tools), Vec::<(String, String)>::new());
}

fn text(role: ChatRole, text: &str) -> ChatMessage {
    ChatMessage::text(role, text)
}

fn write_call(id: &str) -> ChatMessage {
    ChatMessage {
        role: ChatRole::Assistant,
        content: vec![ContentPart::ToolCall {
            id: id.to_owned(),
            name: TOOL.to_owned(),
            arguments: json!({"task": "t"}),
        }],
    }
}

fn result(id: &str, content: &str) -> ChatMessage {
    ChatMessage {
        role: ChatRole::Tool,
        content: vec![ContentPart::ToolResult {
            tool_call_id: id.to_owned(),
            content: content.to_owned(),
        }],
    }
}

#[test]
fn a_finished_message_drops_its_task_skill_and_the_op_keeps_its_own() {
    let block = littleguy_core::task_skill::block("1. Sort.").unwrap();
    let first = format!("[littleguy clock] Mon\n{block}\nsort my inbox");
    let second = format!("[littleguy clock] Tue\n{block}\nfile the report");
    // Inside the first op, its block and its tool result stay.
    let op = vec![
        text(ChatRole::System, "sys"),
        text(ChatRole::User, &first),
        write_call("w1"),
        result("w1", "{\"task_skill\":\"1. Sort.\"}"),
    ];
    assert_eq!(dropped(&op), None);
    // After its answer, the next op sends neither.
    let mut later = op;
    later.push(text(ChatRole::Assistant, "sorted"));
    later.push(text(ChatRole::User, &second));
    let sent = dropped(&later).unwrap();
    assert_eq!(
        sent[1],
        text(ChatRole::User, "[littleguy clock] Mon\nsort my inbox")
    );
    assert_eq!(sent[3], result("w1", DROPPED_RESULT));
    // The skill of the op that runs now stays.
    assert_eq!(sent[5], later[5]);
    assert_eq!(sent.len(), later.len());
    // A second pass changes nothing more.
    assert_eq!(dropped(&sent), None);
}

#[test]
fn a_call_through_the_catalog_drops_its_result_too() {
    let call = ChatMessage {
        role: ChatRole::Assistant,
        content: vec![ContentPart::ToolCall {
            id: String::from("c1"),
            name: String::from(CATALOG_CALL),
            arguments: json!({"name": TOOL, "arguments": {"task": "t"}}),
        }],
    };
    let messages = vec![
        text(ChatRole::User, "sort"),
        call,
        result("c1", "{\"task_skill\":\"1. Sort.\"}"),
        text(ChatRole::Assistant, "sorted"),
        text(ChatRole::User, "next"),
    ];
    let sent = dropped(&messages).unwrap();
    assert_eq!(sent[2], result("c1", DROPPED_RESULT));
}

#[test]
fn a_reused_call_id_drops_only_the_task_skill() {
    let other = ChatMessage {
        role: ChatRole::Assistant,
        content: vec![ContentPart::ToolCall {
            id: String::from("call_0"),
            name: String::from("now"),
            arguments: json!({}),
        }],
    };
    let messages = vec![
        text(ChatRole::User, "sort"),
        write_call("call_0"),
        result("call_0", "{\"task_skill\":\"1. Sort.\"}"),
        other,
        result("call_0", "07:11"),
        text(ChatRole::Assistant, "sorted"),
        text(ChatRole::User, "next"),
    ];
    let sent = dropped(&messages).unwrap();
    assert_eq!(sent[2], result("call_0", DROPPED_RESULT));
    assert_eq!(sent[4], result("call_0", "07:11"), "the clock result stays");
}

#[test]
fn a_reused_call_id_through_the_catalog_drops_only_the_task_skill() {
    let through = |tool: &str| ChatMessage {
        role: ChatRole::Assistant,
        content: vec![ContentPart::ToolCall {
            id: String::from("call_0"),
            name: String::from(CATALOG_CALL),
            arguments: json!({"name": tool, "arguments": {}}),
        }],
    };
    let messages = vec![
        text(ChatRole::User, "sort"),
        through("web_fetch"),
        result("call_0", "a page"),
        through(TOOL),
        result("call_0", "{\"task_skill\":\"1. Sort.\"}"),
        text(ChatRole::Assistant, "sorted"),
        text(ChatRole::User, "next"),
    ];
    let sent = dropped(&messages).unwrap();
    assert_eq!(sent[2], result("call_0", "a page"), "the page stays");
    assert_eq!(sent[4], result("call_0", DROPPED_RESULT));
}

#[test]
fn a_history_with_no_task_skill_is_sent_as_it_is() {
    let messages = vec![
        text(ChatRole::User, "hi"),
        text(ChatRole::Assistant, "hello"),
        text(ChatRole::User, "again"),
    ];
    assert_eq!(dropped(&messages), None);
}

#[tokio::test]
async fn the_wrapper_sends_the_dropped_history() {
    let inner = Arc::new(Scripted::new(|user| Some(user.to_owned())));
    let model = wrap(Arc::clone(&inner) as Arc<dyn AgentModel>);
    let block = littleguy_core::task_skill::block("1. Sort.").unwrap();
    let request = ChatRequest {
        messages: vec![
            text(ChatRole::User, &format!("{block}\nsort")),
            text(ChatRole::Assistant, "done"),
            text(ChatRole::User, "next"),
        ],
        tools: Vec::new(),
        max_tokens: None,
        temperature: None,
        draw: None,
    };
    model.chat(&request).await.unwrap();
    assert_eq!(model.model_id(), Some("vetter-1"));
    assert_eq!(inner.seen.lock().unwrap().as_slice(), ["next"]);
}

/// The op that settles its task skills finds the rows of its tool calls by
/// its run. A call key of the engine is a hash, so the key of a row puts
/// the run first (issue #474). A tick of another run keeps its rows.
#[test]
fn an_op_settles_the_task_skill_that_its_tool_call_wrote() {
    let stores = littleguy_stores::SqliteStores::open_in_memory().unwrap();
    let call = |run: &str| ToolContext::new(RunId::new(run), "c1");
    let (ours, tick) = (row_key(&call("inc:s4")), row_key(&call("inc:s40")));
    for key in [ours.as_str(), tick.as_str()] {
        stores
            .add_task_skill(&littleguy_stores::task_skills::NewTaskSkill {
                key,
                source: FROM_TOOL,
                task_digest: "t1",
                metaskill: "m1",
                text: key,
                model: "vendor/model",
                usage: None,
                at_ms: 1,
            })
            .unwrap();
    }
    let op = littleguy_stores::task_skills::OpKeys {
        gate: "gate:m1",
        run: Some("inc:s4"),
    };
    assert_eq!(stores.settle_task_skills(0, &op, "answered").unwrap(), 1);
    let settled: Vec<(String, Option<String>)> = stores
        .task_skills(10)
        .unwrap()
        .into_iter()
        .map(|row| (row.text, row.outcome))
        .collect();
    assert_eq!(
        settled,
        [(tick, None), (ours, Some(String::from("answered")))]
    );
}
