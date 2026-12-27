//! The steps of a start of `lg serve` (ADR `a-stuck-start-says-so`).
//!
//! A start opens one part after the other. Before this module, a part that
//! never came back left one answer for good: "lg is starting". Each step
//! now has a name, in the log and in the answer of the hooks. A step that
//! takes long warns. A step that never ends stops lg, so the service
//! starts it again.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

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

/// The step that runs, and when it began.
#[derive(Debug, Default)]
pub struct Steps(Mutex<Option<(&'static str, Instant)>>);

impl Steps {
    /// Begins the step `name`, which ends the one before it.
    pub fn enter(&self, name: &'static str) {
        tracing::info!(step = name, "the start of lg begins a step");
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some((name, Instant::now()));
    }

    /// Ends the last step.
    pub fn end(&self) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    /// The step that runs, with its age.
    #[must_use]
    pub fn now(&self) -> Option<(&'static str, Duration)> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .map(|(name, since)| (name, since.elapsed()))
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

/// The verdict on a step of age `age` that warned `warned` times. A move
/// of the memory to new embeddings can take hours, so `moving` never stops.
fn verdict(age: Duration, warned: usize, moving: bool) -> Verdict {
    if age >= STEP_LIMIT && !moving {
        Verdict::Stop
    } else if WARN_AT.get(warned).is_some_and(|&at| age >= at) {
        Verdict::Warn
    } else {
        Verdict::Wait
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
            let mut last = "";
            let mut warned = 0;
            while let Some((step, age)) = steps.now() {
                if step != last {
                    last = step;
                    warned = 0;
                }
                match verdict(age, warned, moving()) {
                    Verdict::Wait => {}
                    Verdict::Warn => {
                        warned += 1;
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

/// The answer of `open`, or `None` when it does not come in `limit`. While
/// `moving` says that a move of the memory runs, the limit starts again.
#[cfg(feature = "aletheia")]
pub async fn bounded<T>(
    limit: Duration,
    moving: impl Fn() -> bool,
    open: impl Future<Output = T>,
) -> Option<T> {
    let mut open = std::pin::pin!(open);
    loop {
        match tokio::time::timeout(limit, &mut open).await {
            Ok(opened) => return Some(opened),
            Err(_) if moving() => {}
            Err(_) => return None,
        }
    }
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
    }

    #[test]
    fn a_long_step_warns_once_at_each_age_then_stops() {
        let mins = Duration::from_mins;
        assert_eq!(verdict(Duration::from_secs(59), 0, false), Verdict::Wait);
        assert_eq!(verdict(mins(1), 0, false), Verdict::Warn);
        assert_eq!(verdict(mins(1), 1, false), Verdict::Wait);
        assert_eq!(verdict(mins(5), 1, false), Verdict::Warn);
        assert_eq!(verdict(mins(39), 3, false), Verdict::Wait);
        assert_eq!(verdict(mins(40), 3, false), Verdict::Stop);
    }

    #[test]
    fn a_move_of_the_memory_never_stops() {
        assert_eq!(verdict(Duration::from_hours(9), 3, true), Verdict::Wait);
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
    }

    #[cfg(feature = "aletheia")]
    #[test]
    fn a_stuck_memory_goes_off_before_the_watch_stops_lg() {
        assert!(MEMORY_LIMIT < STEP_LIMIT);
    }
}
