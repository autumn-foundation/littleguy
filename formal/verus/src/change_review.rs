//! The change-review kernel (ADR `fresh-eyes-before-a-pr`): when a branch
//! may open as a PR, and when it may have one more review.
//!
//! Each function mirrors `littleguy-core/src/change_review.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

/// The most rounds of review of one branch before its PR opens.
pub const MAX_ROUNDS: u32 = 3;

/// What `open_pr` does on a branch.
pub enum Step {
    Open,
    OpenStale,
    ReviewFirst,
    ReviewAgain,
}

/// Whether the step refuses the PR.
pub open spec fn refuses(step: Step) -> bool {
    step is ReviewFirst || step is ReviewAgain
}

// mirror: crates/littleguy-core/src/change_review.rs pr_step
pub fn pr_step(rounds: u32, head_reviewed: bool) -> (r: Step)
    ensures
        // A branch with no review never opens.
        rounds == 0 ==> refuses(r),
        // A plain open means that a review read this head.
        r is Open <==> rounds > 0 && head_reviewed,
        // A stale open comes only after the last round, and it says so.
        r is OpenStale <==> rounds >= MAX_ROUNDS && !head_reviewed,
        // No dead end: each refusal leaves a review to ask for.
        refuses(r) ==> rounds < MAX_ROUNDS,
{
    // mirror-begin pr_step
    if rounds == 0 {
        Step::ReviewFirst
    } else if head_reviewed {
        Step::Open
    } else if rounds < MAX_ROUNDS {
        Step::ReviewAgain
    } else {
        Step::OpenStale
    }
    // mirror-end pr_step
}

// mirror: crates/littleguy-core/src/change_review.rs may_review
pub fn may_review(rounds: u32) -> (r: bool)
    ensures
        r <==> rounds < MAX_ROUNDS,
{
    // mirror-begin may_review
    rounds < MAX_ROUNDS
    // mirror-end may_review
}

} // verus!
