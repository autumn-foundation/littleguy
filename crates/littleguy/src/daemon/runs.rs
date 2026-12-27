//! The runs of the assistant: a profile reload after a start or a reload,
//! and the purge of the runs that ended (ADR 0035).
//!
//! The engine reads the profile of an agent once, at the start of a run.
//! Replay keeps that read, also after a restart. So after a start and
//! after each reload of the config, the daemon sends
//! `Control::ReloadProfile`. The engine reads the profile of the harness
//! that runs now, and ends the run at a checkpoint. The next run uses the
//! new profile. The op does not change a pause, so a paused assistant
//! stays paused. The daemon of a side thread opens for each message, so it
//! sends that op only for a profile that its run did not read (ADR
//! `a-thread-keeps-the-profile-it-read`).
//!
//! Each op also ends its run, so a run holds the history of one op, not of
//! every op since the first.
//!
//! An ended run stays in the database for `[runs] keep_days`, so the run log
//! tools can read it. A purge once a day deletes the older ones.

use std::time::Duration;

use anyhow::Result;
use autumn_harvest_agent::{AgentOp, Control, sqlite};
use autumn_harvest_sqlite::{PurgePolicy, PurgeReport};
use jiff::Timestamp;

use super::Daemon;

/// The ops of one run of the assistant.
pub(super) const OPS_PER_RUN: u64 = 1;

/// The time between two purges.
const PURGE_EVERY: jiff::SignedDuration = jiff::SignedDuration::from_hours(24);

/// The most batches of one purge call. A tick that does not finish goes on
/// at the next tick, so one tick never holds the write lock for long.
const PURGE_BATCHES: u32 = 4;

/// The seconds of one day.
const DAY_SECS: u64 = 24 * 60 * 60;

/// One day in milliseconds.
#[cfg(any(feature = "self-debug", feature = "rhythm"))]
const DAY_MS: i64 = 86_400_000;

impl Daemon {
    /// Tells the engine to read the profile of the assistant again when a
    /// start or a reload asked for it. The next op then uses the profile of
    /// the config that runs now.
    ///
    /// A call that waits for a decision holds the op of the run, so the
    /// reload waits for the decision too.
    ///
    /// # Errors
    ///
    /// Returns an error when the runtime cannot send the op or drive the
    /// run.
    pub(super) async fn reload_profile(&mut self) -> Result<()> {
        if !self.reload_due || self.waiting.is_some() {
            return Ok(());
        }
        let id = self.routing.assistant().clone();
        // With no run, the first op starts one, and it reads the profile.
        if sqlite::current_run(&self.rt, &id)?.is_some() {
            self.reloads += 1;
            // Each reload has its own key. The engine drops a second op
            // with the same key.
            let key = format!(
                "reload-profile:{}:{}",
                (self.clock)().as_microsecond(),
                self.reloads
            );
            let op = AgentOp::Control(Control::ReloadProfile);
            sqlite::send(&mut self.rt, &id, &op, Some(&key))?;
            super::busy::drive(&mut self.rt, &self.kit.runtime, &id).await?;
        }
        self.reload_due = false;
        self.profile_read = None;
        Ok(())
    }

    /// Deletes the runs that ended more than `[runs] keep_days` before
    /// `now`, once a day. A purge that stops at its batch limit goes on at
    /// the next call.
    ///
    /// # Errors
    ///
    /// Returns an error when a read or a delete of the database fails.
    pub(super) fn purge(&mut self, now: Timestamp) -> Result<Option<PurgeReport>> {
        if self.purged_at.is_some_and(|at| now - at < PURGE_EVERY) {
            return Ok(None);
        }
        let keep = Duration::from_secs(u64::from(self.kit.config.runs.keep_days) * DAY_SECS);
        let policy = PurgePolicy::new().max_age(keep).batch_limit(PURGE_BATCHES);
        let report = self.rt.purge_with_as_of(now, &policy)?;
        if report.complete {
            self.purged_at = Some(now);
        }
        if report.removed > 0 {
            tracing::info!(removed = report.removed, by_workflow = ?report.by_workflow, "the purge deleted the runs that ended long ago");
        }
        Ok(Some(report))
    }
}

/// Whether rows of the window from `since_ms` may be gone at `now_ms`.
/// The purge deletes the runs that ended more than `keep_days` before
/// now, so a window that starts inside the kept days lost nothing. An
/// older window lost rows when no row from its start or before is left.
/// `older` tells whether one is. It can read the whole history, so only an
/// older window asks it. A clear of the transcript leaves no mark of a
/// purge, so no caller asks the transcript.
///
/// # Errors
///
/// Returns the error of `older`.
#[cfg(any(feature = "self-debug", feature = "rhythm"))]
pub(super) fn lost<E>(
    since_ms: i64,
    now_ms: i64,
    keep_days: u32,
    older: impl FnOnce() -> Result<bool, E>,
) -> Result<bool, E> {
    let horizon_ms = now_ms.saturating_sub(i64::from(keep_days).saturating_mul(DAY_MS));
    Ok(since_ms < horizon_ms && !older()?)
}

#[cfg(all(test, any(feature = "self-debug", feature = "rhythm")))]
mod tests {
    use super::*;

    #[test]
    fn a_window_past_the_kept_days_is_partial_unless_older_ops_remain() {
        let now = 100 * DAY_MS;
        let since = now - 60 * DAY_MS;
        // No op from the start of the window or before is left: a purge
        // took the rest.
        assert_eq!(lost(since, now, 30, || Ok::<_, &str>(false)), Ok(true));
        // An op older than the window is left, so nothing of it is gone.
        assert_eq!(lost(since, now, 30, || Ok::<_, &str>(true)), Ok(false));
        assert_eq!(lost(since, now, 30, || Err("no file")), Err("no file"));
    }

    #[test]
    fn a_window_inside_the_kept_days_lost_nothing_and_asks_nothing() {
        let now = 100 * DAY_MS;
        for days in [0, 28, 30] {
            let since = now - days * DAY_MS;
            assert_eq!(lost(since, now, 30, || Err("asked")), Ok(false), "{days}");
        }
        assert_eq!(
            lost(now - 30 * DAY_MS - 1, now, 30, || Err("asked")),
            Err("asked"),
            "the first moment past the kept days"
        );
    }
}
