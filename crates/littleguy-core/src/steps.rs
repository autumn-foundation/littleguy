//! The tool calls that a conversation runs now (ADR
//! `a-side-thread-says-what-it-does-now`).
//!
//! A turn can run more than one call at a time. The owner sees one line,
//! so [`Steps::now`] picks the call that started last and still runs. When
//! it ends, the line goes back to an earlier call that still runs.

use crate::brief_wait::span;

/// A tool call that runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    /// Its number among the calls of its conversation.
    pub number: u64,
    /// What it does, as one short line ([`crate::activity::activity`]).
    pub about: String,
    /// When it started, in epoch milliseconds.
    pub since_ms: i64,
}

/// The calls that run now, in the order of their starts.
#[derive(Debug, Default)]
pub struct Steps {
    running: Vec<Step>,
    started: u64,
}

impl Steps {
    /// Notes that a call which does `about` starts at `now_ms`. The number
    /// that comes back ends it.
    pub fn start(&mut self, about: &str, now_ms: i64) -> u64 {
        self.started = self.started.wrapping_add(1);
        self.running.push(Step {
            number: self.started,
            about: about.to_owned(),
            since_ms: now_ms,
        });
        self.started
    }

    /// Notes that the call `number` ended. A second end changes nothing.
    pub fn end(&mut self, number: u64) {
        self.running.retain(|step| step.number != number);
    }

    /// The call that started last and still runs.
    #[must_use]
    pub fn now(&self) -> Option<&Step> {
        self.running.last()
    }
}

/// How long a call that started at `since_ms` runs at `now_ms`, such as
/// `4m`. `None` in its first minute.
#[must_use]
pub fn time(since_ms: i64, now_ms: i64) -> Option<String> {
    let minutes = now_ms.saturating_sub(since_ms).max(0) / 60_000;
    let minutes = u32::try_from(minutes).unwrap_or(u32::MAX);
    (minutes > 0).then(|| span(minutes))
}

/// `about` as the owner reads it at `now_ms`: `Running cargo test (4m)`. A
/// call of less than a minute shows no time.
#[must_use]
pub fn line(about: &str, since_ms: i64, now_ms: i64) -> String {
    time(since_ms, now_ms).map_or_else(|| about.to_owned(), |time| format!("{about} ({time})"))
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn the_line_goes_back_to_a_call_that_still_runs() {
        let mut steps = Steps::default();
        assert_eq!(steps.now(), None);
        let test = steps.start("Running cargo test", 1);
        let read = steps.start("Reading a.md", 2);
        assert_eq!(steps.now().unwrap().about, "Reading a.md");
        steps.end(read);
        steps.end(read);
        let step = steps.now().unwrap();
        assert_eq!(
            (step.about.as_str(), step.since_ms),
            ("Running cargo test", 1)
        );
        steps.end(test);
        assert_eq!(steps.now(), None);
    }

    #[test]
    fn a_long_call_says_for_how_long() {
        let at = |now_ms| line("Running make", 1_000, now_ms);
        assert_eq!(at(60_999), "Running make");
        assert_eq!(at(61_000), "Running make (1m)");
        assert_eq!(at(6_001_000), "Running make (1h 40m)");
        // A clock that went back shows no time.
        assert_eq!(at(0), "Running make");
        assert!(line("x", i64::MIN, i64::MAX).starts_with("x ("));
    }

    proptest! {
        /// Whatever starts and ends, the line is the newest call that runs.
        #[test]
        fn the_newest_call_that_runs_shows(moves in prop::collection::vec(0_usize..6, 0..60)) {
            let mut steps = Steps::default();
            let mut model: Vec<(u64, i64)> = Vec::new();
            for (at, pick) in (0_i64..).zip(moves) {
                if pick < model.len() {
                    steps.end(model.remove(pick).0);
                } else {
                    model.push((steps.start("a call", at), at));
                }
                prop_assert_eq!(
                    steps.now().map(|step| step.since_ms),
                    model.last().map(|(_, at)| *at)
                );
            }
        }
    }
}
