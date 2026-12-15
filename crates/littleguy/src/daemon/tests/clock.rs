//! The clock line and the `now` tool, end to end on the daemon (ADR 0065).

use super::*;

/// Keeps the last user text and the tool names of each call, and answers
/// `seen`.
#[derive(Debug, Default)]
struct Seen {
    texts: std::sync::Mutex<Vec<String>>,
    tools: std::sync::Mutex<Vec<String>>,
}

impl AgentModel for Seen {
    fn chat<'a>(
        &'a self,
        request: &'a autumn_harvest_agent::ChatRequest,
    ) -> autumn_harvest_agent::BoxFuture<
        'a,
        Result<autumn_harvest_agent::ChatResponse, autumn_harvest_agent::AgentError>,
    > {
        use autumn_harvest_agent::{ChatResponse, ContentPart, StopReason, TokenUsage};
        let last = littleguy_core::op_plan::before_tail(&request.messages)
            .last()
            .map(message_text)
            .unwrap_or_default();
        let raw = littleguy_core::op_plan::before_tail(&request.messages)
            .last()
            .and_then(|message| {
                message.content.iter().find_map(|part| match part {
                    ContentPart::Text(text) => Some(text.clone()),
                    _ => None,
                })
            })
            .unwrap_or_default();
        self.texts.lock().unwrap().push(raw);
        *self.tools.lock().unwrap() = request.tools.iter().map(|tool| tool.name.clone()).collect();
        Box::pin(async move {
            Ok(ChatResponse {
                content: vec![ContentPart::Text(format!("seen: {last}"))],
                stop_reason: StopReason::EndTurn,
                usage: TokenUsage::new(1, 1),
            })
        })
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_model_reads_the_local_time_and_the_owner_reads_only_the_words() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = config();
    config.memory.timezone = String::from("America/New_York");
    let model = Arc::new(Seen::default());
    let mut daemon = Daemon::open(
        &dir.path().join("lg.db"),
        &config,
        Arc::clone(&model) as Arc<dyn AgentModel>,
        UID,
        false,
    )
    .unwrap()
    .with_clock(|| "2026-12-06T02:42:00Z".parse().unwrap());

    let answer = daemon
        .handle_request(UID, request("t-1", "what day is it?"))
        .await;
    // The answer lookup finds the message under its clock line.
    assert_eq!(reply_text(&answer), "seen: what day is it?");
    assert_eq!(
        model.texts.lock().unwrap().last().unwrap(),
        "[littleguy clock] Saturday 2026-12-05 21:42 EST, UTC-05:00 (America/New_York)\n\
         what day is it?"
    );
    assert!(
        model.tools.lock().unwrap().iter().any(|name| name == "now"),
        "the now tool is offered"
    );

    // The owner reads the words of the person, not the clock line.
    let Response::History { turns } = daemon.handle_request(UID, Request::History).await else {
        panic!("no history");
    };
    let said: Vec<&str> = turns.iter().map(|turn| turn.text.as_str()).collect();
    assert_eq!(said, ["what day is it?", "seen: what day is it?"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn with_the_clock_off_the_model_reads_no_time_and_has_no_now_tool() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = config();
    // A character of a story lives in its own time.
    config.clock = Some(false);
    let model = Arc::new(Seen::default());
    let mut daemon = Daemon::open(
        &dir.path().join("lg.db"),
        &config,
        Arc::clone(&model) as Arc<dyn AgentModel>,
        UID,
        false,
    )
    .unwrap();

    let answer = daemon
        .handle_request(UID, request("t-1", "what year is it?"))
        .await;
    assert_eq!(reply_text(&answer), "seen: what year is it?");
    assert_eq!(
        model.texts.lock().unwrap().last().unwrap(),
        "what year is it?"
    );
    assert!(!model.tools.lock().unwrap().iter().any(|name| name == "now"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reload_turns_the_clock_off_and_on() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("lg.toml");
    std::fs::write(&file, "owner = \"mark\"\nclock = false").unwrap();
    let config = Config::load(&file).unwrap();
    let model = Arc::new(Seen::default());
    let mut daemon = Daemon::open(
        &dir.path().join("lg.db"),
        &config,
        Arc::clone(&model) as Arc<dyn AgentModel>,
        UID,
        false,
    )
    .unwrap()
    .with_config_file(file.clone(), None);
    daemon.handle_request(UID, request("t-1", "one")).await;
    assert_eq!(model.texts.lock().unwrap().last().unwrap(), "one");

    // The switch alone is a change, so the reload applies it.
    std::fs::write(&file, "owner = \"mark\"\nclock = true").unwrap();
    let answer = daemon.handle_request(UID, Request::Reload).await;
    let Response::Reloaded { profile, .. } = answer else {
        panic!("no reload: {answer:?}");
    };
    assert_eq!(profile, ["clock"]);
    daemon.handle_request(UID, request("t-2", "two")).await;
    assert!(
        model
            .texts
            .lock()
            .unwrap()
            .last()
            .unwrap()
            .starts_with("[littleguy clock] ")
    );
    assert!(model.tools.lock().unwrap().iter().any(|name| name == "now"));
}
