//! The console events and the children of `lg run` on Windows.
//!
//! Windows has no signals and no process groups. A console event stops a
//! task, and a job object ends its children: the system ends each process
//! of a job when the last handle on the job closes, which is when `lg`
//! ends.

use tokio::signal::windows::{CtrlBreak, CtrlC, CtrlClose, ctrl_break, ctrl_c, ctrl_close};
use win32job::{ExtendedLimitInfo, Job, JobError};

use super::Signal;

/// The console events that stop a task. Once it listens, an event no
/// longer ends the process at once: the task cleans up first.
pub struct Alarm {
    /// The console window closes, when the listener started.
    close: Option<CtrlClose>,
    /// Ctrl-C, when the listener started.
    interrupt: Option<CtrlC>,
    /// Ctrl-Break, when the listener started. A harness sends it.
    terminate: Option<CtrlBreak>,
}

/// The listener in `started`. One that did not start logs a warning, and
/// its event keeps its default action.
fn listener<T>(started: std::io::Result<T>, event: &str) -> Option<T> {
    started
        .inspect_err(|error| {
            tracing::warn!(event, %error, "lg run cannot catch the console event");
        })
        .ok()
}

impl Alarm {
    /// Listens for each console event that stops a task.
    pub fn listen() -> Self {
        Self {
            close: listener(ctrl_close(), "close"),
            interrupt: listener(ctrl_c(), "Ctrl-C"),
            terminate: listener(ctrl_break(), "Ctrl-Break"),
        }
    }

    /// The next event. It waits forever when no listener started.
    pub async fn next(&mut self) -> Signal {
        let close = async {
            match self.close.as_mut() {
                Some(event) => event.recv().await,
                None => std::future::pending().await,
            }
        };
        let interrupt = async {
            match self.interrupt.as_mut() {
                Some(event) => event.recv().await,
                None => std::future::pending().await,
            }
        };
        let terminate = async {
            match self.terminate.as_mut() {
                Some(event) => event.recv().await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            Some(()) = close => Signal::Hangup,
            Some(()) = interrupt => Signal::Interrupt,
            Some(()) = terminate => Signal::Terminate,
            else => std::future::pending().await,
        }
    }
}

/// The mark between the children that `lg` had before the task and those
/// that the task starts. Only the later ones join the job of `lg`.
#[derive(Debug)]
pub struct Inherited;

impl Inherited {
    /// Puts this process in a new job. Take it before the task starts a
    /// process: each child from here on joins the job and ends with `lg`.
    pub fn take() -> Self {
        if let Err(error) = join_job() {
            tracing::warn!(%error, "a child of lg run may outlive it");
        }
        Self
    }
}

/// Puts this process in a new job that ends its processes when its last
/// handle closes. The handle stays open on purpose, because its close ends
/// `lg` too. The system closes it when `lg` ends.
fn join_job() -> Result<(), JobError> {
    let mut limits = ExtendedLimitInfo::new();
    limits.limit_kill_on_job_close();
    let job = Job::create_with_limit_info(&limits)?;
    job.assign_current_process()?;
    let _open = job.into_handle();
    Ok(())
}

/// Does nothing now: the job of [`Inherited::take`] ends the children when
/// `lg` ends, which is what follows each call.
pub const fn kill_children(_inherited: &Inherited) {}
