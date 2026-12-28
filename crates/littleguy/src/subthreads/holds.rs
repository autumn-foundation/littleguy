//! What the conversations of an assistant share of a project (ADR
//! `a-littleguy-has-side-threads`).
//!
//! The main chat and its side threads have a checkout each, on one git
//! folder. Two things stay shared. The refs of the git folder take one
//! writer at a time, so a git call waits for the one before it. A removal
//! of a checkout waits for a write in it in the same way. The work
//! tree of a project Sprite is one for all: the first turn that writes it
//! holds it until that turn ends, and another turn reads who holds it. A
//! background job there keeps it until the job ends too.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use littleguy_core::subthread::takes;
use tokio::sync::OwnedMutexGuard;

/// A lock that one call holds at a time.
type Turn = Arc<tokio::sync::Mutex<()>>;

/// The conversation that holds a project, and what for.
#[derive(Debug)]
struct Holder {
    seat: u64,
    /// Whether its turn holds the project.
    turn: bool,
    /// Its jobs that run in the project.
    jobs: usize,
}

/// Who holds each project.
#[derive(Debug, Default)]
pub struct Holds {
    by: Mutex<BTreeMap<String, Holder>>,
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
        let holder = by.get(project).map(|holder| holder.seat);
        let taken = takes(holder, seat);
        if taken {
            by.entry(project.to_owned())
                .or_insert(Holder {
                    seat,
                    turn: true,
                    jobs: 0,
                })
                .turn = true;
        }
        drop(by);
        if taken {
            Ok(())
        } else {
            Err(holder.unwrap_or(seat))
        }
    }

    /// Keeps `project` for a job of `seat`, until the answer drops. The turn
    /// that starts the job holds the project first, so no other seat can
    /// hold it here.
    #[cfg(all(feature = "project-sprite", feature = "jobs"))]
    pub fn job(self: &Arc<Self>, project: &str, seat: u64) -> JobHold {
        self.by
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(project.to_owned())
            .or_insert(Holder {
                seat,
                turn: false,
                jobs: 0,
            })
            .jobs += 1;
        JobHold {
            holds: Arc::clone(self),
            project: project.to_owned(),
        }
    }

    /// Lets go of each project that `seat` holds, at the end of its turn. A
    /// project with a running job stays.
    pub fn release(&self, seat: u64) {
        self.by
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|_, holder| {
                if holder.seat == seat {
                    holder.turn = false;
                }
                holder.turn || holder.jobs > 0
            });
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

/// The hold of one job on its project.
#[cfg(all(feature = "project-sprite", feature = "jobs"))]
#[derive(Debug)]
pub struct JobHold {
    holds: Arc<Holds>,
    project: String,
}

#[cfg(all(feature = "project-sprite", feature = "jobs"))]
impl Drop for JobHold {
    fn drop(&mut self) {
        let mut by = self.holds.by.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(holder) = by.get_mut(&self.project) {
            holder.jobs = holder.jobs.saturating_sub(1);
            if holder.jobs == 0 && !holder.turn {
                by.remove(&self.project);
            }
        }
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

    #[cfg(all(feature = "project-sprite", feature = "jobs"))]
    #[test]
    fn a_job_keeps_the_work_tree_after_its_turn() {
        let holds = Arc::new(Holds::default());
        holds.take("docs", 3).unwrap();
        let first = holds.job("docs", 3);
        let second = holds.job("docs", 3);
        holds.release(3);
        assert_eq!(holds.take("docs", MAIN_SEAT), Err(3));
        drop(first);
        assert_eq!(holds.take("docs", MAIN_SEAT), Err(3));
        // Its own conversation goes on, and that turn outlives the job.
        holds.take("docs", 3).unwrap();
        drop(second);
        assert_eq!(holds.take("docs", MAIN_SEAT), Err(3));
        holds.release(3);
        holds.take("docs", MAIN_SEAT).unwrap();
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
