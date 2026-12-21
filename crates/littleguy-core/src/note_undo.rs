//! The undo kernel of a note (ADR `a-note-takes-back-its-own-write`).
//!
//! Each write of a note raises its write counter, its version. A delete
//! raises it too, and the counter outlives the note. So a version never
//! comes back, and a guard on an old version never holds again.
//!
//! The undo of one write of `note` reads four versions: `before`, the
//! version that the capture read; `post`, the version that the write left;
//! `current`, the version now; and `undone`, the version that an earlier
//! undo of the same write left, if any. [`step`] picks what the undo does.
//! It follows the `VersionCas` row of the engine (`plan_fence`), with one
//! more branch first: a second undo of the same write changes nothing.

/// What one undo of a note write does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// An earlier undo of this write already put the note back, and no
    /// write came after it. The undo writes nothing.
    AlreadyRestored,
    /// The note is still at the version that the write left. The undo puts
    /// the prior text back, guarded by that version.
    Restore,
    /// The note is still at the version before the write, so the write did
    /// not land. The undo raises the version, guarded by that version, so a
    /// late write fails for good.
    Bump,
    /// Another writer changed the note. The undo writes nothing.
    Conflict,
}

/// The step of the undo of one write, from the versions that it reads.
#[must_use]
pub const fn step(before: i64, post: i64, current: i64, undone: Option<i64>) -> Step {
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

/// The version that a guarded write of `step` needs: `post` for a
/// restore, `before` for a bump, and none for a step that writes nothing.
#[must_use]
pub const fn guard(step: Step, before: i64, post: i64) -> Option<i64> {
    // mirror-begin guard
    match step {
        Step::Restore => Some(post),
        Step::Bump => Some(before),
        Step::AlreadyRestored | Step::Conflict => None,
    }
    // mirror-end guard
}

#[cfg(test)]
mod tests {
    use autumn_harvest_agent::reversibility::kernel::FenceStep;
    use autumn_harvest_agent::reversibility::{
        Fence, Inverse, Precondition, TargetRef, UndoToken, plan_fence,
    };

    use super::*;

    #[test]
    fn an_undo_restores_bumps_or_conflicts_by_the_version_now() {
        assert_eq!(step(3, 4, 4, None), Step::Restore);
        assert_eq!(step(3, 4, 3, None), Step::Bump);
        assert_eq!(step(3, 4, 7, None), Step::Conflict);
        assert_eq!(step(3, 4, 5, Some(5)), Step::AlreadyRestored);
        // A write after the first undo moves the note on again.
        assert_eq!(step(3, 4, 6, Some(5)), Step::Conflict);
    }

    #[test]
    fn a_write_step_is_guarded_by_the_version_now() {
        for current in 0..6 {
            let picked = step(2, 3, current, None);
            match guard(picked, 2, 3) {
                Some(version) => assert_eq!(version, current),
                None => assert_eq!(picked, Step::Conflict),
            }
        }
        assert_eq!(guard(Step::AlreadyRestored, 2, 3), None);
    }

    /// With no earlier undo, the kernel takes the branch and the guard of
    /// the engine plan of a `VersionCas` token, for each small version.
    #[test]
    fn the_kernel_agrees_with_the_engine_fence_plan() {
        for before in 0..5_i64 {
            for post in (before + 1)..6 {
                let target = TargetRef::new("note:x").unwrap();
                let token = UndoToken::new("k", target, Inverse::Restore)
                    .with_post_version(post.to_string())
                    .with_fence(Fence::VersionCas);
                for current in 0..7_i64 {
                    let ours = step(before, post, current, None);
                    let plan = plan_fence(
                        &token,
                        Some(&before.to_string()),
                        Some(&current.to_string()),
                    )
                    .unwrap();
                    let theirs = match plan.step() {
                        FenceStep::Undo => Step::Restore,
                        FenceStep::Bump => Step::Bump,
                        FenceStep::Conflict => Step::Conflict,
                    };
                    assert_eq!(ours, theirs, "{before} {post} {current}");
                    let want = plan.guard().map(|guard| match guard {
                        Precondition::IfMatch { version } => version.parse::<i64>().unwrap(),
                        other => panic!("{other:?}"),
                    });
                    assert_eq!(guard(ours, before, post), want);
                }
            }
        }
    }
}
