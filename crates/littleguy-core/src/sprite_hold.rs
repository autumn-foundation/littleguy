//! The Sprite hold kernel (M5.5, ADR 0051): when `lg serve` holds a Sprite
//! task while it works.
//!
//! A Sprite pauses about thirty seconds after it goes idle, and the pause
//! drops each connection. A run that waits on a model, or on a batch, makes
//! no inbound request, so the Sprite would pause in the middle of it. The
//! daemon counts its busy guards: one for each job and tick until its runs
//! block, and one while a lapsed lease renews. The keeper holds the task
//! `lg-runs` while the count is above zero, and deletes it at zero.
//!
//! A lapsed lease holds the Sprite for [`LAPSE_HOLD_MS`] at most. A zerg
//! that does not answer then lets the Sprite pause, so an outage of zerg
//! does not bill a Sprite that does nothing.
//!
//! `formal/verus/src/sprite_hold.rs` proves that the keeper holds the task
//! exactly while the count is above zero, puts it only when it does not
//! hold it, and deletes it only when it holds it. It also proves that the
//! lapse hold ends at its cap. Each body between the mirror markers matches
//! the proof. `cargo xtask mirror` fails when they drift.

/// The longest time that one lapse holds the Sprite, in milliseconds.
pub const LAPSE_HOLD_MS: u64 = 120_000;

/// What the keeper does with the task, given the count and whether it
/// holds the task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HoldStep {
    /// Some work runs, and the keeper holds no task. It puts the task.
    Put,
    /// Some work runs, and the keeper holds the task. It refreshes the
    /// task when the refresh is due.
    Keep,
    /// No work runs, and the keeper holds the task. It deletes the task.
    Delete,
    /// No work runs, and the keeper holds no task. It does nothing.
    Idle,
}

/// The step of the keeper: see the module comment.
///
/// - `busy`: the busy guards that are alive now.
/// - `held`: whether the keeper holds the task.
#[must_use]
pub const fn hold_step(busy: u64, held: bool) -> HoldStep {
    // mirror-begin hold_step
    if busy > 0 {
        if held { HoldStep::Keep } else { HoldStep::Put }
    } else if held {
        HoldStep::Delete
    } else {
        HoldStep::Idle
    }
    // mirror-end hold_step
}

/// Whether a lapse that began `lapsed_ms` ago still holds the Sprite.
#[must_use]
pub const fn lapse_holds(lapsed_ms: u64) -> bool {
    // mirror-begin lapse_holds
    lapsed_ms < 120_000
    // mirror-end lapse_holds
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn the_first_busy_guard_puts_the_task() {
        assert_eq!(hold_step(1, false), HoldStep::Put);
    }

    #[test]
    fn more_work_keeps_the_task() {
        assert_eq!(hold_step(3, true), HoldStep::Keep);
    }

    #[test]
    fn the_last_guard_deletes_the_task() {
        assert_eq!(hold_step(0, true), HoldStep::Delete);
    }

    #[test]
    fn an_idle_keeper_does_nothing() {
        assert_eq!(hold_step(0, false), HoldStep::Idle);
    }

    #[test]
    fn a_lapse_holds_until_its_cap() {
        assert!(lapse_holds(0));
        assert!(lapse_holds(LAPSE_HOLD_MS - 1));
        assert!(!lapse_holds(LAPSE_HOLD_MS));
        assert!(!lapse_holds(u64::MAX));
    }

    proptest! {
        #[test]
        fn the_task_is_held_exactly_while_work_runs(busy in any::<u64>(), held in any::<bool>()) {
            let step = hold_step(busy, held);
            let holds = matches!(step, HoldStep::Put | HoldStep::Keep);
            prop_assert_eq!(holds, busy > 0);
            if step == HoldStep::Put {
                prop_assert!(!held);
            }
            if step == HoldStep::Delete {
                prop_assert!(held && busy == 0);
            }
        }

        #[test]
        fn the_lapse_hold_never_passes_its_cap(ms in any::<u64>()) {
            prop_assert_eq!(lapse_holds(ms), ms < LAPSE_HOLD_MS);
        }
    }
}
