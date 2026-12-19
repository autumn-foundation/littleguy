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

/// What an op needs to settle its own task skills: the newest row before
/// it, the key of its gate row, and its run when it is known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct TaskOp {
    /// The newest task skill before the op.
    mark: i64,
    /// The key of the task skill that the gate asks for.
    gate: String,
    /// The run of the op, which each call key of the op starts with.
    run: Option<String>,
}

/// The key of the task skill that the gate asks for, for `inbound`.
pub(super) fn gate_key(inbound: &super::Inbound) -> String {
    format!("gate:{}", inbound.message_id.as_str())
}

impl Daemon {
    /// Notes the task skills before the op of `inbound`, after the ticks
    /// that ran first. `run` is the run that the op expects. With no
    /// writer, it notes nothing.
    pub(super) fn mark_task_op(&mut self, inbound: &super::Inbound, run: Option<String>) {
        self.kit.task_op = None;
        if self.kit.task_writer.is_none() {
            return;
        }
        let Some(stores) = self.kit.stores.as_ref() else {
            return;
        };
        match stores.last_task_skill() {
            Ok(mark) => {
                self.kit.task_op = Some(TaskOp {
                    mark,
                    gate: gate_key(inbound),
                    run,
                });
            }
            Err(error) => tracing::warn!(%error, "the task skills cannot be read"),
        }
    }

    /// Gives each task skill of the op that [`Self::mark_task_op`] noted
    /// the outcome of `response`. A tick before or after the op keeps its
    /// rows as they are. A failed write goes to the log only.
    pub(super) fn settle_task_skills(&mut self, response: &anyhow::Result<Response>) {
        let Some(op) = self.kit.task_op.take() else {
            return;
        };
        let (Some(outcome), Some(stores)) = (outcome(response), self.kit.stores.as_ref()) else {
            return;
        };
        let keys = littleguy_stores::task_skills::OpKeys {
            gate: &op.gate,
            run: op.run.as_deref(),
        };
        if let Err(error) = stores.settle_task_skills(op.mark, &keys, outcome) {
            tracing::warn!(%error, "the task skills cannot record their outcome");
        }
    }

    /// Writes the task skill of `inbound` when the gate said that it is a
    /// task with steps and named no kept skill, and keeps its block for the
    /// next send.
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
        self.write_block(inbound, littleguy_stores::task_skills::FROM_GATE)
            .await;
    }

    /// Writes the task skill of `inbound` when each op gets one, as in an
    /// eval trial of the metaskill, and the gate wrote none.
    pub(super) async fn write_always_block(&mut self, inbound: &super::Inbound) {
        if self.kit.task_always && self.kit.task_block.is_none() {
            self.write_block(inbound, littleguy_stores::task_skills::FROM_TRIAL)
                .await;
        }
    }

    /// Writes the task skill of `inbound`, asked by `source`, and keeps its
    /// block for the next send. A failed write sends the message with no
    /// block. With no writer, it writes nothing.
    async fn write_block(&mut self, inbound: &super::Inbound, source: &str) {
        let Some(writer) = self.kit.task_writer.clone() else {
            return;
        };
        let key = gate_key(inbound);
        let task = crate::clock::unstamped(&inbound.text);
        let at_ms = (self.clock)().as_millisecond();
        match writer.write(&key, source, task, at_ms).await {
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
