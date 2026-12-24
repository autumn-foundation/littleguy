//! How `lg run` stops early: on a signal, and with the processes that it
//! started (ADR `one-task-from-the-command-line`).
//!
//! A task that `--timeout` or a signal cuts ends the process at once,
//! because the runtime would wait at the exit for a call that blocks its
//! thread. No drop runs then. So the task kills its own processes first:
//! each call of the host backend with its group and scratch folder, and
//! each other child of `lg`, such as an MCP server. A child that `lg` had
//! before the task began, such as a service that a wrapper started before
//! it became `lg` with `exec`, lives on. Windows ends the children with a
//! job object instead. The telemetry goes out last,
//! within a bound. A task that returns sends it within the same bound, and
//! a signal still stops it then.

use std::time::Duration;

#[cfg(unix)]
#[path = "stop/unix.rs"]
mod imp;
#[cfg(windows)]
#[path = "stop/windows.rs"]
mod imp;

pub use imp::{Alarm, Inherited, kill_children};

/// A signal that stops a task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    /// `SIGHUP`: the terminal went.
    Hangup,
    /// `SIGINT`: Ctrl-C.
    Interrupt,
    /// `SIGTERM`: a harness or `kill` stops the task.
    Terminate,
}

impl Signal {
    /// The name of the signal, such as `SIGTERM`.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Hangup => "SIGHUP",
            Self::Interrupt => "SIGINT",
            Self::Terminate => "SIGTERM",
        }
    }

    /// The exit status of a task that the signal stopped: 128 and the
    /// number of the signal, as a shell reports it.
    pub const fn status(self) -> i32 {
        128 + match self {
            Self::Hangup => 1,
            Self::Interrupt => 2,
            Self::Terminate => 15,
        }
    }
}

/// How long a task waits for its telemetry to go out, at its end or at a
/// cut. One export may take ten seconds, and a flush sends the spans, the
/// logs and the metrics one after the other. A collector that does not
/// answer must not hold the exit that long.
const FLUSH_BOUND: Duration = Duration::from_secs(5);

/// Drops `telemetry` on a thread of its own, which sends what waits, then
/// calls `ended`. A thread that does not start drops `telemetry` here,
/// with no bound, and drops `ended` uncalled.
fn drop_apart<T: Send + 'static>(telemetry: T, ended: impl FnOnce() + Send + 'static) {
    let _ = std::thread::Builder::new()
        .name(String::from("lg-flush"))
        .spawn(move || {
            drop(telemetry);
            ended();
        });
}

/// Drops `telemetry` apart and waits up to `bound` for the end. Returns
/// whether the drop ended in time. A drop that runs on dies with the
/// process.
fn flush<T: Send + 'static>(telemetry: T, bound: Duration) -> bool {
    let (done, ended) = std::sync::mpsc::channel();
    drop_apart(telemetry, move || {
        let _ = done.send(());
    });
    ended.recv_timeout(bound).is_ok()
}

/// Drops `telemetry` apart and waits up to `bound` for the end, unless
/// `signal` comes first. Returns whether the drop ended in time, or the
/// signal.
async fn flush_unless<T: Send + 'static>(
    telemetry: T,
    bound: Duration,
    signal: impl Future<Output = Signal>,
) -> Result<bool, Signal> {
    let (done, ended) = tokio::sync::oneshot::channel();
    drop_apart(telemetry, move || {
        let _ = done.send(());
    });
    tokio::select! {
        ended = tokio::time::timeout(bound, ended) => Ok(matches!(ended, Ok(Ok(())))),
        signal = signal => Err(signal),
    }
}

/// Sends what `telemetry` holds at the end of a task that returns, within
/// [`FLUSH_BOUND`]. The listener of `alarm` still holds the signals then,
/// so a signal that comes meanwhile ends the process at once, with its
/// status.
pub async fn send_telemetry<T: Send + 'static>(telemetry: T, alarm: &mut Alarm) {
    match flush_unless(telemetry, FLUSH_BOUND, alarm.next()).await {
        Ok(true) => {}
        Ok(false) => late(),
        Err(signal) => {
            eprintln!(
                "lg run: {} stopped the task before its telemetry went out",
                signal.name()
            );
            write_output();
            std::process::exit(signal.status())
        }
    }
}

/// Ends the process with `status` at once, after `telemetry` sent what
/// waits and the output is written. The runtime would wait at a normal
/// exit for a call that still blocks a thread.
pub fn leave<T: Send + 'static>(status: i32, telemetry: T) -> ! {
    before_leaving(telemetry);
    std::process::exit(status)
}

/// What [`leave`] does before the exit: it drops `telemetry` within
/// [`FLUSH_BOUND`], then writes the output. Returns whether the drop
/// ended in time.
fn before_leaving<T: Send + 'static>(telemetry: T) -> bool {
    let flushed = flush(telemetry, FLUSH_BOUND);
    if !flushed {
        late();
    }
    write_output();
    flushed
}

/// Says that the telemetry did not go out within [`FLUSH_BOUND`].
fn late() {
    eprintln!(
        "lg run: the telemetry did not go out within {} s",
        FLUSH_BOUND.as_secs()
    );
}

/// Writes what stdout and stderr still hold.
fn write_output() {
    use std::io::Write as _;
    let _ = std::io::stdout().flush();
    let _ = std::io::stderr().flush();
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;

    /// Telemetry whose drop sets a flag after `takes`, as a flush does.
    struct Flushes {
        done: Arc<AtomicBool>,
        takes: Duration,
    }

    impl Drop for Flushes {
        fn drop(&mut self) {
            std::thread::sleep(self.takes);
            self.done.store(true, Ordering::SeqCst);
        }
    }

    #[test]
    fn the_way_out_flushes_the_telemetry() {
        let done = Arc::new(AtomicBool::new(false));
        let telemetry = Flushes {
            done: Arc::clone(&done),
            takes: Duration::ZERO,
        };
        assert!(before_leaving(telemetry));
        assert!(done.load(Ordering::SeqCst));
        // A build or a config with no telemetry has nothing to flush.
        assert!(before_leaving(None::<Flushes>));
    }

    #[test]
    fn a_flush_that_hangs_does_not_hold_the_exit() {
        let done = Arc::new(AtomicBool::new(false));
        let telemetry = Flushes {
            done: Arc::clone(&done),
            takes: Duration::from_secs(30),
        };
        let started = std::time::Instant::now();
        assert!(!flush(telemetry, Duration::from_millis(50)));
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "{:?}",
            started.elapsed()
        );
        assert!(!done.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn a_task_that_returns_waits_for_its_telemetry_within_the_bound() {
        let done = Arc::new(AtomicBool::new(false));
        let telemetry = Flushes {
            done: Arc::clone(&done),
            takes: Duration::ZERO,
        };
        let quiet = std::future::pending();
        assert_eq!(
            flush_unless(telemetry, Duration::from_secs(5), quiet).await,
            Ok(true)
        );
        assert!(done.load(Ordering::SeqCst));
        let hangs = Flushes {
            done: Arc::new(AtomicBool::new(false)),
            takes: Duration::from_secs(30),
        };
        let started = std::time::Instant::now();
        let quiet = std::future::pending();
        assert_eq!(
            flush_unless(hangs, Duration::from_millis(50), quiet).await,
            Ok(false)
        );
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "{:?}",
            started.elapsed()
        );
    }

    #[tokio::test]
    async fn a_signal_during_the_flush_stops_the_wait() {
        let hangs = Flushes {
            done: Arc::new(AtomicBool::new(false)),
            takes: Duration::from_secs(30),
        };
        let started = std::time::Instant::now();
        let signal = std::future::ready(Signal::Terminate);
        assert_eq!(
            flush_unless(hangs, Duration::from_secs(20), signal).await,
            Err(Signal::Terminate)
        );
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn a_signal_exits_as_a_shell_reports_it() {
        assert_eq!(Signal::Interrupt.status(), 130);
        assert_eq!(Signal::Terminate.status(), 143);
        assert_eq!(Signal::Hangup.status(), 129);
        assert_eq!(Signal::Terminate.name(), "SIGTERM");
    }
}
