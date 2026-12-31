//! The subthread kernel (ADR `a-littleguy-has-side-threads`): the phases
//! of a side thread, which thread may decide a request, and who holds the
//! checkout of a project.
//!
//! The main chat and each side thread run at the same time. What they share
//! must not mix: a request of one thread never releases the wait of
//! another, an archived thread never runs, and two threads never write one
//! checkout in the same turn.
//!
//! A *seat* names who runs: 0 is the main chat, and a side thread sits at
//! its own number, which is never 0.
//!
//! `formal/verus/src/subthread.rs` proves these rules. Each body between
//! the mirror markers matches the proof. `verus_mirror` fails when they
//! drift.

/// The seat of the main chat.
pub const MAIN_SEAT: u64 = 0;

/// Where a side thread stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Nothing runs. The thread takes a message.
    Idle,
    /// A turn runs.
    Working,
    /// A turn waits for a decision of the owner.
    Waiting,
    /// The owner put the thread away. It keeps its history.
    Archived,
}

/// What moves a side thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// A turn starts, or goes on after a decision or a restart.
    Start,
    /// The turn asks the owner and stops.
    Ask,
    /// The turn ends.
    End,
    /// The owner puts the thread away.
    Archive,
    /// The owner takes the thread back.
    Restore,
}

/// The phase after `event` in `phase`, or `None` when the event may not
/// happen there.
#[must_use]
pub const fn step(phase: Phase, event: Event) -> Option<Phase> {
    // mirror-begin step
    match event {
        Event::Start => match phase {
            Phase::Archived => None,
            Phase::Idle | Phase::Working | Phase::Waiting => Some(Phase::Working),
        },
        Event::Ask => match phase {
            Phase::Working => Some(Phase::Waiting),
            Phase::Idle | Phase::Waiting | Phase::Archived => None,
        },
        Event::End => match phase {
            Phase::Working => Some(Phase::Idle),
            Phase::Idle | Phase::Waiting | Phase::Archived => None,
        },
        Event::Archive => match phase {
            Phase::Idle => Some(Phase::Archived),
            Phase::Working | Phase::Waiting | Phase::Archived => None,
        },
        Event::Restore => match phase {
            Phase::Archived => Some(Phase::Idle),
            Phase::Idle | Phase::Working | Phase::Waiting => None,
        },
    }
    // mirror-end step
}

/// Whether the thread at `seat` may decide a request that the thread at
/// `asked` made.
#[must_use]
pub const fn decides(asked: u64, seat: u64) -> bool {
    // mirror-begin decides
    asked == seat
    // mirror-end decides
}

/// Whether the thread at `seat` may write a checkout that `holder` holds.
/// `None` is a checkout that nobody holds.
#[must_use]
pub const fn takes(holder: Option<u64>, seat: u64) -> bool {
    // mirror-begin takes
    match holder {
        None => true,
        Some(held) => held == seat,
    }
    // mirror-end takes
}

/// The seat whose work tree the thread at `seat` writes in a project.
/// `sprite` says that the project has a project Sprite, and `own` that the
/// thread has one of its own there (ADR `a-thread-with-its-own-sprite`).
///
/// The shared work tree of a project Sprite counts as the one of the main
/// chat.
#[must_use]
pub const fn tree_seat(seat: u64, sprite: bool, own: bool) -> u64 {
    // mirror-begin tree_seat
    if sprite && !own { 0 } else { seat }
    // mirror-end tree_seat
}

/// Whether the thread at `seat` may push a topic that the thread at `last`
/// pushed before it. `follows` says that its checkout holds the commits of
/// the branch, so the push loses none.
#[must_use]
pub const fn pushes(last: u64, seat: u64, follows: bool) -> bool {
    // mirror-begin pushes
    last == seat || follows
    // mirror-end pushes
}

/// The marks of a conversation: what it holds that the owner did not write.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Marks {
    /// It holds text from outside, such as a web page.
    pub outside: bool,
    /// It holds a message from a colleague, an agent that is not the owner.
    pub colleague: bool,
}

/// The marks of a side thread with the marks `to`, after a message of a
/// conversation with the marks `from`.
///
/// The thread keeps each mark for its whole life, because the message
/// stays in it.
#[must_use]
pub const fn joined(from: Marks, to: Marks) -> Marks {
    // mirror-begin joined
    Marks {
        outside: from.outside || to.outside,
        colleague: from.colleague || to.colleague,
    }
    // mirror-end joined
}

/// Whether the turn of a side thread counts as one that a person watches.
/// `by_main` says that the main chat asked for the turn, and `watched`
/// that a person watched the run that asked.
#[must_use]
pub const fn attended(by_main: bool, watched: bool) -> bool {
    // mirror-begin attended
    !by_main || watched
    // mirror-end attended
}

/// Whether the main chat may write in a side thread (ADR
/// `the-main-chat-writes-to-the-threads-of-the-owner`).
///
/// `of_owner` says that the owner opened the thread, `watched` that a person
/// watches the run that writes, and `colleague` that its conversation holds
/// a message from an agent that is not the owner.
#[must_use]
pub const fn may_write(of_owner: bool, watched: bool, colleague: bool) -> bool {
    // mirror-begin may_write
    !of_owner || (watched && !colleague)
    // mirror-end may_write
}

/// Whether a daemon that closes keeps its profile for the next daemon of
/// its side thread (ADR `a-thread-keeps-the-profile-it-read`).
///
/// `due` says that the run must still read the profile of this daemon.
#[must_use]
pub const fn keeps_profile(due: bool) -> bool {
    // mirror-begin keeps_profile
    !due
    // mirror-end keeps_profile
}

/// Whether the run of a side thread must read its profile again when a
/// daemon opens.
///
/// `known` says that the last daemon kept a profile, and `same` that the
/// new daemon has an equal one.
#[must_use]
pub const fn reads_again(known: bool, same: bool) -> bool {
    // mirror-begin reads_again
    !known || !same
    // mirror-end reads_again
}

/// Whether the call of a side thread that waits for an account goes on by
/// itself (ADR `a-side-thread-goes-on-after-a-connect`).
///
/// `waits` says that the call waits for a connect and nobody decided it,
/// `connected` that the owner has that account now, and `stopping` that the
/// turn must end.
#[must_use]
pub const fn goes_on(waits: bool, connected: bool, stopping: bool) -> bool {
    // mirror-begin goes_on
    waits && connected && !stopping
    // mirror-end goes_on
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_push_never_drops_the_commits_of_another_thread() {
        assert!(pushes(3, 3, false), "its own topic");
        assert!(pushes(MAIN_SEAT, 3, true), "it goes on from the branch");
        assert!(!pushes(MAIN_SEAT, 3, false));
        assert!(!pushes(3, MAIN_SEAT, false));
    }

    const PHASES: [Phase; 4] = [Phase::Idle, Phase::Working, Phase::Waiting, Phase::Archived];
    const EVENTS: [Event; 5] = [
        Event::Start,
        Event::Ask,
        Event::End,
        Event::Archive,
        Event::Restore,
    ];

    #[test]
    fn a_turn_starts_asks_goes_on_and_ends() {
        let working = step(Phase::Idle, Event::Start).unwrap();
        assert_eq!(working, Phase::Working);
        let waiting = step(working, Event::Ask).unwrap();
        assert_eq!(waiting, Phase::Waiting);
        let working = step(waiting, Event::Start).unwrap();
        assert_eq!(step(working, Event::End), Some(Phase::Idle));
    }

    #[test]
    fn an_archived_thread_only_comes_back() {
        for event in EVENTS {
            let expected = (event == Event::Restore).then_some(Phase::Idle);
            assert_eq!(step(Phase::Archived, event), expected, "{event:?}");
        }
    }

    #[test]
    fn only_an_idle_thread_archives() {
        for phase in PHASES {
            let expected = (phase == Phase::Idle).then_some(Phase::Archived);
            assert_eq!(step(phase, Event::Archive), expected, "{phase:?}");
        }
    }

    #[test]
    fn a_request_belongs_to_the_seat_that_asked() {
        assert!(decides(MAIN_SEAT, MAIN_SEAT));
        assert!(decides(3, 3));
        assert!(!decides(3, MAIN_SEAT));
        assert!(!decides(MAIN_SEAT, 3));
        assert!(!decides(3, 4));
    }

    #[test]
    fn one_seat_writes_a_checkout() {
        assert!(takes(None, 3));
        assert!(takes(Some(3), 3));
        assert!(!takes(Some(MAIN_SEAT), 3));
        assert!(!takes(Some(3), MAIN_SEAT));
    }

    #[test]
    fn a_message_brings_its_marks_and_takes_none() {
        let marks = |outside, colleague| Marks { outside, colleague };
        for (from, to, both) in [
            (
                marks(false, false),
                marks(false, false),
                marks(false, false),
            ),
            (marks(true, false), marks(false, false), marks(true, false)),
            (marks(false, false), marks(true, true), marks(true, true)),
            (marks(false, true), marks(true, false), marks(true, true)),
        ] {
            assert_eq!(joined(from, to), both);
        }
    }

    #[test]
    fn a_turn_has_no_more_rights_than_the_run_that_asked() {
        assert!(attended(false, false), "the owner wrote it");
        assert!(attended(true, true));
        assert!(!attended(true, false), "a heartbeat asked");
    }

    #[test]
    fn only_a_watched_run_writes_in_a_thread_of_the_owner() {
        assert!(may_write(true, true, false), "the owner asked for it");
        assert!(!may_write(true, false, false), "a heartbeat");
        assert!(!may_write(true, true, true), "a colleague");
        for (watched, colleague) in [(false, false), (false, true), (true, true)] {
            assert!(may_write(false, watched, colleague), "its own thread");
        }
    }

    #[test]
    fn a_call_goes_on_only_with_its_account_and_never_in_a_stop() {
        assert!(goes_on(true, true, false));
        assert!(!goes_on(true, false, false), "no account yet");
        assert!(!goes_on(false, true, false), "it waits for an approval");
        assert!(!goes_on(true, true, true), "the turn must end");
    }

    #[test]
    fn a_run_skips_only_the_profile_that_it_read() {
        assert!(!reads_again(true, true));
        assert!(reads_again(true, false), "the config changed");
        assert!(reads_again(false, true), "a restart knows nothing");
        assert!(reads_again(false, false));
        assert!(keeps_profile(false));
        assert!(!keeps_profile(true), "the run did not read it yet");
    }
}
