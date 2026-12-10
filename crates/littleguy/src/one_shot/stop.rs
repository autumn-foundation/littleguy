//! How `lg run` stops early: on a signal, and with the processes that it
//! started (ADR `one-task-from-the-command-line`).
//!
//! A task that `--timeout` or a signal cuts ends the process at once,
//! because the runtime would wait at the exit for a call that blocks its
//! thread. No drop runs then. So the task kills its own processes first:
//! each call of the host backend with its group and scratch folder, and
//! each other child of `lg`, such as an MCP server.

use std::path::Path;

use rustix::process::{Pid, Signal as Kill};
use tokio::signal::unix::{Signal as Stream, SignalKind, signal};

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

/// The signals that stop a task. Once it listens, a signal no longer ends
/// the process at once: the task cleans up first.
pub struct Alarm {
    /// `SIGHUP`, when the listener started.
    hangup: Option<Stream>,
    /// `SIGINT`, when the listener started.
    interrupt: Option<Stream>,
    /// `SIGTERM`, when the listener started.
    terminate: Option<Stream>,
}

impl Alarm {
    /// Listens for each signal that stops a task. A listener that does not
    /// start logs a warning, and that signal keeps its default action.
    pub fn listen() -> Self {
        let start = |kind: SignalKind, name: &str| {
            signal(kind)
                .inspect_err(|error| {
                    tracing::warn!(signal = name, %error, "lg run cannot catch the signal");
                })
                .ok()
        };
        Self {
            hangup: start(SignalKind::hangup(), Signal::Hangup.name()),
            interrupt: start(SignalKind::interrupt(), Signal::Interrupt.name()),
            terminate: start(SignalKind::terminate(), Signal::Terminate.name()),
        }
    }

    /// The next signal. It waits forever when no listener started.
    pub async fn next(&mut self) -> Signal {
        tokio::select! {
            Some(()) = arrival(self.hangup.as_mut()) => Signal::Hangup,
            Some(()) = arrival(self.interrupt.as_mut()) => Signal::Interrupt,
            Some(()) = arrival(self.terminate.as_mut()) => Signal::Terminate,
            else => std::future::pending().await,
        }
    }
}

/// The next arrival on `stream`. With no stream, it never comes.
async fn arrival(stream: Option<&mut Stream>) -> Option<()> {
    match stream {
        Some(stream) => stream.recv().await,
        None => std::future::pending().await,
    }
}

/// Kills each process that the task started and that still runs: each
/// call of the host backend, with its group and its scratch folder, and
/// each other child of `lg` with the group that it leads. A child that
/// shares the group of `lg` dies alone, so `lg` and the shell that started
/// it live on. A process that left its group with `setsid` and is no child
/// of `lg` any more lives on.
pub fn kill_children() {
    #[cfg(all(feature = "host-code", target_os = "linux"))]
    crate::sandbox::host::close();
    let me = rustix::process::getpid();
    for (pid, group) in children(Path::new("/proc"), me.as_raw_nonzero().get()) {
        let Some(child) = Pid::from_raw(pid) else {
            continue;
        };
        // A process that is gone is fine.
        if group == pid {
            let _ = rustix::process::kill_process_group(child, Kill::KILL);
        } else {
            let _ = rustix::process::kill_process(child, Kill::KILL);
        }
    }
}

/// Each child of `parent` in the process table at `proc`, as its pid and
/// its group. A table that cannot be read has no children.
fn children(proc: &Path, parent: i32) -> Vec<(i32, i32)> {
    let Ok(entries) = std::fs::read_dir(proc) else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let pid: i32 = entry.file_name().to_str()?.parse().ok()?;
            let stat = std::fs::read_to_string(entry.path().join("stat")).ok()?;
            let (of, group) = parent_and_group(&stat)?;
            (of == parent).then_some((pid, group))
        })
        .collect()
}

/// The parent and the group of a process, from the text of its
/// `/proc/<pid>/stat`. The name of the process sits in parentheses and can
/// hold any byte, so the fields count from the last `)`.
fn parent_and_group(stat: &str) -> Option<(i32, i32)> {
    let (_, rest) = stat.rsplit_once(')')?;
    let mut fields = rest.split_whitespace().skip(1);
    let parent = fields.next()?.parse().ok()?;
    let group = fields.next()?.parse().ok()?;
    Some((parent, group))
}

/// Ends the process with `status` at once, after its output is written.
/// The runtime would wait at a normal exit for a call that still blocks a
/// thread.
pub fn leave(status: i32) -> ! {
    use std::io::Write as _;
    let _ = std::io::stdout().flush();
    let _ = std::io::stderr().flush();
    std::process::exit(status)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_parent_and_the_group_count_from_the_last_parenthesis() {
        assert_eq!(
            parent_and_group("42 (sh) S 7 42 42 0 -1 4194560"),
            Some((7, 42))
        );
        assert_eq!(
            parent_and_group("43 (a) b (c) S 7 9 9 0"),
            Some((7, 9)),
            "a name with a parenthesis and spaces"
        );
        assert_eq!(parent_and_group("44 (sh"), None);
        assert_eq!(parent_and_group("45 (sh) S x 9"), None);
    }

    #[test]
    fn the_children_of_a_process_come_from_its_table() {
        let proc = tempfile::tempdir().unwrap();
        for (pid, stat) in [
            ("10", "10 (lg) S 1 10 10"),
            ("11", "11 (sh) S 10 11 11"),
            ("12", "12 (mcp) S 10 10 10"),
            ("13", "13 (sleep) S 11 11 11"),
        ] {
            std::fs::create_dir(proc.path().join(pid)).unwrap();
            std::fs::write(proc.path().join(pid).join("stat"), stat).unwrap();
        }
        // An entry that is no process is passed over.
        std::fs::create_dir(proc.path().join("self")).unwrap();
        std::fs::create_dir(proc.path().join("14")).unwrap();
        let mut found = children(proc.path(), 10);
        found.sort_unstable();
        assert_eq!(found, vec![(11, 11), (12, 10)]);
        assert_eq!(children(&proc.path().join("none"), 10), Vec::new());
    }

    #[test]
    fn a_signal_exits_as_a_shell_reports_it() {
        assert_eq!(Signal::Interrupt.status(), 130);
        assert_eq!(Signal::Terminate.status(), 143);
        assert_eq!(Signal::Hangup.status(), 129);
        assert_eq!(Signal::Terminate.name(), "SIGTERM");
    }
}
