//! A side thread asks the approver on a chat service, and a button decides
//! (ADR `a-side-thread-asks-in-the-chat`).

use littleguy_channels::DiscordRest;
use littleguy_channels::testing::FakeDiscord;

use super::*;
use crate::daemon::DiscordLink;

/// The most seconds that a test waits for the fake chat.
const SOON: u64 = 60;

fn links(fake: &FakeDiscord) -> Links {
    Links {
        discord: Some(DiscordLink {
            rest: DiscordRest::new(fake.api_base.clone(), "token"),
            token: String::from("token"),
            gateway_url: fake.gateway_url.clone(),
        }),
        ..Links::default()
    }
}

/// A [`MemoryModel`] that waits for a permit before it calls for code.
#[derive(Debug)]
struct SlowToRun {
    inner: MemoryModel,
    asked: Semaphore,
    gate: Semaphore,
}

impl AgentModel for SlowToRun {
    fn chat<'a>(
        &'a self,
        request: &'a ChatRequest,
    ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        let runs = littleguy_core::op_plan::before_tail(&request.messages)
            .last()
            .is_some_and(|message| MemoryModel::text(message).starts_with("run "));
        Box::pin(async move {
            if runs {
                self.asked.add_permits(1);
                self.gate.acquire().await.unwrap().forget();
            }
            self.inner.chat(request).await
        })
    }
}

/// Waits until the bot listens. A press before that is lost.
async fn online(fake: &FakeDiscord) {
    assert!(fake.wait_for(SOON, |f| !f.identifies().is_empty()).await);
}

/// The number of the request in the newest notice of the fake chat.
fn asked_in(fake: &FakeDiscord, count: usize) -> i64 {
    let sent = fake.sent();
    assert_eq!(sent.len(), count, "{sent:?}");
    let button = sent[count - 1].buttons[0].clone();
    button.rsplit(':').next().unwrap().parse().unwrap()
}

/// Opens a thread of the owner whose first message asks for code.
async fn ask_for_code(handle: &Handle, key: &str) -> (SubthreadId, i64) {
    let one = new_thread(handle, key).await;
    let id = format!("c-{key}");
    let asked = ask(handle, beside(one, request(&id, "run echo hi"))).await;
    (one, approval_of(&asked))
}

/// The main chat is in a long turn the whole time, so this also proves
/// that a press of a thread never waits for it.
#[tokio::test(flavor = "multi_thread")]
async fn a_thread_asks_the_approver_and_a_button_decides() {
    let fake = FakeDiscord::start().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let backend = Arc::new(CountingBackend::default());
    let model = Arc::new(Gated::default());
    let config = sandbox_config(Some("42"), 3600);
    let daemon = open_with(dir.path(), &config, &backend, Arc::clone(&model) as _);
    let chat = fake.clone();
    let runs = Arc::clone(&backend);
    serving_with(dir.path(), daemon, links(&fake), |handle| async move {
        let fake = chat;
        online(&fake).await;
        let main = tokio::spawn({
            let handle = handle.clone();
            async move { ask(&handle, request("c-main", "hold the main chat")).await }
        });
        let (one, id) = ask_for_code(&handle, "k-1").await;
        assert!(fake.wait_for(SOON, |f| !f.sent().is_empty()).await);
        assert_eq!(asked_in(&fake, 1), id);
        let notice = fake.sent()[0].clone();
        assert_eq!(notice.channel_id, "dm42");
        assert!(
            notice.content.starts_with("Side thread #1 `run echo hi`"),
            "{}",
            notice.content
        );
        assert!(notice.content.contains("echo hi"), "{}", notice.content);
        assert_eq!(
            notice.buttons,
            [format!("lg:approve:{id}"), format!("lg:deny:{id}")]
        );
        until(&handle, one, SubthreadPhase::Waiting).await;

        // Another person decides nothing.
        fake.push_press("i-1", "43", &format!("lg:approve:{id}"));
        assert!(fake.wait_for(SOON, |f| f.callbacks().len() == 1).await);
        assert_eq!(fake.callbacks()[0].kind, 4);
        assert_eq!(runs.runs.load(Ordering::SeqCst), 0);

        fake.push_press("i-2", "42", &format!("lg:approve:{id}"));
        assert!(fake.wait_for(SOON, |f| f.callbacks().len() == 2).await);
        let pressed = fake.callbacks()[1].clone();
        assert_eq!(pressed.kind, 7);
        assert!(pressed.content.contains("Approved"), "{}", pressed.content);
        assert!(fake.wait_for(SOON, |f| f.sent().len() == 2).await);
        let answer = fake.sent()[1].clone();
        assert_eq!(answer.channel_id, "dm42");
        assert_eq!(answer.content, "Side thread #1 `run echo hi`:\nran: hi");
        until(&handle, one, SubthreadPhase::Idle).await;
        assert_eq!(runs.runs.load(Ordering::SeqCst), 1);

        // The old button says so, and nothing runs twice.
        fake.push_press("i-3", "42", &format!("lg:approve:{id}"));
        assert!(fake.wait_for(SOON, |f| f.callbacks().len() == 3).await);
        let late = fake.callbacks()[2].clone();
        assert_eq!(late.kind, 7);
        assert!(!late.content.contains("Approved"), "{}", late.content);
        assert_eq!(runs.runs.load(Ordering::SeqCst), 1);

        assert!(!main.is_finished(), "the main chat worked all the time");
        model.gate.add_permits(1);
        reply(main.await.unwrap());
    })
    .await;
}

/// The report brings the answer to the main chat, so the approver gets the
/// decision only.
#[cfg(feature = "followups")]
#[tokio::test(flavor = "multi_thread")]
async fn the_answer_of_a_job_of_the_main_chat_goes_to_the_main_chat() {
    let fake = FakeDiscord::start().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let backend = Arc::new(CountingBackend::default());
    let mut config = sandbox_config(Some("42"), 3600);
    config.tools.catalog = Some(false);
    let daemon = open_asking(dir.path(), &config, &backend);
    let chat = fake.clone();
    let stores = stores_of(dir.path());
    serving_with(dir.path(), daemon, links(&fake), |handle| async move {
        let fake = chat;
        online(&fake).await;
        let open = json!({"action": "open", "message": "run echo hi"});
        call(&handle, "c-1", "threads", &open).await;
        assert!(fake.wait_for(SOON, |f| !f.sent().is_empty()).await);
        let id = asked_in(&fake, 1);
        fake.push_press("i-1", "42", &format!("lg:approve:{id}"));
        assert!(fake.wait_for(SOON, |f| f.callbacks().len() == 1).await);
        let thread = stores.subthreads().unwrap()[0].id;
        // The job of the main chat kept nothing open. The press does.
        assert!(threads(&handle).lingers(thread).await);
        let done = async {
            while stores.turn_of(thread).unwrap().unwrap().owes {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        tokio::time::timeout(LONG, done).await.unwrap();
        until(&handle, thread, SubthreadPhase::Idle).await;
        assert!(
            fake.sent().iter().all(|sent| !sent.content.contains("ran")),
            "{:?}",
            fake.sent()
        );
        assert_eq!(backend.runs.load(Ordering::SeqCst), 1);
    })
    .await;
}

/// Nobody writes and nobody decides, and the main chat is in a long turn.
/// The host alone sends the notice again.
#[tokio::test(flavor = "multi_thread")]
async fn a_notice_that_did_not_go_out_goes_out_again() {
    let fake = FakeDiscord::start().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let backend = Arc::new(CountingBackend::default());
    let model = Arc::new(Gated::default());
    let config = sandbox_config(Some("42"), 3600);
    let daemon = open_with(dir.path(), &config, &backend, Arc::clone(&model) as _);
    let chat = fake.clone();
    serving_with(dir.path(), daemon, links(&fake), |handle| async move {
        let fake = chat;
        online(&fake).await;
        let main = tokio::spawn({
            let handle = handle.clone();
            async move { ask(&handle, request("c-main", "hold the main chat")).await }
        });
        // One turn drives the thread more than once.
        fake.fail_sends(1_000);
        let (one, id) = ask_for_code(&handle, "k-1").await;
        until(&handle, one, SubthreadPhase::Waiting).await;
        assert_eq!(fake.sent(), []);
        fake.fail_sends(0);
        assert!(fake.wait_for(SOON, |f| !f.sent().is_empty()).await);
        assert_eq!(asked_in(&fake, 1), id);
        assert!(!main.is_finished(), "the main chat worked all the time");
        model.gate.add_permits(1);
        reply(main.await.unwrap());
    })
    .await;
}

/// The first host has no chat client, so the notice waits for the second.
#[tokio::test(flavor = "multi_thread")]
async fn a_thread_asks_after_a_restart_and_only_once() {
    let fake = FakeDiscord::start().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let backend = Arc::new(CountingBackend::default());
    let config = sandbox_config(Some("42"), 3600);
    let daemon = open_asking(dir.path(), &config, &backend);
    serving(dir.path(), daemon, |handle| async move {
        ask_for_code(&handle, "k-1").await;
    })
    .await;
    for _ in 0..2 {
        let daemon = open_asking(dir.path(), &config, &backend);
        let chat = fake.clone();
        serving_with(dir.path(), daemon, links(&fake), |handle| async move {
            assert!(chat.wait_for(SOON, |f| !f.sent().is_empty()).await);
            // The next start drives the thread too, and it asks no more.
            let one = listed(&handle).await[0].id;
            handle.thread(one).await.unwrap();
        })
        .await;
        assert_eq!(fake.sent().len(), 1);
    }
}

/// A config file whose approver is `approver`.
fn approver_file(approver: &str) -> String {
    format!(
        "owner = \"mark\"\n[sandbox]\nbackend = \"process\"\n\
         [approvals]\napprover = \"{approver}\"\n"
    )
}

/// The caller holds the thread open, so no new daemon reads the config. The
/// former approver must not see the request.
#[tokio::test(flavor = "multi_thread")]
async fn a_notice_goes_out_again_to_the_approver_of_now() {
    let fake = FakeDiscord::start().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("lg.toml");
    std::fs::write(&file, approver_file("42")).unwrap();
    let config = Config::load(&file).unwrap();
    let backend = Arc::new(CountingBackend::default());
    let daemon = open_asking(dir.path(), &config, &backend).with_config_file(file.clone(), None);
    let chat = fake.clone();
    serving_with(dir.path(), daemon, links(&fake), |handle| async move {
        let fake = chat;
        online(&fake).await;
        let one = new_thread(&handle, "k-1").await;
        let held = handle.thread(one).await.unwrap();
        fake.fail_sends(1_000);
        let id = approval_of(&held.ask(request("c-1", "run echo hi")).await.unwrap());
        assert_eq!(fake.sent(), []);
        std::fs::write(&file, approver_file("44")).unwrap();
        let answer = ask(&handle, Request::Reload).await;
        assert!(matches!(answer, Response::Reloaded { .. }), "{answer:?}");
        fake.fail_sends(0);
        assert!(fake.wait_for(SOON, |f| !f.sent().is_empty()).await);
        assert_eq!(asked_in(&fake, 1), id);
        assert_eq!(fake.sent()[0].channel_id, "dm44");
        drop(held);
    })
    .await;
}

/// The reload comes while the model works, so no step of the loop of the
/// thread sees it before the request.
#[tokio::test(flavor = "multi_thread")]
async fn a_reload_in_the_middle_of_a_turn_moves_its_request() {
    let fake = FakeDiscord::start().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("lg.toml");
    std::fs::write(&file, approver_file("42")).unwrap();
    let config = Config::load(&file).unwrap();
    let backend = Arc::new(CountingBackend::default());
    let model = Arc::new(SlowToRun {
        inner: MemoryModel::default(),
        asked: Semaphore::new(0),
        gate: Semaphore::new(0),
    });
    let daemon = open_with(dir.path(), &config, &backend, Arc::clone(&model) as _)
        .with_config_file(file.clone(), None);
    let chat = fake.clone();
    serving_with(dir.path(), daemon, links(&fake), |handle| async move {
        let fake = chat;
        online(&fake).await;
        let turn = tokio::spawn({
            let handle = handle.clone();
            async move { ask_for_code(&handle, "k-1").await }
        });
        model.asked.acquire().await.unwrap().forget();
        std::fs::write(&file, approver_file("44")).unwrap();
        let answer = ask(&handle, Request::Reload).await;
        assert!(matches!(answer, Response::Reloaded { .. }), "{answer:?}");
        model.gate.add_permits(1);
        let (_, id) = turn.await.unwrap();
        assert!(fake.wait_for(SOON, |f| !f.sent().is_empty()).await);
        assert_eq!(asked_in(&fake, 1), id);
        assert_eq!(fake.sent()[0].channel_id, "dm44");
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_new_approver_gets_a_pending_main_chat_request_once() {
    let fake = FakeDiscord::start().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("lg.toml");
    std::fs::write(&file, approver_file("42")).unwrap();
    let config = Config::load(&file).unwrap();
    let backend = Arc::new(CountingBackend::default());
    let daemon = open_asking(dir.path(), &config, &backend).with_config_file(file.clone(), None);
    serving_with(dir.path(), daemon, links(&fake), |handle| async move {
        online(&fake).await;
        let id = approval_of(&ask(&handle, request("c-main", "run echo hi")).await);
        assert_eq!(asked_in(&fake, 1), id);
        for approver in ["44", "42"] {
            std::fs::write(&file, approver_file(approver)).unwrap();
            let answer = ask(&handle, Request::Reload).await;
            assert!(matches!(answer, Response::Reloaded { .. }), "{answer:?}");
            handle.tick().await.unwrap();
            assert_eq!(asked_in(&fake, 2), id);
            assert_eq!(fake.sent()[1].channel_id, "dm44");
        }
    })
    .await;
}

/// A caller can hold a thread open over a reload, and the thread keeps the
/// config that it asked under. The approver is the one of now.
#[tokio::test(flavor = "multi_thread")]
async fn a_person_who_is_no_longer_the_approver_decides_nothing() {
    let fake = FakeDiscord::start().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("lg.toml");
    std::fs::write(&file, approver_file("42")).unwrap();
    let config = Config::load(&file).unwrap();
    let backend = Arc::new(CountingBackend::default());
    let daemon = open_asking(dir.path(), &config, &backend).with_config_file(file.clone(), None);
    let chat = fake.clone();
    serving_with(dir.path(), daemon, links(&fake), |handle| async move {
        let fake = chat;
        online(&fake).await;
        let one = new_thread(&handle, "k-1").await;
        let held = handle.thread(one).await.unwrap();
        let id = approval_of(&held.ask(request("c-1", "run echo hi")).await.unwrap());
        std::fs::write(&file, approver_file("44")).unwrap();
        let answer = ask(&handle, Request::Reload).await;
        assert!(matches!(answer, Response::Reloaded { .. }), "{answer:?}");
        assert!(fake.wait_for(SOON, |f| f.sent().len() == 2).await);
        assert_eq!(fake.sent()[0].channel_id, "dm42");
        assert_eq!(fake.sent()[1].channel_id, "dm44");
        assert_eq!(asked_in(&fake, 2), id);
        fake.push_press("i-1", "42", &format!("lg:approve:{id}"));
        assert!(fake.wait_for(SOON, |f| f.callbacks().len() == 1).await);
        assert_eq!(fake.callbacks()[0].kind, 4);
        assert_eq!(backend.runs.load(Ordering::SeqCst), 0);
        fake.push_press("i-2", "44", &format!("lg:deny:{id}"));
        assert!(fake.wait_for(SOON, |f| f.callbacks().len() == 2).await);
        let denied = fake.callbacks()[1].clone();
        assert!(denied.content.contains("Denied"), "{}", denied.content);
        until(&handle, one, SubthreadPhase::Idle).await;
        assert_eq!(backend.runs.load(Ordering::SeqCst), 0);
        drop(held);
    })
    .await;
}

/// zerg keeps the Sprite awake until the hook answers. So the turn of the
/// thread ends before that.
#[cfg(feature = "chat-relay")]
#[tokio::test(flavor = "multi_thread")]
async fn a_relayed_press_answers_after_the_turn_of_the_thread() {
    use littleguy_channels::testing::relay::{FakeRelay, RELAY_TOKEN};
    use littleguy_channels::{RelayApi, Service};

    let relay = FakeRelay::start().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let backend = Arc::new(CountingBackend::default());
    let config = sandbox_config(Some("42"), 3600);
    let daemon = open_asking(dir.path(), &config, &backend);
    let links = Links::default().with_relay(RelayApi::new(relay.url.clone(), RELAY_TOKEN));
    let chats = Arc::clone(&daemon.chats);
    serving_with(dir.path(), daemon, links, |handle| async move {
        let (one, id) = ask_for_code(&handle, "k-1").await;
        let sent = relay.wait_for_sent(1).await;
        assert!(sent[0].text.starts_with("Side thread #1"), "{}", sent[0].text);
        let inbox = crate::daemon::RelayInbox::new(chats, &handle);
        let (answer, _) = inbox
            .press(
                Service::Discord,
                String::from("42"),
                format!("lg:approve:{id}"),
                String::from("D1"),
            )
            .await
            .unwrap();
        assert!(
            matches!(&answer, crate::daemon::RelayAnswer::Update(text) if text.contains("Approved")),
            "{answer:?}"
        );
        assert_eq!(backend.runs.load(Ordering::SeqCst), 1);
        assert_eq!(listed(&handle).await[0].phase, SubthreadPhase::Idle);
        assert_eq!(listed(&handle).await[0].id, one);
    })
    .await;
}
