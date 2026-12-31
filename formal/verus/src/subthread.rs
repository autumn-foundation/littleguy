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

pub open spec fn tree_seat_spec(seat: u64, sprite: bool, own: bool) -> u64 {
    if sprite && !own {
        0
    } else {
        seat
    }
}

// mirror: crates/littleguy-core/src/subthread.rs tree_seat
pub fn tree_seat(seat: u64, sprite: bool, own: bool) -> (r: u64)
    ensures
        r == tree_seat_spec(seat, sprite, own),
{
    // mirror-begin tree_seat
    if sprite && !own { 0 } else { seat }
    // mirror-end tree_seat
}

// mirror: crates/littleguy-core/src/subthread.rs pushes
pub fn pushes(last: u64, seat: u64, follows: bool) -> (r: bool)
    ensures
        // A push that drops commits drops those of its own thread only.
        r && !follows ==> last == seat,
        // A push that drops none always goes.
        follows ==> r,
        last == seat ==> r,
{
    // mirror-begin pushes
    last == seat || follows
    // mirror-end pushes
}

#[derive(Clone, Copy)]
pub struct Marks {
    pub outside: bool,
    pub colleague: bool,
}

pub open spec fn carries_spec(from: Marks, to: Marks) -> bool {
    (from.outside ==> to.outside) && (from.colleague ==> to.colleague)
}

// mirror: crates/littleguy-core/src/subthread.rs joined
pub fn joined(from: Marks, to: Marks) -> (r: Marks)
    ensures
        // The thread has each mark of the message and each mark that it had.
        carries_spec(from, r),
        carries_spec(to, r),
        // It gets no other mark.
        r.outside ==> from.outside || to.outside,
        r.colleague ==> from.colleague || to.colleague,
{
    // mirror-begin joined
    Marks {
        outside: from.outside || to.outside,
        colleague: from.colleague || to.colleague,
    }
    // mirror-end joined
}

// mirror: crates/littleguy-core/src/subthread.rs attended
pub fn attended(by_main: bool, watched: bool) -> (r: bool)
    ensures
        // A turn that the main chat asked for never has more rights than
        // the run that asked.
        by_main ==> r == watched,
        !by_main ==> r,
{
    // mirror-begin attended
    !by_main || watched
    // mirror-end attended
}

// mirror: crates/littleguy-core/src/subthread.rs may_write
pub fn may_write(of_owner: bool, watched: bool, colleague: bool) -> (r: bool)
    ensures
        // Only a run that the owner watches, with no word of a colleague,
        // writes in a thread that the owner opened.
        of_owner ==> r == (watched && !colleague),
        !of_owner ==> r,
{
    // mirror-begin may_write
    !of_owner || (watched && !colleague)
    // mirror-end may_write
}

pub open spec fn keeps_profile_spec(due: bool) -> bool {
    !due
}

pub open spec fn reads_again_spec(known: bool, same: bool) -> bool {
    !(known && same)
}

// mirror: crates/littleguy-core/src/subthread.rs keeps_profile
pub fn keeps_profile(due: bool) -> (r: bool)
    ensures
        r == keeps_profile_spec(due),
{
    // mirror-begin keeps_profile
    !due
    // mirror-end keeps_profile
}

// mirror: crates/littleguy-core/src/subthread.rs reads_again
pub fn reads_again(known: bool, same: bool) -> (r: bool)
    ensures
        r == reads_again_spec(known, same),
{
    // mirror-begin reads_again
    !known || !same
    // mirror-end reads_again
}

pub open spec fn goes_on_spec(waits: bool, connected: bool, stopping: bool) -> bool {
    waits && connected && !stopping
}

// mirror: crates/littleguy-core/src/subthread.rs goes_on
pub fn goes_on(waits: bool, connected: bool, stopping: bool) -> (r: bool)
    ensures
        r == goes_on_spec(waits, connected, stopping),
        r ==> connected,
        stopping ==> !r,
{
    // mirror-begin goes_on
    waits && connected && !stopping
    // mirror-end goes_on
}

/// A connect moves only a thread that waits: it starts a turn that ran
/// before, and never one of a thread that rests or is archived.
pub proof fn a_connect_moves_only_a_thread_that_waits(
    phase: Phase,
    connected: bool,
    stopping: bool,
)
    ensures
        goes_on_spec(phase == Phase::Waiting, connected, stopping) ==> step_spec(
            phase,
            Event::Start,
        ) == Some(Phase::Working),
        phase == Phase::Archived ==> !goes_on_spec(phase == Phase::Waiting, connected, stopping),
{
}

/// The profile of a side thread: what its run read last, what the host
/// keeps, and the daemon that is open, if one is. A profile is a number
/// here, because only its equality counts.
pub struct Profiles {
    pub read: int,
    pub kept: Option<int>,
    pub open: Option<Open>,
}

/// An open daemon: its profile, and whether the run must read it.
pub struct Open {
    pub profile: int,
    pub due: bool,
}

/// What happens to the profile of a side thread.
pub enum ProfileEvent {
    /// A daemon with this profile opens. It takes what the host keeps.
    Opens(int),
    /// A reload gives the open daemon this profile.
    Reloads(int),
    /// The open daemon runs an op. It reads a due profile before it.
    Runs,
    /// The open daemon closes.
    Closes,
}

pub open spec fn profiles_after(now: Profiles, event: ProfileEvent) -> Profiles {
    match (event, now.open) {
        (ProfileEvent::Opens(profile), None) => Profiles {
            read: now.read,
            kept: None,
            open: Some(
                Open {
                    profile,
                    due: reads_again_spec(now.kept.is_some(), now.kept == Some(profile)),
                },
            ),
        },
        (ProfileEvent::Reloads(profile), Some(_)) => Profiles {
            open: Some(Open { profile, due: true }),
            ..now
        },
        (ProfileEvent::Runs, Some(open)) => Profiles {
            read: if open.due { open.profile } else { now.read },
            open: Some(Open { due: false, ..open }),
            ..now
        },
        (ProfileEvent::Closes, Some(open)) => Profiles {
            kept: if keeps_profile_spec(open.due) { Some(open.profile) } else { None },
            open: None,
            ..now
        },
        _ => now,
    }
}

/// The host keeps only what the run read, and nothing while a daemon is
/// open. A daemon with nothing due has the profile that the run read.
pub open spec fn profiles_agree(now: Profiles) -> bool {
    &&& now.open.is_some() ==> now.kept.is_none()
    &&& now.kept matches Some(kept) ==> kept == now.read
    &&& now.open matches Some(open) ==> !open.due ==> open.profile == now.read
}

/// Whatever happens to a side thread, its ops run on the profile of the
/// daemon that runs them.
pub proof fn an_op_runs_on_the_profile_of_its_daemon(now: Profiles, event: ProfileEvent)
    requires
        profiles_agree(now),
    ensures
        profiles_agree(profiles_after(now, event)),
        event == ProfileEvent::Runs && now.open.is_some() ==> profiles_after(now, event).read
            == now.open.unwrap().profile,
{
}

/// A mark never gets lost over a chain of messages.
pub proof fn marks_carry_on(one: Marks, two: Marks, three: Marks)
    requires
        carries_spec(one, two),
        carries_spec(two, three),
    ensures
        carries_spec(one, three),
{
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

/// Two conversations meet in one work tree only on the shared one of a
/// project Sprite. So a thread with a Sprite of its own never writes the
/// files of another conversation.
pub proof fn own_trees_never_meet(
    one: u64,
    other: u64,
    sprite: bool,
    one_own: bool,
    other_own: bool,
)
    requires
        one != other,
        one_own ==> one != 0,
        other_own ==> other != 0,
        tree_seat_spec(one, sprite, one_own) == tree_seat_spec(other, sprite, other_own),
    ensures
        sprite && !one_own && !other_own,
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
