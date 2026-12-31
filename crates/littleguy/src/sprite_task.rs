//! A Sprite task that holds the Sprite running (ADR 0051).
//!
//! A Sprite pauses about a minute after its last inbound request. A long
//! start, such as a move of the memory to new embeddings, answers few
//! requests, so the Sprite would pause in the middle of it. A task on
//! `/.sprite/api.sock` keeps it running. [`Hold`] puts the task, refreshes
//! it each minute with an expiry of five minutes, and deletes it when it
//! drops. A crash then costs at most five minutes of compute. A host with
//! no socket holds nothing.
//!
//! A run that waits on a model or a batch answers no request either. So the
//! daemon takes a [`Busy`] guard for each job and tick until its runs
//! block, and while a lapsed lease renews (M5.5). The keeper holds the task
//! `lg-runs` while any guard lives, and deletes it when the last one drops.
//! `littleguy_core::sprite_hold` decides each step.
//!
//! Background work holds the Sprite too (issue #289). A pause freezes the
//! work, and a store call then counts the pause toward its timeout. So
//! [`install`] gives the keeper to `sprite_hold::busy_soon`, and each call
//! to the memory store takes a guard. A background loop holds each pass
//! with [`while_busy`], and a detached task starts through [`spawn`]. The
//! test `background_work_holds_the_sprite` fails on a new detached task
//! that nobody classified.

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use littleguy_core::sprite_hold::{HoldStep, hold_step};
#[cfg(unix)]
use tokio::io::{AsyncReadExt, AsyncWriteExt};
#[cfg(unix)]
use tokio::net::UnixStream;
use tokio::sync::watch;
use tokio::task::JoinHandle;

/// The socket of the Sprite API inside a Sprite.
pub const SOCKET: &str = "/.sprite/api.sock";

/// How long a task lives without a refresh, in seconds.
const EXPIRE_SECS: u64 = 300;

/// How often a held task is refreshed.
const REFRESH: Duration = Duration::from_secs(60);

/// How long one call to the socket may take.
#[cfg(unix)]
const CALL_TIMEOUT: Duration = Duration::from_secs(5);

/// How soon a put that failed tries again. A Sprite pauses about thirty
/// seconds after it goes idle, so the retry comes well before that.
const RETRY: Duration = Duration::from_secs(5);

/// The task that holds the Sprite while lg works.
const RUNS_TASK: &str = "lg-runs";

/// How long work runs before it holds the Sprite. The daemon ticks each
/// second, and most ticks find nothing due. A Sprite pauses about thirty
/// seconds after it goes idle, so a second of grace loses nothing.
const HOLD_AFTER: Duration = Duration::from_secs(1);

/// The keeper of the process. The first guard starts it.
static KEEPER: OnceLock<Keeper> = OnceLock::new();

/// The keeper of the process.
fn keeper() -> &'static Keeper {
    KEEPER.get_or_init(|| Keeper::start_at(Path::new(SOCKET), RUNS_TASK, REFRESH))
}

/// Marks lg as busy until the guard drops. The Sprite does not pause while
/// a guard lives. A host with no socket counts the guard and holds nothing.
#[cfg(feature = "durability")]
pub fn busy() -> Busy {
    keeper().busy()
}

/// Starts the keeper of the process on this runtime, and installs it as
/// the holder of `sprite_hold::busy_soon`. Call it once, inside the runtime
/// of `lg serve`. A guard from a thread outside the runtime then still
/// holds the Sprite, as the ship of a replica does.
pub fn install() {
    let _ = keeper();
    littleguy_core::sprite_hold::install(|| Box::new(keeper().soon(HOLD_AFTER)));
}

/// Spawns `work` as a detached task that holds the Sprite once it runs for
/// longer than a second, until it ends. Use it for finite work only: a
/// loop that runs forever holds each pass with [`while_busy`] instead.
pub fn spawn<F>(work: F) -> JoinHandle<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    tokio::spawn(while_busy(work))
}

/// Runs `work`, and holds the Sprite once it runs for longer than a
/// second, until it ends. Quick work, such as a tick with nothing due,
/// holds nothing.
pub async fn while_busy<F: Future>(work: F) -> F::Output {
    keeper().while_busy(HOLD_AFTER, work).await
}

/// Counts the busy guards, and holds a task while the count is above zero.
#[derive(Debug, Clone)]
pub struct Keeper {
    count: Arc<watch::Sender<u64>>,
    /// The runtime of the keep loop. `None` when the keeper holds nothing.
    runtime: Option<tokio::runtime::Handle>,
}

impl Keeper {
    /// A keeper of the task `name` on `socket`, refreshed each `every`. It
    /// holds nothing on a host with no socket, or outside a runtime.
    pub fn start_at(socket: &Path, name: &str, every: Duration) -> Self {
        Self::start_with(socket, name, every, RETRY.min(every))
    }

    /// [`start_at`](Self::start_at), where a put that fails tries again
    /// after `retry`.
    fn start_with(socket: &Path, name: &str, every: Duration, retry: Duration) -> Self {
        let (count, seen) = watch::channel(0);
        let held_on = if socket.exists()
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            let pace = Pace { every, retry };
            runtime.spawn(keep(socket.to_path_buf(), name.to_owned(), pace, seen));
            Some(runtime)
        } else {
            None
        };
        Self {
            count: Arc::new(count),
            runtime: held_on,
        }
    }

    /// A guard that takes a [`Busy`] guard once `after` passes, and keeps
    /// it until it drops. It works from any thread, so a blocking call can
    /// hold the Sprite. A keeper that holds nothing gives an empty guard,
    /// with no timer.
    pub fn soon(&self, after: Duration) -> Soon {
        let Some(runtime) = &self.runtime else {
            return Soon { timer: None };
        };
        let keeper = self.clone();
        let timer = runtime.spawn(async move {
            tokio::time::sleep(after).await;
            let _busy = keeper.busy();
            std::future::pending::<()>().await;
        });
        Soon {
            timer: Some(timer.abort_handle()),
        }
    }

    /// A guard that holds the task until it drops.
    pub fn busy(&self) -> Busy {
        self.count.send_modify(|n| *n = n.saturating_add(1));
        Busy {
            count: Arc::clone(&self.count),
        }
    }

    /// Runs `work`, and holds the task from `after` until `work` ends.
    pub async fn while_busy<F: Future>(&self, after: Duration, work: F) -> F::Output {
        let mut work = std::pin::pin!(work);
        tokio::select! {
            biased;
            out = &mut work => return out,
            () = tokio::time::sleep(after) => {}
        }
        let _busy = self.busy();
        work.await
    }
}

/// One piece of work that keeps the Sprite running until it drops.
#[derive(Debug)]
#[must_use = "the Sprite may pause as soon as the guard drops"]
pub struct Busy {
    count: Arc<watch::Sender<u64>>,
}

impl Drop for Busy {
    fn drop(&mut self) {
        self.count.send_modify(|n| *n = n.saturating_sub(1));
    }
}

/// Work that holds the Sprite once it runs for a while: see
/// [`Keeper::soon`]. The drop ends the timer, and the hold with it.
#[derive(Debug)]
#[must_use = "the Sprite may pause as soon as the guard drops"]
pub struct Soon {
    timer: Option<tokio::task::AbortHandle>,
}

impl Drop for Soon {
    fn drop(&mut self) {
        if let Some(timer) = &self.timer {
            timer.abort();
        }
    }
}

/// How often a keeper refreshes its task.
#[derive(Debug, Clone, Copy)]
struct Pace {
    /// The refresh of a task that the last put started.
    every: Duration,
    /// The retry of a put that failed.
    retry: Duration,
}

/// The loop of a [`Keeper`]: it applies [`hold_step`] at each change of the
/// count, and refreshes a held task each `every`. A put that fails tries
/// again after `retry`, so the Sprite does not pause before the task
/// starts. It deletes a held task and ends when the keeper and every guard
/// are gone.
async fn keep(socket: PathBuf, name: String, pace: Pace, mut count: watch::Receiver<u64>) {
    let mut held = false;
    let mut next = tokio::time::Instant::now();
    loop {
        let busy = *count.borrow_and_update();
        match hold_step(busy, held) {
            HoldStep::Put => {
                // A put that fails still counts as held. The retry comes
                // soon, and the delete at zero is harmless.
                next = tokio::time::Instant::now() + renew(&socket, &name, pace).await;
                tracing::debug!(
                    task = name,
                    busy,
                    "a Sprite task holds the Sprite while lg works"
                );
                held = true;
            }
            HoldStep::Delete => {
                end(&socket, &name).await;
                tracing::debug!(task = name, "lg is idle; the Sprite may pause");
                held = false;
            }
            HoldStep::Keep | HoldStep::Idle => {}
        }
        tokio::select! {
            changed = count.changed() => {
                if changed.is_err() {
                    if held {
                        end(&socket, &name).await;
                    }
                    return;
                }
            }
            () = tokio::time::sleep_until(next), if held => {
                next = tokio::time::Instant::now() + renew(&socket, &name, pace).await;
            }
        }
    }
}

/// Puts or refreshes the task `name`, and returns how long to wait before
/// the next put: `every` after a put that landed, `retry` after one that
/// failed.
async fn renew(socket: &Path, name: &str, pace: Pace) -> Duration {
    match put(socket, name).await {
        Ok(()) => pace.every,
        Err(error) => {
            tracing::warn!(%error, task = name, "the Sprite task did not start or refresh; it tries again soon");
            pace.retry
        }
    }
}

/// Deletes the task `name`. A delete that fails leaves the task to expire.
async fn end(socket: &Path, name: &str) {
    if let Err(error) = call(socket, "DELETE", name, "").await {
        tracing::warn!(%error, task = name, "the Sprite task did not end; it expires");
    }
}

/// A task that holds the Sprite running until it drops.
#[derive(Debug)]
pub struct Hold {
    socket: PathBuf,
    name: String,
    refresh: JoinHandle<()>,
}

impl Hold {
    /// Holds the task `name` on the Sprite socket, or returns `None` on a
    /// host that has no socket.
    pub async fn start(name: &str) -> Option<Self> {
        Self::start_at(Path::new(SOCKET), name, REFRESH).await
    }

    /// [`start`](Self::start) on the socket `socket`, refreshed each
    /// `every`.
    pub async fn start_at(socket: &Path, name: &str, every: Duration) -> Option<Self> {
        if !socket.exists() {
            return None;
        }
        if let Err(error) = put(socket, name).await {
            tracing::warn!(%error, task = name, "the Sprite task did not start; the Sprite may pause");
        }
        let (owned, task) = (socket.to_path_buf(), name.to_owned());
        let refresh = tokio::spawn(async move {
            loop {
                tokio::time::sleep(every).await;
                if let Err(error) = put(&owned, &task).await {
                    tracing::warn!(%error, task, "the Sprite task did not refresh");
                }
            }
        });
        tracing::info!(task = name, "a Sprite task holds the Sprite running");
        Some(Self {
            socket: socket.to_path_buf(),
            name: name.to_owned(),
            refresh,
        })
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        self.refresh.abort();
        let (socket, name) = (self.socket.clone(), self.name.clone());
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move { end(&socket, &name).await });
        }
    }
}

/// Puts or refreshes the task `name`.
async fn put(socket: &Path, name: &str) -> std::io::Result<()> {
    let body = format!("{{\"expire\":{EXPIRE_SECS}}}");
    call(socket, "PUT", name, &body).await
}

/// A Sprite runs Linux, so Windows has no Sprite API to call.
#[cfg(windows)]
#[expect(
    clippy::unused_async,
    reason = "the Unix side waits, and both share one signature"
)]
async fn call(_socket: &Path, _method: &str, _name: &str, _body: &str) -> std::io::Result<()> {
    Err(std::io::ErrorKind::Unsupported.into())
}

/// Sends one call on the socket, and fails unless it answers 2xx.
#[cfg(unix)]
async fn call(socket: &Path, method: &str, name: &str, body: &str) -> std::io::Result<()> {
    let run = async {
        let mut stream = UnixStream::connect(socket).await?;
        let head = format!(
            "{method} /v1/tasks/{name} HTTP/1.1\r\nHost: sprite\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(head.as_bytes()).await?;
        stream.write_all(body.as_bytes()).await?;
        let mut answer = Vec::new();
        stream.read_to_end(&mut answer).await?;
        let text = String::from_utf8_lossy(&answer);
        let status = text.split_whitespace().nth(1).unwrap_or_default();
        if status.starts_with('2') {
            Ok(())
        } else {
            Err(std::io::Error::other(format!(
                "the Sprite API answered {method} with `{}`",
                text.lines().next().unwrap_or_default()
            )))
        }
    };
    tokio::time::timeout(CALL_TIMEOUT, run)
        .await
        .map_err(|_| std::io::Error::other("the Sprite API did not answer"))?
}

#[cfg(unix)]
#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use tokio::net::UnixListener;

    use super::*;

    /// A fake Sprite API that records each request line and answers 200.
    fn fake(socket: &Path) -> Arc<Mutex<Vec<String>>> {
        let seen: Arc<Mutex<Vec<String>>> = Arc::default();
        let listener = UnixListener::bind(socket).unwrap();
        let log = Arc::clone(&seen);
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut buf = vec![0_u8; 4096];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let text = String::from_utf8_lossy(&buf[..n]).into_owned();
                let line = text.lines().next().unwrap_or_default().to_owned();
                let body = text.split("\r\n\r\n").nth(1).unwrap_or_default().to_owned();
                log.lock()
                    .unwrap()
                    .push(format!("{line} {body}").trim().to_owned());
                let _ = stream
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
                    .await;
            }
        });
        seen
    }

    #[tokio::test]
    async fn a_hold_puts_refreshes_and_deletes_its_task() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("api.sock");
        let seen = fake(&socket);
        let hold = Hold::start_at(&socket, "lg-start", Duration::from_millis(20))
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(70)).await;
        drop(hold);
        tokio::time::sleep(Duration::from_millis(50)).await;
        let seen = seen.lock().unwrap().clone();
        assert_eq!(
            seen.first().map(String::as_str),
            Some("PUT /v1/tasks/lg-start HTTP/1.1 {\"expire\":300}")
        );
        assert!(seen.len() >= 3, "{seen:?}");
        assert_eq!(
            seen.last().map(String::as_str),
            Some("DELETE /v1/tasks/lg-start HTTP/1.1")
        );
    }

    /// Waits until `seen` holds `n` requests, or a second passes.
    async fn settle(seen: &Arc<Mutex<Vec<String>>>, n: usize) -> Vec<String> {
        for _ in 0..100 {
            if seen.lock().unwrap().len() >= n {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        seen.lock().unwrap().clone()
    }

    #[tokio::test]
    async fn a_keeper_holds_the_task_while_any_guard_lives() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("api.sock");
        let seen = fake(&socket);
        let keeper = Keeper::start_at(&socket, "lg-runs", Duration::from_secs(3600));
        let job = keeper.busy();
        let lapse = keeper.busy();
        assert_eq!(
            settle(&seen, 1).await,
            vec!["PUT /v1/tasks/lg-runs HTTP/1.1 {\"expire\":300}"]
        );
        drop(job);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(seen.lock().unwrap().len(), 1, "one guard still lives");
        drop(lapse);
        assert_eq!(
            settle(&seen, 2).await.last().map(String::as_str),
            Some("DELETE /v1/tasks/lg-runs HTTP/1.1")
        );
        let again = keeper.busy();
        let seen_now = settle(&seen, 3).await;
        assert_eq!(seen_now.len(), 3, "{seen_now:?}");
        assert!(seen_now[2].starts_with("PUT "), "{seen_now:?}");
        drop(again);
        settle(&seen, 4).await;
        drop(keeper);
    }

    #[tokio::test]
    async fn a_keeper_refreshes_a_held_task() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("api.sock");
        let seen = fake(&socket);
        let keeper = Keeper::start_at(&socket, "lg-runs", Duration::from_millis(20));
        let job = keeper.busy();
        let puts = settle(&seen, 3).await;
        assert!(puts.iter().all(|line| line.starts_with("PUT ")), "{puts:?}");
        drop(job);
        drop(keeper);
        let last = settle(&seen, puts.len() + 1).await;
        assert!(
            last.iter().any(|line| line.starts_with("DELETE ")),
            "{last:?}"
        );
    }

    #[tokio::test]
    async fn a_failed_put_tries_again_soon() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("api.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let seen: Arc<Mutex<Vec<String>>> = Arc::default();
        let log = Arc::clone(&seen);
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut buf = vec![0_u8; 4096];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let text = String::from_utf8_lossy(&buf[..n]).into_owned();
                let line = text.lines().next().unwrap_or_default().to_owned();
                // The first put fails, as a socket that is not ready yet.
                let first = {
                    let mut log = log.lock().unwrap();
                    log.push(line);
                    log.len() == 1
                };
                let answer: &[u8] = if first {
                    b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\n\r\n"
                } else {
                    b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n"
                };
                let _ = stream.write_all(answer).await;
            }
        });
        // The refresh is an hour away, so only the retry can put again.
        let keeper = Keeper::start_with(
            &socket,
            "lg-runs",
            Duration::from_secs(3600),
            Duration::from_millis(20),
        );
        let job = keeper.busy();
        let puts = settle(&seen, 2).await;
        assert_eq!(puts.len(), 2, "the failed put tried again: {puts:?}");
        assert!(puts.iter().all(|line| line.starts_with("PUT ")), "{puts:?}");
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(
            seen.lock().unwrap().len(),
            2,
            "a put that landed waits for the refresh"
        );
        drop(job);
        drop(keeper);
    }

    #[tokio::test]
    async fn a_keeper_with_no_socket_counts_and_holds_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let keeper = Keeper::start_at(&dir.path().join("none.sock"), "lg-runs", REFRESH);
        let job = keeper.busy();
        assert_eq!(*keeper.count.borrow(), 1);
        drop(job);
        assert_eq!(*keeper.count.borrow(), 0);
    }

    #[tokio::test]
    async fn quick_work_holds_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let keeper = Keeper::start_at(&dir.path().join("none.sock"), "lg-runs", REFRESH);
        let seen = keeper.count.subscribe();
        let out = keeper
            .while_busy(Duration::from_secs(60), async { 7 })
            .await;
        assert_eq!(out, 7);
        assert!(!seen.has_changed().unwrap(), "quick work took no guard");
    }

    #[tokio::test]
    async fn slow_work_holds_until_it_ends() {
        let dir = tempfile::tempdir().unwrap();
        let keeper = Keeper::start_at(&dir.path().join("none.sock"), "lg-runs", REFRESH);
        let count = keeper.count.subscribe();
        let out = keeper
            .while_busy(Duration::from_millis(10), async {
                tokio::time::sleep(Duration::from_millis(60)).await;
                *count.borrow()
            })
            .await;
        assert_eq!(out, 1, "slow work holds a guard while it runs");
        assert_eq!(*keeper.count.borrow(), 0, "the guard drops at the end");
    }

    #[tokio::test]
    async fn quick_work_under_a_soon_guard_holds_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("api.sock");
        let seen = fake(&socket);
        let keeper = Keeper::start_at(&socket, "lg-runs", Duration::from_secs(3600));
        let quick = keeper.soon(Duration::from_millis(200));
        tokio::time::sleep(Duration::from_millis(10)).await;
        drop(quick);
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(*keeper.count.borrow(), 0);
        assert!(seen.lock().unwrap().is_empty(), "quick work calls no API");
    }

    #[tokio::test]
    async fn slow_work_under_a_soon_guard_holds_until_the_drop() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("api.sock");
        let seen = fake(&socket);
        let keeper = Keeper::start_at(&socket, "lg-runs", Duration::from_secs(3600));
        // The guard comes from a plain thread, as the ship of a replica
        // takes one.
        let from_thread = keeper.clone();
        let slow = std::thread::spawn(move || from_thread.soon(Duration::from_millis(20)))
            .join()
            .unwrap();
        assert_eq!(
            settle(&seen, 1).await,
            vec!["PUT /v1/tasks/lg-runs HTTP/1.1 {\"expire\":300}"]
        );
        assert_eq!(*keeper.count.borrow(), 1);
        drop(slow);
        assert_eq!(
            settle(&seen, 2).await.last().map(String::as_str),
            Some("DELETE /v1/tasks/lg-runs HTTP/1.1")
        );
        assert_eq!(*keeper.count.borrow(), 0);
    }

    #[test]
    fn a_keeper_that_holds_nothing_gives_an_empty_guard() {
        let dir = tempfile::tempdir().unwrap();
        let keeper = Keeper::start_at(&dir.path().join("none.sock"), "x", REFRESH);
        let guard = keeper.soon(Duration::ZERO);
        assert!(guard.timer.is_none());
    }

    #[tokio::test]
    async fn a_spawned_task_runs_its_work() {
        assert_eq!(spawn(async { 4 }).await.unwrap(), 4);
    }

    #[tokio::test]
    async fn the_process_keeper_runs_work() {
        assert_eq!(while_busy(async { 3 }).await, 3);
    }

    #[cfg(feature = "durability")]
    #[tokio::test]
    async fn the_process_keeper_counts_guards() {
        let first = busy();
        let second = busy();
        drop(first);
        drop(second);
    }

    #[tokio::test]
    async fn a_host_with_no_socket_holds_nothing() {
        let dir = tempfile::tempdir().unwrap();
        assert!(
            Hold::start_at(&dir.path().join("none.sock"), "x", REFRESH)
                .await
                .is_none()
        );
    }

    #[tokio::test]
    async fn a_refusal_names_the_answer() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("api.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut buf = vec![0_u8; 1024];
                let _ = stream.read(&mut buf).await;
                let _ = stream
                    .write_all(b"HTTP/1.1 409 Conflict\r\nContent-Length: 0\r\n\r\n")
                    .await;
            }
        });
        let error = put(&socket, "x").await.unwrap_err();
        assert!(error.to_string().contains("409"), "{error}");
    }

    /// Each file of production code that starts a detached task or a
    /// thread, with the count of its starts and why each one is safe. The
    /// Sprite pauses under a detached task that holds nothing (issue #289).
    /// So a new start fails `background_work_holds_the_sprite` until it is
    /// classified here. Finite work starts through [`spawn`]. A loop holds
    /// each pass with [`while_busy`] or `sprite_hold::busy_soon`.
    const STARTS: &[(&str, usize, &str)] = &[
        (
            "littleguy/src/daemon.rs",
            9,
            "the fill, the samples and the build sweep hold each pass; the \
             queue, the accept loop and the pumps forward jobs, and the loop \
             holds each job; the clock of the side threads starts tasks that \
             hold; a socket request comes from a session on the Sprite",
        ),
        (
            "littleguy/src/daemon/reload.rs",
            1,
            "the camel pump forwards jobs, and the loop holds each job",
        ),
        (
            "littleguy/src/daemon/subthreads.rs",
            1,
            "the loop of a side thread holds each turn, and lets go while \
             it waits for the next message",
        ),
        (
            "littleguy/src/daemon/slack.rs",
            3,
            "the socket stays open while idle and must not hold; the loop \
             holds each event, and each press has a task that holds",
        ),
        (
            "littleguy/src/daemon/discord.rs",
            3,
            "the gateway stays open while idle and must not hold; the loop \
             holds each event, and each press has a task that holds",
        ),
        (
            "littleguy/src/durability.rs",
            2,
            "the epoch watch holds each pass; the runtime shipper holds each \
             ship",
        ),
        (
            "littleguy/src/durability/ship_hold.rs",
            1,
            "the watch of a fleet holds from a failed ship until one works; \
             it only waits else",
        ),
        (
            "littleguy/src/jobs.rs",
            1,
            "each job holds its own task, `lg-job-<id>`",
        ),
        (
            "littleguy/src/main.rs",
            2,
            "the start holds `lg-start`; the fence watch only waits",
        ),
        (
            "littleguy/src/web.rs",
            1,
            "the daemon itself, which holds each job",
        ),
        (
            "littleguy/src/skill_evals.rs",
            2,
            "the skill eval loop and the prompt run loop hold each pass",
        ),
        (
            "littleguy/src/mutants.rs",
            1,
            "the mutant gate loop holds each pass",
        ),
        ("littleguy/src/runlog.rs", 1, "the fetch write holds itself"),
        (
            "littleguy/src/oauth.rs",
            1,
            "the San Mateo pages answer requests and stay open while idle",
        ),
        (
            "littleguy/src/one_shot.rs",
            1,
            "a one-shot run is not `lg serve`, and its caller holds it",
        ),
        (
            "littleguy/src/one_shot/stop.rs",
            1,
            "a one-shot run is not `lg serve`",
        ),
        (
            "littleguy/src/telemetry/otel.rs",
            1,
            "builds a client on a thread, and the caller waits for it",
        ),
        ("littleguy/src/sprite_task.rs", 5, "the keeper itself"),
        (
            "littleguy/src/start_steps.rs",
            1,
            "the watch of the start, which `lg-start` holds; it ends with the start",
        ),
        (
            "littleguy/src/editor.rs",
            1,
            "the stream pump of `lg acp`, a bridge of an editor, not `lg serve`; \
             the daemon holds each request that it sends",
        ),
        (
            "littleguy/src/editor/fresh.rs",
            1,
            "the loop of a fresh assistant of `lg acp --run`, which runs where \
             the editor runs, not on a Sprite; it ends with its session",
        ),
        (
            "littleguy-acp/src/zerg.rs",
            1,
            "the stream pump of `lg-acp`, a bridge on the machine of the \
             editor, not `lg serve`; zerg holds each request that it relays",
        ),
        (
            "littleguy-acp/src/rpc.rs",
            1,
            "the line writer of the ACP bridge, not `lg serve`",
        ),
        (
            "littleguy-stores/src/sql_profile.rs",
            1,
            "the pause watch measures pauses and must not hold",
        ),
        (
            "littleguy-stores/src/aletheia/mod.rs",
            1,
            "the resize makes store calls, and each store call holds",
        ),
        (
            "littleguy-brain/src/builder.rs",
            1,
            "the build of the Elder Brain, in `lg-brain`; its own `hold` holds it",
        ),
        (
            "littleguy-brain/src/hold.rs",
            1,
            "the hold of `lg-brain` itself, which refreshes its Sprite task",
        ),
    ];

    /// The text of `file` before its test module.
    fn production(text: &str) -> String {
        let lines: Vec<&str> = text.lines().collect();
        let mut end = lines.len();
        for (at, line) in lines.iter().enumerate() {
            if line.trim() != "#[cfg(test)]" {
                continue;
            }
            let item = lines[at + 1..]
                .iter()
                .find(|next| !next.trim_start().starts_with("#["));
            let is_mod = item.is_some_and(|item| {
                let item = item.trim_start();
                item.starts_with("mod ")
                    || item.starts_with("pub mod ")
                    || item.starts_with("pub(crate) mod ")
            });
            if is_mod {
                end = at;
                break;
            }
        }
        lines[..end].join("\n")
    }

    /// Counts the detached starts in each production file under `dir`.
    fn count_starts(root: &Path, dir: &Path, found: &mut Vec<(String, usize)>) {
        const STARTS_OF: [&str; 5] = [
            "tokio::spawn(",
            "runtime.spawn(",
            "runtime.spawn_blocking(",
            "thread::Builder::new()",
            "thread::spawn(",
        ];
        let mut entries: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        entries.sort();
        for path in entries {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            if path.is_dir() {
                if name != "tests" && name != "testing" {
                    count_starts(root, &path, found);
                }
                continue;
            }
            let test_file =
                name == "tests.rs" || name == "testing.rs" || name.ends_with("_tests.rs");
            let rust = path.extension().is_some_and(|ext| ext == "rs");
            if !rust || test_file {
                continue;
            }
            let text = production(&std::fs::read_to_string(&path).unwrap());
            let count: usize = STARTS_OF
                .iter()
                .map(|start| text.matches(start).count())
                .sum();
            if count > 0 {
                let relative = path
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                found.push((relative, count));
            }
        }
    }

    #[test]
    fn background_work_holds_the_sprite() {
        let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let mut found = Vec::new();
        for member in std::fs::read_dir(crates).unwrap() {
            let src = member.unwrap().path().join("src");
            if src.is_dir() {
                count_starts(crates, &src, &mut found);
            }
        }
        found.sort();
        let mut listed: Vec<(String, usize)> = STARTS
            .iter()
            .map(|(file, count, _)| ((*file).to_owned(), *count))
            .collect();
        listed.sort();
        assert_eq!(
            found, listed,
            "a detached task or thread changed. Start finite work with \
             `sprite_task::spawn`, hold each pass of a loop, then list the \
             file in STARTS with the reason"
        );
    }
}
