//! What the conversations of an assistant share of a project (ADR
//! `a-littleguy-has-side-threads`).
//!
//! The main chat and its side threads have a checkout each, on one git
//! folder. Two things stay shared. The refs of the git folder take one
//! writer at a time, so a git call waits for the one before it. A removal
//! of a checkout waits for a write in it in the same way. The work
//! tree of a project Sprite is one for all: the first turn that writes it
//! holds it until that turn ends, and another turn reads who holds it.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use littleguy_core::subthread::takes;
use tokio::sync::OwnedMutexGuard;

/// A lock that one call holds at a time.
type Turn = Arc<tokio::sync::Mutex<()>>;

/// Who holds each project.
#[derive(Debug, Default)]
pub struct Holds {
    by: Mutex<BTreeMap<String, u64>>,
    /// The turns of the short writes: the refs of a project, or its
    /// checkout at a seat.
    turns: Mutex<BTreeMap<(String, Option<u64>), Turn>>,
}

impl Holds {
    /// Gives the work tree of `project` to `seat`, unless another seat
    /// holds it.
    ///
    /// # Errors
    ///
    /// Returns the seat that holds it.
    pub fn take(&self, project: &str, seat: u64) -> Result<(), u64> {
        let mut by = self.by.lock().unwrap_or_else(PoisonError::into_inner);
        let holder = by.get(project).copied();
        let taken = takes(holder, seat);
        if taken {
            by.insert(project.to_owned(), seat);
        }
        drop(by);
        if taken {
            Ok(())
        } else {
            Err(holder.unwrap_or(seat))
        }
    }

    /// Lets go of each project that `seat` holds, at the end of its turn.
    pub fn release(&self, seat: u64) {
        self.by
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|_, holder| *holder != seat);
    }

    /// Waits until no other git call moves the refs of `project`, and
    /// keeps them until the answer drops.
    pub async fn refs(&self, project: &str) -> OwnedMutexGuard<()> {
        self.turn(project, None).await
    }

    /// Waits until no call writes or removes the checkout of `project` at
    /// `seat`, and keeps it until the answer drops. A call that needs the
    /// refs too takes them first.
    pub async fn checkout(&self, project: &str, seat: u64) -> OwnedMutexGuard<()> {
        self.turn(project, Some(seat)).await
    }

    /// Waits for the refs of `project`, or for its checkout at a seat.
    async fn turn(&self, project: &str, seat: Option<u64>) -> OwnedMutexGuard<()> {
        let turn = {
            let mut turns = self.turns.lock().unwrap_or_else(PoisonError::into_inner);
            Arc::clone(turns.entry((project.to_owned(), seat)).or_default())
        };
        turn.lock_owned().await
    }
}

#[cfg(test)]
mod tests {
    use littleguy_core::subthread::MAIN_SEAT;

    use super::*;

    #[test]
    fn one_turn_at_a_time_writes_a_shared_work_tree() {
        let holds = Holds::default();
        holds.take("docs", 3).unwrap();
        holds.take("docs", 3).unwrap();
        assert_eq!(holds.take("docs", MAIN_SEAT), Err(3));
        // Another project is free.
        holds.take("site", MAIN_SEAT).unwrap();
        holds.release(3);
        holds.take("docs", MAIN_SEAT).unwrap();
        assert_eq!(holds.take("docs", 3), Err(MAIN_SEAT));
    }

    #[tokio::test]
    async fn the_refs_of_a_project_take_one_writer() {
        let holds = Holds::default();
        let first = holds.refs("docs").await;
        let other = holds.refs("site").await;
        let wait = std::time::Duration::from_millis(20);
        let busy = tokio::time::timeout(wait, holds.refs("docs"))
            .await
            .is_err();
        assert!(busy, "the refs are busy");
        drop((first, other));
        drop(holds.refs("docs").await);
    }
}
