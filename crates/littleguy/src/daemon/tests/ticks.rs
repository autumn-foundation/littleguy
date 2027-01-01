//! A tick that writes its workspace, end to end on the daemon (ADR
//! `a-tick-writes-its-workspace`), and a tick that calls the tools that the
//! owner names (ADR `a-tick-calls-named-tools`).

use std::sync::atomic::{AtomicUsize, Ordering};

use autumn_harvest_agent::{FnTool, Tool, ToolEffect};
use littleguy_core::TickWrites;

use super::*;

/// Two tools of a server, as MCP gives them: `send` acts outside, and
/// `draft` writes outside the workspace. Each counts its calls.
#[derive(Debug, Default)]
struct Outside {
    sends: Arc<AtomicUsize>,
    drafts: Arc<AtomicUsize>,
}

impl Outside {
    fn tools(&self) -> Vec<Arc<dyn Tool>> {
        let counted = |name: &str, effect: ToolEffect, count: &Arc<AtomicUsize>| {
            let count = Arc::clone(count);
            let tool = FnTool::new(name, "A test tool.", serde_json::json!({}), move |_| {
                count.fetch_add(1, Ordering::SeqCst);
                async { Ok(serde_json::Value::String(String::from("done"))) }
            })
            .effect(effect);
            Arc::new(tool) as Arc<dyn Tool>
        };
        vec![
            counted("send", ToolEffect::External, &self.sends),
            counted("draft", ToolEffect::Write, &self.drafts),
        ]
    }

    fn calls(&self) -> usize {
        self.sends.load(Ordering::SeqCst) + self.drafts.load(Ordering::SeqCst)
    }
}

/// A heartbeat each hour with `prompt`, and the file tools. With `writes`,
/// a tick may change its workspace.
fn tick_config(writes: TickWrites, prompt: &str) -> Config {
    let mut config = heartbeat_config();
    config.tools.files = true;
    config.permissions.workspace = writes == TickWrites::Workspace;
    if let Some(beat) = config.heartbeat.as_mut() {
        beat.prompt = String::from(prompt);
    }
    config
}

/// Lets a tick call `tool`, up to `cap` calls a day.
fn name_with_cap(config: &mut Config, tool: &str, cap: u32) {
    config.permissions.tools.insert(tool.to_owned());
    config.permissions.caps.insert(tool.to_owned(), cap);
}

fn open_at(dir: &Path, config: &Config, outside: &Outside, clock: &HandClock) -> Daemon {
    open_on(
        dir,
        config,
        outside,
        clock,
        Arc::new(MemoryModel::default()),
    )
}

/// [`open_at`] with `model` as the provider model.
fn open_on(
    dir: &Path,
    config: &Config,
    outside: &Outside,
    clock: &HandClock,
    model: Arc<dyn AgentModel>,
) -> Daemon {
    let extras = Extras {
        mcp: outside.tools(),
        ..Extras::default()
    };
    let hand = clock.clone();
    Daemon::open_with(&dir.join("lg.db"), config, model, UID, false, extras)
        .unwrap()
        .with_clock(move || hand.now())
}

/// A daemon at noon whose heartbeat is armed for 13:00, with an idea that
/// gives the heartbeat work.
async fn noon(dir: &Path, config: &Config, outside: &Outside) -> (Daemon, HandClock) {
    noon_on(dir, config, outside, Arc::new(MemoryModel::default())).await
}

/// [`noon`] with `model` as the provider model.
async fn noon_on(
    dir: &Path,
    config: &Config,
    outside: &Outside,
    model: Arc<dyn AgentModel>,
) -> (Daemon, HandClock) {
    let clock = HandClock::at("2026-11-14T12:00:00Z");
    let mut daemon = open_on(dir, config, outside, &clock, model);
    daemon.tick().await.unwrap();
    daemon
        .handle_request(
            UID,
            request(
                "p-1",
                r#"use plan {"action": "add_idea", "title": "Docs", "body": "Links rot."}"#,
            ),
        )
        .await;
    (daemon, clock)
}

/// Runs the heartbeat that falls due at 13:00.
async fn run_the_tick(daemon: &mut Daemon, clock: &HandClock) {
    run_the_tick_at(daemon, clock, "2026-11-14T13:00:01Z").await;
}

/// Runs the heartbeat that falls due just before `at`.
async fn run_the_tick_at(daemon: &mut Daemon, clock: &HandClock, at: &str) {
    let stores = Arc::clone(daemon.kit.stores.as_ref().unwrap());
    let before = stores.recent_ticks(8).unwrap().len();
    clock.set(at);
    for _ in 0..20 {
        daemon.tick().await.unwrap();
        if stores.recent_ticks(8).unwrap().len() > before {
            break;
        }
    }
}

async fn files(daemon: &mut Daemon) -> Vec<String> {
    let Response::Workspace { files } = daemon.handle_request(UID, Request::Workspace).await else {
        panic!("no workspace");
    };
    files.into_iter().map(|file| file.path).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tick_that_may_write_keeps_its_file() {
    let dir = tempfile::tempdir().unwrap();
    let outside = Outside::default();
    let config = tick_config(
        TickWrites::Workspace,
        "save notes/probe.md written on a tick",
    );
    let (mut daemon, clock) = noon(dir.path(), &config, &outside).await;
    run_the_tick(&mut daemon, &clock).await;
    assert!(
        files(&mut daemon)
            .await
            .contains(&String::from("notes/probe.md")),
        "the tick kept its file"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tick_that_may_not_write_keeps_no_file() {
    let dir = tempfile::tempdir().unwrap();
    let outside = Outside::default();
    let config = tick_config(TickWrites::None, "save notes/probe.md written on a tick");
    let (mut daemon, clock) = noon(dir.path(), &config, &outside).await;
    run_the_tick(&mut daemon, &clock).await;
    assert!(
        !files(&mut daemon)
            .await
            .contains(&String::from("notes/probe.md"))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tick_that_may_write_still_sends_nothing() {
    for prompt in ["use send {}", "use draft {}"] {
        let dir = tempfile::tempdir().unwrap();
        let outside = Outside::default();
        let config = tick_config(TickWrites::Workspace, prompt);
        let (mut daemon, clock) = noon(dir.path(), &config, &outside).await;
        run_the_tick(&mut daemon, &clock).await;
        assert_eq!(outside.calls(), 0, "the tick ran {prompt}");
        #[cfg(feature = "self-debug")]
        {
            let stores = Arc::clone(daemon.kit.stores.as_ref().unwrap());
            let outcome = stores.recent_ticks(1).unwrap()[0].outcome.clone();
            assert!(outcome.contains("has not named this tool"), "{outcome}");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_person_keeps_every_tool_while_ticks_may_write() {
    let dir = tempfile::tempdir().unwrap();
    let outside = Outside::default();
    let config = tick_config(TickWrites::Workspace, "check in");
    let clock = HandClock::at("2026-11-14T12:00:00Z");
    let mut daemon = open_at(dir.path(), &config, &outside, &clock);
    // The first op has no run yet. It still gets every tool.
    let first = daemon
        .handle_request(UID, request("p-1", "use send {}"))
        .await;
    assert_eq!(reply_text(&first), "got: done");
    daemon.tick().await.unwrap();
    // A later op takes the next run, which the daemon names first.
    let second = daemon
        .handle_request(UID, request("p-2", "use draft {}"))
        .await;
    assert_eq!(reply_text(&second), "got: done");
    assert_eq!(outside.calls(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_op_just_before_a_tick_keeps_every_tool() {
    let dir = tempfile::tempdir().unwrap();
    let outside = Outside::default();
    let config = tick_config(TickWrites::Workspace, "use send {}");
    let (mut daemon, clock) = noon(dir.path(), &config, &outside).await;
    // The heartbeat is due in two seconds. The tick may take the run that
    // the op expects, so the op names its run when it asks for its first
    // tool (issue #370).
    clock.set("2026-11-14T12:59:58Z");
    let near = daemon
        .handle_request(UID, request("p-2", "use send {}"))
        .await;
    assert_eq!(reply_text(&near), "got: done");
    assert_eq!(outside.calls(), 1);
    // The tick itself still gets the tick rule.
    run_the_tick(&mut daemon, &clock).await;
    assert_eq!(outside.calls(), 1, "the tick sent");
    let later = daemon
        .handle_request(UID, request("p-3", "use send {}"))
        .await;
    assert_eq!(reply_text(&later), "got: done");
}

#[cfg(all(feature = "self-debug", feature = "subthreads"))]
#[tokio::test(flavor = "multi_thread")]
async fn only_workspace_denials_name_the_workspace_grant() {
    for (prompt, workspace) in [
        (r#"use delete_file {"path":"probe.md"}"#, true),
        (r#"use take_thread_files {"thread":1}"#, true),
        ("use send {}", false),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let config = tick_config(TickWrites::None, prompt);
        let clock = HandClock::at("2026-11-14T12:00:00Z");
        let hand = clock.clone();
        let extras = Extras {
            mcp: Outside::default().tools(),
            hosts_threads: true,
            ..Extras::default()
        };
        let mut daemon = Daemon::open_with(
            &dir.path().join("lg.db"),
            &config,
            Arc::new(MemoryModel::default()),
            UID,
            false,
            extras,
        )
        .unwrap()
        .with_clock(move || hand.now());
        let stores = Arc::clone(daemon.kit.stores.as_ref().unwrap());
        stores.add_idea("k", "Docs", "Links rot.", 1).unwrap();
        daemon.tick().await.unwrap();
        run_the_tick(&mut daemon, &clock).await;
        let outcome = &stores.recent_ticks(1).unwrap()[0].outcome;
        assert!(outcome.contains("denied by policy"), "{prompt}: {outcome}");
        assert_eq!(
            outcome.contains("[permissions] unattended"),
            workspace,
            "{prompt}: {outcome}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn ticks_stay_read_only_by_default() {
    let dir = tempfile::tempdir().unwrap();
    let outside = Outside::default();
    let config = tick_config(TickWrites::None, "use send {}");
    let (mut daemon, clock) = noon(dir.path(), &config, &outside).await;
    run_the_tick(&mut daemon, &clock).await;
    assert_eq!(outside.calls(), 0);
    // With the key off, a person near a tick still gets every tool.
    clock.set("2026-11-14T13:59:58Z");
    let answer = daemon
        .handle_request(UID, request("p-2", "use send {}"))
        .await;
    assert_eq!(reply_text(&answer), "got: done");
}

/// A message that the engine took before runs no op. So it names no run,
/// or the tick that takes that run would get every tool.
#[tokio::test(flavor = "multi_thread")]
async fn a_duplicate_message_names_no_run() {
    let dir = tempfile::tempdir().unwrap();
    let outside = Outside::default();
    let config = tick_config(TickWrites::Workspace, "use send {}");
    let (mut daemon, clock) = noon(dir.path(), &config, &outside).await;
    clock.set("2026-11-14T12:30:00Z");
    let again = daemon
        .handle_request(
            UID,
            request(
                "p-1",
                r#"use plan {"action": "add_idea", "title": "Docs", "body": "Links rot."}"#,
            ),
        )
        .await;
    assert!(
        matches!(again, Response::Duplicate { .. }),
        "not a duplicate"
    );
    run_the_tick(&mut daemon, &clock).await;
    assert_eq!(outside.calls(), 0, "the tick took the run of the duplicate");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tick_calls_a_named_tool_up_to_its_cap() {
    let dir = tempfile::tempdir().unwrap();
    let outside = Outside::default();
    let mut config = tick_config(TickWrites::Workspace, "use send {}");
    name_with_cap(&mut config, "send", 1);
    let (mut daemon, clock) = noon(dir.path(), &config, &outside).await;
    run_the_tick(&mut daemon, &clock).await;
    assert_eq!(
        outside.sends.load(Ordering::SeqCst),
        1,
        "the named tool ran"
    );
    // The next heartbeat is in the same day, so the cap holds.
    run_the_tick_at(&mut daemon, &clock, "2026-11-14T14:00:01Z").await;
    assert_eq!(
        outside.sends.load(Ordering::SeqCst),
        1,
        "a tick passed the cap"
    );
    #[cfg(feature = "self-debug")]
    {
        let stores = Arc::clone(daemon.kit.stores.as_ref().unwrap());
        let outcome = stores.recent_ticks(1).unwrap()[0].outcome.clone();
        assert!(outcome.contains("which is its cap"), "{outcome}");
    }
    // A person is never held to the cap of a tick.
    clock.set("2026-11-14T14:30:00Z");
    let answer = daemon
        .handle_request(UID, request("p-2", "use send {}"))
        .await;
    assert_eq!(reply_text(&answer), "got: done");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_named_tool_leaves_each_other_tool_refused() {
    let dir = tempfile::tempdir().unwrap();
    let outside = Outside::default();
    let mut config = tick_config(TickWrites::Workspace, "use draft {}");
    name_with_cap(&mut config, "send", 5);
    let (mut daemon, clock) = noon(dir.path(), &config, &outside).await;
    run_the_tick(&mut daemon, &clock).await;
    assert_eq!(outside.calls(), 0, "the tick ran a tool that no one named");
}

/// A model that keeps each request that it gets, and answers as
/// [`MemoryModel`].
#[derive(Debug, Default)]
struct Kept {
    inner: MemoryModel,
    requests: std::sync::Mutex<Vec<autumn_harvest_agent::ChatRequest>>,
}

impl Kept {
    fn requests(&self) -> Vec<autumn_harvest_agent::ChatRequest> {
        self.requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Whether `request` is a request of a tick: a user turn starts with
    /// the mark of a tick.
    fn of_a_tick(request: &autumn_harvest_agent::ChatRequest) -> bool {
        request
            .messages
            .iter()
            .filter(|message| message.role == autumn_harvest_agent::ChatRole::User)
            .any(|message| crate::wake::is_tick(&MemoryModel::text(message)))
    }

    /// The first request of a tick, and the first request of a chat op
    /// with tools.
    fn tick_and_chat(
        &self,
    ) -> (
        autumn_harvest_agent::ChatRequest,
        autumn_harvest_agent::ChatRequest,
    ) {
        let requests = self.requests();
        let tick = requests.iter().find(|request| Self::of_a_tick(request));
        let chat = requests
            .iter()
            .find(|request| !request.tools.is_empty() && !Self::of_a_tick(request));
        (
            tick.expect("a tick called the model").clone(),
            chat.expect("a chat called the model").clone(),
        )
    }
}

impl AgentModel for Kept {
    fn chat<'a>(
        &'a self,
        request: &'a autumn_harvest_agent::ChatRequest,
    ) -> autumn_harvest_agent::BoxFuture<
        'a,
        Result<autumn_harvest_agent::ChatResponse, autumn_harvest_agent::AgentError>,
    > {
        self.requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(request.clone());
        self.inner.chat(request)
    }
}

/// With no `[compaction]`, a tick gets no memory tool from the engine. The
/// tools of a tick still match the tools of a chat byte for byte, so the
/// two share the cache from byte 0 (ADR `a-tick-shows-the-chat-tools`).
#[cfg(feature = "claude")]
#[tokio::test(flavor = "multi_thread")]
async fn a_tick_sends_the_tools_of_a_chat() {
    let dir = tempfile::tempdir().unwrap();
    let outside = Outside::default();
    let mut config = tick_config(TickWrites::None, "check in");
    config.compaction = None;
    let model = Arc::new(Kept::default());
    let (mut daemon, clock) = noon_on(
        dir.path(),
        &config,
        &outside,
        Arc::clone(&model) as Arc<dyn AgentModel>,
    )
    .await;
    run_the_tick(&mut daemon, &clock).await;
    let (tick, chat) = model.tick_and_chat();
    let tools = |request: &autumn_harvest_agent::ChatRequest| {
        littleguy_models::claude::request_body(
            request,
            "claude-opus-5-5",
            littleguy_models::CacheTtl::OneHour,
            |_, _| None,
        )["tools"]
            .to_string()
    };
    assert_eq!(
        chat.tools[0].name,
        autumn_harvest_agent::memory::MEMORY_TOOL,
        "a chat carries the memory tool first"
    );
    assert_eq!(tools(&tick), tools(&chat));
}

/// The memory tool that a tick sees does not run there. The engine knows
/// no memory tool in a run with no memory scope, so the call fails and
/// writes nothing. A read-only tick refuses the unknown tool in the
/// decision. A tick that may write its workspace refuses it at the call.
#[tokio::test(flavor = "multi_thread")]
async fn a_tick_that_calls_memory_writes_nothing() {
    for (writes, refusal) in [
        (TickWrites::None, "this run may only call known tools"),
        (TickWrites::Workspace, "unknown tool"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let outside = Outside::default();
        let mut config = tick_config(writes, "remember a tick wrote this");
        // Compaction would give the tick the memory flag (ADR 0043).
        config.compaction = Some(littleguy_core::CompactionConfig {
            enabled: false,
            ..littleguy_core::CompactionConfig::default()
        });
        let model = Arc::new(Kept::default());
        let (mut daemon, clock) = noon_on(
            dir.path(),
            &config,
            &outside,
            Arc::clone(&model) as Arc<dyn AgentModel>,
        )
        .await;
        run_the_tick(&mut daemon, &clock).await;
        drop(daemon);
        assert!(
            notes(&dir.path().join("lg.db")).is_empty(),
            "the tick wrote with {writes:?}"
        );
        // The tick saw the tool, called it, and read a refusal.
        let requests = model.requests();
        let tick = requests
            .iter()
            .find(|request| Kept::of_a_tick(request))
            .expect("a tick called the model");
        assert_eq!(
            tick.tools[0].name,
            autumn_harvest_agent::memory::MEMORY_TOOL
        );
        let refused = requests
            .iter()
            .filter(|request| Kept::of_a_tick(request))
            .flat_map(|request| &request.messages)
            .flat_map(|message| &message.content)
            .any(|part| {
                matches!(
                    part,
                    autumn_harvest_agent::ContentPart::ToolResult { content, .. }
                        if content.contains(refusal)
                )
            });
        assert!(refused, "the tick read no refusal with {writes:?}");
    }
}

/// A call through `execute_tool`, as the catalog lens unwraps it (ADR
/// `tools-behind-a-catalog`).
#[cfg(feature = "catalog")]
const EXECUTE_SEND: &str = r#"use execute_tool {"name": "send", "arguments": {}}"#;

/// [`EXECUTE_SEND`] with the extra wrapper that the lens takes off.
#[cfg(feature = "catalog")]
const EXECUTE_SEND_TWICE: &str =
    r#"use execute_tool {"name": "execute_tool", "arguments": {"name": "send", "arguments": {}}}"#;

/// A tick cannot act outside. A call through `execute_tool` meets the same
/// rule as a call by name.
#[cfg(feature = "catalog")]
#[tokio::test(flavor = "multi_thread")]
async fn a_tick_cannot_act_outside_through_execute_tool() {
    for prompt in [EXECUTE_SEND, EXECUTE_SEND_TWICE] {
        Box::pin(a_tick_cannot_act_outside_with(prompt)).await;
    }
}

#[cfg(feature = "catalog")]
async fn a_tick_cannot_act_outside_with(prompt: &str) {
    let dir = tempfile::tempdir().unwrap();
    let outside = Outside::default();
    let config = tick_config(TickWrites::Workspace, prompt);
    let (mut daemon, clock) = noon(dir.path(), &config, &outside).await;
    run_the_tick(&mut daemon, &clock).await;
    assert_eq!(outside.calls(), 0, "the tick sent");
    #[cfg(feature = "self-debug")]
    {
        let stores = Arc::clone(daemon.kit.stores.as_ref().unwrap());
        let outcome = stores.recent_ticks(1).unwrap()[0].outcome.clone();
        // The rule of the tick refused `send`. `execute_tool` did not.
        assert!(outcome.contains("has not named this tool"), "{outcome}");
        assert!(!outcome.contains("execute_tool"), "{outcome}");
    }
    // A person still sends through the catalog.
    clock.set("2026-11-14T13:30:00Z");
    let answer = daemon.handle_request(UID, request("p-2", prompt)).await;
    assert_eq!(reply_text(&answer), "got: done");
}

/// The cap of a named tool stays exact through `execute_tool`.
#[cfg(feature = "catalog")]
#[tokio::test(flavor = "multi_thread")]
async fn a_tick_cap_holds_through_execute_tool() {
    let dir = tempfile::tempdir().unwrap();
    let outside = Outside::default();
    let mut config = tick_config(TickWrites::Workspace, EXECUTE_SEND);
    name_with_cap(&mut config, "send", 1);
    let (mut daemon, clock) = noon(dir.path(), &config, &outside).await;
    run_the_tick(&mut daemon, &clock).await;
    assert_eq!(
        outside.sends.load(Ordering::SeqCst),
        1,
        "the named tool ran"
    );
    run_the_tick_at(&mut daemon, &clock, "2026-11-14T14:00:01Z").await;
    assert_eq!(
        outside.sends.load(Ordering::SeqCst),
        1,
        "a tick passed the cap"
    );
    #[cfg(feature = "self-debug")]
    {
        let stores = Arc::clone(daemon.kit.stores.as_ref().unwrap());
        let outcome = stores.recent_ticks(1).unwrap()[0].outcome.clone();
        assert!(outcome.contains("which is its cap"), "{outcome}");
    }
}

/// A tick under `enforce`: the notes and a read ask nothing new, because
/// each read tool has a waiver (ADR `the-owner-undoes-a-step`). A second
/// read asks until autumn-harvest#3191 changes the pivot rule.
#[cfg(all(feature = "reversibility", feature = "notes"))]
#[tokio::test(flavor = "multi_thread")]
async fn a_tick_under_enforce_writes_and_reads_notes_without_an_ask() {
    let dir = tempfile::tempdir().unwrap();
    let outside = Outside::default();
    let mut config = tick_config(TickWrites::Workspace, "tidy the notes");
    config.tools.catalog = Some(false);
    config.reversibility = Some(littleguy_core::ReversibilityConfig {
        mode: littleguy_core::ReversibilityMode::Enforce,
    });
    let model = undo::Scripted::new([
        // The op of `noon_on`.
        undo::done(),
        undo::write("n1", "coffee"),
        undo::call("r1", "read_note", serde_json::json!({"name": "drinks"})),
        undo::done(),
    ]);
    let (mut daemon, clock) = noon_on(
        dir.path(),
        &config,
        &outside,
        Arc::clone(&model) as Arc<dyn AgentModel>,
    )
    .await;
    let stores = Arc::clone(daemon.kit.stores.as_ref().unwrap());
    // An open idea gives the heartbeat work.
    stores.add_idea("k", "Docs", "Links rot.", 1).unwrap();
    run_the_tick(&mut daemon, &clock).await;
    assert_eq!(stores.open_approvals().unwrap(), Vec::new(), "no new wait");
    assert_eq!(stores.note("drinks").unwrap().unwrap().text, "coffee");
    assert_eq!(model.asked(), 4, "each call of the tick ran");
    assert!(!model.answered("denied"), "no call was refused");
    assert!(model.answered("coffee"), "the read got the note");
}

/// A tick under `enforce` that the owner lets write the workspace writes
/// its files with no ask, as it does under `off`. Without that permission
/// the write is still refused (ADR `a-file-write-takes-back-itself`).
#[cfg(all(feature = "reversibility", feature = "notes"))]
#[tokio::test(flavor = "multi_thread")]
async fn a_tick_under_enforce_writes_files_only_with_the_permission() {
    for (writes, kept) in [(TickWrites::Workspace, true), (TickWrites::None, false)] {
        let dir = tempfile::tempdir().unwrap();
        let outside = Outside::default();
        let mut config = tick_config(writes, "tidy the files");
        config.tools.catalog = Some(false);
        config.reversibility = Some(littleguy_core::ReversibilityConfig {
            mode: littleguy_core::ReversibilityMode::Enforce,
        });
        let write = |id: &str, path: &str| {
            let input = serde_json::json!({"path": path, "text": "tidy"});
            undo::call(id, "write_file", input)
        };
        let model = undo::Scripted::new([
            // The op of `noon_on`.
            undo::done(),
            write("f1", "one.md"),
            write("f2", "two.md"),
            undo::done(),
        ]);
        let model = Arc::clone(&model) as Arc<dyn AgentModel>;
        let (mut daemon, clock) = noon_on(dir.path(), &config, &outside, model).await;
        let stores = Arc::clone(daemon.kit.stores.as_ref().unwrap());
        // An open idea gives the heartbeat work.
        stores.add_idea("k", "Docs", "Links rot.", 1).unwrap();
        run_the_tick(&mut daemon, &clock).await;
        assert_eq!(stores.open_approvals().unwrap(), Vec::new(), "no new wait");
        let found = files(&mut daemon).await;
        assert_eq!(found.contains(&String::from("one.md")), kept, "{found:?}");
        assert_eq!(found.contains(&String::from("two.md")), kept, "{found:?}");
    }
}

/// A model that never ends the op of a person: each turn says some text and
/// calls a tool. The first turn moves the clock past the next heartbeat,
/// so the tick runs in the same drive. The tick answers at once.
#[derive(Debug)]
struct SlowTask(HandClock);

impl AgentModel for SlowTask {
    fn chat<'a>(
        &'a self,
        request: &'a autumn_harvest_agent::ChatRequest,
    ) -> autumn_harvest_agent::BoxFuture<
        'a,
        Result<autumn_harvest_agent::ChatResponse, autumn_harvest_agent::AgentError>,
    > {
        use autumn_harvest_agent::{ChatRole, ContentPart, StopReason};
        // The newest of the task and the tick is the op that runs.
        let ticks = request
            .messages
            .iter()
            .rev()
            .filter(|message| message.role == ChatRole::User)
            .map(MemoryModel::text)
            .find_map(|text| {
                let tick = crate::wake::is_tick(&text);
                (tick || text.contains("a big task")).then_some(tick)
            })
            .unwrap_or_default();
        let (content, stop_reason) = if ticks {
            let text = String::from("The tick is done.");
            (vec![ContentPart::Text(text)], StopReason::EndTurn)
        } else {
            self.0.set("2026-11-14T13:00:01Z");
            (
                vec![
                    ContentPart::Text(String::from("Half done.")),
                    ContentPart::ToolCall {
                        id: String::from("call-1"),
                        name: String::from("list_files"),
                        arguments: serde_json::json!({}),
                    },
                ],
                StopReason::ToolUse,
            )
        };
        Box::pin(async move {
            Ok(autumn_harvest_agent::ChatResponse {
                content,
                stop_reason,
                usage: autumn_harvest_agent::TokenUsage::new(3, 1),
            })
        })
    }
}

/// `lg run` reads how its own op stopped, also when a heartbeat runs right
/// after the op in the same drive. The state then names the stop of the
/// heartbeat.
#[tokio::test(flavor = "multi_thread")]
async fn an_op_keeps_its_stop_when_a_tick_shares_its_drive() {
    use autumn_harvest_agent::AgentStop;
    let dir = tempfile::tempdir().unwrap();
    let outside = Outside::default();
    let mut config = tick_config(TickWrites::Workspace, "Look around.");
    config.max_steps = Some(1);
    let (daemon, _) = noon(dir.path(), &config, &outside).await;
    drop(daemon);
    let clock = HandClock::at("2026-11-14T12:00:10Z");
    let model = Arc::new(SlowTask(clock.clone()));
    let mut daemon = open_on(dir.path(), &config, &outside, &clock, model).finishing_ops();
    let before = daemon.state().await.unwrap().unwrap();
    daemon
        .handle_request(UID, request("p-2", "a big task"))
        .await;
    let after = daemon.state().await.unwrap().unwrap();
    assert_eq!(
        after.segments,
        before.segments + 2,
        "the tick shared the drive"
    );
    assert_eq!(after.last_stop, Some(AgentStop::Completed));
    assert_eq!(daemon.op_stop(), Some(AgentStop::StepsExhausted));
}

/// A heartbeat can come due after the daemon reads the state and before the
/// message goes out, such as while the gate asks its model. Then the first
/// segment after that state is the heartbeat, not the op.
#[tokio::test(flavor = "multi_thread")]
async fn an_op_keeps_its_stop_when_a_tick_runs_before_it() {
    use autumn_harvest_agent::AgentStop;
    let dir = tempfile::tempdir().unwrap();
    let outside = Outside::default();
    let mut config = tick_config(TickWrites::Workspace, "Look around.");
    config.max_steps = Some(1);
    let (daemon, _) = noon(dir.path(), &config, &outside).await;
    drop(daemon);
    let clock = HandClock::at("2026-11-14T12:00:10Z");
    let model = Arc::new(SlowTask(clock.clone()));
    let mut daemon = open_on(dir.path(), &config, &outside, &clock, model).finishing_ops();
    let before = daemon.state().await.unwrap().unwrap();
    clock.set("2026-11-14T13:00:01Z");
    daemon
        .handle_request(UID, request("p-2", "a big task"))
        .await;
    let after = daemon.state().await.unwrap().unwrap();
    assert_eq!(after.segments, before.segments + 2, "the tick ran first");
    assert_eq!(after.ticks, before.ticks + 1);
    assert_eq!(after.last_stop, Some(AgentStop::StepsExhausted));
    let id = daemon.routing.assistant().clone();
    assert_eq!(
        daemon.stop_beside_ticks(&id, Some(&before), &after),
        Some(AgentStop::StepsExhausted)
    );
}

/// A server tool that reads and one that sends. Both wait in the catalog,
/// and the name of each is a word of the idea that [`noon`] files.
#[cfg(all(feature = "gate", feature = "catalog"))]
fn catalog_tools() -> Vec<Arc<dyn Tool>> {
    [
        ("docs_read", ToolEffect::ReadOnly),
        ("docs_send", ToolEffect::External),
    ]
    .map(|(name, effect)| {
        let tool = FnTool::new(name, "A test tool.", serde_json::json!({}), |_| async {
            Ok(serde_json::Value::String(String::from("done")))
        })
        .effect(effect);
        Arc::new(tool) as Arc<dyn Tool>
    })
    .to_vec()
}

/// Runs the heartbeat of 13:00 with `prompt` and a word gate. Returns the
/// transcript and the rows of the load log.
#[cfg(all(feature = "gate", feature = "catalog"))]
async fn a_gated_tick(prompt: &str) -> (String, Vec<littleguy_stores::gate_log::LoadStats>) {
    let dir = tempfile::tempdir().unwrap();
    let mut config = tick_config(TickWrites::Workspace, prompt);
    let gated = "owner = \"mark\"\n[gate]\nbackend = \"words\"";
    config.gate = Config::parse(gated).unwrap().gate;
    let clock = HandClock::at("2026-11-14T12:00:00Z");
    let extras = Extras {
        mcp: catalog_tools(),
        ..Extras::default()
    };
    let hand = clock.clone();
    let model = Arc::new(MemoryModel::default());
    let db = dir.path().join("lg.db");
    let mut daemon = Daemon::open_with(&db, &config, model, UID, false, extras)
        .unwrap()
        .with_clock(move || hand.now());
    daemon.tick().await.unwrap();
    let idea = r#"use plan {"action": "add_idea", "title": "Docs", "body": "Links rot."}"#;
    daemon.handle_request(UID, request("p-1", idea)).await;
    run_the_tick(&mut daemon, &clock).await;
    // The next arms read the state again, and count no tick twice.
    daemon.tick().await.unwrap();
    let state = sqlite::state(&daemon.rt, daemon.routing.assistant())
        .await
        .unwrap()
        .unwrap();
    let stores = Arc::clone(daemon.kit.stores.as_ref().unwrap());
    let rows = stores.load_stats(0, 20).unwrap();
    let ticks = rows
        .into_iter()
        .filter(|row| row.fingerprint.starts_with("tick/"));
    (
        serde_json::to_string(&state.transcript).unwrap(),
        ticks.collect(),
    )
}

/// ADR `a-tick-asks-the-gate-too`: the heartbeat reads an idea, and the
/// gate names the tool that fits it. It never names a tool that the tick
/// may not call.
#[cfg(all(feature = "gate", feature = "catalog"))]
#[tokio::test(flavor = "multi_thread")]
async fn a_heartbeat_reads_what_fits_its_work() {
    let (transcript, rows) = Box::pin(a_gated_tick(r#"use list_plans {"idea": 1}"#)).await;
    assert!(
        transcript.contains("Tools that fit this work: `docs_read`."),
        "{transcript}"
    );
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert!(rows[0].fingerprint.starts_with("tick/words/"));
    assert_eq!(rows[0].name, "docs_read");
    assert_eq!((rows[0].routed, rows[0].loaded), (1, 0));
}

/// A heartbeat that never opens its plans asks no gate.
#[cfg(all(feature = "gate", feature = "catalog"))]
#[tokio::test(flavor = "multi_thread")]
async fn a_heartbeat_that_reads_no_plan_asks_no_gate() {
    let (transcript, rows) = Box::pin(a_gated_tick("check in")).await;
    assert!(!transcript.contains("fit this work"), "{transcript}");
    assert_eq!(rows, Vec::new());
}
