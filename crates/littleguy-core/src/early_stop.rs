//! A turn of a side thread that stopped early (ADR
//! `a-side-thread-goes-on-after-an-early-stop`).
//!
//! Such a turn did not fail, and it gave no whole answer. The thread keeps
//! the steps of the turn, so for some ends the same work can go on. The
//! kernel [`next`] says for which ones, and [`may_go_on`] says when a press
//! of the owner starts a turn.
//!
//! `formal/verus/src/early_stop.rs` proves both. Each body between the
//! mirror markers matches the proof. `verus_mirror` fails when they drift.

use autumn_harvest_agent::AgentStop;
use serde::{Deserialize, Serialize};

/// How a turn that did not fail ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended {
    /// It gave its whole answer.
    Answered,
    /// It ended by itself, with no text.
    Silent,
    /// It used up what one message gets: its tool rounds, its tokens or the
    /// length of one answer.
    UsedUp,
    /// A person stopped it.
    Interrupted,
    /// It met a bound that the next turn meets too, such as the loop guard.
    Blocked,
}

/// What the owner can do after a turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next {
    /// Nothing: there is an answer, or the owner ended the turn.
    Nothing,
    /// Let the same work go on.
    GoOn,
    /// Write what to do in another way.
    Write,
}

/// Why the last turn of a thread gave no whole answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EarlyStop {
    /// The reason, in words of `lg`.
    pub reason: String,
    /// Whether the same work can go on ([`Next::GoOn`]).
    pub goes_on: bool,
}

/// How a turn with the stop `stop` and the answer `answer` ended.
#[must_use]
pub fn ended(stop: Option<AgentStop>, answer: &str) -> Ended {
    match stop {
        None | Some(AgentStop::Completed) if answer.trim().is_empty() => Ended::Silent,
        None | Some(AgentStop::Completed) => Ended::Answered,
        Some(AgentStop::StepsExhausted | AgentStop::TokensExhausted | AgentStop::OutputCapped) => {
            Ended::UsedUp
        }
        Some(AgentStop::Interrupted) => Ended::Interrupted,
        // A loop, a full conversation, a spent budget and an answer that is
        // too large. A stop that this build does not know is one too.
        Some(_) => Ended::Blocked,
    }
}

/// What the owner can do after a turn that ended as `ended`.
#[must_use]
pub const fn next(ended: Ended) -> Next {
    // mirror-begin next
    match ended {
        Ended::Answered | Ended::Interrupted => Next::Nothing,
        Ended::Silent | Ended::UsedUp => Next::GoOn,
        Ended::Blocked => Next::Write,
    }
    // mirror-end next
}

/// Whether a thread goes on with its work at a press of the owner. `stopped`
/// and `goes_on` come from its last turn, `idle` says that no turn runs or
/// waits, and `queued` is the number of messages that wait.
#[must_use]
pub const fn may_go_on(stopped: bool, goes_on: bool, idle: bool, queued: u32) -> bool {
    // mirror-begin may_go_on
    stopped && goes_on && idle && queued == 0
    // mirror-end may_go_on
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_work_that_used_up_its_share_goes_on() {
        let after = |stop, answer| next(ended(Some(stop), answer));
        for stop in [
            AgentStop::StepsExhausted,
            AgentStop::TokensExhausted,
            AgentStop::OutputCapped,
        ] {
            assert_eq!(after(stop, ""), Next::GoOn, "{stop:?}");
            assert_eq!(after(stop, "half"), Next::GoOn, "{stop:?}");
        }
        for stop in [
            AgentStop::LoopDetected,
            AgentStop::TranscriptFull,
            AgentStop::BudgetExceeded,
            AgentStop::ReplyTooLarge,
        ] {
            assert_eq!(after(stop, ""), Next::Write, "{stop:?}");
        }
        assert_eq!(after(AgentStop::Completed, " \n"), Next::GoOn);
        assert_eq!(after(AgentStop::Completed, "done"), Next::Nothing);
        assert_eq!(after(AgentStop::Interrupted, ""), Next::Nothing);
        assert_eq!(next(ended(None, "done")), Next::Nothing);
    }

    #[test]
    fn a_second_press_starts_nothing() {
        assert!(may_go_on(true, true, true, 0));
        assert!(!may_go_on(true, true, true, 1), "the first press waits");
        assert!(!may_go_on(true, true, false, 0), "its turn runs");
        assert!(!may_go_on(true, false, true, 0), "a loop");
        assert!(!may_go_on(false, true, true, 0), "there is an answer");
    }
}
