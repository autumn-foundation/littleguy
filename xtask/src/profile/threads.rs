//! The side thread phase of `cargo xtask profile daemon --thread N`: the
//! owner opens one side thread and sends it N messages through `lg chat`.
//!
//! The daemon of a thread opens for a message and stays open for two
//! minutes (ADR `a-thread-stays-open-for-the-next-message`). So the N
//! messages share one open and one close, and each line is a mean.

/// The number of the thread that the phase opens, the first of the run.
pub const FIRST: &str = "1";

/// The parts of one message to a side thread, each with its label and its
/// function. The build and the profile reload are inside the loop. The
/// close runs on a blocking thread, outside the loop.
///
/// The main chat reloads its profile only at the first message after a
/// start, and only when it has a run, so a run of the harness counts the
/// reloads of the thread alone.
const PARTS: [(&str, &str); 4] = [
    (
        "thread loop",
        "<lg::daemon::subthreads::Threads>::run::{closure#0} ",
    ),
    (
        "thread daemon build",
        "<lg::daemon::subthreads::Seed>::open ",
    ),
    (
        "thread profile reload",
        "<lg::daemon::Daemon>::reload_profile::{closure#0} ",
    ),
    (
        "thread close",
        "BlockingTask<<lg::daemon::subthreads::Threads>::run::{closure#0}::{closure#0}> as core::future::future::Future>::poll ",
    ),
];

/// The lines of the summary on `messages` messages to a side thread.
/// Callgrind counts each poll of a future as a call, so the messages divide
/// the cost.
pub fn lines(tree: &str, messages: u32) -> Vec<String> {
    PARTS
        .iter()
        .filter(|_| messages > 0)
        .filter_map(|(label, name)| {
            let (cost, _) = super::per_call(tree, name)?;
            Some(format!(
                "{label}: {} instructions per message",
                cost / u64::from(messages)
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lines_divide_the_cost_of_a_thread_by_its_messages() {
        let tree = "\
 9,000 ( 8.00%)  < /src/core.rs:poll (6x) [/lg]
 9,000 ( 8.00%)  *  /src/subthreads.rs:<lg::daemon::subthreads::Seed>::open [/lg]
";
        assert_eq!(
            lines(tree, 3),
            ["thread daemon build: 3000 instructions per message"]
        );
        assert_eq!(lines(tree, 0), [] as [String; 0]);
        assert_eq!(lines("", 3), [] as [String; 0]);
    }
}
