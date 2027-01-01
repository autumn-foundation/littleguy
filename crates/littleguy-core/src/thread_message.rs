//! The life of a message that waits for a turn of a side thread (ADR
//! `a-side-thread-keeps-an-unanswered-message`).
//!
//! A message of the main chat and a wake of `lg` wait on disk for their
//! turn. When the turn gives no answer, the thread has neither the message
//! nor the error in its chat. So the message stays, and the owner sends it
//! again or dismisses it. These rules keep a second press from sending it
//! twice, and keep work with no person from a loop of failed sends.
//!
//! `formal/verus/src/thread_message.rs` proves these rules. Each body between
//! the mirror markers matches the proof. `verus_mirror` fails when they
//! drift.

/// Where a message stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stand {
    /// It waits for its turn.
    Waits,
    /// A turn took it.
    Done,
    /// Its turn gave no answer.
    Failed,
    /// A stop took it back before its turn.
    Stopped,
    /// It had no answer, and a new message with its text took its place.
    Resent,
    /// It had no answer, and the owner let it go.
    Dismissed,
}

/// What happens to a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Happens {
    /// A turn takes it.
    Take,
    /// Its turn gives no answer.
    Fail,
    /// A stop takes it back.
    Stop,
    /// Its text goes out again, as a new message.
    Resend,
    /// The owner lets it go.
    Dismiss,
}

/// Where a message stands after `event`, or `None` when the event may not
/// happen there.
#[must_use]
pub const fn step(stand: Stand, event: Happens) -> Option<Stand> {
    // mirror-begin step
    match stand {
        Stand::Waits => match event {
            Happens::Take => Some(Stand::Done),
            Happens::Fail => Some(Stand::Failed),
            Happens::Stop => Some(Stand::Stopped),
            Happens::Resend | Happens::Dismiss => None,
        },
        Stand::Done => match event {
            Happens::Fail => Some(Stand::Failed),
            Happens::Take | Happens::Stop | Happens::Resend | Happens::Dismiss => None,
        },
        Stand::Failed => match event {
            Happens::Resend => Some(Stand::Resent),
            Happens::Dismiss => Some(Stand::Dismissed),
            Happens::Take | Happens::Fail | Happens::Stop => None,
        },
        Stand::Stopped | Stand::Resent | Stand::Dismissed => None,
    }
    // mirror-end step
}

/// Whether a message that stands at `stand` makes a new one with the same
/// text a loop. `attended` says that a person watches the run that sends the
/// new one.
#[must_use]
pub const fn repeats(stand: Stand, attended: bool) -> bool {
    // mirror-begin repeats
    match stand {
        Stand::Waits | Stand::Done => true,
        Stand::Failed | Stand::Resent | Stand::Dismissed => !attended,
        Stand::Stopped => false,
    }
    // mirror-end repeats
}

#[cfg(test)]
mod tests {
    use super::*;

    const STANDS: [Stand; 6] = [
        Stand::Waits,
        Stand::Done,
        Stand::Failed,
        Stand::Stopped,
        Stand::Resent,
        Stand::Dismissed,
    ];

    #[test]
    fn a_message_with_no_answer_goes_out_again_once() {
        let failed = step(Stand::Waits, Happens::Take).and_then(|at| step(at, Happens::Fail));
        assert_eq!(failed, Some(Stand::Failed));
        assert_eq!(step(Stand::Failed, Happens::Resend), Some(Stand::Resent));
        assert_eq!(step(Stand::Resent, Happens::Resend), None, "a second press");
        assert_eq!(step(Stand::Dismissed, Happens::Resend), None);
        for stand in STANDS {
            let goes = step(stand, Happens::Resend).is_some();
            assert_eq!(goes, stand == Stand::Failed, "{stand:?}");
        }
    }

    #[test]
    fn only_a_person_repeats_a_message_that_got_no_answer() {
        for stand in [Stand::Failed, Stand::Resent, Stand::Dismissed] {
            assert!(!repeats(stand, true), "{stand:?}");
            assert!(repeats(stand, false), "{stand:?}");
        }
        for attended in [true, false] {
            assert!(repeats(Stand::Waits, attended) && repeats(Stand::Done, attended));
            assert!(!repeats(Stand::Stopped, attended));
        }
    }
}
