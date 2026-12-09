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

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use littleguy_core::sprite_hold::{HoldStep, hold_step};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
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
        if socket.exists()
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            let pace = Pace { every, retry };
            runtime.spawn(keep(socket.to_path_buf(), name.to_owned(), pace, seen));
        }
        Self {
            count: Arc::new(count),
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

/// Sends one call on the socket, and fails unless it answers 2xx.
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
}
