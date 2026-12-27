//! Says when the machine, not the statement, was slow.
//!
//! A statement that reads one row by its key once took 282 ms on a Sprite,
//! and a `COMMIT` took 10 s. Nothing on the slow list said why. A build on
//! the same machine can fill the disk queue, take every core or push the
//! file out of the memory. Then each statement waits, and no index helps.
//!
//! Linux counts the time that some task waited for the CPU, the disk or
//! the memory (`/proc/pressure`). The watch thread of the profiler reads
//! the counts each second. A slow entry then says how much of its time
//! the machine was short of each one. A kernel without these files gives
//! no count, and the entry says nothing.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// The number of samples that the watch keeps: five minutes of them.
const KEPT: usize = 300;

/// The time that some task of the machine waited for each resource.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Stall {
    /// For a core.
    #[serde(default, skip_serializing_if = "Duration::is_zero")]
    pub cpu: Duration,
    /// For the disk.
    #[serde(default, skip_serializing_if = "Duration::is_zero")]
    pub io: Duration,
    /// For memory: a read of a page that the kernel dropped, or the search
    /// for a free one.
    #[serde(default, skip_serializing_if = "Duration::is_zero")]
    pub memory: Duration,
}

impl Stall {
    /// Whether nothing waited.
    #[must_use]
    pub const fn is_zero(&self) -> bool {
        self.cpu.is_zero() && self.io.is_zero() && self.memory.is_zero()
    }

    /// The counts of the kernel since the boot. `None` when it keeps none.
    #[must_use]
    pub fn now() -> Option<Self> {
        let total = |name: &str| {
            let text = std::fs::read_to_string(format!("/proc/pressure/{name}")).ok()?;
            some_total(&text)
        };
        Some(Self {
            cpu: total("cpu")?,
            io: total("io")?,
            memory: total("memory")?,
        })
    }

    /// Applies `f` to each count of `self` and `other`.
    fn zip(self, other: Self, f: impl Fn(Duration, Duration) -> Duration) -> Self {
        Self {
            cpu: f(self.cpu, other.cpu),
            io: f(self.io, other.io),
            memory: f(self.memory, other.memory),
        }
    }
}

/// The `total` of the `some` line of a pressure file, which counts
/// microseconds.
fn some_total(text: &str) -> Option<Duration> {
    let line = text.lines().find_map(|line| line.strip_prefix("some "))?;
    let total = line
        .split_whitespace()
        .find_map(|word| word.strip_prefix("total="))?;
    total.parse().ok().map(Duration::from_micros)
}

/// The recent counts, oldest first.
#[derive(Debug, Default)]
pub struct Samples(VecDeque<(Instant, Stall)>);

impl Samples {
    /// Adds the counts `stall` of the time `at`. A sample older than the
    /// last one is dropped.
    pub fn note(&mut self, at: Instant, stall: Stall) {
        if self.0.back().is_some_and(|(last, _)| *last >= at) {
            return;
        }
        if self.0.len() == KEPT {
            self.0.pop_front();
        }
        self.0.push_back((at, stall));
    }

    /// The stall of the span from `start` to `end`. The counts say how much
    /// of a second was a stall, not which part. So a span that covers part
    /// of the time between two samples takes that part of the stall. It is
    /// an estimate for a span shorter than a second.
    #[must_use]
    pub fn within(&self, start: Instant, end: Instant) -> Stall {
        let pairs = self.0.iter().zip(self.0.iter().skip(1));
        pairs.fold(Stall::default(), |sum, (before, after)| {
            let step = after.0.saturating_duration_since(before.0);
            let covered = after
                .0
                .min(end)
                .saturating_duration_since(before.0.max(start));
            if step.is_zero() || covered.is_zero() {
                return sum;
            }
            let share = covered.as_secs_f64() / step.as_secs_f64();
            // The kernel can add a stall late, so a step can hold more
            // stall than time.
            let part = after.1.zip(before.1, |after, before| {
                after.saturating_sub(before).min(step).mul_f64(share)
            });
            sum.zip(part, Duration::saturating_add)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    const fn io(n: u64) -> Stall {
        Stall {
            cpu: Duration::ZERO,
            io: ms(n),
            memory: Duration::ZERO,
        }
    }

    #[test]
    fn the_total_of_the_some_line_is_read() {
        let text = "some avg10=0.88 avg60=0.86 avg300=0.54 total=2556769\n\
                    full avg10=0.88 avg60=0.85 avg300=0.53 total=9\n";
        assert_eq!(some_total(text), Some(Duration::from_micros(2_556_769)));
        assert_eq!(some_total("full total=9"), None);
        assert_eq!(some_total("some avg10=0.88"), None);
        assert_eq!(some_total(""), None);
    }

    #[test]
    fn a_span_takes_its_share_of_each_step() {
        let start = Instant::now();
        let mut samples = Samples::default();
        samples.note(start, io(5_000));
        samples.note(start + ms(1_000), io(5_000));
        samples.note(start + ms(2_000), io(5_800));
        samples.note(start + ms(3_000), io(6_200));
        let within = |from, to| samples.within(start + ms(from), start + ms(to));
        assert_eq!(within(0, 1_000), Stall::default());
        assert_eq!(within(1_000, 3_000), io(1_200));
        // Half of the step with 800 ms, and half of the one with 400 ms.
        assert_eq!(within(1_500, 2_500), io(600));
        // No sample covers the span.
        assert_eq!(within(3_000, 9_000), Stall::default());
        assert_eq!(within(2_000, 1_000), Stall::default());
    }

    #[test]
    fn a_step_never_stalls_longer_than_it_took() {
        let start = Instant::now();
        let mut samples = Samples::default();
        samples.note(start, io(0));
        samples.note(start + ms(100), io(900));
        // A sample out of order changes nothing.
        samples.note(start + ms(50), io(0));
        // A count that goes back is no stall.
        samples.note(start + ms(200), io(0));
        assert_eq!(samples.within(start, start + ms(200)), io(100));
    }

    #[test]
    fn the_watch_keeps_a_bounded_number_of_samples() {
        let start = Instant::now();
        let mut samples = Samples::default();
        for n in 0..1_000 {
            samples.note(start + ms(n), io(n));
        }
        assert_eq!(samples.0.len(), KEPT);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_counts_of_the_kernel_only_grow() {
        // A kernel may keep no counts.
        if let (Some(before), Some(after)) = (Stall::now(), Stall::now()) {
            assert!(after.cpu >= before.cpu && after.io >= before.io);
        }
    }
}
