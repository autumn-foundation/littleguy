//! Side threads beside the main chat, end to end on the loop of `lg serve`
//! (ADR `a-littleguy-has-side-threads`).

use std::future::Future;
use std::time::Duration;

use autumn_harvest_agent::{
    AgentError, BoxFuture, ChatRequest, ChatResponse, ChatRole, ContentPart, StopReason, TokenUsage,
};
use littleguy_core::subthread::Event;
use littleguy_core::thread_model::ThreadModel;
use littleguy_core::{ModelProvider, SubthreadId};
use littleguy_stores::SqliteStores;
use littleguy_stores::subthreads::Opener;
use serde_json::json;
use tokio::sync::Semaphore;

use super::*;
use crate::protocol::{SubthreadEntry, SubthreadPhase};

/// The longest that a test waits for one answer.
const LONG: Duration = Duration::from_secs(60);

/// A [`MemoryModel`] that waits for a permit before it answers a message
/// that starts with `hold`.
#[derive(Debug)]
struct Gated {
    inner: MemoryModel,
    gate: Semaphore,
    /// The tool calls of the next turn of the main chat, one for each answer
    /// of the model. A `hold` waits for a permit and calls nothing.
    script: std::sync::Mutex<std::collections::VecDeque<(&'static str, serde_json::Value)>>,
    /// The coding session of each call.
    sessions: std::sync::Mutex<Vec<Option<String>>>,
    /// Whether the provider refuses each call of a thread.
    down: std::sync::atomic::AtomicBool,
}

impl Default for Gated {
    fn default() -> Self {
        Self {
            inner: MemoryModel::default(),
            gate: Semaphore::new(0),
            script: std::sync::Mutex::default(),
            sessions: std::sync::Mutex::default(),
            down: std::sync::atomic::AtomicBool::default(),
        }
    }
}

impl AgentModel for Gated {
    fn chat<'a>(
        &'a self,
        request: &'a ChatRequest,
    ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        let text = littleguy_core::op_plan::before_tail(&request.messages)
            .last()
            .map(MemoryModel::text)
            .unwrap_or_default();
        let held = text.starts_with("hold");
        Box::pin(async move {
            let session = crate::telemetry::session_now();
            self.sessions.lock().unwrap().push(session);
            if held {
                self.gate.acquire().await.unwrap().forget();
            }
            let system = request.messages.first().map(MemoryModel::text);
            let of_thread = system.is_some_and(|text| text.contains("side thread #"));
            let down = self.down.load(std::sync::atomic::Ordering::SeqCst);
            if of_thread && (down || text.starts_with("refuse this")) {
                return Err(AgentError::new(
                    autumn_harvest_agent::ErrorKind::Provider,
                    "HTTP 400: refused",
                ));
            }
            // A message to dig asks for tools for as long as it may. The
            // engine and `lg` add user messages of their own to a turn.
            let digs = request
                .messages
                .iter()
                .rev()
                .filter(|message| message.role == ChatRole::User)
                .map(MemoryModel::text)
                .find(|text| text.contains("dig") || text.contains("Go on from"))
                .is_some_and(|text| text.contains("dig"));
            if of_thread && digs {
                let n = request.messages.len();
                return Ok(ChatResponse {
                    content: vec![ContentPart::ToolCall {
                        id: format!("dig-{n}"),
                        name: String::from("read_file"),
                        arguments: json!({"path": format!("{n}.md")}),
                    }],
                    stop_reason: StopReason::ToolUse,
                    usage: TokenUsage::new(1, 1),
                });
            }
            let next = (!of_thread)
                .then(|| self.script.lock().unwrap().pop_front())
                .flatten();
            if let Some(("hold", _)) = next {
                self.gate.acquire().await.unwrap().forget();
            } else if let Some((name, arguments)) = next {
                return Ok(ChatResponse {
                    content: vec![ContentPart::ToolCall {
                        id: format!("scripted-{name}"),
                        name: name.to_owned(),
                        arguments,
                    }],
                    stop_reason: StopReason::ToolUse,
                    usage: TokenUsage::new(1, 1),
                });
            }
            self.inner.chat(request).await
        })
    }
}

/// Opens the daemon of the main chat in `dir`.
fn open_main(dir: &Path, config: &Config, model: &Arc<Gated>) -> Daemon {
    let model: Arc<dyn AgentModel> = Arc::clone(model) as _;
    let extras = Extras {
        hosts_threads: true,
        ..Extras::default()
    };
    Daemon::open_with(&dir.join("lg.db"), config, model, UID, false, extras).unwrap()
}

/// Runs `daemon` on its loop while `script` talks to it. The script has a
/// task of its own: a tool or model call of the loop blocks the thread of
/// its task.
async fn serving<F: Future<Output = ()> + Send + 'static>(
    dir: &Path,
    daemon: Daemon,
    script: impl FnOnce(Handle) -> F,
) {
    serving_with(dir, daemon, Links::default(), script).await;
}

/// [`serving`], with the chat services of `links`.
async fn serving_with<F: Future<Output = ()> + Send + 'static>(
    dir: &Path,
    daemon: Daemon,
    links: Links,
    script: impl FnOnce(Handle) -> F,
) {
    let listener = bind(&dir.join("lg.sock")).await.unwrap();
    let (handle, jobs) = jobs(UID);
    let handle = handle.with_live(daemon.live()).with_reads(daemon.reads());
    let (stop_tx, stop_rx) = oneshot::channel::<()>();
    let stop = async {
        let _ = stop_rx.await;
    };
    // The host starts at the first pass of the loop.
    let started = daemon.reads();
    let talk = async {
        while started.threads().is_none() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        tokio::spawn(script(handle)).await.unwrap();
        stop_tx.send(()).unwrap();
    };
    let (served, ()) = tokio::join!(run(daemon, listener, links, None, jobs, stop), talk);
    served.unwrap();
}

async fn ask(handle: &Handle, request: Request) -> Response {
    tokio::time::timeout(LONG, handle.ask(request))
        .await
        .expect("an answer comes in time")
        .unwrap()
}

fn beside(thread: SubthreadId, request: Request) -> Request {
    Request::InSubthread {
        thread,
        request: Box::new(request),
    }
}

/// Opens a thread with no name, and gives its number.
async fn new_thread(handle: &Handle, key: &str) -> SubthreadId {
    let answer = ask(
        handle,
        Request::SubthreadOpen {
            key: String::from(key),
            title: None,
            project: None,
            model: None,
        },
    )
    .await;
    let Response::Subthread { entry } = answer else {
        panic!("a new thread answers itself: {answer:?}");
    };
    entry.id
}

/// The text of the reply to `text` in `thread`.
async fn say(handle: &Handle, thread: SubthreadId, id: &str, text: &str) -> String {
    reply(ask(handle, beside(thread, request(id, text))).await)
}

fn reply(answer: Response) -> String {
    let Response::Reply { text, .. } = answer else {
        panic!("a message gets a reply: {answer:?}");
    };
    text
}

async fn listed(handle: &Handle) -> Vec<SubthreadEntry> {
    let answer = ask(handle, Request::Subthreads).await;
    let Response::Subthreads { entries } = answer else {
        panic!("the list comes back: {answer:?}");
    };
    entries
}

/// Waits until `thread` stands in `phase`.
async fn until(handle: &Handle, thread: SubthreadId, phase: SubthreadPhase) {
    let wait = async {
        while !listed(handle)
            .await
            .iter()
            .any(|entry| entry.id == thread && entry.phase == phase)
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(LONG, wait)
        .await
        .unwrap_or_else(|_| panic!("the thread is never {phase:?}"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_thread_and_the_main_chat_run_at_the_same_time() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(Gated::default());
    let daemon = open_main(dir.path(), &config(), &model);
    serving(dir.path(), daemon, |handle| async move {
        let one = new_thread(&handle, "k-1").await;
        let two = new_thread(&handle, "k-2").await;
        assert_ne!(one, two);
        // The main chat is in a turn, and both threads answer.
        let main = tokio::spawn({
            let handle = handle.clone();
            async move { ask(&handle, request("c-1", "hold the main chat")).await }
        });
        assert_eq!(say(&handle, one, "c-2", "docs").await, "ok: docs");
        // One thread is in a turn too, and the other one answers.
        let held = tokio::spawn({
            let handle = handle.clone();
            async move { say(&handle, one, "c-3", "hold the thread").await }
        });
        until(&handle, one, SubthreadPhase::Working).await;
        assert_eq!(say(&handle, two, "c-4", "site").await, "ok: site");
        assert!(!main.is_finished() && !held.is_finished());
        model.gate.add_permits(2);
        assert_eq!(reply(main.await.unwrap()), "ok: hold the main chat");
        assert_eq!(held.await.unwrap(), "ok: hold the thread");
        // Each conversation holds its own turns only.
        let Response::Thread { turns, .. } = ask(&handle, beside(two, Request::Thread)).await
        else {
            panic!("a thread reads as the chat does");
        };
        let texts: Vec<_> = turns.into_iter().map(|turn| turn.text).collect();
        assert_eq!(texts, ["site", "ok: site"]);
        until(&handle, one, SubthreadPhase::Idle).await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_owner_opens_names_archives_and_restores_a_thread() {
    let dir = tempfile::tempdir().unwrap();
    let daemon = open_main(dir.path(), &config(), &Arc::default());
    serving(dir.path(), daemon, |handle| async move {
        assert_eq!(listed(&handle).await, []);
        let one = new_thread(&handle, "k-1").await;
        assert_eq!(new_thread(&handle, "k-1").await, one, "a retry opens none");
        // A new thread reads as empty and makes no file.
        assert!(matches!(
            ask(&handle, beside(one, Request::Thread)).await,
            Response::Thread { turns, .. } if turns.is_empty()
        ));
        // The first message names it, and the next one does not.
        say(&handle, one, "c-1", "fix the docs\nall of them").await;
        say(&handle, one, "c-2", "and the site").await;
        assert_eq!(listed(&handle).await[0].name(), "fix the docs");
        // A read of one thread gives its entry of the list.
        let entry = listed(&handle).await.remove(0);
        assert_eq!(
            ask(&handle, Request::SubthreadShow { thread: one }).await,
            Response::Subthread { entry }
        );
        let named = Request::SubthreadRename {
            thread: one,
            title: String::from("Docs"),
        };
        assert!(matches!(
            ask(&handle, named).await,
            Response::Subthread { entry } if entry.name() == "Docs"
        ));
        let archived = ask(&handle, Request::SubthreadArchive { thread: one }).await;
        assert!(matches!(
            archived,
            Response::Subthread { entry } if entry.phase == SubthreadPhase::Archived
        ));
        // An archived thread runs nothing, and its history still reads.
        let refused = ask(&handle, beside(one, request("c-3", "more"))).await;
        assert!(
            matches!(&refused, Response::Error { message } if message.contains("archived")),
            "{refused:?}"
        );
        assert!(matches!(
            ask(&handle, beside(one, Request::Thread)).await,
            Response::Thread { turns, .. } if turns.len() == 4
        ));
        ask(&handle, Request::SubthreadRestore { thread: one }).await;
        assert_eq!(say(&handle, one, "c-4", "more").await, "ok: more");
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_thread_takes_only_messages_decisions_and_reads() {
    let dir = tempfile::tempdir().unwrap();
    let daemon = open_main(dir.path(), &config(), &Arc::default());
    let reads = daemon.reads();
    serving(dir.path(), daemon, |handle| async move {
        let one = new_thread(&handle, "k-1").await;
        for request in [
            Request::NewConversation,
            Request::Subthreads,
            Request::Reload,
            beside(one, Request::Thread),
        ] {
            let answer = ask(&handle, beside(one, request)).await;
            assert!(
                matches!(&answer, Response::Error { message } if message.contains("main chat")),
                "{answer:?}"
            );
        }
        let gone = SubthreadId::new(99).unwrap();
        for request in [Request::Thread, request("c-1", "hello")] {
            let answer = ask(&handle, beside(gone, request)).await;
            assert!(
                matches!(&answer, Response::Error { message } if message.contains("#99")),
                "{answer:?}"
            );
        }
        let answer = ask(&handle, Request::SubthreadShow { thread: gone }).await;
        assert!(
            matches!(&answer, Response::Error { message } if message.contains("#99")),
            "{answer:?}"
        );
        // A stranger reaches no thread, on either path.
        assert_eq!(reads.answer(UID + 1, &Request::Subthreads).await, None);
        let show = Request::SubthreadShow { thread: one };
        assert_eq!(reads.answer(UID + 1, &show).await, None);
        let stranger = Handle {
            uid: UID + 1,
            ..handle.clone()
        };
        let answer = ask(&stranger, beside(one, request("c-2", "hello"))).await;
        assert!(
            matches!(&answer, Response::Error { message } if message.contains("only the owner")),
            "{answer:?}"
        );
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_daemon_off_the_loop_hosts_no_thread() {
    let dir = tempfile::tempdir().unwrap();
    let mut daemon = open_main(dir.path(), &config(), &Arc::default());
    assert!(matches!(
        daemon.handle_request(UID, Request::Subthreads).await,
        Response::Off { .. }
    ));
    let open = Request::SubthreadOpen {
        key: String::from("k-1"),
        title: None,
        project: None,
        model: None,
    };
    assert!(matches!(
        daemon.handle_request(UID, open).await,
        Response::Error { .. }
    ));
}

/// The web server of `lg serve` can take a request before the loop starts.
#[tokio::test(flavor = "multi_thread")]
async fn a_request_before_the_loop_waits_for_the_threads() {
    let dir = tempfile::tempdir().unwrap();
    let daemon = open_main(dir.path(), &config(), &Arc::default());
    let listener = bind(&dir.path().join("lg.sock")).await.unwrap();
    let (handle, jobs) = jobs(UID);
    let handle = handle.with_live(daemon.live()).with_reads(daemon.reads());
    let early = tokio::spawn(async move { new_thread(&handle, "k-1").await });
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!early.is_finished());
    let (stop_tx, stop_rx) = oneshot::channel::<()>();
    let stop = async {
        let _ = stop_rx.await;
    };
    let served = tokio::spawn(run(daemon, listener, Links::default(), None, jobs, stop));
    assert_eq!(early.await.unwrap().get(), 1);
    stop_tx.send(()).unwrap();
    served.await.unwrap().unwrap();
}

/// A request passes as soon as the reads show the host. So the host has all
/// that a thread opens from before anyone can see it.
#[tokio::test(flavor = "multi_thread")]
async fn a_host_that_a_request_can_see_opens_a_thread() {
    let dir = tempfile::tempdir().unwrap();
    let daemon = open_main(dir.path(), &config(), &Arc::default());
    daemon.publish();
    let reads = daemon.reads();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let early = std::thread::spawn(move || {
        ready_tx.send(()).unwrap();
        loop {
            if let Some(threads) = reads.threads() {
                return threads.seed().map(drop);
            }
            std::hint::spin_loop();
        }
    });
    ready_rx.recv().unwrap();
    let threads = daemon.start_threads();
    early.join().unwrap().unwrap();
    threads.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_thread_shares_the_memory_and_copies_the_files() {
    let dir = tempfile::tempdir().unwrap();
    let daemon = open_main(dir.path(), &config(), &Arc::default());
    serving(dir.path(), daemon, |handle| async move {
        ask(&handle, request("c-1", "save plan.md the first plan")).await;
        ask(&handle, request("c-2", "remember mark likes tea")).await;
        let one = new_thread(&handle, "k-1").await;
        let two = new_thread(&handle, "k-2").await;
        // The thread knows what the main chat learned, and starts with a
        // copy of its files.
        let known = say(&handle, one, "c-3", "recall").await;
        assert!(known.contains("mark likes tea"), "{known}");
        assert_eq!(
            say(&handle, one, "c-4", "show plan.md").await,
            "the first plan"
        );
        // A change of a file stays in its thread.
        say(&handle, one, "c-5", "save plan.md the plan of one").await;
        assert_eq!(
            say(&handle, one, "c-6", "show plan.md").await,
            "the plan of one"
        );
        assert_eq!(
            reply(ask(&handle, request("c-7", "show plan.md")).await),
            "the first plan"
        );
        assert_eq!(
            say(&handle, two, "c-8", "show plan.md").await,
            "the first plan"
        );
        let file = Request::WorkspaceFile {
            path: String::from("plan.md"),
        };
        assert!(matches!(
            ask(&handle, beside(one, file)).await,
            Response::WorkspaceFile { text: Some(text), .. } if text == "the plan of one"
        ));
        // What a thread learns, the main chat knows.
        say(&handle, one, "c-9", "remember mark dislikes mud").await;
        let known = reply(ask(&handle, request("c-10", "recall")).await);
        assert!(known.contains("mark dislikes mud"), "{known}");
    })
    .await;
}

/// A host on a new disk has the runtime file of a thread and not its files
/// (ADR `a-lost-workspace-starts-empty`).
#[tokio::test(flavor = "multi_thread")]
async fn a_thread_that_lost_its_files_goes_on() {
    let dir = tempfile::tempdir().unwrap();
    let serve = |text: &'static str, id: &'static str| {
        let daemon = open_main(dir.path(), &config(), &Arc::default());
        serving(dir.path(), daemon, move |handle| async move {
            let one = match listed(&handle).await.first() {
                Some(entry) => entry.id,
                None => new_thread(&handle, "k-1").await,
            };
            assert_eq!(say(&handle, one, id, text).await, "noted");
        })
    };
    serve("save plan.md tea", "c-1").await;
    let folder = crate::tools::workspace_for(&dir_of_thread(dir.path()).join("lg.db"));
    std::fs::remove_dir_all(&folder).unwrap();
    serve("save other.md milk", "c-2").await;
    assert!(folder.exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_thread_reads_the_main_chat_and_knows_what_it_is() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = config();
    config.tools.catalog = Some(false);
    let model = Arc::new(Gated::default());
    let daemon = open_main(dir.path(), &config, &model);
    let home = dir.path().to_path_buf();
    serving(dir.path(), daemon, |handle| async move {
        ask(&handle, request("c-1", "the code word is heron")).await;
        assert!(!model.inner.seen.lock().unwrap().contains("side thread"));
        let one = new_thread(&handle, "k-1").await;
        let _ = say(
            &handle,
            one,
            "c-2",
            r#"use read_main_chat {"find": "HERON"}"#,
        )
        .await;
        assert!(model.inner.seen.lock().unwrap().contains("side thread #1"));
        let home = dir_of_thread(&home);
        let kept = tool_results(&home.join("lg.db"));
        assert!(
            kept.iter()
                .any(|text| text.contains("the code word is heron")),
            "{kept:?}"
        );
    })
    .await;
}

/// Issue #718: a caller can keep one handle of a thread over many chats.
#[tokio::test(flavor = "multi_thread")]
async fn a_thread_with_a_held_handle_follows_a_reload() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("lg.toml");
    let text = |system: &str| format!("owner = \"mark\"\nsystem = \"{system}\"");
    std::fs::write(&file, text("Speak like a heron.")).unwrap();
    let config = Config::load(&file).unwrap();
    let model = Arc::new(Gated::default());
    let daemon = open_main(dir.path(), &config, &model).with_config_file(file.clone(), None);
    serving(dir.path(), daemon, |handle| async move {
        let one = new_thread(&handle, "k-1").await;
        let held = handle.thread(one).await.unwrap();
        ask(&held, request("c-1", "one")).await;
        std::fs::write(&file, text("Speak like an otter.")).unwrap();
        let answer = ask(&handle, Request::Reload).await;
        assert!(matches!(answer, Response::Reloaded { .. }), "{answer:?}");
        model.inner.seen.lock().unwrap().clear();
        ask(&held, request("c-2", "two")).await;
        let seen = model.inner.seen.lock().unwrap().clone();
        assert!(seen.contains("otter") && !seen.contains("heron"), "{seen}");
        // It is still a side thread.
        assert!(seen.contains("side thread #1"), "{seen}");
    })
    .await;
}

/// How many profile reloads the run of the one thread under `dir` took.
fn reloads_sent(dir: &Path) -> u32 {
    let db = rusqlite::Connection::open(dir_of_thread(dir).join("lg.db")).unwrap();
    db.query_row(
        "SELECT count(*) FROM harvest_signals WHERE idempotency_key LIKE 'reload-profile:%'",
        [],
        |row| row.get(0),
    )
    .unwrap()
}

/// The write-ahead log of the one thread under `dir`. It exists while a
/// daemon has the file open.
fn open_file(dir: &Path) -> bool {
    dir_of_thread(dir).join("lg.db-wal").exists()
}

/// How many times the daemon of a thread opened.
fn opens(handle: &Handle) -> u64 {
    threads(handle)
        .opens
        .load(std::sync::atomic::Ordering::SeqCst)
}

fn threads(handle: &Handle) -> Arc<super::super::subthreads::Threads> {
    Arc::clone(handle.reads.as_ref().unwrap().threads().unwrap())
}

/// ADR `a-thread-stays-open-for-the-next-message`.
#[tokio::test(flavor = "multi_thread")]
async fn a_quick_message_finds_the_thread_open() {
    let dir = tempfile::tempdir().unwrap();
    let daemon = open_main(dir.path(), &config(), &Arc::default());
    let home = dir.path().to_path_buf();
    serving(dir.path(), daemon, |handle| async move {
        let one = new_thread(&handle, "k-1").await;
        for n in 0..3 {
            say(&handle, one, &format!("c-{n}"), "a word").await;
        }
        assert_eq!(opens(&handle), 1, "one open for three messages");
        assert!(open_file(&home));
        let closes = async {
            while open_file(&home) {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        tokio::time::timeout(LONG, closes).await.unwrap();
        assert_eq!(say(&handle, one, "c-3", "a word").await, "ok: a word");
        assert_eq!(opens(&handle), 2, "the linger ended");
    })
    .await;
    assert!(
        !open_file(dir.path()),
        "the stop closes a thread that lingers"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_archive_closes_a_thread_that_lingers() {
    let dir = tempfile::tempdir().unwrap();
    let daemon = open_main(dir.path(), &config(), &Arc::default());
    let home = dir.path().to_path_buf();
    serving(dir.path(), daemon, |handle| async move {
        let one = new_thread(&handle, "k-1").await;
        say(&handle, one, "c-1", "a word").await;
        assert!(threads(&handle).lingers(one).await);
        ask(&handle, Request::SubthreadArchive { thread: one }).await;
        assert!(!open_file(&home));
        ask(&handle, Request::SubthreadRestore { thread: one }).await;
        assert_eq!(say(&handle, one, "c-2", "again").await, "ok: again");
    })
    .await;
}

/// The main chat can open many threads at once. None of them lingers.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_of_the_main_chat_keeps_no_thread_open() {
    let dir = tempfile::tempdir().unwrap();
    let daemon = open_main(dir.path(), &config(), &Arc::default());
    let home = dir.path().to_path_buf();
    serving(dir.path(), daemon, |handle| async move {
        let asker = littleguy_stores::subthread_asks::Asker {
            key: "k-1",
            attended: true,
            marks: littleguy_core::subthread::Marks::default(),
            now_ms: 1,
        };
        stores_of(&home)
            .open_asked(Some("Docs"), "a word", &asker)
            .unwrap();
        let one = SubthreadId::new(1).unwrap();
        let hosted = threads(&handle);
        hosted.poke(one);
        let answered = async {
            while turns_of(&handle, one).await < 2 {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        tokio::time::timeout(LONG, answered).await.unwrap();
        assert!(!hosted.lingers(one).await);
    })
    .await;
}

/// How many turns the page of `thread` shows.
async fn turns_of(handle: &Handle, thread: SubthreadId) -> usize {
    match ask(handle, beside(thread, Request::Thread)).await {
        Response::Thread { turns, .. } => turns.len(),
        _ => 0,
    }
}

/// The daemon of a thread opens again after each close (ADR
/// `a-thread-keeps-the-profile-it-read`).
#[tokio::test(flavor = "multi_thread")]
async fn a_thread_reads_its_profile_again_only_after_a_change() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("lg.toml");
    let text = |system: &str| format!("owner = \"mark\"\nsystem = \"{system}\"");
    std::fs::write(&file, text("Speak like a heron.")).unwrap();
    let config = Config::load(&file).unwrap();
    let model = Arc::new(Gated::default());
    let daemon = open_main(dir.path(), &config, &model).with_config_file(file.clone(), None);
    let home = dir.path().to_path_buf();
    let seen = Arc::clone(&model);
    let first = file.clone();
    serving(dir.path(), daemon, |handle| async move {
        let one = new_thread(&handle, "k-1").await;
        for n in 0..3 {
            say(&handle, one, &format!("c-{n}"), "a word").await;
            threads(&handle).close_idle(one).await;
        }
        assert_eq!(opens(&handle), 3);
        assert_eq!(reloads_sent(&home), 0, "nothing changed");

        std::fs::write(&first, text("Speak like an otter.")).unwrap();
        let answer = ask(&handle, Request::Reload).await;
        assert!(matches!(answer, Response::Reloaded { .. }), "{answer:?}");
        seen.inner.seen.lock().unwrap().clear();
        say(&handle, one, "c-3", "a word").await;
        let asked = seen.inner.seen.lock().unwrap().clone();
        assert!(
            asked.contains("otter") && !asked.contains("heron"),
            "{asked}"
        );
        threads(&handle).close_idle(one).await;
        say(&handle, one, "c-4", "a word").await;
        assert_eq!(reloads_sent(&home), 1, "one change");
    })
    .await;

    // The next process does not know what the run read, so it asks once.
    std::fs::write(&file, text("Speak like a stork.")).unwrap();
    let config = Config::load(&file).unwrap();
    let daemon = open_main(dir.path(), &config, &model).with_config_file(file, None);
    let home = dir.path().to_path_buf();
    model.inner.seen.lock().unwrap().clear();
    serving(dir.path(), daemon, |handle| async move {
        let one = SubthreadId::new(1).unwrap();
        say(&handle, one, "c-5", "a word").await;
        let asked = model.inner.seen.lock().unwrap().clone();
        assert!(
            asked.contains("stork") && !asked.contains("otter"),
            "{asked}"
        );
        threads(&handle).close_idle(one).await;
        say(&handle, one, "c-6", "a word").await;
        assert_eq!(reloads_sent(&home), 2, "one restart");
    })
    .await;
}

#[cfg(feature = "projects")]
#[tokio::test(flavor = "multi_thread")]
async fn an_archive_removes_the_checkouts_of_the_thread() {
    let dir = tempfile::tempdir().unwrap();
    let projects = dir.path().join("projects");
    let model = Arc::new(Gated::default());
    let daemon = open_main(dir.path(), &config(), &model);
    daemon.kit.projects_dir.set(projects.clone());
    serving(dir.path(), daemon, |handle| async move {
        let one = new_thread(&handle, "k-1").await;
        // Checkouts whose first sync did not end, so they hold nothing.
        for seat in ["1", "2"] {
            let meta = projects.join(".git/app/worktrees").join(seat);
            std::fs::create_dir_all(&meta).unwrap();
            std::fs::write(meta.join("HEAD"), "ref: refs/heads/none").unwrap();
            std::fs::create_dir_all(projects.join(format!("app_{seat}"))).unwrap();
        }
        ask(&handle, Request::SubthreadArchive { thread: one }).await;
        assert!(!projects.join("app_1").exists());
        assert!(projects.join("app_2").is_dir(), "another thread");
    })
    .await;
}

#[cfg(feature = "projects")]
#[tokio::test(flavor = "multi_thread")]
async fn an_archive_without_remote_credentials_keeps_unverified_checkouts() {
    let dir = tempfile::tempdir().unwrap();
    let projects = dir.path().join("projects");
    let model = Arc::new(Gated::default());
    let daemon = open_main(dir.path(), &config(), &model);
    daemon.kit.projects_dir.set(projects.clone());
    serving(dir.path(), daemon, |handle| async move {
        let one = new_thread(&handle, "k-1").await;
        for (name, head) in [
            ("dirty", Some("ref: refs/heads/none")),
            (
                "committed",
                Some("0123456789012345678901234567890123456789"),
            ),
            ("unknown", None),
        ] {
            let meta = projects.join(".git").join(name).join("worktrees/1");
            let checkout = projects.join(format!("{name}_1"));
            std::fs::create_dir_all(&meta).unwrap();
            std::fs::create_dir_all(&checkout).unwrap();
            if let Some(head) = head {
                std::fs::write(meta.join("HEAD"), head).unwrap();
            }
            if name == "dirty" {
                std::fs::write(checkout.join("work.txt"), "work").unwrap();
            }
        }
        ask(&handle, Request::SubthreadArchive { thread: one }).await;
        assert!(projects.join("dirty_1/work.txt").is_file());
        for name in ["dirty", "committed", "unknown"] {
            assert!(projects.join(format!("{name}_1")).is_dir(), "{name}");
            assert!(
                projects
                    .join(".git")
                    .join(name)
                    .join("worktrees/1")
                    .is_dir()
            );
        }
    })
    .await;
}

/// The one folder of a thread under `dir`.
fn dir_of_thread(dir: &Path) -> std::path::PathBuf {
    let mut folders = std::fs::read_dir(dir.join("threads")).unwrap();
    folders.next().unwrap().unwrap().path()
}

/// The tool results in the newest state of the runtime file `db`.
fn tool_results(db: &Path) -> Vec<String> {
    let id = AgentId::new("assistant", "mark").unwrap();
    let reader = littleguy_stores::runtime_state::StateReader::default();
    let reads::Committed::State(state) = reads::committed_state(&reader, db, &id).unwrap() else {
        panic!("the thread has a state");
    };
    state
        .transcript
        .iter()
        .flat_map(|message| &message.content)
        .filter_map(|part| match part {
            autumn_harvest_agent::ContentPart::ToolResult { content, .. } => Some(content.clone()),
            _ => None,
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_model_call_of_a_thread_goes_on_to_its_answer() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(Gated::default());
    let daemon = open_main(dir.path(), &config(), &model);
    serving(dir.path(), daemon, |handle| async move {
        let one = new_thread(&handle, "k-1").await;
        model
            .inner
            .fails
            .store(1, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(say(&handle, one, "c-1", "hello").await, "ok: hello");
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_chat_of_a_thread_streams_on_the_handle_and_the_socket() {
    let dir = tempfile::tempdir().unwrap();
    let daemon = open_main(dir.path(), &config(), &Arc::default());
    serving(dir.path(), daemon, |handle| async move {
        let one = new_thread(&handle, "k-1").await;
        let thread = handle.thread(one).await.unwrap();
        let mut pieces = thread.chat_live(String::from("hello"));
        drop(thread);
        let answer = loop {
            if let live::Piece::Answer(answer) = pieces.recv().await.unwrap() {
                break answer;
            }
        };
        assert_eq!(reply(answer), "ok: hello");
        // The status after a turn of a thread never waits for a long turn
        // of the main chat.
        let (answer, _status) = handle
            .ask_with_status(beside(one, request("c-2", "again")))
            .await
            .unwrap();
        assert_eq!(reply(answer), "ok: again");
    })
    .await;
}

/// A stop of the host lets the turn of a thread end, and the next start
/// has its answer.
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_waits_for_the_turn_of_a_thread() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(Gated::default());
    let daemon = open_main(dir.path(), &config(), &model);
    let open = Arc::clone(&model);
    serving(dir.path(), daemon, |handle| async move {
        let one = new_thread(&handle, "k-1").await;
        tokio::spawn({
            let handle = handle.clone();
            async move { handle.ask(beside(one, request("c-1", "hold on"))).await }
        });
        until(&handle, one, SubthreadPhase::Working).await;
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(200)).await;
            open.gate.add_permits(1);
        });
    })
    .await;
    let daemon = open_main(dir.path(), &config(), &model);
    serving(dir.path(), daemon, |handle| async move {
        let entries = listed(&handle).await;
        assert_eq!(entries[0].phase, SubthreadPhase::Idle);
        assert!(matches!(
            ask(&handle, beside(entries[0].id, Request::Thread)).await,
            Response::Thread { turns, .. } if turns.len() == 2 && turns[1].text == "ok: hold on"
        ));
    })
    .await;
}

/// The durable files close right after a daemon that fails, so no side
/// thread runs a turn then.
#[cfg(feature = "durability")]
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_after_start_closes_the_threads() {
    let dir = tempfile::tempdir().unwrap();
    let stores = SqliteStores::open(crate::memory::path_for(&dir.path().join("lg.db"))).unwrap();
    let thread = stores
        .open_subthread("k-1", Some("Docs"), Opener::Owner, (None, None), 1)
        .unwrap();
    drop(stores);
    let daemon = open_main(dir.path(), &config(), &Arc::default())
        .with_after_start(|| anyhow::bail!("no ship"));
    let listener = bind(&dir.path().join("lg.sock")).await.unwrap();
    let (handle, jobs) = jobs(UID);
    let handle = handle.with_live(daemon.live()).with_reads(daemon.reads());
    let stop = std::future::pending();
    let ended = run(daemon, listener, Links::default(), None, jobs, stop);
    let ended = tokio::time::timeout(LONG, ended).await.unwrap();
    assert_eq!(ended.unwrap_err().to_string(), "no ship");
    let late = handle.ask(beside(thread.id, request("c-1", "hello")));
    let late = tokio::time::timeout(LONG, late).await.unwrap();
    assert!(!matches!(late, Ok(Response::Reply { .. })), "{late:?}");
}

/// A crash leaves a thread marked as working. The next start drives it to
/// rest with no message.
#[tokio::test(flavor = "multi_thread")]
async fn a_start_brings_a_cut_thread_to_rest() {
    let dir = tempfile::tempdir().unwrap();
    let stores = SqliteStores::open(crate::memory::path_for(&dir.path().join("lg.db"))).unwrap();
    let thread = stores
        .open_subthread("k-1", Some("Docs"), Opener::Owner, (None, None), 1)
        .unwrap();
    stores.move_subthread(thread.id, Event::Start, 2).unwrap();
    drop(stores);
    let daemon = open_main(dir.path(), &config(), &Arc::default());
    serving(dir.path(), daemon, |handle| async move {
        until(&handle, thread.id, SubthreadPhase::Idle).await;
    })
    .await;
}

#[cfg(feature = "self-debug")]
#[tokio::test(flavor = "multi_thread")]
async fn the_spend_counts_the_threads() {
    let dir = tempfile::tempdir().unwrap();
    let daemon = open_main(dir.path(), &config(), &Arc::default());
    serving(dir.path(), daemon, |handle| async move {
        let one = new_thread(&handle, "k-1").await;
        ask(&handle, request("c-1", "hello")).await;
        say(&handle, one, "c-2", "hello").await;
        say(&handle, one, "c-3", "again").await;
        let answer = ask(&handle, Request::Spend { since_ms: 0 }).await;
        let Response::Spend { models, .. } = answer else {
            panic!("the spend comes back: {answer:?}");
        };
        let calls = |threads: bool| -> u64 {
            models
                .iter()
                .filter(|row| row.model.ends_with(" (threads)") == threads)
                .map(|row| row.calls)
                .sum()
        };
        assert_eq!((calls(false), calls(true)), (1, 2), "{models:?}");
    })
    .await;
}

/// ADR `a-side-thread-shows-its-cost`.
#[cfg(feature = "thread-spend")]
#[tokio::test(flavor = "multi_thread")]
async fn the_spend_names_each_thread() {
    let dir = tempfile::tempdir().unwrap();
    let daemon = open_main(dir.path(), &config(), &Arc::default());
    serving(dir.path(), daemon, |handle| async move {
        let one = new_thread(&handle, "k-1").await;
        let two = new_thread(&handle, "k-2").await;
        let quiet = new_thread(&handle, "k-3").await;
        ask(&handle, request("c-1", "hello")).await;
        say(&handle, one, "c-2", "hello").await;
        say(&handle, two, "c-3", "sort the docs").await;
        say(&handle, two, "c-4", "again").await;
        let calls = |models: &[crate::protocol::ModelSpend]| -> u64 {
            models.iter().map(|row| row.calls).sum()
        };
        let Response::Spend {
            models, threads, ..
        } = ask(&handle, Request::Spend { since_ms: 0 }).await
        else {
            panic!("the spend comes back");
        };
        let mut each: Vec<_> = threads
            .iter()
            .map(|one| (one.thread, one.name.as_str(), calls(&one.models)))
            .collect();
        each.sort_unstable();
        assert_eq!(each, [(one, "hello", 1), (two, "sort the docs", 2)]);
        assert_eq!(calls(&models), 4, "the rows of the models hold them all");
        // One thread alone, and one with no message yet.
        for (thread, expected) in [(one, 1), (two, 2), (quiet, 0)] {
            let request = Request::InSubthread {
                thread,
                request: Box::new(Request::Spend { since_ms: 0 }),
            };
            let Response::Spend { models, .. } = ask(&handle, request).await else {
                panic!("the spend of {thread} comes back");
            };
            assert_eq!(calls(&models), expected, "{thread}");
        }
    })
    .await;
}

/// A config whose tools each stand in the request, so the model calls them.
fn open_tools() -> Config {
    let mut config = config();
    config.tools.catalog = Some(false);
    config
}

/// Sends the main chat a message that makes it call `tool` with `input`,
/// and gives the answer.
async fn call(handle: &Handle, id: &str, tool: &str, input: &serde_json::Value) -> String {
    reply(ask(handle, request(id, &format!("use {tool} {input}"))).await)
}

/// Whether the run of `thread` has the flow label of outside text.
fn labelled(dir: &Path, thread: &littleguy_stores::subthreads::Subthread) -> bool {
    let db = dir.join("threads").join(thread.folder()).join("lg.db");
    let id = AgentId::new("assistant", "mark").unwrap();
    let reader = littleguy_stores::runtime_state::StateReader::default();
    let reads::Committed::State(state) = reads::committed_state(&reader, &db, &id).unwrap() else {
        panic!("the thread has a state");
    };
    let label = autumn_harvest_agent::flow::labels::UNTRUSTED_INPUT;
    state.flow_labels.contains(label)
}

/// The store of the main chat in `dir`.
fn stores_of(dir: &Path) -> SqliteStores {
    SqliteStores::open(crate::memory::path_for(&dir.join("lg.db"))).unwrap()
}

/// The thread that the assistant opened.
#[cfg(feature = "followups")]
fn own_thread(stores: &SqliteStores) -> littleguy_stores::subthreads::Subthread {
    let mut threads = stores.subthreads().unwrap().into_iter();
    threads
        .find(|thread| thread.opener == Opener::Assistant)
        .unwrap()
}

/// Waits until the turn number `turn` of the thread that the assistant
/// opened gave its report.
#[cfg(feature = "followups")]
async fn reported(stores: &SqliteStores, turn: u64) {
    let folder = own_thread(stores).folder();
    let key = format!("thread:{folder}:{turn}");
    let wait = async {
        while stores.wake_by_key(&key).unwrap().is_none() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(LONG, wait)
        .await
        .unwrap_or_else(|_| panic!("no report {key}"));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_archived_thread_keeps_its_failure_when_it_refuses_a_message() {
    let dir = tempfile::tempdir().unwrap();
    let daemon = open_main(dir.path(), &open_tools(), &Arc::default());
    serving(dir.path(), daemon, |handle| async move {
        let thread = new_thread(&handle, "open-1").await;
        say(&handle, thread, "m-1", "first question").await;
        let failed = ask(&handle, beside(thread, request("m-2", "refuse this"))).await;
        assert!(
            matches!(&failed, Response::NoAnswer { reason } if reason.contains("HTTP 400")),
            "{failed:?}"
        );
        ask(&handle, Request::SubthreadArchive { thread }).await;
        let refused = ask(&handle, beside(thread, request("m-3", "try again"))).await;
        assert!(
            matches!(&refused, Response::Error { message } if message.contains("archived")),
            "{refused:?}"
        );
        let restored = ask(&handle, Request::SubthreadRestore { thread }).await;
        assert!(
            matches!(restored, Response::Subthread { .. }),
            "{restored:?}"
        );
        assert!(listed(&handle).await[0].last_turn_failed);
        let read = call(
            &handle,
            "read-restored",
            "read_thread",
            &json!({"thread": 1}),
        )
        .await;
        assert!(
            read.contains("last_error") && read.contains("HTTP 400"),
            "{read}"
        );
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn replaying_a_message_keeps_the_failure_of_the_latest_turn() {
    let dir = tempfile::tempdir().unwrap();
    let daemon = open_main(dir.path(), &open_tools(), &Arc::default());
    serving(dir.path(), daemon, |handle| async move {
        let thread = new_thread(&handle, "open-1").await;
        say(&handle, thread, "m-1", "first question").await;
        let failed = ask(&handle, beside(thread, request("m-2", "refuse this"))).await;
        assert!(
            matches!(&failed, Response::NoAnswer { reason } if reason.contains("HTTP 400")),
            "{failed:?}"
        );
        let bad = ask(&handle, beside(thread, request("", "invalid"))).await;
        assert!(matches!(bad, Response::Error { .. }), "{bad:?}");
        assert!(listed(&handle).await[0].last_turn_failed);
        #[cfg(not(feature = "acp"))]
        {
            let editor = Request::EditorChat {
                message_id: "m-3".into(),
                text: "unsupported".into(),
                editor: None,
            };
            let bad = ask(&handle, beside(thread, editor)).await;
            assert!(matches!(bad, Response::Error { .. }), "{bad:?}");
            assert!(listed(&handle).await[0].last_turn_failed);
        }
        for (key, text) in [("m-2", "refuse this"), ("m-1", "first question")] {
            let replay = ask(&handle, beside(thread, request(key, text))).await;
            assert!(matches!(replay, Response::Duplicate { .. }), "{replay:?}");
            let read = call(
                &handle,
                &format!("read-{key}"),
                "read_thread",
                &json!({"thread": 1}),
            )
            .await;
            assert!(
                read.contains("last_error") && read.contains("HTTP 400"),
                "{read}"
            );
        }
    })
    .await;
}

#[cfg(feature = "followups")]
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_second_message_reports_the_failure_and_keeps_the_first_turn() {
    let dir = tempfile::tempdir().unwrap();
    let daemon = open_main(dir.path(), &open_tools(), &Arc::default());
    let stores = stores_of(dir.path());
    serving(dir.path(), daemon, |handle| async move {
        let open = json!({"action": "open", "name": "Job", "message": "first question"});
        call(&handle, "c-1", "threads", &open).await;
        reported(&stores, 1).await;
        let more = json!({"action": "message", "thread": 1, "message": "refuse this"});
        call(&handle, "c-2", "threads", &more).await;
        reported(&stores, 2).await;
        assert!(listed(&handle).await[0].last_turn_failed);
        let wakes = stores.pending_wakes().unwrap();
        let report = &wakes.last().unwrap().about;
        assert!(
            report.contains("It failed:") && report.contains("HTTP 400"),
            "{report}"
        );
        assert!(!report.contains("first question"), "{report}");
        let read = call(&handle, "c-3", "read_thread", &json!({"thread": 1})).await;
        assert!(read.contains("first question"), "{read}");
        assert!(
            read.contains("last_error") && read.contains("HTTP 400"),
            "{read}"
        );
        let retry = json!({"action": "message", "thread": 1, "message": "third question"});
        call(&handle, "c-4", "threads", &retry).await;
        reported(&stores, 3).await;
        assert!(!listed(&handle).await[0].last_turn_failed);
        let wakes = stores.pending_wakes().unwrap();
        let report = &wakes.last().unwrap().about;
        assert!(
            report.contains("outside") && !report.contains("failed"),
            "{report}"
        );
        let read = call(&handle, "c-5", "read_thread", &json!({"thread": 1})).await;
        assert!(
            read.contains("ok: third question") && !read.contains("last_error"),
            "{read}"
        );
    })
    .await;
}

#[cfg(feature = "followups")]
#[tokio::test(flavor = "multi_thread")]
async fn the_main_chat_gives_a_thread_a_job_and_takes_its_files() {
    let dir = tempfile::tempdir().unwrap();
    let daemon = open_main(dir.path(), &open_tools(), &Arc::default());
    let stores = stores_of(dir.path());
    let main = dir.path().to_owned();
    serving(dir.path(), daemon, |handle| async move {
        ask(&handle, request("c-1", "save plan.md first")).await;
        ask(&handle, request("c-2", "save own.md first")).await;
        let open = json!({"action": "open", "name": "Docs", "message": "save plan.md better"});
        let opened = call(&handle, "c-3", "threads", &open).await;
        assert!(opened.contains(r#""name":"Docs""#), "{opened}");
        reported(&stores, 1).await;
        // The same brief again is a loop.
        let again = call(&handle, "c-4", "threads", &open).await;
        assert!(again.contains("same message already"), "{again}");
        // An owner thread stands in the list too.
        new_thread(&handle, "k-1").await;
        let list = call(&handle, "c-5", "read_thread", &json!({})).await;
        assert!(list.contains(r#""opened_by":"you""#), "{list}");
        assert!(list.contains(r#""opened_by":"owner""#), "{list}");
        let read = call(&handle, "c-6", "read_thread", &json!({"thread": 1})).await;
        assert!(read.contains("save plan.md better"), "{read}");
        assert!(read.contains(r#""changed_files":["plan.md"]"#), "{read}");
        // The change of the main chat stays beside that of the thread.
        ask(&handle, request("c-7", "save own.md second")).await;
        let took = call(&handle, "c-8", "take_thread_files", &json!({"thread": 1})).await;
        assert!(took.contains(r#""changed":["plan.md"]"#), "{took}");
        for (id, file, text) in [("c-9", "plan.md", "better"), ("c-10", "own.md", "second")] {
            let shown = ask(&handle, request(id, &format!("show {file}"))).await;
            assert_eq!(reply(shown), text);
        }
        // Both sides change one file now.
        ask(&handle, request("c-11", "save plan.md mine")).await;
        let more = json!({"action": "message", "thread": 1, "message": "save plan.md theirs"});
        call(&handle, "c-12", "threads", &more).await;
        reported(&stores, 2).await;
        let clash = call(&handle, "c-13", "take_thread_files", &json!({"thread": 1})).await;
        assert!(clash.contains(r#""conflicts":["plan.md"]"#), "{clash}");
        let shown = ask(&handle, request("c-14", "show plan.md")).await;
        assert_eq!(reply(shown), "mine");
        let theirs = json!({"thread": 1, "file": "plan.md"});
        assert_eq!(
            call(&handle, "c-15", "read_thread", &theirs).await,
            "theirs"
        );
        let choice = json!({"thread": 1, "take_theirs": ["plan.md"]});
        let took = call(&handle, "c-16", "take_thread_files", &choice).await;
        assert!(took.contains(r#""merged":true"#), "{took}");
        let shown = ask(&handle, request("c-17", "show plan.md")).await;
        assert_eq!(reply(shown), "theirs");
        // The main chat read the thread, so it holds text from outside. Its
        // message brought that mark to the thread.
        let thread = own_thread(&stores);
        assert!(stores.turn_of(thread.id).unwrap().unwrap().marks.outside);
        assert!(labelled(&main, &thread));
        let away = json!({"action": "archive", "thread": 1});
        let away = call(&handle, "c-18", "threads", &away).await;
        assert!(away.contains("archived"), "{away}");
    })
    .await;
}

/// A daemon of the main chat whose heartbeat is due now, with `goals` due
/// goals. Its model makes the calls of `script` on that heartbeat. The number
/// is how far the clock of the daemon is ahead, in milliseconds.
#[cfg(all(
    feature = "followups",
    feature = "heartbeat",
    feature = "plans",
    feature = "self-debug"
))]
async fn at_a_heartbeat(
    dir: &Path,
    goals: usize,
    script: &[(&'static str, serde_json::Value)],
) -> (Daemon, Arc<std::sync::atomic::AtomicI64>) {
    const HOUR_MS: i64 = 3_600_000;
    let mut config = open_tools();
    config.heartbeat = heartbeat_config().heartbeat;
    let model = Arc::new(Gated::default());
    let start = Timestamp::now().as_millisecond();
    let ahead = Arc::new(std::sync::atomic::AtomicI64::new(0));
    let hand = Arc::clone(&ahead);
    let mut daemon = open_main(dir, &config, &model).with_clock(move || {
        let ahead = hand.load(std::sync::atomic::Ordering::SeqCst);
        crate::stamp::from_millis(Timestamp::now().as_millisecond() + ahead).unwrap()
    });
    let stores = stores_of(dir);
    for n in 0..goals {
        let (key, title) = (format!("g-{n}"), format!("Goal {n}"));
        let goal = stores
            .propose_goal(&key, &title, "It matters.", Some(60), None, 1)
            .unwrap();
        assert!(stores.accept_goal(goal, start - HOUR_MS).unwrap());
    }
    daemon.tick().await.unwrap();
    model.script.lock().unwrap().extend(script.iter().cloned());
    ahead.store(HOUR_MS + 1_000, std::sync::atomic::Ordering::SeqCst);
    (daemon, ahead)
}

/// Waits until `count` ticks of the main chat ran.
#[cfg(all(
    feature = "followups",
    feature = "heartbeat",
    feature = "plans",
    feature = "self-debug"
))]
async fn after_ticks(stores: &SqliteStores, count: usize) {
    let wait = async {
        while stores.recent_ticks(8).unwrap().len() < count {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(LONG, wait)
        .await
        .unwrap_or_else(|_| panic!("no {count} ticks: {:?}", stores.recent_ticks(8)));
}

/// The messages of the main chat in `dir`, after its loop ended.
#[cfg(all(
    feature = "followups",
    feature = "heartbeat",
    feature = "plans",
    feature = "self-debug"
))]
fn log_of_main(dir: &Path) -> String {
    let id = AgentId::new("assistant", "mark").unwrap();
    let reader = littleguy_stores::runtime_state::StateReader::default();
    let db = dir.join("lg.db");
    let reads::Committed::State(state) = reads::committed_state(&reader, &db, &id).unwrap() else {
        panic!("the main chat has a state");
    };
    serde_json::to_string(&state.transcript).unwrap()
}

/// ADR `a-heartbeat-hands-goals-to-threads`: a heartbeat with two due goals
/// reads the hint and opens a thread. The thread works with the rules of a
/// heartbeat, and its report wakes the main chat.
#[cfg(all(
    feature = "followups",
    feature = "heartbeat",
    feature = "plans",
    feature = "self-debug"
))]
#[tokio::test(flavor = "multi_thread")]
async fn a_heartbeat_gives_a_goal_to_a_thread_and_its_report_wakes_it() {
    let dir = tempfile::tempdir().unwrap();
    let brief = json!({"action": "open", "name": "Goal 0", "message": "look at goal 1"});
    let note = json!({"action": "goal_progress", "goal": 1, "note": "Side thread #1 has it."});
    let script = [
        ("list_plans", json!({})),
        ("threads", brief),
        ("plan", note),
    ];
    let (daemon, ahead) = Box::pin(at_a_heartbeat(dir.path(), 2, &script)).await;
    let stores = stores_of(dir.path());
    serving(dir.path(), daemon, |handle| async move {
        after_ticks(&stores, 1).await;
        reported(&stores, 1).await;
        let thread = own_thread(&stores);
        assert!(!stores.turn_of(thread.id).unwrap().unwrap().attended);
        // The second tick is the wake of the report. The engine runs no wake
        // sooner than a minute after its arm, so the clock goes on by steps.
        for _ in 0..30 {
            if stores.recent_ticks(8).unwrap().len() > 1 {
                break;
            }
            ahead.fetch_add(61_000, std::sync::atomic::Ordering::SeqCst);
            ask(&handle, Request::Workspace).await;
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        after_ticks(&stores, 2).await;
        // The goal of the thread waits for its next check.
        let goals = stores.plans().unwrap().goals;
        let given = goals.iter().find(|goal| goal.id == 1).unwrap();
        assert!(given.next_check_ms.unwrap() > Timestamp::now().as_millisecond());
    })
    .await;
    let log = log_of_main(dir.path());
    assert!(log.contains("More than one goal is due."), "{log}");
    assert!(log.contains(crate::wake::FOLLOWUP_MARK), "{log}");
}

/// One due goal has nothing to run beside it, and a person who asks for the
/// plans gave no work.
#[cfg(all(
    feature = "followups",
    feature = "heartbeat",
    feature = "plans",
    feature = "self-debug"
))]
#[tokio::test(flavor = "multi_thread")]
async fn one_due_goal_or_a_person_gets_no_hint() {
    let read = [("list_plans", json!({}))];
    let dir = tempfile::tempdir().unwrap();
    let (daemon, _) = Box::pin(at_a_heartbeat(dir.path(), 1, &read)).await;
    let stores = stores_of(dir.path());
    serving(dir.path(), daemon, |_| async move {
        after_ticks(&stores, 1).await;
    })
    .await;
    let log = log_of_main(dir.path());
    assert!(log.contains("Goal 0"), "{log}");
    assert!(!log.contains("More than one goal"), "{log}");
    let dir = tempfile::tempdir().unwrap();
    let (daemon, _) = Box::pin(at_a_heartbeat(dir.path(), 2, &[])).await;
    serving(dir.path(), daemon, |handle| async move {
        let plans = call(&handle, "c-1", "list_plans", &json!({})).await;
        assert!(plans.contains("Goal 1"), "{plans}");
        assert!(!plans.contains("More than one goal"), "{plans}");
    })
    .await;
}

/// ADR `the-main-chat-writes-to-the-threads-of-the-owner`: one request of
/// the owner to the main chat reaches the threads that the owner opened, and
/// brings them no mark. A heartbeat reaches none.
#[tokio::test(flavor = "multi_thread")]
async fn the_main_chat_passes_a_message_on_to_the_threads_of_the_owner() {
    let dir = tempfile::tempdir().unwrap();
    let daemon = open_main(dir.path(), &open_tools(), &Arc::default());
    let stores = stores_of(dir.path());
    serving(dir.path(), daemon, |handle| async move {
        let ids = [
            new_thread(&handle, "k-1").await,
            new_thread(&handle, "k-2").await,
        ];
        let list = call(&handle, "c-1", "threads", &json!({"action": "list"})).await;
        assert_eq!(list.matches(r#""opened_by":"owner""#).count(), 2, "{list}");
        for (n, id) in ids.into_iter().enumerate() {
            let pull = json!({"action": "message", "thread": id.get(), "message": "pull main"});
            let sent = call(&handle, &format!("m-{n}"), "threads", &pull).await;
            assert!(sent.contains("Read its answer later"), "{sent}");
            let wait = async {
                while turns_of(&handle, id).await < 2 {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            };
            tokio::time::timeout(LONG, wait).await.unwrap();
            let shown = ask(&handle, beside(id, Request::Thread)).await;
            let shown = format!("{shown:?}");
            assert!(shown.contains("The main chat passes this on"), "{shown}");
            assert!(shown.contains("pull main"), "{shown}");
            let turn = stores.turn_of(id).unwrap().unwrap();
            assert!(!turn.owes && !turn.marks.outside, "{turn:?}");
        }
        let stop = json!({"action": "stop", "thread": ids[0].get()});
        let stop = call(&handle, "c-2", "threads", &stop).await;
        assert!(stop.contains("only the owner stops"), "{stop}");
    })
    .await;
}

/// Waits until each thread of `ids` gave `count` messages no answer, and has
/// none left in its queue.
#[cfg(feature = "thread-resend")]
async fn unanswered(handle: &Handle, ids: &[SubthreadId], count: u32) {
    let wait = async {
        loop {
            let entries = listed(handle).await;
            let rests = |id: &SubthreadId| {
                entries.iter().any(|entry| {
                    entry.id == *id
                        && entry.phase == SubthreadPhase::Idle
                        && (entry.queued, entry.unanswered) == (0, count)
                })
            };
            if ids.iter().all(rests) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(LONG, wait)
        .await
        .unwrap_or_else(|_| panic!("never {count} messages with no answer"));
}

/// ADR `a-side-thread-keeps-an-unanswered-message` (issue #875): the
/// provider is down while the main chat passes a message on to two threads.
/// Each thread keeps the message with its error, and one request sends each
/// one again, once.
#[cfg(feature = "thread-resend")]
#[tokio::test(flavor = "multi_thread")]
async fn a_message_that_got_no_answer_goes_out_again_when_the_owner_says_so() {
    use std::sync::atomic::Ordering;

    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(Gated::default());
    let daemon = open_main(dir.path(), &open_tools(), &model);
    serving(dir.path(), daemon, |handle| async move {
        let ids = [
            new_thread(&handle, "k-1").await,
            new_thread(&handle, "k-2").await,
        ];
        model.down.store(true, Ordering::SeqCst);
        for (n, id) in ids.into_iter().enumerate() {
            let pull = json!({"action": "message", "thread": id.get(), "message": "pull main"});
            call(&handle, &format!("m-{n}"), "threads", &pull).await;
        }
        unanswered(&handle, &ids, 1).await;
        let kept = ask(&handle, Request::SubthreadUnanswered { thread: ids[0] }).await;
        let Response::SubthreadUnanswered { entries } = kept else {
            panic!("the messages come back: {kept:?}");
        };
        assert_eq!(entries.len(), 1);
        assert!(entries[0].text.contains("pull main"), "{entries:?}");
        assert!(entries[0].error.contains("HTTP 400"), "{entries:?}");
        // The main chat can tell the owner which threads have no word yet.
        let list = call(&handle, "c-1", "threads", &json!({"action": "list"})).await;
        let marks = list.matches(r#""messages_with_no_answer":1"#).count();
        assert_eq!(marks, 2, "{list}");
        assert!(!list.contains("HTTP 400"), "the list names no error: {list}");

        // Still down: the message stays, and nothing gets lost.
        let all = Request::SubthreadResend {
            thread: None,
            message: None,
        };
        let sent = ask(&handle, all.clone()).await;
        assert!(
            matches!(&sent, Response::SubthreadsResent { messages: 2, threads } if threads.len() == 2),
            "{sent:?}"
        );
        unanswered(&handle, &ids, 1).await;
        model.down.store(false, Ordering::SeqCst);
        ask(&handle, all.clone()).await;
        unanswered(&handle, &ids, 0).await;
        for id in ids {
            let shown = ask(&handle, beside(id, Request::Thread)).await;
            let shown = format!("{shown:?}");
            // Once in the message, and once in the answer that repeats it.
            assert_eq!(shown.matches("pull main").count(), 2, "{shown}");
        }
        let again = ask(&handle, all).await;
        assert!(
            matches!(&again, Response::SubthreadsResent { messages: 0, .. }),
            "{again:?}"
        );
    })
    .await;
}

/// The same message of the main chat goes out again when the thread did not
/// get it, and the owner can let one go.
#[cfg(feature = "thread-resend")]
#[tokio::test(flavor = "multi_thread")]
async fn the_main_chat_sends_a_message_again_that_got_no_answer() {
    use std::sync::atomic::Ordering;

    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(Gated::default());
    let daemon = open_main(dir.path(), &open_tools(), &model);
    serving(dir.path(), daemon, |handle| async move {
        let id = new_thread(&handle, "k-1").await;
        let pull = json!({"action": "message", "thread": 1, "message": "pull main"});
        model.down.store(true, Ordering::SeqCst);
        for (n, key) in ["m-1", "m-2"].into_iter().enumerate() {
            let sent = call(&handle, key, "threads", &pull).await;
            assert!(sent.contains("Read its answer later"), "{n}: {sent}");
            unanswered(&handle, &[id], 1).await;
        }
        let dismiss = Request::SubthreadDismiss {
            thread: id,
            message: None,
        };
        let gone = ask(&handle, dismiss.clone()).await;
        assert!(
            matches!(&gone, Response::Subthread { entry } if entry.unanswered == 0),
            "{gone:?}"
        );
        for request in [
            dismiss,
            Request::SubthreadResend {
                thread: Some(id),
                message: None,
            },
        ] {
            let nothing = ask(&handle, request).await;
            assert!(
                matches!(&nothing, Response::Error { message } if message.contains("no such message")),
                "{nothing:?}"
            );
        }
        ask(&handle, Request::SubthreadArchive { thread: id }).await;
        let resend = Request::SubthreadResend {
            thread: Some(id),
            message: None,
        };
        let refused = ask(&handle, resend).await;
        assert!(
            matches!(&refused, Response::Error { message } if message.contains("is archived")),
            "{refused:?}"
        );
    })
    .await;
}

/// Waits until the last turn of `id` stopped early, or until it did not, and
/// gives the entry of the thread.
#[cfg(feature = "thread-go-on")]
async fn at_rest(handle: &Handle, id: SubthreadId, early: bool) -> SubthreadEntry {
    let wait = async {
        loop {
            let entries = listed(handle).await;
            let found = entries.into_iter().find(|entry| {
                entry.id == id
                    && entry.phase == SubthreadPhase::Idle
                    && entry.queued == 0
                    && entry.early_stop.is_some() == early
            });
            if let Some(entry) = found {
                return entry;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(LONG, wait)
        .await
        .unwrap_or_else(|_| panic!("an early stop is never {early}"))
}

/// ADR `a-side-thread-goes-on-after-an-early-stop` (issue #911): a turn that
/// used up its tool rounds says so in its thread, whoever wrote the message,
/// and one request of the owner lets each such thread go on, once.
#[cfg(feature = "thread-go-on")]
#[tokio::test(flavor = "multi_thread")]
async fn a_thread_that_stopped_early_says_why_and_goes_on() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = open_tools();
    config.max_steps = Some(2);
    let daemon = open_main(dir.path(), &config, &Arc::default());
    let stores = stores_of(dir.path());
    serving(dir.path(), daemon, |handle| async move {
        let (passed, typed, fine) = (
            new_thread(&handle, "k-1").await,
            new_thread(&handle, "k-2").await,
            new_thread(&handle, "k-3").await,
        );
        let dig = json!({"action": "message", "thread": passed.get(), "message": "dig"});
        call(&handle, "m-1", "threads", &dig).await;
        let typed_in = ask(&handle, beside(typed, request("c-1", "dig here"))).await;
        assert!(
            matches!(&typed_in, Response::NoAnswer { reason } if reason.contains("tool round")),
            "{typed_in:?}"
        );
        say(&handle, fine, "c-2", "docs").await;
        for id in [passed, typed] {
            let stop = at_rest(&handle, id, true).await.early_stop.unwrap();
            assert!(stop.goes_on, "{stop:?}");
            assert_eq!(
                stop.reason,
                "I used every tool round that one message gets"
            );
        }
        at_rest(&handle, fine, false).await;
        // The main chat can tell the owner which threads are not done.
        let list = call(&handle, "c-3", "threads", &json!({"action": "list"})).await;
        assert_eq!(list.matches("stopped_early").count(), 2, "{list}");

        let refused = ask(&handle, Request::SubthreadGoOn { thread: Some(fine) }).await;
        assert!(
            matches!(&refused, Response::Error { message } if message.contains("did not stop early")),
            "{refused:?}"
        );
        let on = ask(&handle, Request::SubthreadGoOn { thread: None }).await;
        assert!(
            matches!(&on, Response::SubthreadsGoOn { threads } if threads.len() == 2),
            "{on:?}"
        );
        for id in [passed, typed] {
            at_rest(&handle, id, false).await;
            let shown = format!("{:?}", ask(&handle, beside(id, Request::Thread)).await);
            // Once in the message, and once in the answer that repeats it.
            assert_eq!(shown.matches("Go on from where").count(), 2, "{shown}");
            let turn = stores.turn_of(id).unwrap().unwrap();
            assert!(turn.attended && !turn.owes, "{turn:?}");
        }
        let again = ask(&handle, Request::SubthreadGoOn { thread: None }).await;
        assert!(
            matches!(&again, Response::SubthreadsGoOn { threads } if threads.is_empty()),
            "{again:?}"
        );
    })
    .await;
}

/// An early stop stays over a restart. An archived thread takes no press.
#[cfg(feature = "thread-go-on")]
#[tokio::test(flavor = "multi_thread")]
async fn an_early_stop_stays_over_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = open_tools();
    config.max_steps = Some(2);
    let daemon = open_main(dir.path(), &config, &Arc::default());
    serving(dir.path(), daemon, |handle| async move {
        let id = new_thread(&handle, "k-1").await;
        ask(&handle, beside(id, request("c-1", "dig"))).await;
        at_rest(&handle, id, true).await;
    })
    .await;
    let daemon = open_main(dir.path(), &config, &Arc::default());
    serving(dir.path(), daemon, |handle| async move {
        let id = listed(&handle).await[0].id;
        at_rest(&handle, id, true).await;
        let press = Request::SubthreadGoOn { thread: Some(id) };
        ask(&handle, Request::SubthreadArchive { thread: id }).await;
        let refused = ask(&handle, press.clone()).await;
        assert!(
            matches!(&refused, Response::Error { message } if message.contains("is archived")),
            "{refused:?}"
        );
        ask(&handle, Request::SubthreadRestore { thread: id }).await;
        let on = ask(&handle, press).await;
        assert!(
            matches!(&on, Response::SubthreadsGoOn { threads } if threads.len() == 1),
            "{on:?}"
        );
        at_rest(&handle, id, false).await;
    })
    .await;
}

/// The main chat writes a file and opens a thread in one turn. The engine
/// did not commit that file yet, and the thread starts with it.
#[cfg(feature = "followups")]
#[tokio::test(flavor = "multi_thread")]
async fn a_thread_starts_with_the_files_of_the_turn_that_opens_it() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(Gated::default());
    let daemon = open_main(dir.path(), &open_tools(), &model);
    let stores = stores_of(dir.path());
    serving(dir.path(), daemon, |handle| async move {
        ask(&handle, request("c-1", "save plan.md old")).await;
        model.script.lock().unwrap().extend([
            ("write_file", json!({"path": "plan.md", "text": "new"})),
            (
                "threads",
                json!({"action": "open", "message": "save own.md x"}),
            ),
            ("hold", json!({})),
        ]);
        let turn = {
            let handle = handle.clone();
            tokio::spawn(async move { ask(&handle, request("c-2", "go")).await })
        };
        // The thread ends its turn while that of the main chat still runs.
        while stores.subthreads().unwrap().is_empty() {
            assert!(!turn.is_finished());
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        reported(&stores, 1).await;
        assert!(!turn.is_finished());
        model.gate.add_permits(1);
        turn.await.unwrap();
        let plan = json!({"thread": 1, "file": "plan.md"});
        assert_eq!(call(&handle, "c-3", "read_thread", &plan).await, "new");
        // The base of the merge is the same copy.
        let read = call(&handle, "c-4", "read_thread", &json!({"thread": 1})).await;
        assert!(read.contains(r#""changed_files":["own.md"]"#), "{read}");
    })
    .await;
}

/// The owner reads the answer in the thread, so a thread of the owner gives
/// no report, also after a message that the main chat passed on.
#[cfg(feature = "followups")]
#[tokio::test(flavor = "multi_thread")]
async fn a_turn_of_the_owner_gives_no_report() {
    let dir = tempfile::tempdir().unwrap();
    let daemon = open_main(dir.path(), &open_tools(), &Arc::default());
    let stores = stores_of(dir.path());
    serving(dir.path(), daemon, |handle| async move {
        let owned = new_thread(&handle, "k-1").await;
        say(&handle, owned, "c-1", "hello").await;
        let write = json!({"action": "message", "thread": 1, "message": "more"});
        call(&handle, "c-2", "threads", &write).await;
        let wait = async {
            while turns_of(&handle, owned).await < 4 {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        tokio::time::timeout(LONG, wait).await.unwrap();
        // The thread comes to rest after its report, if it gives one.
        until(&handle, owned, SubthreadPhase::Idle).await;
        let folder = stores.subthreads().unwrap()[0].folder();
        for turn in 1..=2 {
            let key = format!("thread:{folder}:{turn}");
            assert_eq!(stores.wake_by_key(&key).unwrap(), None, "{key}");
        }
    })
    .await;
}

/// Waits until `thread` has `count` turns.
#[cfg(any(feature = "jobs", all(feature = "projects", feature = "followups")))]
async fn grown(handle: &Handle, thread: SubthreadId, count: usize) {
    let wait = async {
        while turns_of(handle, thread).await < count {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(LONG, wait)
        .await
        .unwrap_or_else(|_| panic!("the thread never has {count} turns"));
}

/// ADR `a-thread-with-its-own-sprite`: the end of a job wakes the thread that
/// started it.
#[cfg(feature = "jobs")]
#[tokio::test(flavor = "multi_thread")]
async fn the_end_of_a_job_wakes_the_thread_that_started_it() {
    use crate::jobs::{Ended, Entry, Jobs};
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(Gated::default());
    let daemon = open_main(dir.path(), &config(), &model);
    let stores = stores_of(dir.path());
    serving(dir.path(), daemon, |handle| async move {
        let one = new_thread(&handle, "k-1").await;
        say(&handle, one, "c-1", "start a build").await;
        let jobs = Arc::new(Jobs::new(None, 9, None, false));
        let bell: Arc<dyn crate::jobs::Waker> = Arc::new(super::super::subthreads::JobBell::new(
            super::super::subthreads::HostLink::to(&threads(&handle)),
            &stores,
            one,
        ));
        let end = |call: &str| {
            let entry = Entry {
                runtime: String::from("bash"),
                project: None,
                waker: Some(Arc::clone(&bell)),
                thread: Some(1),
            };
            let ended = Ended::without_output(String::from("failed: <outside>"), 1);
            jobs.enter(call, entry, |_| async { Some(ended) }).unwrap()
        };
        let id = end("call-1");
        grown(&handle, one, 4).await;
        until(&handle, one, SubthreadPhase::Idle).await;
        let Response::Thread { turns, .. } = ask(&handle, beside(one, Request::Thread)).await
        else {
            panic!("the thread reads");
        };
        let woke = &turns[2].text;
        assert!(woke.contains(id.as_str()), "{woke}");
        assert!(!woke.contains("outside"), "{woke}");
        // Nobody watched that turn, and it owes the main chat nothing.
        let turn = stores.turn_of(one).unwrap().unwrap();
        assert!(!turn.attended && !turn.owes);
        // A turn that sees the end takes the wake back.
        let held = tokio::spawn({
            let handle = handle.clone();
            async move { say(&handle, one, "c-2", "hold the thread").await }
        });
        until(&handle, one, SubthreadPhase::Working).await;
        let id = end("call-2");
        let waits = async {
            while stores.next_ask(one).unwrap().is_none() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        tokio::time::timeout(LONG, waits).await.unwrap();
        // The registry takes the wake just after the store has it.
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(jobs.list(None)["jobs"][0]["job"], id.as_str());
        assert!(stores.next_ask(one).unwrap().is_some());
        assert_eq!(jobs.list(Some(one))["jobs"][0]["state"], "ended");
        assert_eq!(stores.next_ask(one).unwrap(), None);
        model.gate.add_permits(1);
        held.await.unwrap();
        assert_eq!(turns_of(&handle, one).await, 6);
    })
    .await;
}

/// The section of one project `app`, which has a project Sprite with
/// `sprite`.
#[cfg(any(
    feature = "project-sprite",
    all(feature = "projects", feature = "followups")
))]
fn app_project(sprite: bool) -> littleguy_core::ProjectsConfig {
    littleguy_core::ProjectsConfig {
        mutants: littleguy_core::MutantsConfig::default(),
        review: littleguy_core::ReviewConfig::default(),
        dir: None,
        git_url: String::from("http://127.0.0.1:9/git"),
        agent: None,
        git_token_env: Some(String::from("ZERG_MCP_TOKEN")),
        tools: littleguy_core::ProjectTools::Typed,
        projects: vec![littleguy_core::Project {
            name: String::from("app"),
            integration: String::from("github"),
            repo: String::from("acme/app"),
            base: None,
            unattended: true,
            ready_prs: false,
            sprite,
        }],
    }
}

/// ADR `a-thread-with-its-own-sprite`: a thread with a Sprite of its own is a
/// coding session, and the calls of its turns run in that session.
#[cfg(feature = "project-sprite")]
#[tokio::test(flavor = "multi_thread")]
async fn a_thread_with_its_own_sprite_is_a_session() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = config();
    config.projects = Some(app_project(true));
    let model = Arc::new(Gated::default());
    let daemon = open_main(dir.path(), &config, &model);
    serving(dir.path(), daemon, |handle| async move {
        let open = Request::SubthreadOpen {
            key: String::from("k-1"),
            title: None,
            project: Some(String::from("app")),
            model: None,
        };
        let Response::Subthread { entry } = ask(&handle, open).await else {
            panic!("the thread opens");
        };
        assert_eq!(entry.project.as_deref(), Some("app"));
        let other = new_thread(&handle, "k-2").await;
        model.sessions.lock().unwrap().clear();
        say(&handle, entry.id, "c-1", "fix it").await;
        say(&handle, other, "c-2", "docs").await;
        let calls = model.sessions.lock().unwrap().clone();
        assert_eq!(calls, [Some(format!("session-{}", entry.id.get())), None]);
    })
    .await;
}

/// ADR `a-thread-with-its-own-sprite`: a failed check wakes the thread that
/// pushed the branch, and any other one wakes the main chat.
#[cfg(all(feature = "projects", feature = "followups"))]
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_check_wakes_the_thread_that_pushed_the_branch() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = config();
    config.projects = Some(app_project(false));
    let projects = dir.path().join("projects");
    let git = projects.join(".git/app");
    std::fs::create_dir_all(&git).unwrap();
    let run = |args: &[&str]| {
        let done = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(args)
            .current_dir(&git)
            .env("GIT_DIR", &git)
            .env("GIT_WORK_TREE", dir.path())
            .status();
        assert!(done.unwrap().success(), "{args:?}");
    };
    run(&["init", "-q"]);
    run(&["commit", "-q", "--allow-empty", "-m", "seed"]);
    run(&["update-ref", "refs/lg/pushed/1/fix/+", "HEAD"]);
    let model: Arc<dyn AgentModel> = Arc::new(Gated::default());
    let token =
        |name: &str| (name == "ZERG_MCP_TOKEN").then(|| String::from("zmcp.mark.0123456789abcdef"));
    let extras = Extras {
        hosts_threads: true,
        keys: Arc::new(crate::house_keys::HouseKeys::env_only(Arc::new(token))),
        ..Extras::default()
    };
    let db = dir.path().join("lg.db");
    let daemon = Daemon::open_with(&db, &config, model, UID, false, extras).unwrap();
    daemon.kit.projects_dir.set(projects);
    let stores = stores_of(dir.path());
    serving(dir.path(), daemon, |handle| async move {
        let one = new_thread(&handle, "k-1").await;
        say(&handle, one, "c-1", "fix it").await;
        let failed = |branch: &str| {
            let check = FailedCheck {
                repo: String::from("acme/app"),
                branch: String::from(branch),
            };
            handle.fleet_wake(
                format!("w-{}", branch.len()),
                String::from("a note"),
                Some(BranchNews::Failed(check)),
            )
        };
        for _ in 0..2 {
            failed("lg/mark/fix").await.unwrap().unwrap();
        }
        grown(&handle, one, 4).await;
        until(&handle, one, SubthreadPhase::Idle).await;
        assert_eq!(turns_of(&handle, one).await, 4, "a retry wakes it once");
        assert_eq!(stores.wake_by_key("fleet:w-11").unwrap(), None);
        failed("lg/mark/other").await.unwrap().unwrap();
        assert!(stores.wake_by_key("fleet:w-13").unwrap().is_some());
        // A review of the PR of the branch wakes the same thread.
        for (wake, last, turns) in [("r-1", false, 6), ("r-2", true, 8)] {
            let review = NewReview {
                repo: String::from("acme/app"),
                branch: String::from("lg/mark/fix"),
                last,
            };
            let news = Some(BranchNews::Reviewed(review));
            let woken = handle.fleet_wake(String::from(wake), String::from("a note"), news);
            woken.await.unwrap().unwrap();
            grown(&handle, one, turns).await;
            until(&handle, one, SubthreadPhase::Idle).await;
            assert_eq!(stores.wake_by_key(&format!("fleet:{wake}")).unwrap(), None);
        }
        // The same topic of another agent is not the branch of this thread.
        failed("lg/other/fix").await.unwrap().unwrap();
        assert!(stores.wake_by_key("fleet:w-12").unwrap().is_some());
        // An archived thread runs nothing, so the main chat hears of it.
        ask(&handle, Request::SubthreadArchive { thread: one }).await;
        let check = FailedCheck {
            repo: String::from("acme/app"),
            branch: String::from("lg/mark/fix"),
        };
        let late = handle.fleet_wake(
            String::from("late"),
            String::from("a note"),
            Some(BranchNews::Failed(check)),
        );
        late.await.unwrap().unwrap();
        assert!(stores.wake_by_key("fleet:late").unwrap().is_some());
    })
    .await;
}

/// Gives each choice a model of its own, and knows only one name.
#[derive(Debug, Default)]
struct OneModel(Arc<Gated>);

impl crate::subthreads::Models for OneModel {
    fn build(&self, choice: &ThreadModel) -> anyhow::Result<Arc<dyn AgentModel>> {
        anyhow::ensure!(choice.name.as_deref() == Some("a/b"), "no key for it");
        Ok(Arc::clone(&self.0) as _)
    }

    fn filled(&self, choice: &ThreadModel) -> anyhow::Result<ThreadModel> {
        Ok(ThreadModel {
            provider: choice.provider.or(Some(ModelProvider::OpenRouter)),
            ..choice.clone()
        })
    }

    fn window<'a>(&'a self, _: &'a ThreadModel) -> BoxFuture<'a, Option<crate::window::Window>> {
        Box::pin(async { None })
    }
}

/// ADR `a-thread-picks-its-model`: the thread runs on the model that it
/// asked for, and the others stay on the one of the main chat.
#[tokio::test(flavor = "multi_thread")]
async fn a_thread_runs_on_the_model_that_it_asked_for() {
    let dir = tempfile::tempdir().unwrap();
    let (main, own) = (Arc::new(Gated::default()), Arc::new(Gated::default()));
    let extras = Extras {
        hosts_threads: true,
        thread_models: Some(Arc::new(OneModel(Arc::clone(&own)))),
        ..Extras::default()
    };
    let db = dir.path().join("lg.db");
    let model: Arc<dyn AgentModel> = Arc::clone(&main) as _;
    let daemon = Daemon::open_with(&db, &config(), model, UID, false, extras).unwrap();
    serving(dir.path(), daemon, |handle| async move {
        let open = |key: &str, name: &str| Request::SubthreadOpen {
            key: String::from(key),
            title: None,
            project: None,
            model: Some(ThreadModel {
                name: Some(String::from(name)),
                ..ThreadModel::default()
            }),
        };
        let answer = ask(&handle, open("k-1", "a/b")).await;
        let Response::Subthread { entry } = answer else {
            panic!("the thread opens: {answer:?}");
        };
        // The thread keeps the provider that it did not name (issue 811).
        let picked = entry.model.as_ref().map(ThreadModel::line);
        assert_eq!(picked.as_deref(), Some("openrouter a/b"));
        say(&handle, entry.id, "c-1", "hello").await;
        assert_eq!(own.sessions.lock().unwrap().len(), 1);
        assert_eq!(main.sessions.lock().unwrap().len(), 0);
        let plain = new_thread(&handle, "k-2").await;
        say(&handle, plain, "c-2", "hello").await;
        assert_eq!(own.sessions.lock().unwrap().len(), 1);
        assert_eq!(main.sessions.lock().unwrap().len(), 1);
        // A model that cannot run opens no thread.
        for (name, why) in [("c/d", "no key"), ("c d", "model name")] {
            let answer = ask(&handle, open("k-3", name)).await;
            assert!(
                matches!(&answer, Response::Error { message } if message.contains(why)),
                "{answer:?}"
            );
        }
        assert_eq!(listed(&handle).await.len(), 2);
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_thread_gets_its_own_sprite_only_in_a_project_that_has_one() {
    let dir = tempfile::tempdir().unwrap();
    let daemon = open_main(dir.path(), &config(), &Arc::default());
    serving(dir.path(), daemon, |handle| async move {
        let open = Request::SubthreadOpen {
            key: String::from("k-1"),
            title: None,
            project: Some(String::from("app")),
            model: None,
        };
        let answer = ask(&handle, open).await;
        assert!(
            matches!(&answer, Response::Error { message } if message.contains("`app`")),
            "{answer:?}"
        );
        assert_eq!(listed(&handle).await, []);
    })
    .await;
}

/// A message that waits on disk runs at the next start. A turn that a
/// heartbeat asked for has the rules of a heartbeat, so it writes no file.
#[tokio::test(flavor = "multi_thread")]
async fn a_thread_has_the_rights_of_the_run_that_asked() {
    use littleguy_core::subthread::Marks;
    use littleguy_stores::subthread_asks::{Asked, Asker};
    let dir = tempfile::tempdir().unwrap();
    let stores = stores_of(dir.path());
    let open = |key, brief, attended, outside| {
        let asker = Asker {
            key,
            attended,
            marks: Marks {
                outside,
                colleague: false,
            },
            now_ms: 1,
        };
        match stores.open_asked(None, brief, &asker).unwrap() {
            Asked::Waits(thread) => thread,
            other => panic!("a new thread opens: {other:?}"),
        }
    };
    let watched = open("k-1", "save a.md one", true, false);
    let alone = open("k-2", "save a.md two", false, true);
    let daemon = open_main(dir.path(), &config(), &Arc::default());
    let ids = [watched.id, alone.id];
    serving(dir.path(), daemon, move |handle| async move {
        let mut files = Vec::new();
        for id in ids {
            let wait = async {
                while !matches!(
                    ask(&handle, beside(id, Request::Thread)).await,
                    Response::Thread { turns, .. } if turns.len() == 2
                ) {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            };
            tokio::time::timeout(LONG, wait).await.unwrap();
            let answer = ask(&handle, beside(id, Request::Workspace)).await;
            let Response::Workspace { files: found } = answer else {
                panic!("the files come back: {answer:?}");
            };
            files.push(found.len());
        }
        assert_eq!(files, [1, 0]);
        // The owner writes in the thread, so the owner watches it.
        say(&handle, ids[1], "c-1", "save a.md three").await;
        let shown = say(&handle, ids[1], "c-2", "show a.md").await;
        assert_eq!(shown, "three");
    })
    .await;
    assert!(!labelled(dir.path(), &watched));
    assert!(labelled(dir.path(), &alone));
}

/// The main chat stops a turn between two model calls. No later tool runs.
#[tokio::test(flavor = "multi_thread")]
async fn the_main_chat_stops_a_turn_that_runs() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(Gated::default());
    let daemon = open_main(dir.path(), &open_tools(), &model);
    serving(dir.path(), daemon, |handle| async move {
        let open = json!({"action": "open", "message": "hold the thread"});
        call(&handle, "c-1", "threads", &open).await;
        let one = listed(&handle).await[0].id;
        until(&handle, one, SubthreadPhase::Working).await;
        let more = json!({"action": "message", "thread": 1, "message": "then this"});
        call(&handle, "c-2", "threads", &more).await;
        let stop = json!({"action": "stop", "thread": 1});
        let stopped = call(&handle, "c-3", "threads", &stop).await;
        assert!(stopped.contains(r#""stopped":true"#), "{stopped}");
        model.gate.add_permits(1);
        until(&handle, one, SubthreadPhase::Idle).await;
        // The message that waited is gone with the stop.
        assert!(matches!(
            ask(&handle, beside(one, Request::Thread)).await,
            Response::Thread { turns, .. } if turns.len() == 2
        ));
        assert_eq!(say(&handle, one, "c-4", "save a.md x").await, "noted");
    })
    .await;
}

/// A durable store that is the folder `from`, or one that never answers.
#[cfg(feature = "self-debug")]
#[derive(Debug)]
struct Shelf {
    from: Option<std::path::PathBuf>,
}

#[cfg(feature = "self-debug")]
impl crate::subthreads::Files for Shelf {
    fn settle(&self, folder: &str, file: &Path) -> anyhow::Result<()> {
        let from = self.from.as_ref().context("the store is away")?;
        for kept in std::fs::read_dir(from.join(folder))? {
            let kept = kept?;
            std::fs::copy(kept.path(), file.with_file_name(kept.file_name()))?;
        }
        Ok(())
    }

    fn ship(&self, _: &str, _: &Path) -> anyhow::Result<Box<dyn Send>> {
        Ok(Box::new(()))
    }

    fn ship_workspace(&self, _: &str, _: &Path) -> anyhow::Result<()> {
        Ok(())
    }
}

/// A new host has the rows of the threads and none of their files.
#[cfg(feature = "self-debug")]
#[tokio::test(flavor = "multi_thread")]
async fn the_spend_brings_back_the_files_of_the_threads() {
    let dir = tempfile::tempdir().unwrap();
    let daemon = open_main(dir.path(), &config(), &Arc::default());
    serving(dir.path(), daemon, |handle| async move {
        let one = new_thread(&handle, "k-1").await;
        say(&handle, one, "c-1", "hello").await;
    })
    .await;
    let kept = dir
        .path()
        .join("kept")
        .join(dir_of_thread(dir.path()).file_name().unwrap());
    std::fs::create_dir_all(&kept).unwrap();
    for file in std::fs::read_dir(dir_of_thread(dir.path())).unwrap() {
        let file = file.unwrap();
        if file.file_type().unwrap().is_file() {
            std::fs::copy(file.path(), kept.join(file.file_name())).unwrap();
        }
    }
    for (from, expected) in [
        (None, (0, true)),
        (Some(dir.path().join("kept")), (1, false)),
    ] {
        std::fs::remove_dir_all(dir.path().join("threads")).unwrap();
        let extras = Extras {
            thread_files: Some(Arc::new(Shelf { from })),
            ..Extras::default()
        };
        let model: Arc<dyn AgentModel> = Arc::new(MemoryModel::default());
        let db = dir.path().join("lg.db");
        let daemon = Daemon::open_with(&db, &config(), model, UID, false, extras).unwrap();
        serving(dir.path(), daemon, move |handle| async move {
            // The main chat keeps a day of its log, so only a thread can make
            // the answer partial.
            let since_ms = Timestamp::now().as_millisecond() - 86_400_000;
            let answer = ask(&handle, Request::Spend { since_ms }).await;
            let Response::Spend {
                models, partial, ..
            } = answer
            else {
                panic!("the spend comes back: {answer:?}");
            };
            let calls: u64 = models.iter().map(|row| row.calls).sum();
            assert_eq!((calls, partial), expected, "{models:?}");
        })
        .await;
    }
}

#[cfg(all(feature = "thread-connects", feature = "api"))]
mod connects;

#[cfg(feature = "sandbox")]
mod asking {
    use std::sync::atomic::Ordering;

    use super::super::sandboxed::{CountingBackend, sandbox_config};
    use super::*;

    #[cfg(all(feature = "thread-notices", feature = "discord"))]
    mod notices;

    fn open_asking(dir: &Path, config: &Config, backend: &Arc<CountingBackend>) -> Daemon {
        open_with(dir, config, backend, Arc::new(MemoryModel::default()))
    }

    fn open_with(
        dir: &Path,
        config: &Config,
        backend: &Arc<CountingBackend>,
        model: Arc<dyn AgentModel>,
    ) -> Daemon {
        let backend: Arc<dyn autumn_harvest::sandbox::SandboxBackend> = Arc::clone(backend) as _;
        let runtime =
            crate::sandbox::runtime_on(backend, config.sandbox.as_ref().unwrap()).unwrap();
        let extras = Extras {
            sandbox: Some(runtime),
            hosts_threads: true,
            ..Extras::default()
        };
        Daemon::open_with(&dir.join("lg.db"), config, model, UID, false, extras).unwrap()
    }

    /// The id and the side thread of each call that waits.
    async fn waiting(handle: &Handle) -> Vec<(i64, Option<SubthreadId>)> {
        let answer = ask(handle, Request::Approvals).await;
        let Response::Approvals { entries } = answer else {
            panic!("the calls that wait come back: {answer:?}");
        };
        entries
            .into_iter()
            .map(|entry| (entry.id, entry.subthread.map(|thread| thread.id)))
            .collect()
    }

    fn approval_of(answer: &Response) -> i64 {
        let Response::Waiting { approval, .. } = answer else {
            panic!("the call waits: {answer:?}");
        };
        *approval
    }

    /// The model gives each call the same id in each conversation, so this
    /// also proves that the engine names never mix.
    #[tokio::test(flavor = "multi_thread")]
    async fn each_wait_holds_only_its_own_conversation() {
        let dir = tempfile::tempdir().unwrap();
        let backend = Arc::new(CountingBackend::default());
        let config = sandbox_config(None, 3600);
        let daemon = open_asking(dir.path(), &config, &backend);
        serving(dir.path(), daemon, |handle| async move {
            let one = new_thread(&handle, "k-1").await;
            let two = new_thread(&handle, "k-2").await;
            let asked = ask(&handle, beside(one, request("c-1", "run echo hi"))).await;
            let first = approval_of(&asked);
            // The main chat and the other thread go on.
            let main = ask(&handle, request("c-2", "hello")).await;
            assert_eq!(reply(main), "ok: hello");
            let asked = ask(&handle, beside(two, request("c-3", "run echo hi"))).await;
            let second = approval_of(&asked);
            let asked = ask(&handle, request("c-4", "run echo hi")).await;
            let third = approval_of(&asked);
            assert_eq!(
                waiting(&handle).await,
                [(first, Some(one)), (second, Some(two)), (third, None)]
            );
            until(&handle, one, SubthreadPhase::Waiting).await;
            // A new message waits for the decision of its own thread.
            let busy = ask(&handle, beside(one, request("c-5", "hello"))).await;
            assert!(
                matches!(busy, Response::Busy { approval, .. } if approval == first),
                "{busy:?}"
            );
            assert_eq!(listed(&handle).await.len(), 2);
            until(&handle, one, SubthreadPhase::Waiting).await;
            // A thread decides no request of another one.
            let wrong = ask(&handle, beside(one, Request::Approve { id: second })).await;
            assert!(matches!(wrong, Response::Error { .. }), "{wrong:?}");
            assert_eq!(backend.runs.load(Ordering::SeqCst), 0);
            // The owner decides by the number alone.
            let ran = ask(&handle, Request::Approve { id: second }).await;
            assert_eq!(reply(ran), "ran: hi");
            assert_eq!(backend.runs.load(Ordering::SeqCst), 1);
            assert_eq!(waiting(&handle).await, [(first, Some(one)), (third, None)]);
            let ran = ask(&handle, Request::Approve { id: third }).await;
            assert_eq!(reply(ran), "ran: hi");
            let denied = Request::Deny {
                id: first,
                reason: None,
            };
            ask(&handle, denied).await;
            assert_eq!(backend.runs.load(Ordering::SeqCst), 2);
            assert_eq!(waiting(&handle).await, []);
            until(&handle, one, SubthreadPhase::Idle).await;
            until(&handle, two, SubthreadPhase::Idle).await;
        })
        .await;
    }

    /// The list and the main chat say which call a thread runs (ADR
    /// `a-side-thread-says-what-it-does-now`).
    #[cfg(feature = "thread-steps")]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_thread_says_what_it_does_now() {
        let dir = tempfile::tempdir().unwrap();
        let gate = Arc::new(Semaphore::new(0));
        let backend = Arc::new(CountingBackend {
            gate: Some(Arc::clone(&gate)),
            ..CountingBackend::default()
        });
        let mut config = sandbox_config(None, 3600);
        config.tools.catalog = Some(false);
        config.sandbox.as_mut().unwrap().approve = littleguy_core::SandboxApprove::Dangerous;
        let daemon = open_asking(dir.path(), &config, &backend);
        serving(dir.path(), daemon, move |handle| async move {
            let one = new_thread(&handle, "k-1").await;
            let two = new_thread(&handle, "k-2").await;
            let turn = tokio::spawn({
                let handle = handle.clone();
                async move { say(&handle, one, "c-1", "run echo hi").await }
            });
            let step = async {
                loop {
                    let list = listed(&handle).await;
                    if let Some(step) = list.iter().find_map(|entry| entry.step.clone()) {
                        let runs = list.iter().filter(|entry| entry.step.is_some());
                        assert_eq!(runs.map(|entry| entry.id).collect::<Vec<_>>(), [one]);
                        return step;
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            };
            let step = tokio::time::timeout(LONG, step).await.unwrap();
            assert_eq!(step.about, "Running echo hi");
            assert!(step.since_ms > 0);
            let shown = ask(&handle, Request::SubthreadShow { thread: one }).await;
            assert!(
                matches!(&shown, Response::Subthread { entry } if entry.step.as_ref() == Some(&step)),
                "{shown:?}"
            );
            // The main chat reads it, in the list and in the thread.
            for (id, input) in [("c-2", json!({})), ("c-3", json!({"thread": one.get()}))] {
                let read = call(&handle, id, "read_thread", &input).await;
                assert_eq!(
                    read.matches(r#""doing":"Running echo hi""#).count(),
                    1,
                    "{read}"
                );
            }
            gate.add_permits(1);
            assert_eq!(turn.await.unwrap(), "ran: hi");
            until(&handle, one, SubthreadPhase::Idle).await;
            assert!(listed(&handle).await.iter().all(|entry| entry.step.is_none()));
            assert_eq!(say(&handle, two, "c-4", "hello").await, "ok: hello");
        })
        .await;
    }

    /// Each conversation says what it runs and stops it, beside its loop
    /// (ADR `the-owner-stops-any-op`).
    #[tokio::test(flavor = "multi_thread")]
    async fn a_stop_by_run_reaches_its_own_conversation() {
        let dir = tempfile::tempdir().unwrap();
        let gate = Arc::new(Semaphore::new(0));
        let backend = Arc::new(CountingBackend {
            gate: Some(Arc::clone(&gate)),
            ..CountingBackend::default()
        });
        let mut config = sandbox_config(None, 3600);
        config.tools.catalog = Some(false);
        config.sandbox.as_mut().unwrap().approve = littleguy_core::SandboxApprove::Dangerous;
        let daemon = open_asking(dir.path(), &config, &backend);
        serving(dir.path(), daemon, move |handle| async move {
            let running = |answer| {
                let Response::Running { op } = answer else {
                    panic!("the op comes back: {answer:?}");
                };
                op
            };
            let one = new_thread(&handle, "k-1").await;
            let nobody = SubthreadId::new(99).unwrap();
            let unknown = ask(&handle, beside(nobody, Request::Running)).await;
            assert!(matches!(unknown, Response::Error { .. }), "{unknown:?}");
            let idle = ask(&handle, beside(one, Request::Running)).await;
            assert_eq!(running(idle), None);
            for thread in [Some(one), None] {
                let within = |request| match thread {
                    Some(thread) => beside(thread, request),
                    None => request,
                };
                let other = |request| match thread {
                    Some(_) => request,
                    None => beside(one, request),
                };
                let turn = tokio::spawn({
                    let handle = handle.clone();
                    let message = within(request("c-1", "run echo hi"));
                    async move { ask(&handle, message).await }
                });
                let look = async {
                    loop {
                        let op = running(ask(&handle, within(Request::Running)).await);
                        // The model thinks first, and a build with
                        // `thread-steps` then names the call.
                        if let Some(op) = op
                            && (op.about.is_some() || cfg!(not(feature = "thread-steps")))
                        {
                            return op;
                        }
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                };
                let op = tokio::time::timeout(LONG, look).await.unwrap();
                assert_eq!(
                    op.message_id,
                    Some(littleguy_core::MessageId::new("c-1").unwrap())
                );
                assert_eq!(
                    op.about.as_deref(),
                    cfg!(feature = "thread-steps").then_some("Running echo hi")
                );
                assert_eq!(running(ask(&handle, other(Request::Running)).await), None);
                let stop = Request::StopRun {
                    run: op.run.clone(),
                };
                let elsewhere = ask(&handle, other(stop.clone())).await;
                assert_eq!(elsewhere, Response::Stopped { stopped: false });
                let stopped = ask(&handle, within(stop.clone())).await;
                assert_eq!(stopped, Response::Stopped { stopped: true });
                let now = running(ask(&handle, within(Request::Running)).await).unwrap();
                assert!(now.stopping);
                // The call that runs still ends.
                gate.add_permits(1);
                assert_eq!(reply(turn.await.unwrap()), "ran: hi");
                let late = ask(&handle, within(stop)).await;
                assert_eq!(late, Response::Stopped { stopped: false });
            }
        })
        .await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_wait_of_a_thread_outlives_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let backend = Arc::new(CountingBackend::default());
        let config = sandbox_config(None, 3600);
        let daemon = open_asking(dir.path(), &config, &backend);
        serving(dir.path(), daemon, |handle| async move {
            let one = new_thread(&handle, "k-1").await;
            let asked = ask(&handle, beside(one, request("c-1", "run echo hi"))).await;
            approval_of(&asked);
        })
        .await;
        let daemon = open_asking(dir.path(), &config, &backend);
        let runs = Arc::clone(&backend);
        serving(dir.path(), daemon, |handle| async move {
            let open = waiting(&handle).await;
            assert_eq!(open.len(), 1);
            let ran = ask(&handle, Request::Approve { id: open[0].0 }).await;
            assert_eq!(reply(ran), "ran: hi");
            assert_eq!(runs.runs.load(Ordering::SeqCst), 1);
        })
        .await;
    }

    /// Lists the skills after each command, in the same turn.
    #[cfg(feature = "skill-catalog")]
    #[derive(Debug, Default)]
    struct ThenSkills(MemoryModel);

    #[cfg(feature = "skill-catalog")]
    impl AgentModel for ThenSkills {
        fn chat<'a>(
            &'a self,
            request: &'a ChatRequest,
        ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
            use autumn_harvest_agent::ContentPart;
            let ran = littleguy_core::op_plan::before_tail(&request.messages)
                .last()
                .is_some_and(|message| {
                    message.content.iter().any(|part| {
                        matches!(part, ContentPart::ToolResult { content, .. }
                            if content.contains("stdout"))
                    })
                });
            Box::pin(async move {
                let mut answer = self.0.chat(request).await?;
                if ran {
                    answer.content = vec![ContentPart::ToolCall {
                        id: String::from("call-2"),
                        name: String::from("discover_skills"),
                        arguments: serde_json::json!({"query": "report"}),
                    }];
                    answer.stop_reason = autumn_harvest_agent::StopReason::ToolUse;
                }
                Ok(answer)
            })
        }
    }

    /// The daemon that opens for the decision goes on with the old turn, and
    /// no message of the owner readied its skills.
    #[cfg(feature = "skill-catalog")]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_turn_after_a_restart_finds_the_skills() {
        let dir = tempfile::tempdir().unwrap();
        let shelf = dir.path().join("skills");
        crate::skills::write(&shelf, "weekly-report", "Write the report.", "Do.", "mark").unwrap();
        let backend = Arc::new(CountingBackend::default());
        let mut config = sandbox_config(None, 3600);
        config.refine = Some(littleguy_core::RefineConfig::default());
        let open = || {
            open_with(
                dir.path(),
                &config,
                &backend,
                Arc::new(ThenSkills::default()),
            )
            .with_skills_dir(shelf.clone())
        };
        serving(dir.path(), open(), |handle| async move {
            let one = new_thread(&handle, "k-1").await;
            let asked = ask(&handle, beside(one, request("c-1", "run echo hi"))).await;
            approval_of(&asked);
        })
        .await;
        serving(dir.path(), open(), |handle| async move {
            let id = waiting(&handle).await[0].0;
            let ran = reply(ask(&handle, Request::Approve { id }).await);
            assert!(ran.contains("weekly-report"), "{ran}");
        })
        .await;
    }

    /// A client can hold its handle, so the daemon of the thread stays open.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_deadline_ends_the_wait_of_an_open_thread() {
        let dir = tempfile::tempdir().unwrap();
        let backend = Arc::new(CountingBackend::default());
        let config = sandbox_config(None, 2);
        let daemon = open_asking(dir.path(), &config, &backend);
        serving(dir.path(), daemon, |handle| async move {
            let one = new_thread(&handle, "k-1").await;
            let thread = handle.thread(one).await.unwrap();
            let asked = thread.ask(request("c-1", "run echo hi")).await.unwrap();
            approval_of(&asked);
            until(&handle, one, SubthreadPhase::Idle).await;
            assert_eq!(waiting(&handle).await, []);
            assert_eq!(backend.runs.load(Ordering::SeqCst), 0);
            drop(thread);
        })
        .await;
    }

    /// No message and no decision comes. The deadline alone ends the wait,
    /// and the status of the host says when it needs a tick for that.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_deadline_ends_the_wait_of_a_thread() {
        let dir = tempfile::tempdir().unwrap();
        let backend = Arc::new(CountingBackend::default());
        let config = sandbox_config(None, 2);
        let daemon = open_asking(dir.path(), &config, &backend);
        serving(dir.path(), daemon, |handle| async move {
            let one = new_thread(&handle, "k-1").await;
            let before = Timestamp::now().as_millisecond();
            let asked = ask(&handle, beside(one, request("c-1", "run echo hi"))).await;
            approval_of(&asked);
            let wait = async {
                loop {
                    // The daemon has a later wake of its own.
                    if let Some(at) = handle.status().await.unwrap().next_wake_ms
                        && (before..before + 10_000).contains(&at)
                    {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            };
            tokio::time::timeout(LONG, wait).await.unwrap();
            until(&handle, one, SubthreadPhase::Idle).await;
            assert_eq!(waiting(&handle).await, []);
            assert_eq!(backend.runs.load(Ordering::SeqCst), 0);
        })
        .await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_main_chat_stops_a_thread_that_waits() {
        let dir = tempfile::tempdir().unwrap();
        let backend = Arc::new(CountingBackend::default());
        let mut config = sandbox_config(None, 3600);
        config.tools.catalog = Some(false);
        let daemon = open_asking(dir.path(), &config, &backend);
        serving(dir.path(), daemon, |handle| async move {
            let open = json!({"action": "open", "message": "run echo hi"});
            call(&handle, "c-1", "threads", &open).await;
            let one = listed(&handle).await[0].id;
            until(&handle, one, SubthreadPhase::Waiting).await;
            assert_eq!(waiting(&handle).await.len(), 1);
            let stop = json!({"action": "stop", "thread": 1});
            call(&handle, "c-2", "threads", &stop).await;
            until(&handle, one, SubthreadPhase::Idle).await;
            assert_eq!(waiting(&handle).await, []);
            assert_eq!(backend.runs.load(Ordering::SeqCst), 0);
            assert_eq!(say(&handle, one, "c-3", "hello").await, "ok: hello");
        })
        .await;
    }
}
