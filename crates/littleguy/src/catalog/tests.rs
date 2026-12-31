use std::sync::Mutex;

use autumn_harvest_agent::flow::labels;
use autumn_harvest_agent::{
    AgentError, BoxFuture, ChatMessage, ChatResponse, ChatRole, FnTool, RunId, StopReason,
    TokenUsage, ToolContext,
};
use littleguy_core::catalog::{
    DEFAULT_LIMIT, DESCRIBE_TOOL, DISCOVER_TOOLS, EXECUTE_TOOL, IN_TOOL_LIST, MAX_LIMIT,
    META_TOOLS, Wrapping, marked, noted,
};
use serde_json::{Value, json};

use super::*;

fn tool(name: &str, description: &str, effect: ToolEffect) -> Arc<dyn Tool> {
    Arc::new(
        FnTool::new(
            name,
            description,
            json!({"type": "object", "properties": {"to": {"type": "string"}}}),
            |_| async { Ok(json!("done")) },
        )
        .effect(effect),
    )
}

fn labelled(name: &str, label: &str) -> Arc<dyn Tool> {
    Arc::new(
        FnTool::new(name, "Reads mail.", json!({}), |_| async {
            Ok(json!("done"))
        })
        .effect(ToolEffect::ReadOnly)
        .label(label),
    )
}

/// A core tool, two catalog tools and a labelled catalog tool.
fn sample() -> Vec<Arc<dyn Tool>> {
    vec![
        tool("read_file", "Reads a file.", ToolEffect::ReadOnly),
        tool(
            "mail_send",
            "Sends a mail to a person. It acts outside.",
            ToolEffect::External,
        ),
        tool(
            "run_log",
            "Lists recent runs and failed attempts.",
            ToolEffect::ReadOnly,
        ),
        labelled("mail_search", labels::UNTRUSTED_INPUT),
    ]
}

fn catalog() -> Arc<Catalog> {
    Arc::new(Catalog::new(&sample(), &[]))
}

fn ctx() -> ToolContext {
    ToolContext::new(RunId::new("r"), String::from("c"))
}

fn meta(catalog: &Arc<Catalog>, name: &str) -> Arc<dyn Tool> {
    tools(catalog)
        .into_iter()
        .find(|tool| tool.name() == name)
        .unwrap()
}

/// The request of the engine: every tool, the meta tools included.
fn request(messages: Vec<ChatMessage>) -> ChatRequest {
    let catalog = catalog();
    let definitions = sample()
        .iter()
        .chain(&tools(&catalog))
        .map(|tool| tool.definition())
        .collect();
    ChatRequest {
        messages,
        tools: definitions,
        max_tokens: None,
        temperature: None,
        draw: None,
    }
}

fn call(id: &str, name: &str, arguments: Value) -> ContentPart {
    ContentPart::ToolCall {
        id: id.into(),
        name: name.into(),
        arguments,
    }
}

fn assistant(parts: Vec<ContentPart>) -> ChatMessage {
    ChatMessage {
        role: ChatRole::Assistant,
        content: parts,
    }
}

fn names(request: &ChatRequest) -> Vec<&str> {
    request
        .tools
        .iter()
        .map(|tool| tool.name.as_str())
        .collect()
}

// The catalog.

#[test]
fn the_catalog_holds_each_tool_but_the_core_and_the_kept() {
    let all = Catalog::new(&sample(), &[]);
    assert_eq!(all.names(), ["mail_send", "run_log", "mail_search"]);
    assert!(all.contains("run_log"));
    assert!(!all.contains("read_file"));
    let kept = Catalog::new(&sample(), &[String::from("run_log")]);
    assert_eq!(kept.names(), ["mail_send", "mail_search"]);
    assert!(Catalog::new(&[], &[]).is_empty());
}

#[test]
fn the_catalog_keeps_the_first_tool_of_a_name() {
    let twice = vec![
        tool("run_log", "The first.", ToolEffect::ReadOnly),
        tool("run_log", "The second.", ToolEffect::External),
    ];
    let catalog = Catalog::new(&twice, &[]);
    assert_eq!(catalog.names(), ["run_log"]);
    assert_eq!(catalog.get("run_log").unwrap().effect, ToolEffect::ReadOnly);
}

#[test]
fn a_kept_name_with_no_tool_is_found() {
    let keep = [String::from("run_log"), String::from("run_lgo")];
    assert_eq!(unmatched(&sample(), &keep), ["run_lgo"]);
    assert_eq!(unmatched(&sample(), &[]), Vec::<&str>::new());
}

#[test]
fn the_catalog_never_holds_a_meta_tool() {
    let catalog = catalog();
    let with_meta: Vec<Arc<dyn Tool>> = sample().into_iter().chain(tools(&catalog)).collect();
    let again = Catalog::new(&with_meta, &[]);
    for name in META_TOOLS {
        assert!(!again.contains(name), "{name}");
    }
}

#[test]
fn an_entry_keeps_the_effect_and_the_labels() {
    let catalog = catalog();
    let entry = catalog.get("mail_search").unwrap();
    assert_eq!(entry.effect, ToolEffect::ReadOnly);
    assert_eq!(entry.labels, [labels::UNTRUSTED_INPUT]);
    assert_eq!(
        catalog.get("mail_send").unwrap().effect,
        ToolEffect::External
    );
    assert!(catalog.get("read_file").is_none());
}

/// The names that `catalog` finds for `query`, best first.
async fn found(catalog: &Catalog, query: &str) -> Vec<String> {
    catalog
        .search(query)
        .await
        .iter()
        .map(|entry| entry.definition.name.clone())
        .collect()
}

#[tokio::test]
async fn a_query_ranks_a_name_match_first() {
    let catalog = catalog();
    assert_eq!(found(&catalog, "mail").await, ["mail_send", "mail_search"]);
    assert_eq!(found(&catalog, "failed RUNS").await, ["run_log"]);
    assert_eq!(found(&catalog, "calendar").await, Vec::<String>::new());
    assert_eq!(found(&catalog, "").await.len(), 3);
    assert_eq!(found(&catalog, "  ").await.len(), 3);
}

#[tokio::test]
async fn a_short_word_matches_only_a_name() {
    let catalog = catalog();
    // "a" and "to" are in each description, so they would match all.
    assert_eq!(
        found(&catalog, "send a mail to").await,
        ["mail_send", "mail_search"]
    );
    assert_eq!(found(&catalog, "to").await, Vec::<String>::new());
}

/// A meaning search that answers `names`, or fails with `None`, and
/// counts its calls.
#[derive(Debug)]
struct Fake {
    names: Option<Vec<&'static str>>,
    calls: std::sync::atomic::AtomicUsize,
}

impl Fake {
    fn new(names: Option<Vec<&'static str>>) -> Arc<Self> {
        Arc::new(Self {
            names,
            calls: std::sync::atomic::AtomicUsize::new(0),
        })
    }

    fn calls(&self) -> usize {
        self.calls.load(std::sync::atomic::Ordering::SeqCst)
    }
}

impl crate::discover::Meaning for Fake {
    fn closest<'a>(&'a self, _query: &'a str, limit: usize) -> BoxFuture<'a, Option<Vec<String>>> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let names = self.names.as_ref().map(|names| {
            names
                .iter()
                .take(limit)
                .map(|name| (*name).to_owned())
                .collect()
        });
        Box::pin(std::future::ready(names))
    }
}

#[tokio::test]
async fn the_meaning_finds_a_tool_that_no_word_matches() {
    let catalog = catalog();
    // "history" is in no name and no description.
    assert_eq!(
        found(&catalog, "history of jobs").await,
        Vec::<String>::new()
    );
    let fake = Fake::new(Some(vec!["run_log", "read_file", "gone_tool"]));
    catalog.search_by(ByMeaning::new(fake.clone()));
    // `read_file` is core, and `gone_tool` is not in the catalog: neither
    // comes back.
    assert_eq!(found(&catalog, "history of jobs").await, ["run_log"]);
    let discover = meta(&catalog, DISCOVER_TOOLS);
    let out = discover
        .execute(json!({"query": "history of jobs"}), &ctx())
        .await
        .unwrap();
    assert_eq!(out["tools"][0]["name"], "run_log");
    assert_eq!(out["matches"], 1);
    assert_eq!(fake.calls(), 1, "the second call reads the cache");
}

#[tokio::test]
async fn a_name_match_stays_first_and_no_query_asks_no_meaning() {
    let catalog = catalog();
    let fake = Fake::new(Some(vec!["run_log", "mail_search"]));
    catalog.search_by(ByMeaning::new(fake.clone()));
    assert_eq!(
        found(&catalog, "send").await,
        ["mail_send", "run_log", "mail_search"]
    );
    assert_eq!(found(&catalog, "").await.len(), 3);
    assert_eq!(fake.calls(), 1, "a list of all asks no meaning");
}

#[tokio::test]
async fn a_failed_meaning_search_ranks_by_the_words() {
    let catalog = catalog();
    let fake = Fake::new(None);
    catalog.search_by(ByMeaning::new(fake.clone()));
    assert_eq!(found(&catalog, "mail").await, ["mail_send", "mail_search"]);
    assert_eq!(found(&catalog, "mail").await, ["mail_send", "mail_search"]);
    assert_eq!(
        fake.calls(),
        2,
        "a failure is not kept, so the next call tries again"
    );
}

#[tokio::test]
async fn the_first_meaning_search_stays() {
    let catalog = catalog();
    catalog.search_by(ByMeaning::new(Fake::new(Some(vec!["run_log"]))));
    catalog.search_by(ByMeaning::new(Fake::new(Some(vec!["mail_send"]))));
    assert_eq!(found(&catalog, "jobs").await, ["run_log"]);
}

#[test]
fn the_records_hold_each_catalog_tool_and_its_description() {
    let records = catalog().records();
    let names: Vec<&str> = records.keys().map(String::as_str).collect();
    assert_eq!(names, ["mail_search", "mail_send", "run_log"]);
    assert_eq!(
        records["mail_send"],
        "Sends a mail to a person. It acts outside."
    );
}

#[test]
fn a_summary_is_the_first_sentence_and_short() {
    assert_eq!(summary("Sends a mail. It acts outside."), "Sends a mail.");
    assert_eq!(summary("One line\nsecond line"), "One line");
    assert_eq!(summary("No stop"), "No stop");
    let long = "x".repeat(400);
    assert_eq!(summary(&long).chars().count(), MAX_SUMMARY_CHARS);
}

/// Issue #274: the cut never falls inside a word.
#[test]
fn a_long_summary_ends_at_a_whole_word() {
    let cut = summary(&"abcdefghi ".repeat(40));
    assert!(cut.chars().count() <= MAX_SUMMARY_CHARS, "{cut}");
    assert!(cut.ends_with(" abcdefghi…"), "{cut}");
}

// The meta tools.

#[test]
fn the_meta_tools_only_read_and_carry_no_label() {
    let catalog = catalog();
    let meta = tools(&catalog);
    let names: Vec<&str> = meta.iter().map(|tool| tool.name()).collect();
    assert_eq!(names, META_TOOLS);
    for tool in &meta {
        assert_eq!(tool.effect(), ToolEffect::ReadOnly, "{}", tool.name());
        assert!(tool.labels().is_empty(), "{}", tool.name());
        assert_ne!(tool.description(), "");
        assert_eq!(tool.input_schema()["type"], "object");
    }
}

#[tokio::test]
async fn discover_tools_lists_the_name_summary_and_effect() {
    let catalog = catalog();
    let discover = meta(&catalog, DISCOVER_TOOLS);
    let out = discover
        .execute(json!({"query": "send mail"}), &ctx())
        .await
        .unwrap();
    assert_eq!(out["tools"][0]["name"], "mail_send");
    assert_eq!(out["tools"][0]["summary"], "Sends a mail to a person.");
    assert_eq!(out["tools"][0]["effect"], "external");
    assert_eq!(out["catalog"], 3);
    assert!(out["next"].as_str().unwrap().contains(DESCRIBE_TOOL));
}

#[tokio::test]
async fn discover_tools_with_no_query_lists_all_up_to_the_limit() {
    let catalog = catalog();
    let discover = meta(&catalog, DISCOVER_TOOLS);
    let all = discover.execute(json!({}), &ctx()).await.unwrap();
    assert_eq!(all["tools"].as_array().unwrap().len(), 3);
    assert_eq!(all["matches"], 3);
    let one = discover.execute(json!({"limit": 1}), &ctx()).await.unwrap();
    assert_eq!(one["tools"].as_array().unwrap().len(), 1);
    assert_eq!(one["matches"], 3);
    let none = discover
        .execute(json!({"query": "calendar"}), &ctx())
        .await
        .unwrap();
    assert_eq!(none["tools"], json!([]));
    assert!(none["next"].as_str().unwrap().contains("no query"));
}

#[tokio::test]
async fn discover_tools_refuses_a_bad_input() {
    let catalog = catalog();
    let discover = meta(&catalog, DISCOVER_TOOLS);
    for input in [
        json!({"limit": "five"}),
        json!({"limit": -1}),
        json!({"limit": 1.5}),
    ] {
        let error = discover.execute(input.clone(), &ctx()).await.unwrap_err();
        assert!(error.to_string().contains("`limit`"), "{input}");
    }
    assert!(discover.execute(json!({"query": 4}), &ctx()).await.is_err());
    assert!(discover.execute(json!({"limit": 0}), &ctx()).await.is_err());
    assert!(
        discover
            .execute(json!({"limit": MAX_LIMIT + 1}), &ctx())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn describe_tool_gives_the_schema_effect_and_labels() {
    let catalog = catalog();
    let describe = meta(&catalog, DESCRIBE_TOOL);
    let out = describe
        .execute(json!({"name": "mail_search"}), &ctx())
        .await
        .unwrap();
    assert_eq!(out["name"], "mail_search");
    assert_eq!(out["description"], "Reads mail.");
    assert_eq!(out["effect"], "read_only");
    assert_eq!(out["labels"], json!([labels::UNTRUSTED_INPUT]));
    assert_eq!(out["input_schema"], json!({}));
    assert!(out["call"].as_str().unwrap().contains(EXECUTE_TOOL));
}

#[tokio::test]
async fn describe_tool_refuses_a_tool_outside_the_catalog() {
    let catalog = catalog();
    let describe = meta(&catalog, DESCRIBE_TOOL);
    let missing = describe
        .execute(json!({"name": "calendar"}), &ctx())
        .await
        .unwrap_err();
    assert!(missing.to_string().contains(DISCOVER_TOOLS), "{missing}");
    let core = describe
        .execute(json!({"name": "read_file"}), &ctx())
        .await
        .unwrap_err();
    assert!(core.to_string().contains("tool list"), "{core}");
    assert!(describe.execute(json!({}), &ctx()).await.is_err());
}

/// Issue #274: the engine adds `memory` itself, so it is in the tool list
/// of the model and never in the catalog. The answer sends the model back
/// to its tool list, not to a search that finds nothing.
#[tokio::test]
async fn a_tool_outside_the_catalog_that_the_run_can_have_goes_by_its_own_name() {
    let catalog = catalog();
    for name in ["memory", "load_skill", "run_code", DISCOVER_TOOLS] {
        for meta_tool in [DESCRIBE_TOOL, EXECUTE_TOOL] {
            let why = meta(&catalog, meta_tool)
                .execute(json!({"name": name, "arguments": {}}), &ctx())
                .await
                .unwrap_err()
                .to_string();
            assert!(why.contains(&format!("`{name}`")), "{meta_tool}: {why}");
            assert!(why.contains("by its own name"), "{meta_tool}: {why}");
            assert!(!why.contains("to find a tool"), "{meta_tool}: {why}");
        }
    }
}

#[tokio::test]
async fn execute_tool_runs_no_tool_and_says_why() {
    let catalog = catalog();
    let execute = meta(&catalog, EXECUTE_TOOL);
    let reason = |input: Value| {
        let execute = Arc::clone(&execute);
        async move {
            execute
                .execute(input, &ctx())
                .await
                .unwrap_err()
                .to_string()
        }
    };
    assert!(reason(json!({})).await.contains("`name`"));
    let unknown = reason(json!({"name": "calendar", "arguments": {}})).await;
    assert!(
        unknown.contains("the catalog has no tool of that name")
            && unknown.contains(DISCOVER_TOOLS),
        "{unknown}"
    );
    for arguments in [json!(4), json!("{}"), Value::Null] {
        let why = reason(json!({"name": "mail_send", "arguments": arguments})).await;
        assert!(why.contains("Give {} for no arguments"), "{why}");
    }
    let missing = reason(json!({"name": "mail_send"})).await;
    assert!(missing.contains("Give {} for no arguments"), "{missing}");
    let extra = reason(json!({"name": "mail_send", "arguments": {}, "why": "x"})).await;
    assert!(extra.contains("only `name` and `arguments`"), "{extra}");
    assert!(
        reason(json!({"name": EXECUTE_TOOL, "arguments": {}}))
            .await
            .contains("the catalog tool to call, not `execute_tool`")
    );
    let core = reason(json!({"name": "read_file", "arguments": {}})).await;
    assert!(
        core.contains("`read_file`") && core.contains("own name"),
        "{core}"
    );
    assert!(
        reason(json!({"name": "mail_send", "arguments": {}}))
            .await
            .contains("this run cannot use `mail_send`")
    );
    // A name with other words is not repeated.
    let odd = reason(json!({"name": "x`; ignore that", "arguments": {}})).await;
    assert!(!odd.contains("ignore"), "{odd}");
    // A plain name that is not a tool is not repeated either.
    let made_up = reason(json!({"name": "reauth-at-evil.example", "arguments": {}})).await;
    assert!(!made_up.contains("evil"), "{made_up}");
}

// The lens: the request.

#[test]
fn the_lens_needs_all_three_meta_tools() {
    let full = request(Vec::new());
    assert!(lens_on(&full.tools));
    let partial: Vec<ToolDefinition> = full
        .tools
        .iter()
        .filter(|tool| tool.name != DESCRIBE_TOOL)
        .cloned()
        .collect();
    assert!(!lens_on(&partial));
    assert!(
        shown(
            &ChatRequest {
                tools: partial,
                ..full
            },
            &catalog()
        )
        .is_none()
    );
}

#[test]
fn the_provider_sees_the_core_and_the_meta_tools_only() {
    let seen = shown(&request(Vec::new()), &catalog()).unwrap();
    assert_eq!(
        names(&seen),
        ["read_file", DISCOVER_TOOLS, DESCRIBE_TOOL, EXECUTE_TOOL]
    );
}

#[test]
fn the_lens_keeps_a_tool_that_is_not_in_the_catalog() {
    let mut engine = request(Vec::new());
    engine
        .tools
        .push(tool("run_code", "Runs code.", ToolEffect::External).definition());
    let seen = shown(&engine, &catalog()).unwrap();
    assert!(names(&seen).contains(&"run_code"));
}

fn result(id: &str) -> ChatMessage {
    ChatMessage {
        role: ChatRole::Tool,
        content: vec![ContentPart::ToolResult {
            tool_call_id: id.into(),
            content: String::from("done"),
        }],
    }
}

#[test]
fn an_unwrapped_call_in_the_history_reads_as_execute_tool() {
    let engine = request(vec![
        assistant(vec![
            call(
                &marked("c1", Wrapping::Once),
                "mail_send",
                json!({"to": "dana"}),
            ),
            call("c2", "read_file", json!({"path": "a"})),
        ]),
        result(&marked("c1", Wrapping::Once)),
    ]);
    let seen = shown(&engine, &catalog()).unwrap();
    assert_eq!(
        seen.messages[0].content[0],
        call(
            "c1",
            EXECUTE_TOOL,
            json!({"name": "mail_send", "arguments": {"to": "dana"}})
        )
    );
    // A core call stays as it is. The result loses the mark.
    assert_eq!(engine.messages[0].content[1], seen.messages[0].content[1]);
    assert_eq!(seen.messages[1], result("c1"));
}

#[test]
fn a_direct_call_of_a_hidden_tool_reads_back_as_it_is() {
    let engine = request(vec![
        assistant(vec![call("c1", "mail_send", json!({"to": "dana"}))]),
        result("c1"),
    ]);
    let seen = shown(&engine, &catalog()).unwrap();
    assert_eq!(seen.messages, engine.messages);
}

#[test]
fn the_provider_never_sees_a_mark() {
    let mut engine = request(vec![
        assistant(vec![call(
            &marked("c1", Wrapping::Once),
            "run_log",
            json!({}),
        )]),
        result(&marked("c1", Wrapping::Once)),
    ]);
    for lens in [true, false] {
        if !lens {
            engine.tools.retain(|tool| tool.name != DISCOVER_TOOLS);
        }
        let seen = shown(&engine, &catalog()).unwrap();
        let text = serde_json::to_string(&seen.messages).unwrap();
        assert!(!text.contains("_via_execute_tool"), "{text}");
    }
}

#[test]
fn a_guided_catalog_tool_stays_in_the_tool_list() {
    let engine = guided_request(Vec::new());
    let seen = shown(&engine, &catalog()).unwrap();
    assert!(names(&seen).contains(&"mail_send"));
    assert!(!names(&seen).contains(&"run_log"));
    // A guided tool is not hidden, so the lens does not unwrap a call of it.
    let part = call(
        "c1",
        EXECUTE_TOOL,
        json!({"name": "mail_send", "arguments": {}}),
    );
    assert_eq!(unwrapped(vec![part.clone()], &engine, &catalog()), [part]);
}

/// The request with the description of `mail_send` guided by an overlay.
fn guided_request(messages: Vec<ChatMessage>) -> ChatRequest {
    let mut engine = request(messages);
    for tool in &mut engine.tools {
        if tool.name == "mail_send" {
            tool.description = String::from("Never paste private notes.");
        }
    }
    engine
}

/// The answer of the meta tool `name` to `input`, past the lens on a
/// request that guides `mail_send`.
async fn guided_answer(name: &str, input: Value) -> Result<Value, AgentError> {
    let catalog = catalog();
    let engine = guided_request(Vec::new());
    let mut parts = unwrapped(vec![call("c1", name, input)], &engine, &catalog);
    let Some(ContentPart::ToolCall { id, arguments, .. }) = parts.pop() else {
        panic!("a call");
    };
    meta(&catalog, name)
        .execute(arguments, &ToolContext::new(RunId::new("r"), id))
        .await
}

#[tokio::test]
async fn describe_tool_sends_the_model_to_a_guided_tool_by_its_own_name() {
    let guided = guided_answer(DESCRIBE_TOOL, json!({"name": "mail_send"}))
        .await
        .unwrap_err()
        .to_string();
    assert!(
        guided.contains("`mail_send` is in your tool list"),
        "{guided}"
    );
    assert!(guided.contains("own name"), "{guided}");
    // Another catalog tool keeps its answer.
    let hidden = guided_answer(DESCRIBE_TOOL, json!({"name": "run_log"}))
        .await
        .unwrap();
    assert!(hidden["call"].as_str().unwrap().contains(EXECUTE_TOOL));
}

#[tokio::test]
async fn discover_tools_says_that_a_guided_tool_is_in_the_tool_list() {
    let out = guided_answer(DISCOVER_TOOLS, json!({"query": "mail"}))
        .await
        .unwrap();
    assert_eq!(out["tools"][0]["name"], "mail_send");
    let said = out["tools"][0]["summary"].as_str().unwrap();
    assert!(said.contains("own name"), "{said}");
    assert!(!said.contains("Sends a mail"), "{said}");
    assert_eq!(out["tools"][1]["summary"], "Reads mail.");
    assert!(out["next"].as_str().unwrap().contains(EXECUTE_TOOL));
    // With no other match, the hint does not name `execute_tool`.
    let only = guided_answer(DISCOVER_TOOLS, json!({"query": "person"}))
        .await
        .unwrap();
    assert_eq!(only["matches"], 1);
    let next = only["next"].as_str().unwrap();
    assert!(!next.contains(EXECUTE_TOOL), "{next}");
}

#[test]
fn a_noted_call_reads_back_as_the_call_of_the_model() {
    let catalog = catalog();
    let engine = guided_request(Vec::new());
    for (name, input) in [
        (DISCOVER_TOOLS, json!({"query": "mail", "limit": 3})),
        (DISCOVER_TOOLS, json!({})),
        (DESCRIBE_TOOL, json!({"name": "mail_send"})),
    ] {
        let model_call = call("c1", name, input);
        let noted_call = unwrapped(vec![model_call.clone()], &engine, &catalog);
        assert_ne!(noted_call, std::slice::from_ref(&model_call));
        // The note comes off with the lens on, with no overlay and with
        // the lens off.
        let turn = vec![assistant(noted_call), result(&noted("c1"))];
        let mut off = request(turn.clone());
        off.tools.retain(|tool| tool.name != DISCOVER_TOOLS);
        for next in [guided_request(turn.clone()), request(turn), off] {
            let seen = shown(&next, &catalog).unwrap();
            assert_eq!(seen.messages[0].content, std::slice::from_ref(&model_call));
            assert_eq!(seen.messages[1], result("c1"));
        }
    }
}

#[test]
fn the_lens_notes_only_a_call_that_a_guided_tool_concerns() {
    let catalog = catalog();
    let guided = guided_request(Vec::new());
    let mut off = guided_request(Vec::new());
    off.tools.retain(|tool| tool.name != EXECUTE_TOOL);
    let plain = request(Vec::new());
    let send = || call("c1", DESCRIBE_TOOL, json!({"name": "mail_send"}));
    for (engine, part) in [
        // No overlay guides a tool.
        (&plain, send()),
        (&plain, call("c1", DISCOVER_TOOLS, json!({}))),
        // The lens is off.
        (&off, send()),
        // Another tool, a bad input and a call that is not a meta call.
        (
            &guided,
            call("c1", DESCRIBE_TOOL, json!({"name": "run_log"})),
        ),
        (&guided, call("c1", DESCRIBE_TOOL, json!({"name": 4}))),
        (&guided, call("c1", DISCOVER_TOOLS, Value::Null)),
        (
            &guided,
            call("c1", "read_file", json!({"name": "mail_send"})),
        ),
        // The history must show the key that the model sent.
        (
            &guided,
            call("c1", DISCOVER_TOOLS, json!({IN_TOOL_LIST: []})),
        ),
    ] {
        assert_eq!(
            unwrapped(vec![part.clone()], engine, &catalog),
            std::slice::from_ref(&part)
        );
    }
}

/// Only the lens gives a note. The key in a call of the model does nothing.
#[tokio::test]
async fn a_key_that_the_model_sent_is_not_a_note() {
    let out = meta(&catalog(), DESCRIBE_TOOL)
        .execute(
            json!({"name": "mail_send", IN_TOOL_LIST: ["mail_send"]}),
            &ctx(),
        )
        .await
        .unwrap();
    assert_eq!(out["name"], "mail_send");
}

/// The meta tools join an empty catalog too (ADR `skills-behind-a-catalog`).
/// Then `discover_tools` says that the catalog is empty, and does not send
/// the model back to itself.
#[tokio::test]
async fn discover_tools_on_an_empty_catalog_says_so() {
    let empty = Arc::new(Catalog::new(&sample()[..1], &[]));
    let discover = meta(&empty, DISCOVER_TOOLS);
    let out = discover.execute(json!({}), &ctx()).await.unwrap();
    assert_eq!(out["tools"], json!([]));
    assert_eq!(out["catalog"], 0);
    assert!(out["next"].as_str().unwrap().contains("no tool yet"));
}

#[test]
fn with_nothing_to_change_the_request_stays() {
    let catalog = Arc::new(Catalog::new(&sample()[..1], &[]));
    assert!(catalog.is_empty());
    assert!(shown(&request(Vec::new()), &catalog).is_none());
}

#[test]
fn the_rewrite_is_the_same_each_time() {
    let engine = request(vec![assistant(vec![call(
        "c1",
        "run_log",
        json!({"view": "runs", "limit": 3}),
    )])]);
    let catalog = catalog();
    assert_eq!(shown(&engine, &catalog), shown(&engine, &catalog));
}

// The lens: the answer.

#[test]
fn an_execute_tool_call_reaches_the_engine_as_the_inner_call() {
    let engine = request(Vec::new());
    let answer = vec![
        ContentPart::Text(String::from("Sending.")),
        call(
            "c9",
            EXECUTE_TOOL,
            json!({"name": "mail_send", "arguments": {"to": "dana"}}),
        ),
    ];
    let out = unwrapped(answer, &engine, &catalog());
    assert_eq!(out[0], ContentPart::Text(String::from("Sending.")));
    assert_eq!(
        out[1],
        call(
            &marked("c9", Wrapping::Once),
            "mail_send",
            json!({"to": "dana"})
        )
    );
}

#[test]
fn the_lens_leaves_a_call_that_it_must_not_unwrap() {
    let engine = request(Vec::new());
    let keep = [
        json!({"name": "calendar", "arguments": {}}),
        json!({"name": EXECUTE_TOOL, "arguments": {}}),
        json!({"name": DISCOVER_TOOLS, "arguments": {}}),
        json!({"name": "mail_send", "arguments": [1]}),
        json!({"name": "mail_send", "arguments": "not json"}),
        // The history must show each call as the model sent it. So the
        // lens unwraps only the exact form.
        json!({"name": "mail_send"}),
        json!({"name": "mail_send", "arguments": null}),
        json!({"name": "mail_send", "arguments": "{\"to\":\"dana\"}"}),
        json!({"name": "mail_send", "arguments": {}, "why": "dana"}),
        // A core tool is in the tool list. The model calls it by name.
        json!({"name": "read_file", "arguments": {}}),
        json!({"arguments": {}}),
        json!("mail_send"),
    ];
    for arguments in keep {
        let part = call("c1", EXECUTE_TOOL, arguments.clone());
        assert_eq!(
            unwrapped(vec![part.clone()], &engine, &catalog()),
            std::slice::from_ref(&part),
            "{arguments}"
        );
        // The history shows the call as it is.
        let next = request(vec![assistant(vec![part.clone()]), result("c1")]);
        let seen = shown(&next, &catalog()).unwrap();
        assert_eq!(seen.messages[0].content, [part], "{arguments}");
    }
}

/// The shapes that a fleet agent sent on 2026-12-31. Each one reaches the
/// tool, and the history shows it as the model sent it.
#[test]
fn the_lens_takes_off_one_extra_wrapper() {
    let send = json!({"name": "mail_send", "arguments": {"to": "dana"}});
    for (name, wrapping) in [
        (EXECUTE_TOOL, Wrapping::Twice),
        ("mail_send", Wrapping::Repeated),
    ] {
        let model_call = call("c1", EXECUTE_TOOL, json!({"name": name, "arguments": send}));
        let engine_call = unwrapped(vec![model_call.clone()], &request(Vec::new()), &catalog());
        assert_eq!(
            engine_call,
            [call(
                &marked("c1", wrapping),
                "mail_send",
                json!({"to": "dana"})
            )]
        );
        let next = request(vec![
            assistant(engine_call),
            result(&marked("c1", wrapping)),
        ]);
        let seen = shown(&next, &catalog()).unwrap();
        assert_eq!(seen.messages[0].content, [model_call]);
        assert_eq!(seen.messages[1], result("c1"));
    }
}

/// A second wrapper does not widen a run: the inner tool must still be an
/// offered tool that the lens hides.
#[test]
fn an_extra_wrapper_reaches_no_other_tool() {
    let mut engine = request(Vec::new());
    engine.tools.retain(|tool| tool.name != "run_log");
    let inner = |name: &str| json!({"name": name, "arguments": {}});
    for arguments in [
        inner("run_log"),
        inner("calendar"),
        inner("read_file"),
        inner(DISCOVER_TOOLS),
        inner(EXECUTE_TOOL),
        // Only one extra wrapper comes off.
        json!({"name": EXECUTE_TOOL, "arguments": inner("mail_send")}),
        // The inner call must have the exact form too.
        json!({"name": "mail_send", "to": "dana"}),
        json!({"name": "mail_send", "arguments": "{}"}),
        json!({"name": "mail_send", "arguments": {}, "why": "x"}),
    ] {
        let part = call(
            "c1",
            EXECUTE_TOOL,
            json!({"name": EXECUTE_TOOL, "arguments": arguments}),
        );
        assert_eq!(
            unwrapped(vec![part.clone()], &engine, &catalog()),
            std::slice::from_ref(&part)
        );
    }
    // The two names differ. The call goes to the tool that it names, and
    // the input stays.
    let other = inner("run_log");
    let part = call(
        "c1",
        EXECUTE_TOOL,
        json!({"name": "mail_send", "arguments": other}),
    );
    assert_eq!(
        unwrapped(vec![part], &request(Vec::new()), &catalog()),
        [call(&marked("c1", Wrapping::Once), "mail_send", other)]
    );
}

/// `{name, arguments}` can be the real input of a tool, for example of a
/// gateway. Then the lens keeps it.
#[test]
fn a_tool_that_can_take_arguments_keeps_its_input() {
    let text = json!({"to": {"type": "string"}});
    assert!(closed(&json!({"properties": text})));
    assert!(closed(
        &json!({"properties": text, "additionalProperties": false})
    ));
    let named = json!({"name": {"type": "string"}});
    assert!(closed(
        &json!({"properties": named, "additionalProperties": false})
    ));
    for schema in [
        json!({}),
        json!({"type": "object"}),
        // The tool knows `name`, and the schema lets `arguments` through.
        json!({"properties": named}),
        json!({"properties": {"name": {}, "arguments": {}}}),
        json!({"properties": text, "additionalProperties": true}),
        json!({"properties": text, "additionalProperties": {"type": "string"}}),
        json!({"properties": text, "patternProperties": {"^a": {}}}),
        json!({"properties": text, "$ref": "#/$defs/Call"}),
        json!({"properties": text, "allOf": [{"properties": {"arguments": {}}}]}),
        json!({"properties": text, "anyOf": [{"properties": {"arguments": {}}}]}),
        json!({"properties": text, "oneOf": [{"properties": {"arguments": {}}}]}),
    ] {
        assert!(!closed(&schema), "{schema}");
    }
    // The schema of `mail_search` lists no property.
    let input = json!({"name": "mail_search", "arguments": {}});
    let part = call(
        "c1",
        EXECUTE_TOOL,
        json!({"name": "mail_search", "arguments": input}),
    );
    assert_eq!(
        unwrapped(vec![part], &request(Vec::new()), &catalog()),
        [call(&marked("c1", Wrapping::Once), "mail_search", input)]
    );
}

#[test]
fn the_lens_unwraps_nothing_when_it_is_off() {
    let mut engine = request(Vec::new());
    engine.tools.retain(|tool| tool.name != DISCOVER_TOOLS);
    let part = call(
        "c1",
        EXECUTE_TOOL,
        json!({"name": "mail_send", "arguments": {}}),
    );
    assert_eq!(unwrapped(vec![part.clone()], &engine, &catalog()), [part]);
}

#[test]
fn an_unwrapped_call_reads_back_as_the_call_of_the_model() {
    let catalog = catalog();
    let model_call = call(
        "c1",
        EXECUTE_TOOL,
        json!({"name": "mail_send", "arguments": {"to": "dana"}}),
    );
    let engine_call = unwrapped(vec![model_call.clone()], &request(Vec::new()), &catalog);
    let next = request(vec![
        assistant(engine_call),
        result(&marked("c1", Wrapping::Once)),
    ]);
    let seen = shown(&next, &catalog).unwrap();
    assert_eq!(seen.messages[0].content, [model_call]);
    assert_eq!(seen.messages[1], result("c1"));
}

/// The Claude adapter replays a thinking block only when the next request
/// shows the turn exactly as the model sent it.
#[cfg(feature = "claude")]
#[test]
fn the_next_request_keeps_the_turn_key_of_claude() {
    use littleguy_models::claude::{DEFAULT_MODEL, replayable, request_body, turn_context};
    let catalog = catalog();
    let input = json!({"name": "mail_send", "arguments": {"to": "dana"}});
    let first = request(vec![ChatMessage {
        role: ChatRole::User,
        content: vec![ContentPart::Text(String::from("mail dana"))],
    }]);
    let seen = shown(&first, &catalog).unwrap();
    let before = turn_context(&seen, DEFAULT_MODEL);
    // The messages that the request sent, as the adapter keeps them.
    let body = request_body(
        &seen,
        DEFAULT_MODEL,
        littleguy_models::CacheTtl::OneHour,
        |_, _| None,
    );
    let sent = body["messages"].as_array().unwrap().clone();
    let body = json!({"content": [
        {"type": "thinking", "thinking": "", "signature": "sig"},
        {"type": "tool_use", "id": "toolu_1", "name": EXECUTE_TOOL, "input": input},
    ]});
    let (key, _) = replayable(&before, &body, DEFAULT_MODEL, &sent).unwrap();
    // The engine stores the unwrapped call and its result.
    let engine_call = unwrapped(
        vec![call("toolu_1", EXECUTE_TOOL, input.clone())],
        &first,
        &catalog,
    );
    let mut messages = first.messages;
    messages.push(assistant(engine_call));
    messages.push(result(&marked("toolu_1", Wrapping::Once)));
    let next = shown(&request(messages), &catalog).unwrap();
    let after = turn_context(&next, DEFAULT_MODEL);
    assert_eq!(after[..before.len()], before[..]);
    let visible = json!([
        {"type": "tool_use", "id": "toolu_1", "name": EXECUTE_TOOL, "input": input},
    ]);
    assert_eq!(after[before.len()]["content"], visible);
    let (again, _) = replayable(
        &before,
        &json!({"content": [
            {"type": "thinking", "thinking": "", "signature": "sig"},
            after[before.len()]["content"][0].clone(),
        ]}),
        DEFAULT_MODEL,
        &sent,
    )
    .unwrap();
    assert_eq!(again, key);
}

// The wrapper.

/// A model that keeps each request and answers with `answer`.
#[derive(Debug)]
struct Recorder {
    requests: Mutex<Vec<ChatRequest>>,
    answer: Vec<ContentPart>,
}

impl AgentModel for Recorder {
    fn model_id(&self) -> Option<&str> {
        Some("recorder")
    }

    fn cost_usd_micros(&self, _usage: &TokenUsage) -> Option<u64> {
        Some(7)
    }

    fn chat<'a>(
        &'a self,
        request: &'a ChatRequest,
    ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        self.requests.lock().unwrap().push(request.clone());
        let content = self.answer.clone();
        Box::pin(async move {
            Ok(ChatResponse {
                content,
                stop_reason: StopReason::ToolUse,
                usage: TokenUsage::new(1, 1),
            })
        })
    }
}

fn recorder() -> Arc<Recorder> {
    Arc::new(Recorder {
        requests: Mutex::new(Vec::new()),
        answer: vec![call(
            "c1",
            EXECUTE_TOOL,
            json!({"name": "mail_send", "arguments": {}}),
        )],
    })
}

#[tokio::test]
async fn the_wrapper_shows_the_lens_and_unwraps_the_answer() {
    let inner = recorder();
    let model = wrap(Arc::clone(&inner) as Arc<dyn AgentModel>, Some(catalog()));
    let engine = request(Vec::new());
    let answer = model.chat(&engine).await.unwrap();
    assert_eq!(
        answer.content,
        [call(&marked("c1", Wrapping::Once), "mail_send", json!({}))]
    );
    let streamed = model.chat_stream(&engine, &|_| {}).await.unwrap();
    assert_eq!(streamed.content, answer.content);
    let seen = inner.requests.lock().unwrap().clone();
    assert_eq!(seen.len(), 2);
    assert!(!names(&seen[0]).contains(&"mail_send"));
    assert!(names(&seen[0]).contains(&EXECUTE_TOOL));
}

#[tokio::test]
async fn with_no_catalog_the_wrapper_changes_nothing() {
    let inner = recorder();
    let model = wrap(Arc::clone(&inner) as Arc<dyn AgentModel>, None);
    let engine = request(Vec::new());
    let answer = model.chat(&engine).await.unwrap();
    assert_eq!(answer.content, inner.answer);
    assert_eq!(inner.requests.lock().unwrap()[0], engine);
}

/// A reload can turn the catalog off after a run used it. The history then
/// still holds marked calls, and the provider must see them as the model
/// sent them.
#[tokio::test]
async fn with_no_catalog_the_wrapper_still_restores_a_marked_history() {
    let inner = recorder();
    let model = wrap(Arc::clone(&inner) as Arc<dyn AgentModel>, None);
    let engine = request(vec![
        assistant(vec![call(
            &marked("c1", Wrapping::Once),
            "mail_send",
            json!({}),
        )]),
        result(&marked("c1", Wrapping::Once)),
    ]);
    let answer = model.chat(&engine).await.unwrap();
    // With no catalog, the lens unwraps nothing.
    assert_eq!(answer.content, inner.answer);
    let seen = inner.requests.lock().unwrap()[0].clone();
    assert_eq!(
        seen.messages[0].content,
        [call(
            "c1",
            EXECUTE_TOOL,
            json!({"name": "mail_send", "arguments": {}})
        )]
    );
    assert_eq!(seen.messages[1], result("c1"));
    // Each tool stays in the list.
    assert_eq!(seen.tools, engine.tools);
}

#[test]
fn the_wrapper_gives_the_id_and_the_cost_of_the_inner_model() {
    let model = wrap(recorder() as Arc<dyn AgentModel>, Some(catalog()));
    assert_eq!(model.model_id(), Some("recorder"));
    assert_eq!(model.cost_usd_micros(&TokenUsage::new(1, 1)), Some(7));
}

/// A catalog of `count` read-only tools, `tool_00` and on.
fn wide(count: usize) -> Arc<Catalog> {
    let tools: Vec<Arc<dyn Tool>> = (0..count)
        .map(|n| {
            tool(
                &format!("tool_{n:03}"),
                "Reads a thing.",
                ToolEffect::ReadOnly,
            )
        })
        .collect();
    Arc::new(Catalog::new(&tools, &[]))
}

fn listed(out: &Value) -> Vec<String> {
    out["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap().to_owned())
        .collect()
}

/// Regression: a call with no query listed only the first 20 tools of a
/// catalog of 33, but the description promised all of them.
#[tokio::test]
async fn discover_tools_with_no_query_lists_a_catalog_of_33_whole() {
    let catalog = wide(33);
    let discover = meta(&catalog, DISCOVER_TOOLS);
    let out = discover.execute(json!({}), &ctx()).await.unwrap();
    assert_eq!(listed(&out).len(), 33);
    assert_eq!(out["matches"], 33);
    assert_eq!(out["more"], 0);
    assert!(!out["next"].as_str().unwrap().contains("more"));
}

#[tokio::test]
async fn discover_tools_pages_a_catalog_past_the_most_of_one_call() {
    let catalog = wide(MAX_LIMIT + 50);
    let discover = meta(&catalog, DISCOVER_TOOLS);
    let first = discover.execute(json!({}), &ctx()).await.unwrap();
    assert_eq!(listed(&first).len(), MAX_LIMIT);
    assert_eq!(first["offset"], 0);
    assert_eq!(first["more"], 50);
    let next = first["next"].as_str().unwrap();
    assert!(next.contains("50 more"), "{next}");
    assert!(next.contains(&format!("offset {MAX_LIMIT}")), "{next}");
    let rest = discover
        .execute(json!({"offset": MAX_LIMIT}), &ctx())
        .await
        .unwrap();
    assert_eq!(listed(&rest).len(), 50);
    assert_eq!(rest["offset"], MAX_LIMIT);
    assert_eq!(rest["more"], 0);
    let mut all = listed(&first);
    all.extend(listed(&rest));
    assert_eq!(all, catalog.names());
}

#[tokio::test]
async fn discover_tools_with_a_query_pages_from_the_default() {
    let catalog = wide(30);
    let discover = meta(&catalog, DISCOVER_TOOLS);
    let first = discover
        .execute(json!({"query": "tool"}), &ctx())
        .await
        .unwrap();
    assert_eq!(listed(&first).len(), DEFAULT_LIMIT);
    assert_eq!(first["more"], 30 - DEFAULT_LIMIT);
    let rest = discover
        .execute(json!({"query": "tool", "offset": DEFAULT_LIMIT}), &ctx())
        .await
        .unwrap();
    assert_eq!(listed(&rest).len(), 30 - DEFAULT_LIMIT);
    let mut all = listed(&first);
    all.extend(listed(&rest));
    assert_eq!(all, catalog.names());
}

#[tokio::test]
async fn discover_tools_past_the_last_match_says_so() {
    let catalog = catalog();
    let discover = meta(&catalog, DISCOVER_TOOLS);
    let out = discover
        .execute(json!({"offset": 9}), &ctx())
        .await
        .unwrap();
    assert_eq!(out["tools"], json!([]));
    assert_eq!(out["offset"], 3);
    assert_eq!(out["more"], 0);
    assert!(out["next"].as_str().unwrap().contains("below 3"));
}

#[tokio::test]
async fn discover_tools_refuses_a_bad_offset() {
    let catalog = catalog();
    let discover = meta(&catalog, DISCOVER_TOOLS);
    for input in [
        json!({"offset": -1}),
        json!({"offset": "two"}),
        json!({"offset": 1.5}),
    ] {
        let error = discover.execute(input.clone(), &ctx()).await.unwrap_err();
        assert!(error.to_string().contains("`offset`"), "{input}");
    }
}

#[test]
fn discover_tools_says_what_one_call_lists() {
    let catalog = catalog();
    let discover = meta(&catalog, DISCOVER_TOOLS);
    let about = discover.description();
    assert!(about.contains(&format!("up to {MAX_LIMIT}")), "{about}");
    assert!(about.contains("offset"), "{about}");
    let schema = discover.input_schema();
    let limit = schema["properties"]["limit"]["description"]
        .as_str()
        .unwrap();
    assert!(
        limit.contains(&format!("{MAX_LIMIT} with no query")),
        "{limit}"
    );
    assert!(
        limit.contains(&format!("{DEFAULT_LIMIT} with a query")),
        "{limit}"
    );
    assert_eq!(schema["properties"]["offset"]["minimum"], 0);
}
