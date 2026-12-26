//! Side threads beside the main chat, end to end on the loop of `lg serve`
//! (ADR `a-littleguy-has-side-threads`).

use std::future::Future;
use std::time::Duration;

use autumn_harvest_agent::{AgentError, BoxFuture, ChatRequest, ChatResponse};
use littleguy_core::SubthreadId;
use littleguy_core::subthread::Event;
use littleguy_stores::SqliteStores;
use littleguy_stores::subthreads::Opener;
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
}

impl Default for Gated {
    fn default() -> Self {
        Self {
            inner: MemoryModel::default(),
            gate: Semaphore::new(0),
        }
    }
}

impl AgentModel for Gated {
    fn chat<'a>(
        &'a self,
        request: &'a ChatRequest,
    ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        let held = littleguy_core::op_plan::before_tail(&request.messages)
            .last()
            .is_some_and(|message| MemoryModel::text(message).starts_with("hold"));
        Box::pin(async move {
            if held {
                self.gate.acquire().await.unwrap().forget();
            }
            self.inner.chat(request).await
        })
    }
}

/// Opens the daemon of the main chat in `dir`.
fn open_main(dir: &Path, config: &Config, model: &Arc<Gated>) -> Daemon {
    let model: Arc<dyn AgentModel> = Arc::clone(model) as _;
    Daemon::open(&dir.join("lg.db"), config, model, UID, false).unwrap()
}

/// Runs `daemon` on its loop while `script` talks to it. The script has a
/// task of its own: a tool or model call of the loop blocks the thread of
/// its task.
async fn serving<F: Future<Output = ()> + Send + 'static>(
    dir: &Path,
    daemon: Daemon,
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
    let (served, ()) = tokio::join!(
        run(daemon, listener, Links::default(), None, jobs, stop),
        talk
    );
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
        // A stranger reaches no thread, on either path.
        assert_eq!(reads.answer(UID + 1, &Request::Subthreads).await, None);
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

/// A crash leaves a thread marked as working. The next start drives it to
/// rest with no message.
#[tokio::test(flavor = "multi_thread")]
async fn a_start_brings_a_cut_thread_to_rest() {
    let dir = tempfile::tempdir().unwrap();
    let stores = SqliteStores::open(crate::memory::path_for(&dir.path().join("lg.db"))).unwrap();
    let thread = stores
        .open_subthread("k-1", Some("Docs"), Opener::Owner, 1)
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

#[cfg(feature = "sandbox")]
mod asking {
    use std::sync::atomic::Ordering;

    use super::super::sandboxed::{CountingBackend, sandbox_config};
    use super::*;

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
}
