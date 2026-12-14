//! Task skills in the message op (ADR `a-metaskill-writes-the-skill`).
//!
//! When the gate says that a message is a task with steps, and names no
//! kept skill for it, the daemon writes a task skill before the op. The
//! skill goes into the message as a block under the gate line. After the
//! op, each task skill that the op wrote gets the outcome of the op.

use super::Daemon;
use crate::protocol::Response;

/// The outcome of an op for its task skills, or `None` for an op that ran
/// nothing.
const fn outcome(response: &anyhow::Result<Response>) -> Option<&'static str> {
    match response {
        Ok(Response::Reply { .. }) => Some("answered"),
        Ok(Response::NoAnswer { .. }) => Some("no_answer"),
        Ok(Response::Waiting { .. }) => Some("waiting"),
        Ok(_) => None,
        Err(_) => Some("failed"),
    }
}

impl Daemon {
    /// The newest task skill before an op, or `None` with no writer.
    pub(super) fn task_skill_mark(&self) -> Option<i64> {
        self.kit.task_writer.as_ref()?;
        let stores = self.kit.stores.as_ref()?;
        stores
            .last_task_skill()
            .inspect_err(|error| tracing::warn!(%error, "the task skills cannot be read"))
            .ok()
    }

    /// Gives each task skill after `mark` the outcome of `response`. A
    /// failed write goes to the log only.
    pub(super) fn settle_task_skills(
        &self,
        mark: Option<i64>,
        response: &anyhow::Result<Response>,
    ) {
        let (Some(mark), Some(outcome), Some(stores)) =
            (mark, outcome(response), self.kit.stores.as_ref())
        else {
            return;
        };
        if let Err(error) = stores.settle_task_skills(mark, outcome) {
            tracing::warn!(%error, "the task skills cannot record their outcome");
        }
    }

    /// Writes the task skill of `inbound` when the gate said that it is a
    /// task with steps and named no kept skill, and keeps its block for the
    /// next send. A failed write sends the message with no block.
    #[cfg(feature = "gate")]
    pub(super) async fn write_task_block(
        &mut self,
        inbound: &super::Inbound,
        routed: &crate::gate::Routed,
    ) {
        self.kit.task_block = None;
        if !routed.procedure || routed.names_a_skill() {
            return;
        }
        let Some(writer) = self.kit.task_writer.clone() else {
            return;
        };
        let key = format!("gate:{}", inbound.message_id.as_str());
        let task = crate::clock::unstamped(&inbound.text);
        let at_ms = (self.clock)().as_millisecond();
        match writer
            .write(&key, littleguy_stores::task_skills::FROM_GATE, task, at_ms)
            .await
        {
            Ok(text) => {
                tracing::info!(
                    chars = text.chars().count(),
                    "a task skill for this message"
                );
                self.kit.task_block = littleguy_core::task_skill::block(&text);
            }
            Err(error) => {
                tracing::warn!(%error, "the task skill was not written, so the message goes without it");
            }
        }
    }
}
