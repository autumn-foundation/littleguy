//! Finds the times that the whole process stood still.
//!
//! A Sprite pauses its machine when nothing calls it. A store call that is
//! in flight at the pause counts the paused minutes as its own time. The
//! slow log once showed calls that held the connection for 600 s and
//! 1,800 s, which were the gaps between two wakes of the Sprite. Those
//! calls did not stall anything: no other code ran either.
//!
//! A thread wakes each [`TICK`] and notes the time. When the time since its
//! last note is much longer than one tick, the process stood still. The
//! slow log then says how much of a slow call was a pause, so nobody
//! chases a call that was fast.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// How often the watch thread notes the time.
pub const TICK: Duration = Duration::from_secs(1);

/// A gap past one tick that counts as a pause. A busy machine delays a
/// sleeping thread by milliseconds, not by seconds.
pub const LATE: Duration = Duration::from_secs(5);

/// The number of pauses that the watch keeps.
const KEPT: usize = 32;

/// One time that the process stood still.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Gap {
    /// When the process stopped.
    from: Instant,
    /// When the process ran again.
    to: Instant,
}

/// The last note of the watch thread, and the recent pauses.
#[derive(Debug)]
pub struct Watch {
    last: Instant,
    gaps: VecDeque<Gap>,
}

impl Watch {
    /// A watch whose first note is at `now`.
    #[must_use]
    pub const fn new(now: Instant) -> Self {
        Self {
            last: now,
            gaps: VecDeque::new(),
        }
    }

    /// Notes the time `now`. A note more than [`TICK`] plus [`LATE`] after
    /// the last one records a pause.
    pub fn note(&mut self, now: Instant) {
        if let Some(gap) = self.pending(now) {
            if self.gaps.len() == KEPT {
                self.gaps.pop_front();
            }
            self.gaps.push_back(gap);
        }
        self.last = self.last.max(now);
    }

    /// The pause that runs up to `now` and that no note recorded yet. The
    /// watch thread can wake after a call that ended just after a resume,
    /// so a call reads this one too.
    ///
    /// The process can stop at any time up to one tick after the last note.
    /// The pause counts from that note, so it is up to one tick too long.
    /// A pause that counts too short leaves up to a second that looks like
    /// a slow call.
    fn pending(&self, now: Instant) -> Option<Gap> {
        let since = now.checked_duration_since(self.last)?;
        (since > TICK + LATE).then_some(Gap {
            from: self.last,
            to: now,
        })
    }

    /// How much of the span from `start` to `end` the process stood still.
    #[must_use]
    pub fn paused_within(&self, start: Instant, end: Instant) -> Duration {
        let overlap = |gap: &Gap| {
            let from = gap.from.max(start);
            let to = gap.to.min(end);
            to.checked_duration_since(from).unwrap_or_default()
        };
        let noted: Duration = self.gaps.iter().map(overlap).sum();
        noted + self.pending(end).as_ref().map_or(Duration::ZERO, overlap)
    }
}
