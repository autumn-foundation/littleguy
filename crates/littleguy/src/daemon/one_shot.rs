//! A daemon that finishes each op before it answers, for `lg run` (ADR
//! `one-task-from-the-command-line`).
//!
//! The engine retries a failed model call after a backoff. In the SQLite
//! runtime the backoff is a durable deadline, so the drive returns while
//! the op has not ended: the run waits on the backoff and on an interrupt
//! signal. `lg serve` answers then, and its ticker drives the op again once
//! the deadline is due. `lg run` has no ticker. So a one-shot daemon naps
//! until the next wake of the runtime, at most one second at a time, and
//! drives the op again, until the op ends or a call waits for an approval.

use std::time::Duration;

use anyhow::Result;
use autumn_harvest_agent::{AgentId, AgentState, sqlite};
use autumn_harvest_sqlite::RunState;

use super::Daemon;
use crate::approvals::Requester;

/// Who drives the rest of an op that has not ended when its first drive
/// returns, such as an op in the backoff of a model retry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Finish {
    /// The ticker of `lg serve`. The daemon answers at once.
    Ticker,
    /// The daemon itself, before it answers, as `lg run` needs.
    Here,
}

/// The longest nap between two drives of an op that waits. A wake far off,
/// such as the nightly memory pass, never holds a one-shot op that long.
pub(super) const NAP_CAP: Duration = Duration::from_secs(1);

/// The shortest nap. A wake that is due already but that a drive cannot
/// clear never makes the daemon spin.
pub(super) const NAP_FLOOR: Duration = Duration::from_millis(10);

/// How long to nap at `now_ms` before the next drive, with the next wake of
/// the runtime at `wake_ms`.
pub(super) fn nap(now_ms: i64, wake_ms: Option<i64>) -> Duration {
    let Some(wake_ms) = wake_ms else {
        return NAP_CAP;
    };
    let until = u64::try_from(wake_ms.saturating_sub(now_ms)).unwrap_or(0);
    Duration::from_millis(until).clamp(NAP_FLOOR, NAP_CAP)
}

/// Whether the op sent after `before` ended in `state`. The state is the
/// committed one, so it moves only when an op ends: the agent marks the
/// end of each op, counts a failure, opens a segment, or begins a new
/// life. While the op waits on a retry, the state is still `before`.
fn ended(before: Option<&AgentState>, state: Option<&AgentState>) -> bool {
    let Some(state) = state else {
        return true;
    };
    before.map_or_else(
        || state.last_active_ms.is_some() || state.segments > 0 || state.failures > 0,
        |before| {
            state.incarnation != before.incarnation
                || state.last_active_ms != before.last_active_ms
                || state.segments > before.segments
                || state.failures > before.failures
        },
    )
}

impl Daemon {
    /// This daemon with each op finished before its answer, as `lg run`
    /// needs. `lg serve` leaves a retry of a model call to its ticker.
    #[must_use]
    pub const fn finishing_ops(mut self) -> Self {
        self.finish = Finish::Here;
        self
    }

    /// Holds every run of this daemon read-only: the daemon of an eval
    /// trial of a skill (ADR `a-skill-proves-its-gain`).
    pub fn hold_every_run(&self) {
        self.kit.presence.held.hold_all();
    }

    /// Readies a one-shot daemon for its op, as the first tick and each
    /// job of `lg serve` do. `lg run` calls it once, after the open and
    /// before the op. It reads the marks from the transcript, so a drive
    /// before the op on a shared `--db` keeps the rules. It puts the skills
    /// of the folder in the overlay, which only a tick or a skill request
    /// does otherwise. It drives no run and fires no schedule.
    ///
    /// # Errors
    ///
    /// Returns an error when the runtime cannot read the state.
    pub async fn ready_one_shot(&mut self) -> Result<()> {
        self.know_marks().await?;
        #[cfg(feature = "skills")]
        self.sync_skills().await;
        Ok(())
    }

    /// Runs the overlay JSON `text` from the next op (`lg run --overlay`).
    ///
    /// # Errors
    ///
    /// Returns an error when the config has no `[refine]`, the text is not
    /// overlay JSON, or the store refuses it.
    #[cfg(feature = "prompt-optimizer")]
    pub async fn use_overlay(&self, text: &str) -> Result<u64> {
        let Some(refine) = self.refine.as_deref() else {
            anyhow::bail!("--overlay needs a [refine] section in the config");
        };
        let overlay = serde_json::from_str(text)
            .map_err(|error| anyhow::anyhow!("the --overlay file is not overlay JSON: {error}"))?;
        refine.use_overlay(overlay).await
    }

    /// Settles the op of the assistant `id` after its first drive, which
    /// returned `run`, for `requester`. Returns the request number of a
    /// call that waits for an approval. A daemon that finishes its ops
    /// drives on while the op has not ended. `before` is the state before
    /// the op.
    ///
    /// # Errors
    ///
    /// Returns an error when the store or the runtime fails.
    pub(super) async fn settle_op(
        &mut self,
        id: &AgentId,
        before: Option<&AgentState>,
        mut run: Option<RunState>,
        requester: &Requester,
    ) -> Result<Option<i64>> {
        loop {
            if let Some(approval) = self.settle(run.as_ref(), Some(requester)).await? {
                return Ok(Some(approval));
            }
            match self.drive_on(id, before).await? {
                Some(next) => run = next,
                None => return Ok(None),
            }
        }
    }

    /// The run of the assistant `id` after one more drive of its op, or
    /// `None` when the op needs no more drives: it ended, or this daemon
    /// does not finish ops. `before` is the state before the op. While the
    /// op has not ended, it waits on a timer, such as the backoff of a
    /// model retry: a call that waits for an approval was claimed before
    /// this. So the daemon naps until the next wake of the runtime, at most
    /// [`NAP_CAP`], and drives again.
    ///
    /// # Errors
    ///
    /// Returns an error when the runtime cannot read or drive the run.
    async fn drive_on(
        &mut self,
        id: &AgentId,
        before: Option<&AgentState>,
    ) -> Result<Option<Option<RunState>>> {
        if self.finish == Finish::Ticker {
            return Ok(None);
        }
        let state = sqlite::state(&self.rt, id).await?;
        if ended(before, state.as_ref()) {
            return Ok(None);
        }
        let now = (self.clock)().as_millisecond();
        let pause = nap(now, self.next_wake_ms());
        tracing::debug!(
            pause_ms = pause.as_millis(),
            "the op has not ended, so the daemon naps and drives it again"
        );
        tokio::time::sleep(pause).await;
        Ok(Some(sqlite::drive(&mut self.rt, id).await?))
    }
}
