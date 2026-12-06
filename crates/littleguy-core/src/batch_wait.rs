//! The batch wait kernel (ADR `unhurried-turns-go-by-batch`): what one
//! batched model call does next.
//!
//! An unattended call can go through the batch API of the provider, at
//! about half the price. A batch usually ends in minutes, but it may take
//! a day. So a call waits for its batch only inside two bounds:
//!
//! - **The wait budget of the tick.** One tick waits for batches for a few
//!   minutes in total, across every step of its tool loop. A later step
//!   gets only what the earlier steps left. So a loop of ten steps cannot
//!   wait ten times the budget.
//! - **The slice of one attempt.** The engine bounds one model call, and
//!   retries it a few times. A call waits one slice per attempt at most.
//!   At the end of a slice it yields, and the next attempt waits again.
//!
//! A person who writes hurries the call: it goes live at once. A failed
//! batch goes live too. Only a finished batch gives its answer.
//!
//! `formal/verus/src/batch_wait.rs` proves that a call never waits while a
//! person waits, never waits past either bound, and always takes a finished
//! batch. Each body between the mirror markers matches the proof.
//! `verus_mirror` fails when they drift.

/// The most minutes that one tick may wait for batches.
///
/// The engine tries a model call four times, and each attempt waits one
/// slice of nine minutes at most. Three slices cover this bound, so the
/// fourth attempt is free for the live call.
pub const MAX_WAIT_MINUTES: u32 = 25;

/// The wait budget of a tick when the owner sets none and the heartbeat
/// gives no hint.
pub const DEFAULT_WAIT_MINUTES: u32 = 20;

/// The most milliseconds that one attempt waits. The engine gives a model
/// call 13 minutes, so a slice leaves room for the polls around it.
pub const SLICE_MS: u64 = 9 * 60_000;

/// One batch that a call sent, as the book keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Booked {
    /// The id of the batch at the provider.
    pub batch_id: String,
    /// When the call sent the batch, in epoch milliseconds.
    pub at_ms: i64,
}

/// What came of a batched call, for the count of the owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// The call waits for its batch.
    Waiting,
    /// The call took the answer of its batch.
    Taken,
    /// The call went live after it sent its batch.
    Live,
}

impl Outcome {
    /// The name of the outcome in the book.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Waiting => "waiting",
            Self::Taken => "taken",
            Self::Live => "live",
        }
    }
}

/// The book of the batches that calls sent, by the digest of each request.
///
/// A retry of a call, also after a restart, finds the batch of its first
/// attempt here. So it waits for that batch, and it never pays twice.
pub trait BatchBook: Send + Sync + std::fmt::Debug {
    /// The batch of the request with digest `key`, when a call sent one.
    ///
    /// # Errors
    ///
    /// Returns an error when the book fails.
    fn batch_of(&self, key: &str) -> Result<Option<Booked>, autumn_harvest_agent::AgentError>;

    /// Keeps `booked` as the batch of the request with digest `key`. It
    /// forgets each entry older than two days.
    ///
    /// # Errors
    ///
    /// Returns an error when the book fails.
    fn book_batch(
        &self,
        key: &str,
        booked: &Booked,
    ) -> Result<(), autumn_harvest_agent::AgentError>;

    /// Notes what came of the call of the request with digest `key`.
    ///
    /// # Errors
    ///
    /// Returns an error when the book fails.
    fn note_outcome(
        &self,
        key: &str,
        outcome: Outcome,
    ) -> Result<(), autumn_harvest_agent::AgentError>;
}

/// What the provider says of one batch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// The batch has not ended.
    Pending,
    /// The batch ended, and its answer is there.
    Done,
    /// The batch failed, expired or was cancelled, or its one request
    /// failed.
    Failed,
}

/// What a batched call does next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next {
    /// Take the answer of the batch.
    Take,
    /// Stop waiting, and send the call live.
    Live,
    /// End this attempt with a retryable error. The next attempt waits
    /// again for the same batch.
    Yield,
    /// Wait this many milliseconds, then ask the provider again.
    Wait(u64),
}

/// What a batched call does next.
///
/// - `status`: what the provider said of the batch.
/// - `hurried`: a person waits for the agent.
/// - `budget_ms`: what is left of the wait budget of the tick.
/// - `slice_ms`: what is left of the slice of this attempt.
/// - `poll_ms`: the time until the next question to the provider.
#[must_use]
pub const fn next(
    status: Status,
    hurried: bool,
    budget_ms: u64,
    slice_ms: u64,
    poll_ms: u64,
) -> Next {
    // mirror-begin next
    match status {
        Status::Done => Next::Take,
        Status::Failed => Next::Live,
        Status::Pending => {
            if hurried || budget_ms == 0 || poll_ms == 0 {
                Next::Live
            } else if slice_ms == 0 {
                Next::Yield
            } else {
                let shorter = if poll_ms < budget_ms {
                    poll_ms
                } else {
                    budget_ms
                };
                Next::Wait(if shorter < slice_ms {
                    shorter
                } else {
                    slice_ms
                })
            }
        }
    }
    // mirror-end next
}

/// The wait budget of a tick, in minutes, from the setting of the owner
/// and the heartbeat interval.
///
/// A set budget counts, up to [`MAX_WAIT_MINUTES`]. With none, a tick
/// waits half its heartbeat interval, so the batch ends before the next
/// tick is due, and [`DEFAULT_WAIT_MINUTES`] at most. With no heartbeat,
/// the default holds. The budget is one minute at least.
#[must_use]
pub const fn wait_minutes(set: Option<u32>, every_minutes: Option<u32>) -> u32 {
    // mirror-begin wait_minutes
    let minutes = match set {
        Some(minutes) => minutes,
        None => match every_minutes {
            Some(every) => {
                let half = every / 2;
                if half < 20 { half } else { 20 }
            }
            None => 20,
        },
    };
    if minutes < 1 {
        1
    } else if minutes > 25 {
        25
    } else {
        minutes
    }
    // mirror-end wait_minutes
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn status() -> impl Strategy<Value = Status> {
        prop_oneof![
            Just(Status::Pending),
            Just(Status::Done),
            Just(Status::Failed)
        ]
    }

    #[test]
    fn the_bounds_are_the_proved_bounds() {
        assert_eq!(MAX_WAIT_MINUTES, 25);
        assert_eq!(DEFAULT_WAIT_MINUTES, 20);
        assert_eq!(wait_minutes(Some(99), None), MAX_WAIT_MINUTES);
        assert_eq!(wait_minutes(None, None), DEFAULT_WAIT_MINUTES);
        // Three slices cover the budget, so a fourth attempt is free.
        const {
            assert!(3 * SLICE_MS >= 25 * 60_000);
            assert!(SLICE_MS < 13 * 60_000);
        }
    }

    #[test]
    fn a_finished_batch_gives_its_answer_even_to_a_hurried_call() {
        assert_eq!(next(Status::Done, true, 0, 0, 0), Next::Take);
    }

    #[test]
    fn a_failed_batch_goes_live() {
        assert_eq!(
            next(Status::Failed, false, 60_000, 60_000, 20_000),
            Next::Live
        );
    }

    #[test]
    fn a_person_who_writes_sends_the_call_live() {
        assert_eq!(
            next(Status::Pending, true, 60_000, 60_000, 20_000),
            Next::Live
        );
    }

    #[test]
    fn a_spent_budget_sends_the_call_live() {
        assert_eq!(next(Status::Pending, false, 0, 60_000, 20_000), Next::Live);
    }

    #[test]
    fn a_spent_slice_yields_to_the_next_attempt() {
        assert_eq!(next(Status::Pending, false, 60_000, 0, 20_000), Next::Yield);
    }

    #[test]
    fn a_wait_is_the_shortest_of_the_poll_the_budget_and_the_slice() {
        assert_eq!(
            next(Status::Pending, false, 60_000, 90_000, 20_000),
            Next::Wait(20_000)
        );
        assert_eq!(
            next(Status::Pending, false, 5_000, 90_000, 20_000),
            Next::Wait(5_000)
        );
        assert_eq!(
            next(Status::Pending, false, 60_000, 3_000, 20_000),
            Next::Wait(3_000)
        );
    }

    #[test]
    fn the_budget_follows_the_heartbeat() {
        assert_eq!(wait_minutes(None, Some(60)), 20);
        assert_eq!(wait_minutes(None, Some(10)), 5);
        assert_eq!(wait_minutes(None, Some(1)), 1);
        assert_eq!(wait_minutes(Some(0), Some(60)), 1);
        assert_eq!(wait_minutes(Some(12), Some(10)), 12);
    }

    proptest! {
        #[test]
        fn a_wait_never_passes_a_bound(
            status in status(),
            hurried: bool,
            budget in 0_u64..2_000_000,
            slice in 0_u64..2_000_000,
            poll in 0_u64..200_000,
        ) {
            match next(status, hurried, budget, slice, poll) {
                Next::Wait(ms) => {
                    prop_assert!(!hurried);
                    prop_assert_eq!(status, Status::Pending);
                    prop_assert!(ms > 0 && ms <= budget && ms <= slice && ms <= poll);
                }
                Next::Take => prop_assert_eq!(status, Status::Done),
                Next::Yield => prop_assert!(!hurried && budget > 0 && slice == 0),
                Next::Live => prop_assert!(status != Status::Done),
            }
        }

        #[test]
        fn the_waits_of_a_tick_never_pass_its_budget(
            budget in 0_u64..2_000_000,
            polls in proptest::collection::vec(1_u64..200_000, 0..64),
        ) {
            // Each step spends its wait out of what the earlier steps left.
            let mut left = budget;
            let mut spent = 0_u64;
            for poll in polls {
                if let Next::Wait(ms) = next(Status::Pending, false, left, SLICE_MS, poll) {
                    spent += ms;
                    left -= ms;
                }
            }
            prop_assert!(spent <= budget);
        }

        #[test]
        fn the_budget_stays_in_its_bounds(set in proptest::option::of(any::<u32>()), every in proptest::option::of(any::<u32>())) {
            let minutes = wait_minutes(set, every);
            prop_assert!((1..=MAX_WAIT_MINUTES).contains(&minutes));
        }
    }
}
