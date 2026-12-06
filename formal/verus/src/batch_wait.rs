//! The batch wait kernel (ADR `unhurried-turns-go-by-batch`): what one
//! batched model call does next.
//!
//! Each function mirrors `littleguy-core/src/batch_wait.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

/// What the provider says of one batch.
#[derive(PartialEq, Eq)]
pub enum Status {
    Pending,
    Done,
    Failed,
}

/// What a batched call does next.
pub enum Next {
    Take,
    Live,
    Yield,
    Wait(u64),
}

// mirror: crates/littleguy-core/src/batch_wait.rs next
pub fn next(status: Status, hurried: bool, budget_ms: u64, slice_ms: u64, poll_ms: u64) -> (r: Next)
    ensures
        // A finished batch always gives its answer.
        status == Status::Done <==> r is Take,
        // A call never waits while a person waits.
        hurried ==> !(r is Wait),
        // A wait is positive, and passes neither the budget of the tick nor
        // the slice of the attempt nor the poll interval.
        r is Wait ==> 0 < r->Wait_0 && r->Wait_0 <= budget_ms && r->Wait_0 <= slice_ms
            && r->Wait_0 <= poll_ms,
        // A spent budget never waits and never yields: the call goes live.
        status == Status::Pending && budget_ms == 0 ==> r is Live,
        // A failed batch goes live.
        status == Status::Failed ==> r is Live,
        // Only a spent slice yields.
        r is Yield ==> slice_ms == 0 && !hurried && budget_ms > 0,
{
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

/// The wait of one step, or zero for a step that does not wait.
pub open spec fn waited(r: Next) -> u64 {
    match r {
        Next::Wait(ms) => ms,
        _ => 0,
    }
}

/// Each step of a tick spends its wait out of what the earlier steps
/// left. So the waits of a tick never pass its budget: the left budget
/// never goes below zero, and it falls by exactly each wait.
pub proof fn a_step_spends_only_what_is_left(budget_ms: u64, r: Next)
    requires
        r is Wait ==> r->Wait_0 <= budget_ms,
    ensures
        waited(r) <= budget_ms,
        (budget_ms - waited(r)) + waited(r) == budget_ms,
{
}

// mirror: crates/littleguy-core/src/batch_wait.rs wait_minutes
pub fn wait_minutes(set: Option<u32>, every_minutes: Option<u32>) -> (r: u32)
    ensures
        // The budget is one minute at least, and 25 minutes at most. Three
        // slices of nine minutes cover it.
        1 <= r && r <= 25,
        // A set budget in the bounds counts as it is.
        set.is_some() && 1 <= set.unwrap() && set.unwrap() <= 25 ==> r == set.unwrap(),
        // With no setting, a tick waits at most 20 minutes, and at most half
        // its heartbeat interval when that is a minute or more.
        set.is_none() ==> r <= 20,
        set.is_none() && every_minutes.is_some() && every_minutes.unwrap() >= 2
            ==> r <= every_minutes.unwrap() / 2,
{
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

} // verus!
