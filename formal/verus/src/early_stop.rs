//! A turn of a side thread that stopped early (ADR
//! `a-side-thread-goes-on-after-an-early-stop`).
//!
//! Each function mirrors `littleguy-core/src/early_stop.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

#[derive(PartialEq, Eq, Structural, Clone, Copy)]
pub enum Ended {
    Answered,
    Silent,
    UsedUp,
    Interrupted,
    Blocked,
}

#[derive(PartialEq, Eq, Structural, Clone, Copy)]
pub enum Next {
    Nothing,
    GoOn,
    Write,
}

// mirror: crates/littleguy-core/src/early_stop.rs next
pub fn next(ended: Ended) -> (r: Next)
    ensures
        // A turn that a person stopped never offers to go on.
        ended == Ended::Interrupted ==> r == Next::Nothing,
        // Each turn with no whole answer says so, unless a person stopped it.
        r == Next::Nothing <==> (ended == Ended::Answered || ended == Ended::Interrupted),
        // Work that the next turn cannot finish waits for other words.
        ended == Ended::Blocked <==> r == Next::Write,
{
    // mirror-begin next
    match ended {
        Ended::Answered | Ended::Interrupted => Next::Nothing,
        Ended::Silent | Ended::UsedUp => Next::GoOn,
        Ended::Blocked => Next::Write,
    }
    // mirror-end next
}

// mirror: crates/littleguy-core/src/early_stop.rs may_go_on
pub fn may_go_on(stopped: bool, goes_on: bool, idle: bool, queued: u32) -> (r: bool)
    ensures
        r == may_go_on_spec(stopped, goes_on, idle, queued as int),
{
    // mirror-begin may_go_on
    stopped && goes_on && idle && queued == 0
    // mirror-end may_go_on
}

pub open spec fn may_go_on_spec(stopped: bool, goes_on: bool, idle: bool, queued: int) -> bool {
    stopped && goes_on && idle && queued == 0
}

/// A press puts one message in the queue. Until its turn ends, the message
/// waits or the thread is not idle. So a second press starts nothing.
proof fn lemma_one_press_is_one_turn(stopped: bool, goes_on: bool, queued: int)
    requires
        may_go_on_spec(stopped, goes_on, true, queued),
    ensures
        !may_go_on_spec(stopped, goes_on, true, queued + 1),
        !may_go_on_spec(stopped, goes_on, false, queued),
{
}

} // verus!
