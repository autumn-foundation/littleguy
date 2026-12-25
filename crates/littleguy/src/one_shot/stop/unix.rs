//! The signals and the children of `lg run` on Unix.

use std::path::Path;

use rustix::process::{Pid, Signal as Kill};
use tokio::signal::unix::{Signal as Stream, SignalKind, signal};

use super::Signal;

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

/// The children that `lg` had before the task started anything, by pid
/// and start time. A wrapper can start a service, then become `lg` with
/// `exec`, as `sh -c 'Xvfb & exec lg run ...'` does. The service is a
/// child of `lg`, but `lg` did not start it, so no sweep kills it. The
/// start time tells a process apart from a later one that reuses its pid.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Inherited(Vec<(i32, u64)>);

impl Inherited {
    /// The children of this process now. Take it before the task starts a
    /// process.
    pub fn take() -> Self {
        Self::of(
            Path::new("/proc"),
            rustix::process::getpid().as_raw_nonzero().get(),
        )
    }

    /// The children of `parent` in the process table at `proc`.
    fn of(proc: &Path, parent: i32) -> Self {
        Self(
            children(proc, parent)
                .into_iter()
                .map(|child| (child.pid, child.start))
                .collect(),
        )
    }

    /// Whether `child` was a child of `lg` before the task started.
    fn holds(&self, child: &Child) -> bool {
        self.0.contains(&(child.pid, child.start))
    }
}

/// Kills each process that the task started and that still runs: each
/// call of the host backend, with its group and its scratch folder, and
/// each other child of `lg` with the group that it leads. A child that
/// shares the group of `lg` dies alone, so `lg` and the shell that started
/// it live on. A child of `inherited` lives on: `lg` had it before the
/// task began. A process that left its group with `setsid` and is no child
/// of `lg` any more lives on.
pub fn kill_children(inherited: &Inherited) {
    #[cfg(all(feature = "host-code", any(target_os = "linux", target_os = "macos")))]
    crate::sandbox::host::close();
    let me = rustix::process::getpid();
    for (pid, group) in to_kill(Path::new("/proc"), me.as_raw_nonzero().get(), inherited) {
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

/// Each child of `parent` in the process table at `proc` that is not in
/// `inherited`, as its pid and its group.
fn to_kill(proc: &Path, parent: i32, inherited: &Inherited) -> Vec<(i32, i32)> {
    children(proc, parent)
        .into_iter()
        .filter(|child| !inherited.holds(child))
        .map(|child| (child.pid, child.group))
        .collect()
}

/// One child in the process table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Child {
    /// The pid.
    pid: i32,
    /// The process group.
    group: i32,
    /// The start time, in clock ticks after the boot.
    start: u64,
}

/// Each child of `parent` in the process table at `proc`. A table that
/// cannot be read has no children.
fn children(proc: &Path, parent: i32) -> Vec<Child> {
    let Ok(entries) = std::fs::read_dir(proc) else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let pid: i32 = entry.file_name().to_str()?.parse().ok()?;
            let stat = std::fs::read_to_string(entry.path().join("stat")).ok()?;
            let fields = Stat::parse(&stat)?;
            (fields.parent == parent).then_some(Child {
                pid,
                group: fields.group,
                start: fields.start,
            })
        })
        .collect()
}

/// The fields of `/proc/<pid>/stat` that a sweep reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Stat {
    /// The parent, field 4.
    parent: i32,
    /// The process group, field 5.
    group: i32,
    /// The start time, field 22, in clock ticks after the boot.
    start: u64,
}

impl Stat {
    /// The fields of the text of a `/proc/<pid>/stat`. The name of the
    /// process sits in parentheses and can hold any byte, so the fields
    /// count from the last `)`. The state, field 3, comes first after it.
    fn parse(stat: &str) -> Option<Self> {
        let (_, rest) = stat.rsplit_once(')')?;
        let fields: Vec<&str> = rest.split_whitespace().collect();
        Some(Self {
            parent: fields.get(1)?.parse().ok()?,
            group: fields.get(2)?.parse().ok()?,
            start: fields.get(22 - 3)?.parse().ok()?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stat line of `pid`, named `name`, with `parent`, `group` and the
    /// start time `start`, as Linux writes it.
    fn stat(pid: i32, name: &str, parent: i32, group: i32, start: u64) -> String {
        format!(
            "{pid} ({name}) S {parent} {group} {group} 0 -1 4194560 1 0 0 0 0 0 0 0 20 0 1 0 {start} 1000 10"
        )
    }

    #[test]
    fn the_fields_count_from_the_last_parenthesis() {
        let parsed = Stat::parse(&stat(42, "sh", 7, 42, 900));
        assert_eq!(
            parsed,
            Some(Stat {
                parent: 7,
                group: 42,
                start: 900
            })
        );
        let odd = Stat::parse(&stat(43, "a) b (c", 7, 9, 5));
        assert_eq!(
            odd.map(|odd| (odd.parent, odd.group, odd.start)),
            Some((7, 9, 5)),
            "a name with a parenthesis and spaces"
        );
        assert_eq!(Stat::parse("44 (sh"), None);
        assert_eq!(Stat::parse("45 (sh) S x 9"), None);
        assert_eq!(Stat::parse("46 (sh) S 7 9 9 0"), None, "no start time");
    }

    /// Writes the process table `entries` to `proc`.
    fn table(proc: &Path, entries: &[(i32, String)]) {
        for (pid, stat) in entries {
            let dir = proc.join(pid.to_string());
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("stat"), stat).unwrap();
        }
    }

    #[test]
    fn the_children_of_a_process_come_from_its_table() {
        let proc = tempfile::tempdir().unwrap();
        table(
            proc.path(),
            &[
                (10, stat(10, "lg", 1, 10, 1)),
                (11, stat(11, "sh", 10, 11, 2)),
                (12, stat(12, "mcp", 10, 10, 3)),
                (13, stat(13, "sleep", 11, 11, 4)),
            ],
        );
        // An entry that is no process is passed over.
        std::fs::create_dir(proc.path().join("self")).unwrap();
        std::fs::create_dir(proc.path().join("14")).unwrap();
        let mut found = to_kill(proc.path(), 10, &Inherited::default());
        found.sort_unstable();
        assert_eq!(found, vec![(11, 11), (12, 10)]);
        assert_eq!(
            to_kill(&proc.path().join("none"), 10, &Inherited::default()),
            Vec::new()
        );
    }

    #[test]
    fn a_child_that_lg_had_at_its_start_lives_on() {
        let proc = tempfile::tempdir().unwrap();
        // A wrapper started 11, a service that leads its group, and 12,
        // then became lg as 10.
        table(
            proc.path(),
            &[
                (10, stat(10, "lg", 1, 10, 1)),
                (11, stat(11, "Xvfb", 10, 11, 2)),
                (12, stat(12, "sleep", 10, 10, 3)),
            ],
        );
        let inherited = Inherited::of(proc.path(), 10);
        let mut held = inherited.0.clone();
        held.sort_unstable();
        assert_eq!(held, vec![(11, 2), (12, 3)]);
        // Then the task starts an MCP server, 13. The process 12 ends, and
        // a call of the task gets its pid again.
        table(
            proc.path(),
            &[
                (13, stat(13, "mcp", 10, 13, 50)),
                (12, stat(12, "code", 10, 10, 60)),
            ],
        );
        let mut found = to_kill(proc.path(), 10, &inherited);
        found.sort_unstable();
        assert_eq!(found, vec![(12, 10), (13, 13)], "11 lives on");
    }
}
