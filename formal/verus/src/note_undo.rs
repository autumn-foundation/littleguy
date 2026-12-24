//! The undo kernel of a note (ADR `a-note-takes-back-its-own-write`): what
//! one undo of a write of `note` does, from the versions that it reads.
//!
//! Each function mirrors `littleguy-core/src/note_undo.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

/// What one undo of a note write does.
#[derive(PartialEq, Eq, Clone, Copy)]
pub enum Step {
    AlreadyRestored,
    Restore,
    Bump,
    Conflict,
}

// mirror: crates/littleguy-core/src/note_undo.rs step
pub fn step(before: i64, post: i64, current: i64, undone: Option<i64>) -> (r: Step)
    ensures
        // A second undo of the same write, with no write since the first,
        // changes nothing.
        (r == Step::AlreadyRestored) <==> (undone == Some(current)),
        // Otherwise the undo restores exactly while the note is at the
        // version that the write left.
        (r == Step::Restore) <==> (undone != Some(current) && current == post),
        // It bumps exactly while the note is still at the version before
        // the write, and not at the version after it.
        (r == Step::Bump) <==> (undone != Some(current) && current != post && current == before),
        // Each other version is another writer: the undo writes nothing.
        (r == Step::Conflict) <==> (undone != Some(current) && current != post
            && current != before),
{
    // mirror-begin step
    let again = match undone {
        Some(version) => version == current,
        None => false,
    };
    if again {
        Step::AlreadyRestored
    } else if current == post {
        Step::Restore
    } else if current == before {
        Step::Bump
    } else {
        Step::Conflict
    }
    // mirror-end step
}

// mirror: crates/littleguy-core/src/note_undo.rs guard
pub fn guard(step: Step, before: i64, post: i64) -> (r: Option<i64>)
    ensures
        // Only a restore and a bump write, and each one names its guard.
        r.is_some() <==> (step == Step::Restore || step == Step::Bump),
        step == Step::Restore ==> r == Some(post),
        step == Step::Bump ==> r == Some(before),
{
    // mirror-begin guard
    match step {
        Step::Restore => Some(post),
        Step::Bump => Some(before),
        Step::AlreadyRestored | Step::Conflict => None,
    }
    // mirror-end guard
}

/// A step that writes is guarded by the version that the undo read. So a
/// guarded write that lands found the note where the step expects it, and
/// one that finds another version writes nothing.
pub proof fn lemma_a_write_is_guarded_by_the_version_now(
    before: i64,
    post: i64,
    current: i64,
    undone: Option<i64>,
    s: Step,
    g: Option<i64>,
)
    requires
        (s == Step::AlreadyRestored) <==> (undone == Some(current)),
        (s == Step::Restore) <==> (undone != Some(current) && current == post),
        (s == Step::Bump) <==> (undone != Some(current) && current != post && current == before),
        (s == Step::Restore || s == Step::Bump) ==> g == Some(if s == Step::Restore { post } else { before }),
    ensures
        (s == Step::Restore || s == Step::Bump) ==> g == Some(current),
{
}

} // verus!
