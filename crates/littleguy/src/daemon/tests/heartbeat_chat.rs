//! A heartbeat that has news writes to the owner on Discord or Slack (ADR
//! `heartbeat-news-reaches-a-chat`), end to end on the daemon with a fake
//! Discord.

use std::sync::atomic::Ordering;

use littleguy_channels::testing::FakeDiscord;

use super::*;

/// The config of the owner `mark` with `sections`.
fn parsed(sections: &str) -> Config {
    Config::parse(&format!("owner = \"mark\"\n{sections}")).unwrap()
}

/// A heartbeat each hour that speaks at `deliver`.
fn beat(deliver: &str) -> String {
    format!("[heartbeat]\nprompt = \"check in\"\ntimezone = \"UTC\"\ndeliver = \"{deliver}\"\n")
}

/// A daemon of `config`, with an idea that waits, so each heartbeat passes
/// its precheck.
async fn with_idea(
    db: &Path,
    config: &Config,
    model: &Arc<MemoryModel>,
    clock: &HandClock,
    fake: &FakeDiscord,
) -> Daemon {
    let mut daemon = brief_daemon(db, config, model, clock, fake);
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
    daemon
}

/// What the fake Discord took, each with its channel.
fn sent(fake: &FakeDiscord) -> Vec<(String, String)> {
    fake.sent()
        .into_iter()
        .map(|sent| (sent.channel_id, sent.content))
        .collect()
}

fn dm(text: &str) -> (String, String) {
    (String::from("dm555"), String::from(text))
}

/// Ticks a few times more, so a second send would show.
async fn settle(daemon: &mut Daemon) {
    for _ in 0..4 {
        daemon.tick().await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn heartbeat_news_reaches_the_chat_once_and_stays_in_the_web_chat() {
    let fake = FakeDiscord::start().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(MemoryModel::default());
    let clock = HandClock::at("2026-11-14T12:00:00Z");
    let config = parsed(&beat("discord:555"));
    let db = dir.path().join("lg.db");
    let mut daemon = Box::pin(with_idea(&db, &config, &model, &clock, &fake)).await;
    // The answer to a person goes to its own channel, never here.
    assert_eq!(sent(&fake), []);
    see_all(&mut daemon).await;

    clock.set("2026-11-14T13:00:01Z");
    tick_until(&mut daemon, || !fake.sent().is_empty()).await;
    settle(&mut daemon).await;
    assert_eq!(sent(&fake), [dm("ok: check in")]);

    // The web chat holds the same news, unread.
    let (turns, ..) = thread(&mut daemon).await;
    let last = turns.last().unwrap();
    assert_eq!(last.from, Speaker::Unprompted);
    assert_eq!(last.text, "ok: check in");
    assert_eq!(unread_count(&mut daemon).await, 1);

    // A restart sends nothing again. The next heartbeat sends its own news.
    drop(daemon);
    let mut daemon = brief_daemon(&db, &config, &model, &clock, &fake);
    settle(&mut daemon).await;
    assert_eq!(sent(&fake).len(), 1);
    clock.set("2026-11-14T14:00:30Z");
    tick_until(&mut daemon, || fake.sent().len() == 2).await;
    settle(&mut daemon).await;
    assert_eq!(sent(&fake).len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_brief_and_a_heartbeat_to_one_user_send_one_message_each() {
    let fake = FakeDiscord::start().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(MemoryModel::default());
    let clock = HandClock::at("2026-11-14T07:00:00Z");
    // The brief slot and the heartbeat are due at the same time.
    let config = parsed(&format!(
        "[brief]\nschedule = \"0 8 * * *\"\ntimezone = \"UTC\"\nprompt = \"Morning.\"\n\
         to = \"discord:555\"\n{}",
        beat("discord:555")
    ));
    let db = dir.path().join("lg.db");
    let mut daemon = Box::pin(with_idea(&db, &config, &model, &clock, &fake)).await;

    clock.set("2026-11-14T08:00:01Z");
    tick_until(&mut daemon, || !fake.sent().is_empty()).await;
    settle(&mut daemon).await;
    assert_eq!(sent(&fake), [dm("ok: Morning.")], "the brief wins the tie");

    clock.set("2026-11-14T09:00:02Z");
    tick_until(&mut daemon, || fake.sent().len() == 2).await;
    settle(&mut daemon).await;
    assert_eq!(sent(&fake), [dm("ok: Morning."), dm("ok: check in")]);
}

/// The blocker of issue #42: an assistant that started with no delivery
/// takes one at a reload.
#[tokio::test(flavor = "multi_thread")]
async fn a_reload_turns_the_chat_delivery_on_and_off_for_a_running_assistant() {
    let fake = FakeDiscord::start().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(MemoryModel::default());
    let clock = HandClock::at("2026-11-14T12:00:00Z");
    let web = parsed(&beat("web"));
    let db = dir.path().join("lg.db");
    let mut daemon = Box::pin(with_idea(&db, &web, &model, &clock, &fake)).await;
    let before = model.calls.load(Ordering::SeqCst);
    clock.set("2026-11-14T13:00:01Z");
    tick_until(&mut daemon, || model.calls.load(Ordering::SeqCst) > before).await;
    settle(&mut daemon).await;
    assert_eq!(sent(&fake), [], "the web chat is the default");

    let merge = daemon.reload(parsed(&beat("discord:555"))).unwrap();
    assert_eq!(merge.applied, ["heartbeat"]);
    daemon.tick().await.unwrap();
    clock.set("2026-11-14T14:00:30Z");
    tick_until(&mut daemon, || !fake.sent().is_empty()).await;
    settle(&mut daemon).await;
    assert_eq!(sent(&fake), [dm("ok: check in")]);

    daemon.reload(web).unwrap();
    daemon.tick().await.unwrap();
    let before = model.calls.load(Ordering::SeqCst);
    clock.set("2026-11-14T15:01:00Z");
    tick_until(&mut daemon, || model.calls.load(Ordering::SeqCst) > before).await;
    settle(&mut daemon).await;
    assert!(model.calls.load(Ordering::SeqCst) > before);
    assert_eq!(sent(&fake).len(), 1, "back to the web chat");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_heartbeat_with_no_news_sends_nothing_with_memory_and_brief_off() {
    let fake = FakeDiscord::start().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(MemoryModel::default());
    let clock = HandClock::at("2026-11-14T12:00:00Z");
    // With plans off there is no precheck, so each heartbeat runs. The
    // delivery alone opens the store that keeps the sent reports.
    let config = |prompt: &str| {
        parsed(&format!(
            "[memory]\nenabled = false\n[tools]\nplans = false\n[heartbeat]\n\
             prompt = \"{prompt}\"\ntimezone = \"UTC\"\ndeliver = \"discord:555\"\n"
        ))
    };
    let db = dir.path().join("lg.db");
    let mut daemon = brief_daemon(&db, &config("quiet"), &model, &clock, &fake);
    daemon.tick().await.unwrap();
    clock.set("2026-11-14T13:00:01Z");
    tick_until(&mut daemon, || model.calls.load(Ordering::SeqCst) == 1).await;
    settle(&mut daemon).await;
    assert_eq!(model.calls.load(Ordering::SeqCst), 1);
    assert_eq!(sent(&fake), []);

    daemon.reload(config("check in")).unwrap();
    daemon.tick().await.unwrap();
    clock.set("2026-11-14T14:00:30Z");
    tick_until(&mut daemon, || !fake.sent().is_empty()).await;
    settle(&mut daemon).await;
    assert_eq!(sent(&fake), [dm("ok: check in")]);
}

/// A Sprite sleeps, or the owner restarts `lg serve`. The engine timer
/// fires in the first drive of the new process, before it arms a wake.
#[tokio::test(flavor = "multi_thread")]
async fn a_heartbeat_that_came_due_while_the_daemon_was_down_still_writes() {
    let fake = FakeDiscord::start().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(MemoryModel::default());
    let clock = HandClock::at("2026-11-14T12:00:00Z");
    let config = parsed(&beat("discord:555"));
    let db = dir.path().join("lg.db");
    let daemon = Box::pin(with_idea(&db, &config, &model, &clock, &fake)).await;
    drop(daemon);
    clock.set("2026-11-14T13:05:00Z");
    let mut daemon = brief_daemon(&db, &config, &model, &clock, &fake);
    tick_until(&mut daemon, || !fake.sent().is_empty()).await;
    settle(&mut daemon).await;
    assert_eq!(sent(&fake), [dm("ok: check in")]);
}

/// A brief at 08:00 to `discord:555`, and a heartbeat each hour in the web
/// chat with `prompt`.
fn brief_and_web_beat(prompt: &str) -> Config {
    parsed(&format!(
        "[brief]\nschedule = \"0 8 * * *\"\ntimezone = \"UTC\"\nprompt = \"Morning.\"\n\
         to = \"discord:555\"\n[heartbeat]\nprompt = \"{prompt}\"\ntimezone = \"UTC\"\n"
    ))
}

/// The provider fails the first model call of the tick at `due`, so the
/// tick waits for its retry.
async fn fail_first(daemon: &mut Daemon, model: &MemoryModel, clock: &HandClock, due: &str) {
    model.fails.store(1, Ordering::SeqCst);
    clock.set(due);
    tick_until(daemon, || model.fails.load(Ordering::SeqCst) == 0).await;
    settle(daemon).await;
    assert_eq!(model.fails.load(Ordering::SeqCst), 0, "a call failed");
}

/// The tick runs again at `retry` and ends.
async fn retry(daemon: &mut Daemon, model: &MemoryModel, clock: &HandClock, at: &str) {
    let before = model.calls.load(Ordering::SeqCst);
    clock.set(at);
    tick_until(daemon, || model.calls.load(Ordering::SeqCst) > before).await;
    settle(daemon).await;
    assert!(model.calls.load(Ordering::SeqCst) > before, "no retry");
}

/// Issue #584, case A: the brief came due while the daemon was down, and
/// its first model call fails.
#[tokio::test(flavor = "multi_thread")]
async fn a_brief_that_retries_after_a_restart_still_writes() {
    let fake = FakeDiscord::start().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(MemoryModel::default());
    let clock = HandClock::at("2026-11-14T07:00:00Z");
    let config = brief_and_web_beat("check in");
    let db = dir.path().join("lg.db");
    let daemon = Box::pin(with_idea(&db, &config, &model, &clock, &fake)).await;
    drop(daemon);
    let mut daemon = brief_daemon(&db, &config, &model, &clock, &fake);
    fail_first(&mut daemon, &model, &clock, "2026-11-14T08:05:00Z").await;
    assert_eq!(sent(&fake), []);
    retry(&mut daemon, &model, &clock, "2026-11-14T08:05:30Z").await;
    assert_eq!(sent(&fake), [dm("ok: Morning.")]);
}

/// Issue #584, case B: a heartbeat for the web chat came due while the
/// daemon was down, and the brief is the next wake.
#[tokio::test(flavor = "multi_thread")]
async fn a_web_heartbeat_that_retries_after_a_restart_never_goes_out_as_the_brief() {
    let fake = FakeDiscord::start().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(MemoryModel::default());
    let clock = HandClock::at("2026-11-14T06:20:00Z");
    let config = brief_and_web_beat("check in");
    let db = dir.path().join("lg.db");
    let daemon = Box::pin(with_idea(&db, &config, &model, &clock, &fake)).await;
    drop(daemon);
    let mut daemon = brief_daemon(&db, &config, &model, &clock, &fake);
    fail_first(&mut daemon, &model, &clock, "2026-11-14T07:25:00Z").await;
    retry(&mut daemon, &model, &clock, "2026-11-14T07:25:30Z").await;
    assert_eq!(sent(&fake), [], "the news stays in the web chat");

    // The brief of that day still goes out.
    clock.set("2026-11-14T08:00:01Z");
    tick_until(&mut daemon, || !fake.sent().is_empty()).await;
    settle(&mut daemon).await;
    assert_eq!(sent(&fake), [dm("ok: Morning.")]);
}

/// Issue #584: a reload with a new plan comes while the brief waits for
/// its retry. The new plan knows the tick that is open.
#[tokio::test(flavor = "multi_thread")]
async fn a_brief_that_retries_across_a_reload_still_writes() {
    let fake = FakeDiscord::start().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(MemoryModel::default());
    let clock = HandClock::at("2026-11-14T07:00:00Z");
    let db = dir.path().join("lg.db");
    let config = brief_and_web_beat("check in");
    let mut daemon = Box::pin(with_idea(&db, &config, &model, &clock, &fake)).await;
    fail_first(&mut daemon, &model, &clock, "2026-11-14T08:00:01Z").await;
    let merge = daemon.reload(brief_and_web_beat("look around")).unwrap();
    assert_eq!(merge.applied, ["heartbeat"]);
    settle(&mut daemon).await;
    retry(&mut daemon, &model, &clock, "2026-11-14T08:00:30Z").await;
    assert_eq!(sent(&fake), [dm("ok: Morning.")]);

    // The new plan arms the next wake once the tick ended.
    assert_eq!(
        daemon.wake.as_ref().and_then(Wake::armed_at),
        Some((
            "2026-11-14T09:00:30Z".parse().unwrap(),
            crate::wake::Kind::Heartbeat
        ))
    );
}

/// Ticks ran before the start of this process, and the wake was armed by
/// it. The first arm counts them, so an open tick never reads as one that
/// ran.
#[tokio::test(flavor = "multi_thread")]
async fn a_brief_that_retries_on_an_old_assistant_still_writes() {
    let fake = FakeDiscord::start().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(MemoryModel::default());
    let clock = HandClock::at("2026-11-13T07:00:00Z");
    let db = dir.path().join("lg.db");
    let config = brief_and_web_beat("check in");
    let mut daemon = Box::pin(with_idea(&db, &config, &model, &clock, &fake)).await;
    clock.set("2026-11-13T08:00:01Z");
    tick_until(&mut daemon, || !fake.sent().is_empty()).await;
    settle(&mut daemon).await;
    // A reload makes a new plan, which arms the timer from nothing.
    daemon.reload(brief_and_web_beat("look around")).unwrap();
    clock.set("2026-11-13T08:00:10Z");
    settle(&mut daemon).await;
    clock.set("2026-11-14T07:30:00Z");
    settle(&mut daemon).await;
    daemon.reload(brief_and_web_beat("check in")).unwrap();
    settle(&mut daemon).await;
    fail_first(&mut daemon, &model, &clock, "2026-11-14T08:00:01Z").await;
    retry(&mut daemon, &model, &clock, "2026-11-14T08:00:30Z").await;
    assert_eq!(sent(&fake), [dm("ok: Morning."), dm("ok: Morning.")]);
}

/// A memory pass ends while the brief waits for its retry. Its reflection
/// comes after the brief.
#[cfg(feature = "reflection")]
#[tokio::test(flavor = "multi_thread")]
async fn a_brief_that_retries_across_a_memory_pass_still_writes() {
    let fake = FakeDiscord::start().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(MemoryModel::default());
    let clock = HandClock::at("2026-11-14T07:00:00Z");
    let db = dir.path().join("lg.db");
    let config = brief_and_web_beat("check in");
    let mut daemon = Box::pin(with_idea(&db, &config, &model, &clock, &fake)).await;
    daemon
        .handle_request(UID, request("p-2", "I like tea"))
        .await;
    fail_first(&mut daemon, &model, &clock, "2026-11-14T08:00:01Z").await;
    daemon.plan(Planned {
        pass: String::from("pass-1"),
        prompt: String::from("One fact."),
        room: None,
        keys: Vec::new(),
        reflects: true,
    });
    settle(&mut daemon).await;
    retry(&mut daemon, &model, &clock, "2026-11-14T08:00:30Z").await;
    assert_eq!(sent(&fake), [dm("ok: Morning.")]);
    assert_eq!(
        daemon
            .wake
            .as_ref()
            .and_then(Wake::armed_at)
            .map(|(_, kind)| kind),
        Some(crate::wake::Kind::Reflection)
    );
}

/// News over the limit of one message goes out in parts. The engine tries
/// a failed delivery again, and that try sends only what is left (issue
/// #586).
#[tokio::test(flavor = "multi_thread")]
async fn long_news_that_fails_in_its_middle_repeats_no_part() {
    let fake = FakeDiscord::start().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(MemoryModel::default());
    let clock = HandClock::at("2026-11-14T12:00:00Z");
    let part = |mark: &str| mark.repeat(1_500);
    let config = parsed(&beat("discord:555").replace(
        "check in",
        &format!("{}\\n{}\\n{}", part("a"), part("b"), part("c")),
    ));
    let db = dir.path().join("lg.db");
    let mut daemon = Box::pin(with_idea(&db, &config, &model, &clock, &fake)).await;

    fake.fail_sends_after(1, 1);
    clock.set("2026-11-14T13:00:01Z");
    settle(&mut daemon).await;
    assert_eq!(sent(&fake).len(), 1, "the second part failed");
    // The engine waits a few seconds before each retry.
    for minute in 1..=3 {
        clock.set(&format!("2026-11-14T13:0{minute}:01Z"));
        settle(&mut daemon).await;
    }
    assert_eq!(
        sent(&fake),
        [
            dm(&format!("ok: {}", part("a"))),
            dm(&part("b")),
            dm(&part("c"))
        ]
    );
}
