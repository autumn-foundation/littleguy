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

use std::path::Path;
use std::time::Duration;

use anyhow::Result;
use autumn_harvest::WorkflowEvent;
use autumn_harvest_agent::{AGENT_WORKFLOW_NAME, AgentId, AgentState, AgentStop, sqlite};
use autumn_harvest_sqlite::{ExecutionFilter, RunState, SqliteReader};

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

/// The longest that `lg run` waits for the memory to catch up before the
/// op. A local embedder needs far less. A slow remote one goes on beside
/// the op, so it never holds the task.
#[cfg(feature = "aletheia")]
const HEAD_START: Duration = Duration::from_secs(5);

/// The pass that catches the memory up. It stops when the daemon drops,
/// so a pass that waits on the embedder never holds the exit.
#[cfg(feature = "aletheia")]
#[derive(Debug)]
pub(super) struct CatchUp(tokio::task::JoinHandle<()>);

#[cfg(feature = "aletheia")]
impl Drop for CatchUp {
    fn drop(&mut self) {
        self.0.abort();
    }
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

/// The agent state that `event` carries: a state snapshot, or the input
/// of a checkpoint or of a start.
pub fn state_in(event: &WorkflowEvent) -> Option<AgentState> {
    let value = match event {
        WorkflowEvent::SideEffectRecorded {
            name: Some(name),
            value,
            ..
        } if name == autumn_harvest::entity::ENTITY_STATE_SIDE_EFFECT => value,
        WorkflowEvent::WorkflowContinuedAsNew { input, .. }
        | WorkflowEvent::WorkflowStarted { input, .. } => input,
        _ => return None,
    };
    let state = value.get("state").filter(|state| state.is_object())?;
    serde_json::from_value(state.clone()).ok()
}

/// The states of the life `incarnation` of `id`, oldest first, from the
/// runtime database `db`. They reach back to the state with `segments`
/// runs. It reads the newest page of executions: each op ends its
/// execution, and a drive runs few ticks.
fn states_since(
    db: &Path,
    id: &AgentId,
    incarnation: &str,
    segments: u64,
) -> Result<Vec<AgentState>> {
    let reader = SqliteReader::open(db)?;
    let filter = ExecutionFilter::new()
        .workflow_name(AGENT_WORKFLOW_NAME)
        .workflow_id(id.as_str());
    let page = reader.list_executions(&filter)?;
    let mut runs = Vec::new();
    for exec in page
        .executions
        .iter()
        .filter_map(autumn_harvest_sqlite::ExecutionSummary::execution_id)
    {
        let events = reader.load_history(exec)?;
        let states: Vec<_> = events
            .iter()
            .filter_map(state_in)
            .filter(|state| state.incarnation == incarnation)
            .collect();
        // An execution that starts before the op is the last one to read.
        let starts_before = states
            .first()
            .is_some_and(|state| state.segments <= segments);
        runs.push(states);
        if starts_before {
            break;
        }
    }
    Ok(runs.into_iter().rev().flatten().collect())
}

/// How the message op after `before` stopped, or `None` when it failed.
/// `states` holds the state after each op, oldest first. A wake can run
/// before the message or after it. A heartbeat adds to `ticks`, and a
/// follow-up adds to `chain`. A message adds to neither, and it sets
/// `chain` to zero.
fn stop_of_message(before: AgentState, states: Vec<AgentState>) -> Option<AgentStop> {
    let start = before.segments;
    let mut last = before;
    for state in states {
        let ran = state.segments > start && state.segments > last.segments;
        if ran && state.ticks == last.ticks && state.chain == 0 {
            return (state.failures <= last.failures)
                .then_some(state.last_stop)
                .flatten();
        }
        last = state;
    }
    None
}

impl Daemon {
    /// This daemon with each op finished before its answer, as `lg run`
    /// needs. `lg serve` leaves a retry of a model call to its ticker.
    #[must_use]
    pub const fn finishing_ops(mut self) -> Self {
        self.finish = Finish::Here;
        self
    }

    /// How the op of the last message stopped, or `None` when it failed,
    /// waits or never ran. The `last_stop` of the state is no such answer:
    /// a failed op leaves the stop of the op before it there.
    #[must_use]
    pub const fn op_stop(&self) -> Option<AgentStop> {
        self.op_stop
    }

    /// How the message op after `before` stopped, when a tick ran in the
    /// same drive, before the op or after it. `state` can then name the stop
    /// of the tick, so this reads the state after the op from the history.
    /// `None` when the op failed. `lg serve` reads no such stop, so its
    /// daemon skips the read.
    pub(super) fn stop_beside_ticks(
        &self,
        id: &AgentId,
        before: Option<&AgentState>,
        state: &AgentState,
    ) -> Option<AgentStop> {
        if self.finish == Finish::Ticker {
            return None;
        }
        let before = before.cloned().unwrap_or_default();
        let states = states_since(&self.kit.runtime, id, &state.incarnation, before.segments)
            .inspect_err(|error| {
                tracing::warn!(error = %format!("{error:#}"), "the stop of the op is not known");
            })
            .ok()?;
        stop_of_message(before, states)
    }

    /// Holds every run of this daemon read-only: the daemon of an eval
    /// trial of a skill (ADR `a-skill-proves-its-gain`).
    pub fn hold_every_run(&self) {
        self.kit.presence.held.hold_all();
        // The trial compares the skill with no skill, so each reflex of it
        // speaks.
        #[cfg(all(feature = "skills", feature = "reflexes"))]
        self.kit.skills_dir.reflexes().in_trial();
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

    /// Links the entities and fills the vectors that wait, once, as the
    /// start of `lg serve` does (ADR `one-task-from-the-command-line`). A
    /// memory that moved from `memory.db` has neither, so no search finds
    /// it before this pass (issue #507). It waits at most `HEAD_START` for
    /// the pass, which then goes on beside the op. A failed pass only logs,
    /// and the next run tries again.
    #[cfg(feature = "aletheia")]
    pub async fn catch_up_memory(&mut self) {
        self.catch_up_within(HEAD_START).await;
    }

    /// [`catch_up_memory`](Self::catch_up_memory), with a wait of at most
    /// `head_start`.
    #[cfg(feature = "aletheia")]
    pub(super) async fn catch_up_within(&mut self, head_start: Duration) {
        let Some(memory) = self.kit.aletheia.clone() else {
            return;
        };
        let mut pass = CatchUp(crate::sprite_task::spawn(async move {
            #[cfg(feature = "entity-graph")]
            crate::memory::link_entities(std::sync::Arc::clone(&memory)).await;
            crate::memory::fill_once(&memory).await;
        }));
        if tokio::time::timeout(head_start, &mut pass.0).await.is_err() {
            tracing::info!("the memory still catches up; the task starts beside it");
        }
        self.catch_up = Some(pass);
    }

    /// The refine state that `lg run --overlay` puts its overlay in.
    ///
    /// # Errors
    ///
    /// Returns an error when the config has no `[refine]`.
    #[cfg(feature = "prompt-optimizer")]
    pub fn trial_refine(&self) -> Result<std::sync::Arc<crate::refine::Refine>> {
        self.refine
            .clone()
            .ok_or_else(|| anyhow::anyhow!("--overlay needs a [refine] section in the config"))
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
        Ok(Some(self.drive_op(id).await?))
    }
}
