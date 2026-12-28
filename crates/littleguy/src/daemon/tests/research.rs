//! The research tool end to end on the daemon (ADR 0044).
//!
//! A scripted model plays both sides. The assistant calls `sweep` over two
//! sources once, then answers. Each source run answers with the source it
//! read. The reply comes from the rows, and the usage of the op counts the
//! source runs too.

use std::sync::Mutex;

use autumn_harvest_agent::{
    AgentError, BoxFuture, ChatMessage, ChatRequest, ChatResponse, ContentPart, SWEEP_TOOL,
    StopReason, TokenUsage,
};

use super::*;

/// The tokens of one source run: 10 in and 5 out.
const ITEM_IN: u32 = 10;
const ITEM_OUT: u32 = 5;

/// A model for the assistant and for each source run.
#[derive(Debug, Default)]
struct Researcher {
    /// Whether each assistant request offered `sweep`.
    offered: Mutex<Vec<bool>>,
    /// The result of each `sweep` call, as the assistant saw it.
    results: Mutex<Vec<serde_json::Value>>,
    /// Whether a source run answers with a claim and no quote.
    unquoted: std::sync::atomic::AtomicBool,
}

fn text_of(message: &ChatMessage) -> String {
    message
        .content
        .iter()
        .filter_map(|part| match part {
            ContentPart::Text(text) => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

/// The text of the last tool result in `request`, if any.
fn tool_result(request: &ChatRequest) -> Option<String> {
    request
        .messages
        .iter()
        .rev()
        .flat_map(|message| message.content.iter().rev())
        .find_map(|part| match part {
            ContentPart::ToolResult { content, .. } => Some(content.clone()),
            _ => None,
        })
}

fn is_item(request: &ChatRequest) -> bool {
    request
        .messages
        .first()
        .is_some_and(|first| text_of(first) == crate::research::RESEARCH_SYSTEM)
}

fn respond(content: Vec<ContentPart>, usage: TokenUsage) -> ChatResponse {
    let stop_reason = if content
        .iter()
        .any(|part| matches!(part, ContentPart::ToolCall { .. }))
    {
        StopReason::ToolUse
    } else {
        StopReason::EndTurn
    };
    ChatResponse {
        content,
        stop_reason,
        usage,
    }
}

impl Researcher {
    fn reply(&self, request: &ChatRequest) -> ChatResponse {
        if is_item(request) {
            let text: String = request.messages.iter().map(text_of).collect();
            let source = text.rsplit("Source: ").next().unwrap_or_default().trim();
            // A source run of this model reads no tool, so it has nothing
            // to quote. The `grounded` scorer then takes only an answer that
            // is "not in the source" and nothing else (ADR
            // `a-finding-quotes-its-source`).
            let answer = if self.unquoted.load(std::sync::atomic::Ordering::Relaxed) {
                format!("read {source}")
            } else {
                String::from("Not in the source.")
            };
            return respond(
                vec![ContentPart::Text(answer)],
                TokenUsage::new(ITEM_IN, ITEM_OUT),
            );
        }
        let offered = request.tools.iter().any(|tool| tool.name == SWEEP_TOOL);
        self.offered.lock().unwrap().push(offered);
        if let Some(result) = tool_result(request) {
            let value: serde_json::Value = serde_json::from_str(&result).unwrap_or_default();
            self.results.lock().unwrap().push(value);
            return respond(
                vec![ContentPart::Text(String::from("Both sources read."))],
                TokenUsage::new(1, 1),
            );
        }
        if !offered {
            return respond(
                vec![ContentPart::Text(String::from("No sweep here."))],
                TokenUsage::new(1, 1),
            );
        }
        respond(
            vec![ContentPart::ToolCall {
                id: String::from("s1"),
                name: String::from(SWEEP_TOOL),
                arguments: serde_json::json!({
                    "instruction": "Summarize the source in one line.",
                    "items": [
                        {"label": "alpha", "source": "Source: https://a.example"},
                        {"label": "beta", "source": "Source: https://b.example"}
                    ]
                }),
            }],
            TokenUsage::new(1, 1),
        )
    }
}

impl AgentModel for Researcher {
    fn chat<'a>(
        &'a self,
        request: &'a ChatRequest,
    ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        Box::pin(async move { Ok(self.reply(request)) })
    }
}

fn open(section: &str) -> (tempfile::TempDir, Arc<Researcher>, Daemon) {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(Researcher::default());
    let config = Config::parse(&format!("owner = \"mark\"\n{section}")).unwrap();
    let daemon = Daemon::open(
        &dir.path().join("lg.db"),
        &config,
        Arc::clone(&model) as Arc<dyn AgentModel>,
        UID,
        false,
    )
    .unwrap();
    (dir, model, daemon)
}

#[tokio::test(flavor = "multi_thread")]
async fn one_sweep_call_reads_each_source_and_names_its_spend() {
    let (_dir, model, mut daemon) =
        open("[research]\nmax_tokens_per_call = 100000\nconcurrency = 2");
    let response = daemon
        .handle_request(UID, request("m-1", "read both"))
        .await;
    assert_eq!(reply_text(&response), "Both sources read.");

    let results = model.results.lock().unwrap().clone();
    assert_eq!(results.len(), 1, "one sweep call: {results:?}");
    let result = &results[0];
    let rows = result["items"].as_array().unwrap();
    let labels: Vec<&str> = rows
        .iter()
        .map(|row| row["label"].as_str().unwrap())
        .collect();
    assert_eq!(labels, ["alpha", "beta"]);
    assert!(rows.iter().all(|row| row["ok"] == true), "{result}");
    let text = result["text"].as_str().unwrap();
    assert!(text.contains("alpha: Not in the source."), "{text}");
    assert!(text.contains("beta: Not in the source."), "{text}");
    assert_eq!(result["spent"]["ceiling"], 100_000);
    assert_eq!(result["spent"]["total_tokens"], 2 * (ITEM_IN + ITEM_OUT));
}

/// ADR `a-finding-quotes-its-source`: a source answer with a claim and no
/// quote fails the `grounded` scorer, so its row is not `ok`.
#[tokio::test(flavor = "multi_thread")]
async fn a_source_answer_with_no_quote_is_not_ok() {
    let (_dir, model, mut daemon) = open("[research]\nconcurrency = 2");
    model
        .unquoted
        .store(true, std::sync::atomic::Ordering::Relaxed);
    daemon
        .handle_request(UID, request("m-1", "read both"))
        .await;
    let results = model.results.lock().unwrap().clone();
    let rows = results[0]["items"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|row| row["ok"] == false), "{results:?}");
}

/// The usage of a reply. A message names the variant only, so a test log
/// never holds the body of a response.
fn usage_of(response: &Response) -> crate::protocol::Usage {
    match response {
        Response::Reply {
            usage: Some(usage), ..
        } => *usage,
        _ => panic!("the response is not a reply with usage"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_usage_of_an_op_counts_its_source_runs() {
    let (_dir, _model, mut daemon) = open("[research]");
    let usage = usage_of(
        &daemon
            .handle_request(UID, request("m-1", "read both"))
            .await,
    );
    // Two assistant turns and one turn in each of the two source runs.
    assert_eq!(usage.calls, 4);
    assert_eq!(usage.input_tokens, 2 + 2 * u64::from(ITEM_IN));
    assert_eq!(usage.output_tokens, 2 + 2 * u64::from(ITEM_OUT));

    // A later op counts only its own calls. The model sees the earlier
    // result in its window, so it answers with one call and no sweep.
    let usage = usage_of(&daemon.handle_request(UID, request("m-2", "again")).await);
    assert_eq!(usage.calls, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn without_the_section_the_assistant_has_no_sweep_tool() {
    let (_dir, model, mut daemon) = open("");
    let response = daemon
        .handle_request(UID, request("m-1", "read both"))
        .await;
    assert_eq!(reply_text(&response), "No sweep here.");
    assert_eq!(*model.offered.lock().unwrap(), [false]);
}

/// The text of the workspace file that the source runs read.
const TEA: &str = "The kettle sings at ninety degrees.";

/// A model whose source runs read the workspace file that their source
/// names, then quote it. The assistant calls the tools of `script`, in
/// order, then ends its turn.
#[derive(Debug, Default)]
struct FileReader {
    script: Mutex<std::collections::VecDeque<(&'static str, serde_json::Value)>>,
    /// What each file call of a source run gave.
    reads: Mutex<Vec<String>>,
    /// The result of each call of the assistant.
    results: Mutex<Vec<String>>,
}

impl FileReader {
    fn plan(&self, calls: impl IntoIterator<Item = (&'static str, serde_json::Value)>) {
        self.script.lock().unwrap().extend(calls);
    }

    fn reply(&self, request: &ChatRequest) -> ChatResponse {
        let usage = TokenUsage::new(1, 1);
        let last = request.messages.last().and_then(|_| tool_result(request));
        if is_item(request) {
            let Some(read) = last else {
                let text: String = request.messages.iter().map(text_of).collect();
                let path = text.rsplit("File: ").next().unwrap_or_default().trim();
                return respond(
                    vec![call("r1", "read_file", serde_json::json!({"path": path}))],
                    usage,
                );
            };
            self.reads.lock().unwrap().push(read);
            return respond(
                vec![ContentPart::Text(format!("It is hot.\n> {TEA}"))],
                usage,
            );
        }
        if let Some(result) = last {
            self.results.lock().unwrap().push(result);
        }
        let next = self.script.lock().unwrap().pop_front();
        let part = next.map_or_else(
            || ContentPart::Text(String::from("Done.")),
            |(name, arguments)| {
                let id = format!("a{}", self.script.lock().unwrap().len());
                call(&id, name, arguments)
            },
        );
        respond(vec![part], usage)
    }
}

impl AgentModel for FileReader {
    fn chat<'a>(
        &'a self,
        request: &'a ChatRequest,
    ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        Box::pin(async move { Ok(self.reply(request)) })
    }
}

fn call(id: &str, name: &str, arguments: serde_json::Value) -> ContentPart {
    ContentPart::ToolCall {
        id: id.to_owned(),
        name: name.to_owned(),
        arguments,
    }
}

fn write_tea(text: &str) -> (&'static str, serde_json::Value) {
    (
        "write_file",
        serde_json::json!({"path": "notes/tea.md", "text": text}),
    )
}

fn sweep_tea() -> (&'static str, serde_json::Value) {
    (
        SWEEP_TOOL,
        serde_json::json!({
            "instruction": "How hot?",
            "items": [{"label": "tea", "source": "File: notes/tea.md"}]
        }),
    )
}

fn open_files(dir: &Path, model: &Arc<FileReader>) -> Daemon {
    let config = Config::parse("owner = \"mark\"\n[research]\n").unwrap();
    Daemon::open(
        &dir.join("lg.db"),
        &config,
        Arc::clone(model) as Arc<dyn AgentModel>,
        UID,
        false,
    )
    .unwrap()
}

/// The one row of the last sweep.
fn last_row(model: &FileReader) -> serde_json::Value {
    let results = model.results.lock().unwrap();
    let result: serde_json::Value = serde_json::from_str(results.last().unwrap()).unwrap();
    drop(results);
    result["items"][0].clone()
}

/// A source run reads the files of the assistant (ADR 0044). The op saves
/// the file before the sweep, so the committed state does not name it yet.
#[tokio::test(flavor = "multi_thread")]
async fn a_source_run_reads_a_file_that_the_same_op_wrote() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(FileReader::default());
    let mut daemon = open_files(dir.path(), &model);
    model.plan([write_tea("cold"), write_tea(TEA), sweep_tea()]);
    daemon.handle_request(UID, request("m-1", "go")).await;
    let reads = model.reads.lock().unwrap().clone();
    assert_eq!(reads.len(), 1, "{reads:?}");
    assert!(reads[0].contains(TEA), "{reads:?}");
    assert_eq!(last_row(&model)["ok"], true, "{:?}", last_row(&model));
}

/// The first call of a new process can be a sweep. No call of the process
/// loaded the workspace yet.
#[tokio::test(flavor = "multi_thread")]
async fn a_source_run_reads_a_file_from_before_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(FileReader::default());
    let mut daemon = open_files(dir.path(), &model);
    model.plan([write_tea("cold"), write_tea(TEA)]);
    daemon.handle_request(UID, request("m-1", "write")).await;
    drop(daemon);

    let mut daemon = open_files(dir.path(), &model);
    model.plan([sweep_tea()]);
    daemon.handle_request(UID, request("m-2", "read")).await;
    let reads = model.reads.lock().unwrap().clone();
    assert_eq!(reads.len(), 1, "{reads:?}");
    assert!(reads[0].contains(TEA), "{reads:?}");
    assert_eq!(last_row(&model)["ok"], true);
}

/// An assistant with no file yet has an empty workspace, not a missing one.
#[tokio::test(flavor = "multi_thread")]
async fn a_source_run_of_an_empty_workspace_finds_no_file() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(FileReader::default());
    let mut daemon = open_files(dir.path(), &model);
    model.plan([sweep_tea()]);
    daemon.handle_request(UID, request("m-1", "read")).await;
    let reads = model.reads.lock().unwrap().clone();
    assert_eq!(reads.len(), 1, "{reads:?}");
    assert!(!reads[0].contains("has no workspace"), "{reads:?}");
    assert!(reads[0].contains("notes/tea.md"), "{reads:?}");
}
