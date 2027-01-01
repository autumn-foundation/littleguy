//! The steps of a start of `lg serve` (ADR `a-stuck-start-says-so`).
//!
//! A start opens one part after the other. Before this module, a part that
//! never came back left one answer for good: "lg is starting". Each step
//! now has a name, in the log and in the answer of the hooks. A step that
//! takes long warns. A step that never ends stops lg, so the service
//! starts it again.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// The step that opens the memory. A move to new embeddings runs only in it.
pub const MEMORY_STEP: &str = "the open of the memory";

/// The longest open of the memory with no move in flight. A normal one
/// takes seconds. After it, lg serves with the memory off (ADR
/// `a-memory-that-does-not-open`).
#[cfg(feature = "aletheia")]
pub const MEMORY_LIMIT: Duration = Duration::from_mins(20);

/// The longest step with no move in flight. After it, lg stops. It is
/// above [`MEMORY_LIMIT`], so a stuck memory never stops lg.
const STEP_LIMIT: Duration = Duration::from_mins(40);

/// How long a stuck start still answers with its reason before it stops.
/// The log and the traces go out in this time too.
const LAST_WORDS: Duration = Duration::from_secs(30);

/// How often [`watch`] looks at the step.
const LOOK_EVERY: Duration = Duration::from_secs(5);

/// The ages of a step at which it warns.
const WARN_AT: [Duration; 3] = [
    Duration::from_mins(1),
    Duration::from_mins(5),
    Duration::from_mins(20),
];

/// The steps of one start: the one that runs, and those that ended.
#[derive(Debug, Default)]
pub struct Steps(Mutex<Log>);

/// What [`Steps`] holds.
#[derive(Debug, Default)]
struct Log {
    /// The step that runs, and when it began.
    now: Option<(&'static str, Instant)>,
    /// Each step that ended, with how long it took, the first one first.
    done: Vec<(&'static str, Duration)>,
}

impl Log {
    /// Ends the step that runs, if one does.
    fn end(&mut self) {
        if let Some((name, since)) = self.now.take() {
            self.done.push((name, since.elapsed()));
        }
    }
}

impl Steps {
    /// Begins the step `name`, which ends the one before it.
    pub fn enter(&self, name: &'static str) {
        tracing::info!(step = name, "the start of lg begins a step");
        let mut log = self.log();
        log.end();
        log.now = Some((name, Instant::now()));
    }

    /// Ends the last step.
    pub fn end(&self) {
        self.log().end();
    }

    /// The step that runs, with its age.
    #[must_use]
    pub fn now(&self) -> Option<(&'static str, Duration)> {
        self.log().now.map(|(name, since)| (name, since.elapsed()))
    }

    /// The steps that ended, with how long each took, the first one first.
    #[must_use]
    pub fn done(&self) -> Vec<(&'static str, Duration)> {
        self.log().done.clone()
    }

    fn log(&self) -> MutexGuard<'_, Log> {
        // A panic while the lock is held leaves steps that are still whole.
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// `age` in seconds, then in minutes.
#[must_use]
pub fn age_text(age: Duration) -> String {
    let seconds = age.as_secs();
    if seconds < 120 {
        format!("{seconds} s")
    } else {
        format!("{} min", seconds / 60)
    }
}

/// What the watch does about a step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verdict {
    /// The step is young, or it warned at this age.
    Wait,
    /// The step passed an age of [`WARN_AT`].
    Warn,
    /// The step does not end.
    Stop,
}

/// What the watch saw of the step that runs.
#[derive(Debug, Default)]
struct Look {
    step: &'static str,
    /// How often the step warned.
    warned: usize,
    /// The age of the step when a move of the memory last ran in it.
    moved: Duration,
}

impl Look {
    /// The verdict on `step` at `age`. A move of the memory can take hours,
    /// so [`STEP_LIMIT`] counts from the last time that `moving` said yes.
    /// Only [`MEMORY_STEP`] asks: a move that failed leaves its journal,
    /// and that must not keep a later step alive.
    fn at(&mut self, step: &'static str, age: Duration, moving: impl Fn() -> bool) -> Verdict {
        if step != self.step {
            *self = Self {
                step,
                ..Self::default()
            };
        }
        if step == MEMORY_STEP && moving() {
            self.moved = age;
        }
        if age.saturating_sub(self.moved) >= STEP_LIMIT {
            Verdict::Stop
        } else if WARN_AT.get(self.warned).is_some_and(|&at| age >= at) {
            self.warned += 1;
            Verdict::Warn
        } else {
            Verdict::Wait
        }
    }
}

/// Watches `steps` on its own thread until `done`. `moving` says that a
/// move of the memory runs. `fail` gets the reason of a stuck step, for
/// the hooks, before the process ends.
///
/// The thread is not a task: a step can block each thread of the runtime.
/// The process ends with [`std::process::exit`], because the runtime waits
/// for a blocked thread, and that wait never ends either.
///
/// # Errors
///
/// Returns an error when the thread does not start.
pub fn watch(
    steps: Arc<Steps>,
    moving: impl Fn() -> bool + Send + 'static,
    fail: impl Fn(String) + Send + 'static,
) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name(String::from("lg-start-watch"))
        .spawn(move || {
            let mut look = Look::default();
            while let Some((step, age)) = steps.now() {
                match look.at(step, age, &moving) {
                    Verdict::Wait => {}
                    Verdict::Warn => {
                        tracing::warn!(step, age = %age_text(age), "a step of the start takes long");
                    }
                    Verdict::Stop => {
                        let why = format!("{step} did not end in {}", age_text(age));
                        tracing::error!(step, "lg serve did not start: {why}. lg stops, so its service starts it again");
                        fail(why);
                        std::thread::sleep(LAST_WORDS);
                        std::process::exit(1);
                    }
                }
                std::thread::sleep(LOOK_EVERY);
            }
        })
        .map(drop)
}

/// The answer of `open`, or `None` when it does not come in `limit`. The
/// limit counts from the last time that `moving` said that a move of the
/// memory runs, so the open after a long move has its whole time.
#[cfg(feature = "aletheia")]
pub async fn bounded<T>(
    limit: Duration,
    moving: impl Fn() -> bool,
    open: impl Future<Output = T>,
) -> Option<T> {
    let mut open = std::pin::pin!(open);
    let mut quiet = Duration::ZERO;
    while quiet < limit {
        if let Ok(opened) = tokio::time::timeout(LOOK_EVERY, &mut open).await {
            return Some(opened);
        }
        quiet = if moving() {
            Duration::ZERO
        } else {
            quiet + LOOK_EVERY
        };
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_step_has_a_name_and_an_age_until_the_start_ends() {
        let steps = Steps::default();
        assert_eq!(steps.now(), None);
        steps.enter("the open of the memory");
        assert_eq!(steps.now().unwrap().0, "the open of the memory");
        steps.enter("the open of the daemon");
        assert_eq!(steps.now().unwrap().0, "the open of the daemon");
        steps.end();
        assert_eq!(steps.now(), None);
        // A second end adds no step.
        steps.end();
        let done: Vec<_> = steps.done().into_iter().map(|(name, _)| name).collect();
        assert_eq!(done, ["the open of the memory", "the open of the daemon"]);
    }

    #[test]
    fn a_long_step_warns_once_at_each_age_then_stops() {
        let mins = Duration::from_mins;
        let mut look = Look::default();
        let mut at = |age| look.at("the open of the daemon", age, || false);
        assert_eq!(at(Duration::from_secs(59)), Verdict::Wait);
        assert_eq!(at(mins(1)), Verdict::Warn);
        assert_eq!(at(mins(1)), Verdict::Wait);
        assert_eq!(at(mins(5)), Verdict::Warn);
        assert_eq!(at(mins(20)), Verdict::Warn);
        assert_eq!(at(mins(39)), Verdict::Wait);
        assert_eq!(at(mins(40)), Verdict::Stop);
    }

    #[test]
    fn the_next_step_warns_again() {
        let mut look = Look::default();
        let minute = Duration::from_mins(1);
        assert_eq!(look.at("one", minute, || false), Verdict::Warn);
        assert_eq!(look.at("two", minute, || false), Verdict::Warn);
    }

    /// The open after a long move has its whole time.
    #[test]
    fn the_limit_counts_from_the_end_of_a_move() {
        let mins = Duration::from_mins;
        let mut look = Look {
            step: MEMORY_STEP,
            warned: WARN_AT.len(),
            moved: Duration::ZERO,
        };
        assert_eq!(look.at(MEMORY_STEP, mins(540), || true), Verdict::Wait);
        assert_eq!(look.at(MEMORY_STEP, mins(579), || false), Verdict::Wait);
        assert_eq!(look.at(MEMORY_STEP, mins(580), || false), Verdict::Stop);
    }

    /// A move that failed leaves its journal for the next start.
    #[test]
    fn a_move_keeps_no_other_step_alive() {
        let mut look = Look::default();
        let age = Duration::from_mins(40);
        assert_eq!(look.at(MEMORY_STEP, age, || true), Verdict::Warn);
        assert_eq!(
            look.at("the open of the daemon", age, || true),
            Verdict::Stop
        );
    }

    #[test]
    fn an_age_reads_in_seconds_then_in_minutes() {
        assert_eq!(age_text(Duration::from_secs(119)), "119 s");
        assert_eq!(age_text(Duration::from_secs(41 * 60 + 9)), "41 min");
    }

    #[cfg(feature = "aletheia")]
    #[tokio::test(start_paused = true)]
    async fn an_open_that_never_ends_gives_up_after_its_limit() {
        let limit = Duration::from_mins(20);
        let never = std::future::pending::<()>();
        assert_eq!(bounded(limit, || false, never).await, None);
        assert_eq!(bounded(limit, || false, async { 7 }).await, Some(7));
        // A move takes as long as it needs.
        let slow = async {
            tokio::time::sleep(Duration::from_hours(3)).await;
            7
        };
        assert_eq!(bounded(limit, || true, slow).await, Some(7));
        // The limit counts from the end of the move.
        let start = tokio::time::Instant::now();
        let moving = || start.elapsed() < Duration::from_mins(19);
        let after = async {
            tokio::time::sleep(Duration::from_mins(30)).await;
            7
        };
        assert_eq!(bounded(limit, moving, after).await, Some(7));
    }

    #[cfg(feature = "aletheia")]
    #[test]
    fn a_stuck_memory_goes_off_before_the_watch_stops_lg() {
        assert!(MEMORY_LIMIT < STEP_LIMIT);
    }
}
