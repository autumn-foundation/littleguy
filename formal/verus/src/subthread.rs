//! The subthread kernel (ADR `a-littleguy-has-side-threads`): the phases
//! of a side thread, which thread may decide a request, and who holds the
//! checkout of a project.
//!
//! Each function mirrors `littleguy-core/src/subthread.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

#[derive(PartialEq, Eq, Structural, Clone, Copy)]
pub enum Phase {
    Idle,
    Working,
    Waiting,
    Archived,
}

#[derive(PartialEq, Eq, Structural, Clone, Copy)]
pub enum Event {
    Start,
    Ask,
    End,
    Archive,
    Restore,
}

pub open spec fn step_spec(phase: Phase, event: Event) -> Option<Phase> {
    match (event, phase) {
        (Event::Start, Phase::Archived) => None,
        (Event::Start, _) => Some(Phase::Working),
        (Event::Ask, Phase::Working) => Some(Phase::Waiting),
        (Event::End, Phase::Working) => Some(Phase::Idle),
        (Event::Archive, Phase::Idle) => Some(Phase::Archived),
        (Event::Restore, Phase::Archived) => Some(Phase::Idle),
        _ => None,
    }
}

// mirror: crates/littleguy-core/src/subthread.rs step
pub fn step(phase: Phase, event: Event) -> (r: Option<Phase>)
    ensures
        r == step_spec(phase, event),
        // Only a start brings a turn, and an archived thread never runs.
        r == Some(Phase::Working) <==> (event == Event::Start && phase != Phase::Archived),
        // Only a turn that runs asks the owner.
        r == Some(Phase::Waiting) ==> phase == Phase::Working,
        // No thread is put away while it works or waits, so no request of
        // an archived thread is open.
        r == Some(Phase::Archived) ==> phase == Phase::Idle,
{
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

pub open spec fn decides_spec(asked: u64, seat: u64) -> bool {
    asked == seat
}

// mirror: crates/littleguy-core/src/subthread.rs decides
pub fn decides(asked: u64, seat: u64) -> (r: bool)
    ensures
        r == decides_spec(asked, seat),
{
    // mirror-begin decides
    asked == seat
    // mirror-end decides
}

pub open spec fn takes_spec(holder: Option<u64>, seat: u64) -> bool {
    holder is None || holder == Some(seat)
}

// mirror: crates/littleguy-core/src/subthread.rs takes
pub fn takes(holder: Option<u64>, seat: u64) -> (r: bool)
    ensures
        r == takes_spec(holder, seat),
{
    // mirror-begin takes
    match holder {
        None => true,
        Some(held) => held == seat,
    }
    // mirror-end takes
}

/// The phase after each event of `events`, where an event that may not
/// happen changes nothing.
pub open spec fn run(phase: Phase, events: Seq<Event>) -> Phase
    decreases events.len(),
{
    if events.len() == 0 {
        phase
    } else {
        let before = run(phase, events.drop_last());
        match step_spec(before, events.last()) {
            Some(after) => after,
            None => before,
        }
    }
}

/// An archived thread stays archived, whatever happens, until the owner
/// restores it.
pub proof fn archived_until_restored(events: Seq<Event>)
    requires
        forall|i: int| 0 <= i < events.len() ==> events[i] != Event::Restore,
    ensures
        run(Phase::Archived, events) == Phase::Archived,
    decreases events.len(),
{
    if events.len() > 0 {
        let rest = events.drop_last();
        assert forall|i: int| 0 <= i < rest.len() implies rest[i] != Event::Restore by {
            assert(rest[i] == events[i]);
        }
        archived_until_restored(rest);
        assert(events.last() == events[events.len() - 1]);
    }
}

/// One thread at most decides a request.
pub proof fn one_seat_decides(asked: u64, one: u64, other: u64)
    requires
        decides_spec(asked, one),
        decides_spec(asked, other),
    ensures
        one == other,
{
}

/// A checkout that one thread took refuses each other thread.
pub proof fn one_seat_writes(holder: Option<u64>, one: u64, other: u64)
    requires
        takes_spec(holder, one),
        one != other,
    ensures
        !takes_spec(Some(one), other),
{
}

} // verus!
