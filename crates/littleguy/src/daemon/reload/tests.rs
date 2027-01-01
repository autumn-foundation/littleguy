#[cfg(feature = "catalog")]
use std::collections::BTreeSet;
use std::sync::Mutex;

use autumn_harvest_agent::{
    AgentError, BoxFuture, ChatRequest, ChatResponse, ChatRole, ContentPart, StopReason, TokenUsage,
};

use super::*;
use crate::protocol::Request;

const UID: u32 = 1000;

/// A model that keeps the system text and the tool names of each call.
#[derive(Debug, Default)]
struct Recorder {
    systems: Mutex<Vec<String>>,
    tools: Mutex<Vec<Vec<String>>>,
}

impl Recorder {
    fn last_system(&self) -> String {
        self.systems
            .lock()
            .unwrap()
            .last()
            .cloned()
            .unwrap_or_default()
    }
}

impl AgentModel for Recorder {
    fn chat<'a>(
        &'a self,
        request: &'a ChatRequest,
    ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        let system: String = request
            .messages
            .iter()
            .filter(|message| message.role == ChatRole::System)
            .flat_map(|message| &message.content)
            .filter_map(|part| match part {
                ContentPart::Text(text) => Some(text.as_str()),
                _ => None,
            })
            .collect();
        self.systems.lock().unwrap().push(system);
        self.tools
            .lock()
            .unwrap()
            .push(request.tools.iter().map(|tool| tool.name.clone()).collect());
        Box::pin(async {
            Ok(ChatResponse {
                content: vec![ContentPart::Text(String::from("ok"))],
                stop_reason: StopReason::EndTurn,
                usage: TokenUsage::new(1, 1),
            })
        })
    }
}

fn chat(id: &str) -> Request {
    Request::Chat {
        message_id: String::from(id),
        text: String::from("hi"),
    }
}

fn write(file: &Path, text: &str) {
    std::fs::write(file, format!("owner = \"mark\"\n{text}")).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reload_applies_the_system_prompt_to_the_next_chat() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("lg.toml");
    write(&file, "system = \"You are the old prompt.\"");
    let config = Config::load(&file).unwrap();
    let model = Arc::new(Recorder::default());
    let mut daemon = Daemon::open(
        &dir.path().join("lg.db"),
        &config,
        Arc::clone(&model) as Arc<dyn AgentModel>,
        UID,
        false,
    )
    .unwrap()
    .with_config_file(file.clone(), None);
    daemon.handle_request(UID, chat("m1")).await;
    assert!(model.last_system().contains("the old prompt"));

    write(
        &file,
        "system = \"You are the new prompt.\"\n[ui]\nbind = \"127.0.0.1:9999\"",
    );
    let answer = daemon.handle_request(UID, Request::Reload).await;
    assert_eq!(
        answer,
        Response::Reloaded {
            applied: vec![String::from("system")],
            restart: vec![String::from("ui")],
            notes: Vec::new(),
            held: None,
        }
    );
    assert!(daemon.config().system.contains("the new prompt"));
    assert_eq!(daemon.config().ui, config.ui);
    // The run after m1 read the old profile at its start. The engine reads
    // the profile again, so the next chat uses the new prompt.
    daemon.handle_request(UID, chat("m2")).await;
    assert!(model.last_system().contains("the new prompt"));
    assert_eq!(
        model.last_system().contains("Do not copy the write date"),
        cfg!(feature = "fact-conflicts")
    );

    // The same file again changes nothing that runs.
    let again = daemon.handle_request(UID, Request::Reload).await;
    assert_eq!(
        again,
        Response::Reloaded {
            applied: Vec::new(),
            restart: vec![String::from("ui")],
            notes: Vec::new(),
            held: None,
        }
    );
}

/// An owner who adds an old key and reloads reads what to write instead,
/// and the grant of the old key applies (issue #370).
#[tokio::test(flavor = "multi_thread")]
async fn a_reload_names_each_retired_key() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("lg.toml");
    write(&file, "");
    let config = Config::load(&file).unwrap();
    let model = Arc::new(Recorder::default()) as Arc<dyn AgentModel>;
    let mut daemon = Daemon::open(&dir.path().join("lg.db"), &config, model, UID, false)
        .unwrap()
        .with_config_file(file.clone(), None);
    write(&file, "[tools]\ntick_writes = \"workspace\"");
    let answer = daemon.handle_request(UID, Request::Reload).await;
    let Response::Reloaded { applied, notes, .. } = answer else {
        panic!("no reload");
    };
    assert!(
        applied.contains(&String::from("permissions")),
        "the old key granted nothing"
    );
    assert_eq!(notes.len(), 1);
    assert!(notes[0].contains("[permissions] unattended"));
    assert!(daemon.config().permissions.workspace);
}

/// The engine reloads the profile of a paused assistant. The assistant
/// stays paused, and a later chat uses the new prompt.
#[tokio::test(flavor = "multi_thread")]
async fn a_reload_keeps_a_paused_assistant_paused() {
    use autumn_harvest_agent::{AgentOp, AgentStatus, Control};

    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("lg.toml");
    write(&file, "system = \"You are the old prompt.\"");
    let config = Config::load(&file).unwrap();
    let model = Arc::new(Recorder::default());
    let mut daemon = Daemon::open(
        &dir.path().join("lg.db"),
        &config,
        Arc::clone(&model) as Arc<dyn AgentModel>,
        UID,
        false,
    )
    .unwrap()
    .with_config_file(file.clone(), None);
    daemon.handle_request(UID, chat("m1")).await;
    let id = daemon.routing.assistant().clone();
    let pause = AgentOp::Control(Control::Pause { reason: None });
    sqlite::send(&mut daemon.rt, &id, &pause, Some("pause-1")).unwrap();
    sqlite::drive(&mut daemon.rt, &id).await.unwrap();

    write(&file, "system = \"You are the new prompt.\"");
    let answer = daemon.handle_request(UID, Request::Reload).await;
    assert!(matches!(answer, Response::Reloaded { .. }), "no reload");
    let before = sqlite::current_run(&daemon.rt, &id).unwrap();
    daemon.reload_profile().await.unwrap();
    // A good reload ends the run, so a new run reads the new profile.
    let after = sqlite::current_run(&daemon.rt, &id).unwrap();
    assert!(after.is_some());
    assert_ne!(before, after, "no profile reload went to the engine");
    let state = sqlite::state(&daemon.rt, &id).await.unwrap().unwrap();
    assert!(
        matches!(state.status, AgentStatus::Paused { .. }),
        "the reload resumed the assistant: {:?}",
        state.status
    );
    assert_eq!(state.last_error, None, "the profile reload failed");
    assert!(!daemon.reload_due);
}

/// The engine replays the profile read of a run, also after a restart. A
/// start tells the engine to read the profile again.
#[tokio::test(flavor = "multi_thread")]
async fn a_restart_applies_the_system_prompt_to_the_next_chat() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lg.db");
    let file = dir.path().join("lg.toml");
    let model = Arc::new(Recorder::default());
    write(&file, "system = \"You are the old prompt.\"");
    let config = Config::load(&file).unwrap();
    let mut daemon = Daemon::open(
        &db,
        &config,
        Arc::clone(&model) as Arc<dyn AgentModel>,
        UID,
        false,
    )
    .unwrap();
    daemon.handle_request(UID, chat("m1")).await;
    assert!(model.last_system().contains("the old prompt"));
    drop(daemon);

    write(&file, "system = \"You are the new prompt.\"");
    let config = Config::load(&file).unwrap();
    let mut daemon = Daemon::open(
        &db,
        &config,
        Arc::clone(&model) as Arc<dyn AgentModel>,
        UID,
        false,
    )
    .unwrap();
    daemon.handle_request(UID, chat("m2")).await;
    assert!(model.last_system().contains("the new prompt"));
}

/// With no run yet, the reload sends no op. The first chat starts a run,
/// and that run reads the new profile.
#[tokio::test(flavor = "multi_thread")]
async fn a_reload_before_the_first_chat_sends_no_op() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("lg.toml");
    write(&file, "system = \"You are the old prompt.\"");
    let config = Config::load(&file).unwrap();
    let model = Arc::new(Recorder::default());
    let mut daemon = Daemon::open(
        &dir.path().join("lg.db"),
        &config,
        Arc::clone(&model) as Arc<dyn AgentModel>,
        UID,
        false,
    )
    .unwrap()
    .with_config_file(file.clone(), None);
    write(&file, "system = \"You are the new prompt.\"");
    let answer = daemon.handle_request(UID, Request::Reload).await;
    assert!(matches!(answer, Response::Reloaded { .. }), "no reload");
    daemon.reload_profile().await.unwrap();
    let id = daemon.routing.assistant().clone();
    assert_eq!(sqlite::current_run(&daemon.rt, &id).unwrap(), None);
    assert_eq!(daemon.reloads, 0, "an op went out with no run");
    assert!(!daemon.reload_due);
    daemon.handle_request(UID, chat("m1")).await;
    assert!(model.last_system().contains("the new prompt"));
}

/// Issue 268: a reload keeps the sandbox of the start. A new toolchain on
/// the host waits for a restart, and the reload names it.
#[cfg(all(feature = "sandbox", target_os = "linux"))]
#[tokio::test(flavor = "multi_thread")]
async fn a_new_host_toolchain_waits_for_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("lg.toml");
    write(
        &file,
        "[sandbox]\nbackend = \"process\"\napprove = \"always\"\ntoolchains = [\"rust\"]",
    );
    let config = Config::load(&file).unwrap();
    let home = tempfile::tempdir().unwrap();
    let rustup = crate::sandbox::FakeRustup::new(home.path());
    rustup.set_default("stable");
    let mut daemon = Daemon::open(
        &dir.path().join("lg.db"),
        &config,
        Arc::new(Recorder::default()) as Arc<dyn AgentModel>,
        UID,
        false,
    )
    .unwrap()
    .with_config_file(file.clone(), None)
    .with_toolchains(rustup.watch(config.sandbox.as_ref()));
    let unchanged = Response::Reloaded {
        applied: Vec::new(),
        restart: Vec::new(),
        notes: Vec::new(),
        held: None,
    };
    assert_eq!(daemon.handle_request(UID, Request::Reload).await, unchanged);

    rustup.set_default("1.99.1");
    let answer = daemon.handle_request(UID, Request::Reload).await;
    assert_eq!(
        answer,
        Response::Reloaded {
            applied: Vec::new(),
            restart: vec![String::from(crate::sandbox::NEW_TOOLCHAIN)],
            notes: Vec::new(),
            held: None,
        }
    );
    assert_eq!(daemon.config(), &config);

    // A live section applies at once, and the new toolchain still waits.
    write(
        &file,
        "[sandbox]\nbackend = \"process\"\napprove = \"always\"\ntoolchains = [\"rust\"]\n\
         [approvals]\ntimeout_secs = 120",
    );
    let answer = daemon.handle_request(UID, Request::Reload).await;
    assert_eq!(
        answer,
        Response::Reloaded {
            applied: vec![String::from("approvals")],
            restart: vec![String::from(crate::sandbox::NEW_TOOLCHAIN)],
            notes: Vec::new(),
            held: None,
        }
    );
    assert_eq!(daemon.config().approvals.timeout_secs, 120);

    // With the toolchain of the start again, nothing waits.
    rustup.set_default("stable");
    assert_eq!(daemon.handle_request(UID, Request::Reload).await, unchanged);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bad_file_keeps_the_running_config() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("lg.toml");
    write(&file, "system = \"You are the old prompt.\"");
    let config = Config::load(&file).unwrap();
    let mut daemon = Daemon::open(
        &dir.path().join("lg.db"),
        &config,
        Arc::new(Recorder::default()) as Arc<dyn AgentModel>,
        UID,
        false,
    )
    .unwrap()
    .with_config_file(file.clone(), None);
    write(&file, "window = 0");
    let answer = daemon.handle_request(UID, Request::Reload).await;
    assert!(
        matches!(answer, Response::Error { .. }),
        "a bad file applied"
    );
    assert_eq!(daemon.config(), &config);

    // A brief with a bad schedule does not build, so nothing changes.
    write(&file, "[brief]\nschedule = \"99 7 * * *\"");
    let answer = daemon.handle_request(UID, Request::Reload).await;
    assert!(
        matches!(answer, Response::Error { .. }),
        "a bad brief applied"
    );
    assert_eq!(daemon.config(), &config);

    // Only the owner may reload.
    let answer = daemon.handle_request(UID + 1, Request::Reload).await;
    assert!(
        matches!(answer, Response::Error { .. }),
        "a stranger reloaded"
    );
}

/// Issue 123: a file that names no owner reloads with the default owner of
/// the start. So the reload reports no owner change.
#[tokio::test(flavor = "multi_thread")]
async fn a_file_without_owner_reloads_with_the_default_owner() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("lg.toml");
    std::fs::write(&file, "system = \"You are the old prompt.\"").unwrap();
    let config = Config::load_with_owner(&file, Some("snag")).unwrap();
    let mut daemon = Daemon::open(
        &dir.path().join("lg.db"),
        &config,
        Arc::new(Recorder::default()) as Arc<dyn AgentModel>,
        UID,
        false,
    )
    .unwrap()
    .with_config_file(file.clone(), Some(String::from("snag")));
    std::fs::write(&file, "system = \"You are the new prompt.\"").unwrap();
    let answer = daemon.handle_request(UID, Request::Reload).await;
    assert_eq!(
        answer,
        Response::Reloaded {
            applied: vec![String::from("system")],
            restart: Vec::new(),
            notes: Vec::new(),
            held: None,
        }
    );
    assert_eq!(daemon.config().owner.as_str(), "snag");
    assert!(daemon.config().system.contains("the new prompt"));
}

/// A reload keeps the owner of the start. A change of the `owner` key, in
/// either direction, waits for a restart.
#[tokio::test(flavor = "multi_thread")]
async fn a_change_of_the_owner_key_waits_for_a_restart() {
    for (start, next, owner) in [
        ("system = \"hi\"", "owner = \"mark\"", "snag"),
        ("owner = \"mark\"", "system = \"hi\"", "mark"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("lg.toml");
        std::fs::write(&file, start).unwrap();
        let config = Config::load_with_owner(&file, Some("snag")).unwrap();
        let mut daemon = Daemon::open(
            &dir.path().join("lg.db"),
            &config,
            Arc::new(Recorder::default()) as Arc<dyn AgentModel>,
            UID,
            false,
        )
        .unwrap()
        .with_config_file(file.clone(), Some(String::from("snag")));
        std::fs::write(&file, next).unwrap();
        let merge = daemon.reload_file().unwrap();
        assert_eq!(merge.restart, ["owner"], "{start} -> {next}");
        assert_eq!(daemon.config().owner.as_str(), owner);
    }
}

/// A daemon that started with no USER cannot reload a file that names no
/// owner. The error gives the fix.
#[tokio::test(flavor = "multi_thread")]
async fn a_reload_without_owner_or_user_keeps_the_running_config() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("lg.toml");
    write(&file, "");
    let config = Config::load(&file).unwrap();
    let mut daemon = Daemon::open(
        &dir.path().join("lg.db"),
        &config,
        Arc::new(Recorder::default()) as Arc<dyn AgentModel>,
        UID,
        false,
    )
    .unwrap()
    .with_config_file(file.clone(), None);
    std::fs::write(&file, "system = \"hi\"").unwrap();
    let error = format!("{:#}", daemon.reload_file().unwrap_err());
    assert!(error.contains("there is no owner"), "{error}");
    assert!(error.contains("start lg with USER set"), "{error}");
    assert_eq!(daemon.config(), &config);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_daemon_without_a_file_refuses_a_reload() {
    let dir = tempfile::tempdir().unwrap();
    let config = Config::for_owner(littleguy_core::OwnerName::new("mark").unwrap());
    let mut daemon = Daemon::open(
        &dir.path().join("lg.db"),
        &config,
        Arc::new(Recorder::default()) as Arc<dyn AgentModel>,
        UID,
        false,
    )
    .unwrap();
    assert!(daemon.config_file().is_none());
    let answer = daemon.handle_request(UID, Request::Reload).await;
    assert!(matches!(answer, Response::Error { .. }), "a reload ran");
}

#[test]
fn a_reload_refuses_a_switch_that_this_build_leaves_out() {
    let mut config = Config::for_owner(littleguy_core::OwnerName::new("mark").unwrap());
    config.mask_tool_results_over = Some(5000);
    assert_eq!(refuse_left_out(&config).is_ok(), cfg!(feature = "masking"));
    config.mask_tool_results_over = Some(0);
    assert!(refuse_left_out(&config).is_ok(), "0 turns masking off");
    config.clock = Some(true);
    assert_eq!(refuse_left_out(&config).is_ok(), cfg!(feature = "clock"));
    config.clock = Some(false);
    assert!(refuse_left_out(&config).is_ok(), "the clock may be off");
    config.steady_window = Some(true);
    assert_eq!(
        refuse_left_out(&config).is_ok(),
        cfg!(feature = "steady-window")
    );
    config.steady_window = Some(false);
    assert!(
        refuse_left_out(&config).is_ok(),
        "the head may move each time"
    );
    config.tools.catalog = Some(true);
    assert_eq!(refuse_left_out(&config).is_ok(), cfg!(feature = "catalog"));
    config.tools.catalog = Some(false);
    assert!(refuse_left_out(&config).is_ok(), "the catalog may be off");
    config.tools.catalog_keep = vec![String::from("run_log")];
    assert_eq!(refuse_left_out(&config).is_ok(), cfg!(feature = "catalog"));
    config.tools.catalog_keep = Vec::new();
    config.skills.catalog = Some(true);
    assert_eq!(
        refuse_left_out(&config).is_ok(),
        cfg!(feature = "skill-catalog")
    );
    config.skills.catalog = Some(false);
    assert!(
        refuse_left_out(&config).is_ok(),
        "the skill catalog may be off"
    );
    config.skills.catalog_keep = vec![String::from("triage-inbox")];
    assert_eq!(
        refuse_left_out(&config).is_ok(),
        cfg!(feature = "skill-catalog")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_chat_sender_is_allowed_after_a_reload() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("lg.toml");
    write(&file, "");
    let config = Config::load(&file).unwrap();
    let mut daemon = Daemon::open(
        &dir.path().join("lg.db"),
        &config,
        Arc::new(Recorder::default()) as Arc<dyn AgentModel>,
        UID,
        true,
    )
    .unwrap()
    .with_config_file(file.clone(), None);
    let sender = SenderId::new("discord:123456789012345678").unwrap();
    let channel = littleguy_core::ChannelId::new("discord").unwrap();
    assert!(!daemon.routing.allowed(&channel).any(|s| s == &sender));
    write(&file, "[discord]\nallowed = [\"123456789012345678\"]");
    let answer = daemon.handle_request(UID, Request::Reload).await;
    assert!(matches!(answer, Response::Reloaded { .. }), "no reload");
    assert!(daemon.routing.allowed(&channel).any(|s| s == &sender));
    assert!(daemon.config_allowed.contains(&sender));
}

/// A reload turns the catalog off and on again. The next model call sends
/// each tool, then the core and the meta tools again.
#[cfg(feature = "catalog")]
#[tokio::test(flavor = "multi_thread")]
async fn a_reload_turns_the_catalog_off_and_on() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("lg.toml");
    write(&file, "");
    let config = Config::load(&file).unwrap();
    let model = Arc::new(Recorder::default());
    let mut daemon = Daemon::open(
        &dir.path().join("lg.db"),
        &config,
        Arc::clone(&model) as Arc<dyn AgentModel>,
        UID,
        false,
    )
    .unwrap()
    .with_config_file(file.clone(), None);
    let last = |model: &Recorder| model.tools.lock().unwrap().last().cloned().unwrap();
    daemon.handle_request(UID, chat("m1")).await;
    let on = last(&model);
    assert!(on.iter().any(|name| name == "execute_tool"), "{on:?}");
    write(&file, "[tools]\ncatalog = false");
    let answer = daemon.handle_request(UID, Request::Reload).await;
    assert!(matches!(answer, Response::Reloaded { .. }), "no reload");
    daemon.handle_request(UID, chat("m2")).await;
    let off = last(&model);
    assert!(!off.iter().any(|name| name == "execute_tool"), "{off:?}");
    // The hidden tools come back.
    assert!(off.iter().any(|name| !on.contains(name)), "{off:?}");
    write(&file, "");
    daemon.handle_request(UID, Request::Reload).await;
    daemon.handle_request(UID, chat("m3")).await;
    assert_eq!(last(&model), on);
}

#[test]
fn the_answer_names_each_section() {
    let current = Config::parse("owner = \"mark\"").unwrap();
    let next = Config::parse("owner = \"mark\"\nwindow = 9\n[hooks]").unwrap();
    let answer = reloaded(&merge(&current, next), None);
    assert_eq!(
        answer,
        Response::Reloaded {
            applied: vec![String::from("window")],
            restart: vec![String::from("hooks")],
            notes: Vec::new(),
            held: None,
        }
    );
}

#[cfg(feature = "camel")]
mod camel {
    use littleguy_models::OfflineModel;
    use tokio::sync::oneshot;

    use super::*;
    use crate::daemon::{Links, bind, jobs, run};

    fn route(inbox: &Path) -> String {
        format!(
            "[[camel.route]]\nid = \"inbox\"\nfrom = \"file:{}?initialDelay=0&delay=100&delete=true\"\nprompt = \"A file arrived.\"",
            // TOML reads a backslash as an escape.
            inbox.display().to_string().replace('\\', "/")
        )
    }

    async fn until(what: impl Fn() -> bool) -> bool {
        for _ in 0..150 {
            if what() {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        false
    }

    /// The daemon starts with no route. A route added to the file starts
    /// camel through the watch, and a route taken out stops.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_route_added_to_the_file_runs_and_a_removed_one_stops() {
        let dir = tempfile::tempdir().unwrap();
        let inbox = dir.path().join("in");
        std::fs::create_dir_all(&inbox).unwrap();
        let file = dir.path().join("lg.toml");
        write(&file, "");
        let config = Config::load(&file).unwrap();
        let db = dir.path().join("lg.db");
        let model = Arc::new(OfflineModel::new());
        let daemon = Daemon::open(
            &db,
            &config,
            Arc::clone(&model) as Arc<dyn AgentModel>,
            UID,
            false,
        )
        .unwrap()
        .with_config_file(file.clone(), None)
        .with_watch_every(Duration::from_millis(100));
        let listener = bind(&dir.path().join("lg.sock")).await.unwrap();
        let (handle, jobs) = jobs(UID);
        let (stop_tx, stop_rx) = oneshot::channel::<()>();
        let served = tokio::spawn(run(daemon, listener, Links::default(), None, jobs, async {
            let _ = stop_rx.await;
        }));

        std::fs::write(inbox.join("one.txt"), "buy milk").unwrap();
        // The watch reads its first stamp once the loop runs.
        tokio::time::sleep(Duration::from_millis(300)).await;
        write(&file, &route(&inbox));
        assert!(
            until(|| model.calls() >= 1).await,
            "the new route never fed the assistant"
        );

        write(&file, "");
        let answer = handle.ask(Request::Reload).await.unwrap();
        assert!(matches!(answer, Response::Reloaded { .. }), "no reload");
        std::fs::write(inbox.join("two.txt"), "buy eggs").unwrap();
        tokio::time::sleep(Duration::from_millis(1_000)).await;
        assert!(inbox.join("two.txt").exists(), "a removed route ran");
        assert_eq!(model.calls(), 1);

        // A route that does not build changes nothing.
        write(&file, "[[camel.route]]\nid = \"bad\"\nfrom = \"nope:x\"");
        let answer = handle.ask(Request::Reload).await.unwrap();
        assert!(
            matches!(answer, Response::Error { .. }),
            "a bad route applied"
        );

        stop_tx.send(()).unwrap();
        served.await.unwrap().unwrap();
    }

    /// Issue 123: a reload reads a file that names no owner with the
    /// default owner. A bad route in that file changes nothing.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_bad_route_in_a_file_without_owner_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("lg.toml");
        std::fs::write(&file, "system = \"hi\"").unwrap();
        let config = Config::load_with_owner(&file, Some("snag")).unwrap();
        let daemon = Daemon::open(
            &dir.path().join("lg.db"),
            &config,
            Arc::new(OfflineModel::new()) as Arc<dyn AgentModel>,
            UID,
            false,
        )
        .unwrap()
        .with_config_file(file.clone(), Some(String::from("snag")));
        let listener = bind(&dir.path().join("lg.sock")).await.unwrap();
        let (handle, jobs) = jobs(UID);
        let (stop_tx, stop_rx) = oneshot::channel::<()>();
        let served = tokio::spawn(run(daemon, listener, Links::default(), None, jobs, async {
            let _ = stop_rx.await;
        }));
        std::fs::write(&file, "[[camel.route]]\nid = \"bad\"\nfrom = \"nope:x\"").unwrap();
        let answer = handle.ask(Request::Reload).await.unwrap();
        // The config must not apply before the routes fail.
        let Response::Error { message } = answer else {
            panic!("a bad route applied: {answer:?}");
        };
        assert!(!message.contains("the config applied"), "{message}");
        std::fs::write(&file, "system = \"new\"").unwrap();
        let answer = handle.ask(Request::Reload).await.unwrap();
        assert!(matches!(answer, Response::Reloaded { .. }), "no reload");
        stop_tx.send(()).unwrap();
        served.await.unwrap().unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reload_places_the_folders_of_the_config() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("lg.toml");
    std::fs::write(&file, "owner = \"mark\"").unwrap();
    let config = Config::load(&file).unwrap();
    let open = |home: Option<PathBuf>| {
        Daemon::open(
            &dir.path().join(format!("lg-{}.db", home.is_some())),
            &config,
            Arc::new(Recorder::default()) as Arc<dyn AgentModel>,
            UID,
            false,
        )
        .unwrap()
        .with_home(home)
        .with_config_file(file.clone(), None)
    };
    let mut daemon = open(Some(PathBuf::from("/home/mark")));
    std::fs::write(
        &file,
        "owner = \"mark\"\n[skills]\ndir = \"~/notes/skills\"",
    )
    .unwrap();
    daemon.reload_file().unwrap();
    assert_eq!(
        daemon.config().skills.dir,
        Some(PathBuf::from("/home/mark/notes/skills"))
    );
    std::fs::write(&file, "owner = \"mark\"\n[skills]\ndir = \"skills\"").unwrap();
    daemon.reload_file().unwrap();
    assert_eq!(daemon.config().skills.dir, Some(dir.path().join("skills")));
    // With no HOME, a reload to `~` fails, and the old config runs on.
    let mut homeless = open(None);
    std::fs::write(
        &file,
        "owner = \"mark\"\n[skills]\ndir = \"~/notes/skills\"",
    )
    .unwrap();
    let error = homeless.reload_file().unwrap_err();
    assert!(
        format!("{error:#}").contains("[skills] dir starts with `~`"),
        "{error:#}"
    );
    assert_eq!(homeless.config().skills.dir, None);
    // A daemon with its own config folder places a relative folder there,
    // not beside the file (issue #163).
    let data = dir.path().join("data");
    // The first daemon holds its database. It goes first.
    drop(daemon);
    let mut placed = open(Some(PathBuf::from("/home/mark"))).with_config_dir(data.clone());
    std::fs::write(&file, "owner = \"mark\"\n[skills]\ndir = \"skills\"").unwrap();
    placed.reload_file().unwrap();
    assert_eq!(placed.config().skills.dir, Some(data.join("skills")));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reload_keeps_the_durability_that_runs_until_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("lg.toml");
    let first = "owner = \"mark\"\nsystem = \"Old.\"\n[durability.replica]\npath = \"/r\"";
    std::fs::write(&file, first).unwrap();
    let config = Config::load(&file).unwrap();
    let running = config.durability.clone().unwrap();
    let mut daemon = Daemon::open(
        &dir.path().join("lg.db"),
        &config,
        Arc::new(Recorder::default()) as Arc<dyn AgentModel>,
        UID,
        false,
    )
    .unwrap()
    .with_config_file(file.clone(), None);
    std::fs::write(
        &file,
        "owner = \"mark\"\nsystem = \"New.\"\n[durability.replica]\npath = \"/elsewhere\"",
    )
    .unwrap();
    let merge = daemon.reload_file().unwrap();
    assert_eq!(merge.restart, ["durability"]);
    assert_eq!(daemon.config().system, "New.");
    assert_eq!(daemon.config().durability.as_ref(), Some(&running));
    // An old `[fleet]` changes nothing, and names the new section.
    std::fs::write(&file, "owner = \"mark\"\n[fleet.replica]\npath = \"/r\"").unwrap();
    let error = daemon.reload_file().unwrap_err();
    assert!(
        format!("{error:#}").contains("[fleet] is now [durability]"),
        "{error:#}"
    );
    assert_eq!(daemon.config().durability.as_ref(), Some(&running));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_owner_profile_reaches_the_model_and_a_reload_changes_it() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("lg.toml");
    write(
        &file,
        "[user]\nabout = \"I am Mark. I like short answers.\"",
    );
    let config = Config::load(&file).unwrap();
    let model = Arc::new(Recorder::default());
    let mut daemon = Daemon::open(
        &dir.path().join("lg.db"),
        &config,
        Arc::clone(&model) as Arc<dyn AgentModel>,
        UID,
        false,
    )
    .unwrap()
    .with_config_file(file.clone(), None);
    daemon.handle_request(UID, chat("m1")).await;
    let first = model.last_system();
    // The profile comes first, ahead of the system prompt (ADR 0066).
    let profile = first.find("I like short answers.").unwrap();
    let system = first.find(littleguy_core::config::DEFAULT_SYSTEM).unwrap();
    assert!(profile < system, "{first}");

    write(&file, "[user]\nabout = \"I am Mark. I like long answers.\"");
    let answer = daemon.handle_request(UID, Request::Reload).await;
    assert_eq!(
        answer,
        Response::Reloaded {
            applied: vec![String::from("user")],
            restart: Vec::new(),
            notes: Vec::new(),
            held: None,
        }
    );
    daemon.handle_request(UID, chat("m2")).await;
    let second = model.last_system();
    assert!(second.contains("I like long answers."), "{second}");
    assert!(!second.contains("short answers"), "{second}");

    // The instructions of the owner reload too, and go first (ADR
    // `the-agents-md-of-the-owner`).
    write(
        &file,
        "[user]\nabout = \"I am Mark.\"\nagents_md = \"Cite each source.\"",
    );
    daemon.handle_request(UID, Request::Reload).await;
    daemon.handle_request(UID, chat("m2b")).await;
    let third = model.last_system();
    let rules = third.find("Cite each source.").unwrap();
    assert!(rules < third.find("I am Mark.").unwrap(), "{third}");

    // A config with no profile sends none.
    write(&file, "");
    daemon.handle_request(UID, Request::Reload).await;
    daemon.handle_request(UID, chat("m3")).await;
    assert!(!model.last_system().contains("<owner_profile>"));
    assert!(!model.last_system().contains("<owner_agents_md>"));
}

/// The most tools that the example config sends on each model call (ADR
/// `one-tool-per-family`). Each tool costs room on every call, and a model
/// picks worse from a long list. A tool that does not fit joins a family,
/// or the ADR raises this budget.
const TOOL_BUDGET: usize = 24;

#[tokio::test(flavor = "multi_thread")]
async fn the_example_config_sends_a_short_tool_list_with_no_retired_tool() {
    let dir = tempfile::tempdir().unwrap();
    let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../lg.toml.example");
    let config = Config::load(&example).unwrap();
    let model = Arc::new(Recorder::default());
    let mut daemon = Daemon::open(
        &dir.path().join("lg.db"),
        &config,
        Arc::clone(&model) as Arc<dyn AgentModel>,
        UID,
        false,
    )
    .unwrap();
    daemon.handle_request(UID, chat("m1")).await;
    let names = model.tools.lock().unwrap().last().cloned().unwrap();
    assert!(
        names.len() <= TOOL_BUDGET,
        "{} tools, past the budget of {TOOL_BUDGET}: {names:?}",
        names.len()
    );
    for retired in crate::wake::tests::RETIRED_TOOLS {
        assert!(!names.iter().any(|name| name == retired), "{retired}");
    }
    #[cfg(feature = "plans")]
    assert!(names.iter().any(|name| name == "plan"), "{names:?}");
    // The run log waits behind the catalog (ADR `tools-behind-a-catalog`).
    #[cfg(all(feature = "self-debug", not(feature = "catalog")))]
    assert!(names.iter().any(|name| name == "run_log"), "{names:?}");
    #[cfg(feature = "catalog")]
    {
        assert!(!names.iter().any(|name| name == "run_log"), "{names:?}");
        for meta in littleguy_core::catalog::META_TOOLS {
            assert!(names.iter().any(|name| name == meta), "{meta}: {names:?}");
        }
        assert!(names.len() <= CORE_BUDGET, "{names:?}");
    }
}

/// The most tools that the example config sends with the catalog on: the
/// core, the engine tools and the meta tools (ADR `tools-behind-a-catalog`).
#[cfg(feature = "catalog")]
const CORE_BUDGET: usize = 16;

/// The tool names of the first model call of a daemon on `config`, with
/// `extra` tools of a server.
#[cfg(feature = "catalog")]
async fn sent_names(
    config: &Config,
    extra: Vec<Arc<dyn autumn_harvest_agent::Tool>>,
) -> Vec<String> {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(Recorder::default());
    let extras = crate::daemon::Extras {
        mcp: extra,
        ..crate::daemon::Extras::default()
    };
    let mut daemon = Daemon::open_with(
        &dir.path().join("lg.db"),
        config,
        Arc::clone(&model) as Arc<dyn AgentModel>,
        UID,
        false,
        extras,
    )
    .unwrap();
    daemon.handle_request(UID, chat("m1")).await;
    model.tools.lock().unwrap().last().cloned().unwrap()
}

#[cfg(feature = "catalog")]
fn example() -> Config {
    let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../lg.toml.example");
    Config::load(&example).unwrap()
}

/// The tool names that `text` names: a word after "call" or "with", a
/// word in backticks, or a word with `_`. A plain English word, such as
/// "note" in "note what you found", is not a tool name.
#[cfg(feature = "catalog")]
fn named_tools(text: &str) -> BTreeSet<String> {
    let words: Vec<&str> = text
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '`'))
        .filter(|word| !word.is_empty())
        .collect();
    let mut named = BTreeSet::new();
    for (index, word) in words.iter().enumerate() {
        let bare = word.trim_matches('`');
        let after = index
            .checked_sub(1)
            .and_then(|before| words.get(before))
            .is_some_and(|before| {
                ["call", "with", "use"]
                    .iter()
                    .any(|verb| before.eq_ignore_ascii_case(verb))
            });
        if after || word.starts_with('`') || bare.contains('_') {
            named.insert(bare.to_owned());
        }
    }
    named
}

#[cfg(feature = "catalog")]
#[tokio::test(flavor = "multi_thread")]
async fn each_tool_that_a_built_in_prompt_names_stays_in_the_call() {
    let on = sent_names(&example(), Vec::new()).await;
    let mut off_config = example();
    off_config.tools.catalog = Some(false);
    let all = sent_names(&off_config, Vec::new()).await;
    let hidden: Vec<&String> = all.iter().filter(|name| !on.contains(name)).collect();
    assert!(!hidden.is_empty(), "the catalog hides nothing: {all:?}");
    for name in &on {
        let meta = littleguy_core::catalog::is_meta(name);
        assert!(meta || all.contains(name), "{name} is new");
    }
    let prompts = [
        littleguy_core::config::DEFAULT_HEARTBEAT_PROMPT,
        littleguy_core::config::DEFAULT_BRIEF_PROMPT,
        littleguy_core::config::DEFAULT_SYSTEM,
        #[cfg(feature = "followups")]
        crate::wake::FOLLOWUP_PROMPT,
        #[cfg(feature = "reflection")]
        crate::wake::reflect_prompt(true),
    ];
    let named: BTreeSet<String> = prompts.iter().flat_map(|p| named_tools(p)).collect();
    // The check finds the tools that the tick prompts call.
    #[cfg(feature = "plans")]
    for core in ["list_plans", "plan"] {
        assert!(named.contains(core), "{core}: {named:?}");
    }
    for name in &hidden {
        assert!(!named.contains(*name), "a prompt names hidden `{name}`");
    }
    // A hidden tool that a prompt or a result names still runs by its own
    // name. `a_catalog_tool_still_answers_by_its_own_name` shows it.
    assert!(named_tools("Use recall first.").contains("recall"));
}

#[cfg(feature = "catalog")]
#[tokio::test(flavor = "multi_thread")]
async fn a_server_tool_leaves_the_tool_list_as_it_is() {
    use autumn_harvest_agent::{FnTool, ToolEffect};
    let tool = FnTool::new("send", "Sends.", serde_json::json!({}), |_| async {
        Ok(serde_json::json!("done"))
    })
    .effect(ToolEffect::External);
    let before = sent_names(&example(), Vec::new()).await;
    let after = sent_names(&example(), vec![Arc::new(tool)]).await;
    assert_eq!(before, after);
}

/// Issue 237: the daemon arms a booked wake only with `[tools] plans`. A
/// reload that turns plans off takes the wake off the timer, and a
/// heartbeat does not mark it done. The wake stays pending, and a reload
/// that turns plans on arms it again.
#[cfg(all(
    feature = "followups",
    feature = "heartbeat",
    any(feature = "discord", feature = "sandbox", feature = "clock")
))]
#[tokio::test(flavor = "multi_thread")]
async fn plans_off_after_a_reload_leaves_the_booked_wakes_alone() {
    use std::sync::atomic::{AtomicI64, Ordering};

    use crate::wake::Kind;

    const MINUTE: i64 = 60_000;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("lg.toml");
    let beat = "[memory]\nenabled = false\n[heartbeat]\nevery_minutes = 60\n";
    write(&file, beat);
    let config = Config::load(&file).unwrap();
    let model = Arc::new(Recorder::default());
    let start = Timestamp::now().as_millisecond();
    let clock = Arc::new(AtomicI64::new(start));
    let hand = Arc::clone(&clock);
    let mut daemon = Daemon::open(
        &dir.path().join("lg.db"),
        &config,
        Arc::clone(&model) as Arc<dyn AgentModel>,
        UID,
        false,
    )
    .unwrap()
    .with_clock(move || Timestamp::from_millisecond(hand.load(Ordering::SeqCst)).unwrap())
    .with_config_file(file.clone(), None);
    let stores = Arc::clone(daemon.kit.stores.as_ref().unwrap());
    let at_ms = start + 10 * MINUTE;
    stores
        .add_wake("w-1", at_ms, "check the deploy", start)
        .unwrap();
    daemon.tick().await.unwrap();
    let armed = |daemon: &Daemon| daemon.wake.as_ref().and_then(Wake::armed_at);
    assert_eq!(armed(&daemon).map(|(_, kind)| kind), Some(Kind::Followup));

    // Plans off: the heartbeat takes the timer.
    write(&file, &format!("{beat}[tools]\nplans = false\n"));
    let answer = daemon.handle_request(UID, Request::Reload).await;
    assert!(matches!(answer, Response::Reloaded { .. }), "no reload");
    daemon.tick().await.unwrap();
    assert_eq!(armed(&daemon).map(|(_, kind)| kind), Some(Kind::Heartbeat));

    // The heartbeat runs after the time of the wake. The wake stays.
    let (beat_at, _) = armed(&daemon).unwrap();
    clock.store(beat_at.as_millisecond() + 1_000, Ordering::SeqCst);
    let before = model.systems.lock().unwrap().len();
    for _ in 0..100 {
        daemon.tick().await.unwrap();
        if model.systems.lock().unwrap().len() > before {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        model.systems.lock().unwrap().len() > before,
        "no heartbeat ran"
    );
    // The daemon sees that the beat ran, and arms the next beat.
    let next_beat = |daemon: &Daemon| armed(daemon).is_some_and(|(at, _)| at > beat_at);
    for _ in 0..100 {
        daemon.tick().await.unwrap();
        if next_beat(&daemon) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(next_beat(&daemon), "the daemon did not see the beat run");
    let pending = stores.pending_wakes().unwrap();
    assert_eq!(pending.len(), 1, "a heartbeat with plans off ends no wake");

    // Plans on again: the wake that waits arms the timer.
    write(&file, beat);
    let answer = daemon.handle_request(UID, Request::Reload).await;
    assert!(matches!(answer, Response::Reloaded { .. }), "no reload");
    daemon.tick().await.unwrap();
    assert_eq!(armed(&daemon).map(|(_, kind)| kind), Some(Kind::Followup));
}

/// Issue 237: with no brief and no heartbeat, a booked wake alone sets the
/// engine timer. A reload that turns plans off stops the timer.
#[cfg(feature = "followups")]
#[tokio::test(flavor = "multi_thread")]
async fn plans_off_with_nothing_else_planned_stops_the_timer() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("lg.toml");
    let quiet = "[memory]\nenabled = false\n";
    write(&file, quiet);
    let config = Config::load(&file).unwrap();
    let mut daemon = Daemon::open(
        &dir.path().join("lg.db"),
        &config,
        Arc::new(Recorder::default()) as Arc<dyn AgentModel>,
        UID,
        false,
    )
    .unwrap()
    .with_config_file(file.clone(), None);
    let now = Timestamp::now().as_millisecond();
    let stores = Arc::clone(daemon.kit.stores.as_ref().unwrap());
    stores
        .add_wake("w-1", now + 600_000, "check the deploy", now)
        .unwrap();
    daemon.tick().await.unwrap();
    assert!(daemon.next_wake_ms().is_some(), "the wake sets the timer");

    write(&file, &format!("{quiet}[tools]\nplans = false\n"));
    let answer = daemon.handle_request(UID, Request::Reload).await;
    assert!(matches!(answer, Response::Reloaded { .. }), "no reload");
    daemon.tick().await.unwrap();
    assert_eq!(daemon.wake.as_ref().and_then(Wake::armed_at), None);
    assert_eq!(daemon.next_wake_ms(), None, "the timer stops");
    assert_eq!(stores.pending_wakes().unwrap().len(), 1, "the wake stays");
}

/// With projects, `run_log` opens the store for the view of the verdicts,
/// even with memory and plans off: `no_change_needed` keeps verdicts there
/// either way (ADR `no-change-is-a-pass`).
#[cfg(feature = "self-debug")]
#[test]
fn run_log_opens_the_store_for_the_verdicts_of_projects() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("lg.toml");
    write(&file, "");
    let mut config = Config::load(&file).unwrap();
    config.memory.enabled = false;
    config.tools.plans = false;
    assert!(!run_log_opens_store(&config));
    config.projects = Some(littleguy_core::ProjectsConfig {
        mutants: littleguy_core::MutantsConfig::default(),
        review: littleguy_core::ReviewConfig::default(),
        dir: None,
        git_url: String::from("https://zerg.example/git"),
        agent: None,
        git_token_env: Some(String::from("ZERG_MCP_TOKEN")),
        tools: littleguy_core::ProjectTools::Typed,
        projects: Vec::new(),
    });
    assert!(run_log_opens_store(&config));
    config.projects = None;
    config.memory.enabled = true;
    assert!(run_log_opens_store(&config));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reload_applies_the_system_prompt_without_memory_dates_when_disabled() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("lg.toml");
    write(&file, "[memory]\nenabled = false");
    let config = Config::load(&file).unwrap();
    let model = Arc::new(Recorder::default());
    let mut daemon = Daemon::open(
        &dir.path().join("lg.db"),
        &config,
        Arc::clone(&model) as Arc<dyn AgentModel>,
        UID,
        false,
    )
    .unwrap()
    .with_config_file(file.clone(), None);
    write(&file, "system = \"No memory.\"\n[memory]\nenabled = false");
    daemon.handle_request(UID, Request::Reload).await;
    daemon.handle_request(UID, chat("m1")).await;
    assert!(model.last_system().contains("No memory."));
    assert!(!model.last_system().contains("Do not copy the write date"));
}
