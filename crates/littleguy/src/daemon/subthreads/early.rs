//! A thread whose last turn stopped early goes on (ADR
//! `a-side-thread-goes-on-after-an-early-stop`).
//!
//! The thread keeps the steps of that turn. So the owner does not send the
//! message again: a short message of `lg` waits for a turn, and the host runs
//! it as any other one.

use std::sync::Arc;

use anyhow::Result;
use littleguy_core::SubthreadId;
use littleguy_core::subthread::Phase;
use littleguy_stores::SqliteStores;
use littleguy_stores::subthreads::{Moved, Subthread};

use super::{Threads, entry_of, now_ms, refused, unknown, why_not};
use crate::protocol::Response;

/// What a thread reads when its work goes on.
const GO_ON: &str = "Go on from where you stopped.";

/// Why `thread` does not go on.
fn no_press(thread: &Subthread) -> Response {
    let entry = entry_of(thread);
    let name = entry.name();
    match &entry.early_stop {
        _ if thread.phase != Phase::Idle => why_not(thread),
        _ if thread.queued > 0 => refused(format!("{name} has a message that waits. It runs next")),
        Some(stop) => refused(format!(
            "{name} would stop the same way again: {}. Write to it what to do in another way",
            stop.reason
        )),
        None => refused(format!("the last turn of {name} did not stop early")),
    }
}

impl Threads {
    /// Lets the thread `thread` go on, or each thread that can with `None`.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub(super) fn carry_on(self: &Arc<Self>, thread: Option<SubthreadId>) -> Result<Response> {
        let Some(stores) = self.seed()?.stores(false)? else {
            return Ok(refused("no side thread stopped early"));
        };
        let Some(id) = thread else {
            return self.carry_on_each(&stores);
        };
        Ok(match stores.go_on(id, GO_ON, now_ms())? {
            Moved::Done(thread) => {
                self.poke(id);
                Response::SubthreadsGoOn {
                    threads: vec![self.entry(&thread)],
                }
            }
            Moved::Refused(thread) => no_press(&thread),
            Moved::Unknown => unknown(id),
        })
    }

    /// Lets each thread go on that can. The store refuses the others.
    fn carry_on_each(self: &Arc<Self>, stores: &SqliteStores) -> Result<Response> {
        let mut threads = Vec::new();
        for thread in stores.subthreads()? {
            if thread.early_stop.is_some()
                && let Moved::Done(thread) = stores.go_on(thread.id, GO_ON, now_ms())?
            {
                self.poke(thread.id);
                threads.push(self.entry(&thread));
            }
        }
        Ok(Response::SubthreadsGoOn { threads })
    }
}
