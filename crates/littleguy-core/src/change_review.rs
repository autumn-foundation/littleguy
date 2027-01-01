//! The change-review kernel (ADR `fresh-eyes-before-a-pr`): when a branch
//! may open as a PR, and when it may have one more review.
//!
//! - A branch with no review never opens. The agent asks for one first.
//! - A review of an older head does not count for a newer one, while a
//!   round is left. The fix of a finding can hold a new bug.
//! - After [`MAX_ROUNDS`] rounds the branch opens as it is, and the PR says
//!   which commit the last review read. So the rounds always end.
//!
//! `formal/verus/src/change_review.rs` proves the rules, and that each
//! refusal leaves a review to ask for. Each body between the mirror markers
//! matches the proof.

/// The most rounds of review of one branch before its PR opens. A bug that
/// is left after them is an issue of its own.
pub const MAX_ROUNDS: u32 = 3;

/// What `open_pr` does on a branch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Open it: a review read this head.
    Open,
    /// Open it, and say that the last review read an older commit.
    OpenStale,
    /// Refuse: no review read the branch.
    ReviewFirst,
    /// Refuse: the branch moved after its last review.
    ReviewAgain,
}

/// What `open_pr` does on a branch that had `rounds` reviews.
/// `head_reviewed` says that one of them read the head.
#[must_use]
pub const fn pr_step(rounds: u32, head_reviewed: bool) -> Step {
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

/// Whether a branch that had `rounds` reviews may have one more.
#[must_use]
pub const fn may_review(rounds: u32) -> bool {
    // mirror-begin may_review
    rounds < MAX_ROUNDS
    // mirror-end may_review
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_branch_with_no_review_never_opens() {
        assert_eq!(pr_step(0, false), Step::ReviewFirst);
        assert_eq!(pr_step(0, true), Step::ReviewFirst);
    }

    #[test]
    fn a_reviewed_head_opens_and_a_moved_one_goes_back() {
        assert_eq!(pr_step(1, true), Step::Open);
        assert_eq!(pr_step(1, false), Step::ReviewAgain);
        assert_eq!(pr_step(MAX_ROUNDS - 1, false), Step::ReviewAgain);
        assert_eq!(pr_step(MAX_ROUNDS, false), Step::OpenStale);
        assert_eq!(pr_step(u32::MAX, false), Step::OpenStale);
        assert_eq!(pr_step(u32::MAX, true), Step::Open);
    }

    #[test]
    fn each_refusal_leaves_a_review_to_ask_for() {
        for rounds in 0..10 {
            for reviewed in [false, true] {
                let refused = matches!(
                    pr_step(rounds, reviewed),
                    Step::ReviewFirst | Step::ReviewAgain
                );
                assert!(!refused || may_review(rounds), "{rounds} {reviewed}");
            }
        }
        assert!(!may_review(MAX_ROUNDS));
    }
}
