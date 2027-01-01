//! The context gate before each message op, and the load log after each
//! message op and each tick (ADR `a-gate-picks-the-context`, ADR
//! `a-tick-asks-the-gate-too`).

use autumn_harvest_agent::{AgentState, ChatMessage};
use jiff::Timestamp;
use littleguy_core::MessageId;
use littleguy_stores::SqliteStores;

use super::reload::Kit;
use super::{Daemon, Inbound};
use crate::gate::{self, Routed};

impl Daemon {
    /// Asks the gate of `[gate]` which skills and catalog tools fit
    /// `inbound`, and keeps its line for the next send. With no gate, or no
    /// piece to ask about, it names nothing.
    pub(super) async fn route_gate(&mut self, inbound: &Inbound) -> Routed {
        let (Some(config), Some(gate)) = (self.kit.config.gate.as_ref(), self.kit.gate.clone())
        else {
            return Routed::none();
        };
        // Skills reach the run only through the refine overlay. Without it
        // the run has no `load_skill`, so the gate names no skill.
        let skills = self
            .refine
            .as_ref()
            .and_then(|_| self.skills_dir())
            .and_then(|dir| {
                crate::skills::load(&dir)
                    .inspect_err(|error| tracing::warn!(%error, "the gate cannot read the skills"))
                    .ok()
            })
            .map(|shelf| shelf.skills)
            .unwrap_or_default();
        let questions = gate::questions(config, &skills, &self.kit.gate_tools);
        let text = crate::clock::unstamped(&inbound.text);
        // A task skill needs a writer, which `[skills] mode = "metaskill"`
        // sets (ADR `a-metaskill-writes-the-skill`).
        #[cfg(feature = "skills")]
        let procedure = self.kit.task_writer.is_some();
        #[cfg(not(feature = "skills"))]
        let procedure = false;
        let routed = gate::route(gate.as_ref(), config, text, questions, procedure).await;
        tracing::info!(
            named = ?routed.names(),
            fingerprint = %routed.fingerprint,
            "the context gate"
        );
        self.kit.gate_line.clone_from(&routed.line);
        #[cfg(feature = "skills")]
        self.write_task_block(inbound, &routed).await;
        routed
    }

    /// Records which pieces the gate named and which ones the op of `asked`,
    /// the id and the words of a message, loaded, in `gate_log`. It logs a new routing fingerprint.
    /// A failed write goes to the log only.
    pub(super) fn record_loads(
        &mut self,
        routed: &Routed,
        state: Option<&AgentState>,
        (message, asked): (&MessageId, &str),
    ) {
        if routed.fingerprint != gate::NO_GATE
            && self.kit.gate_print.as_deref() != Some(routed.fingerprint.as_str())
        {
            tracing::info!(
                from = ?self.kit.gate_print,
                to = %routed.fingerprint,
                "the routing changed, so the load rate starts a new measure"
            );
            self.kit.gate_print = Some(routed.fingerprint.clone());
            // The store keeps the last fingerprint, so a restart queues no
            // runs. "off" never gets here, so turning the gate on or off
            // runs nothing again.
            if let Some(stores) = self.kit.stores.as_ref() {
                let now = (self.clock)().as_millisecond();
                if let Err(error) =
                    crate::skill_evals::note_routing(stores, &routed.fingerprint, now)
                {
                    tracing::warn!(error = %format!("{error:#}"), "the skill evals miss a routing change");
                }
            }
        }
        let (Some(stores), Some(state)) = (self.kit.stores.as_ref(), state) else {
            return;
        };
        let op = gate::op_messages(&state.transcript, asked);
        let now = (self.clock)().as_millisecond();
        write_loads(stores, &self.kit.gate_tools, routed, op, now, Some(message));
    }
}

/// Records which pieces the gate named for the tick that just ended, and
/// which ones the tick loaded (ADR `a-tick-asks-the-gate-too`). Only a tick
/// that read its plans since the last call counts, so no tick counts
/// twice.
///
/// It keeps the routing fingerprint of the messages as it is. A tick may
/// call fewer tools, so its fingerprint differs from theirs, and each turn
/// from one to the other would run the skill evals again.
pub(super) fn record_tick_loads(kit: &Kit, state: &AgentState, now: Timestamp) {
    let running = super::run_id(state, state.segments);
    let Some(routed) = kit.work_gate.take(&running) else {
        return;
    };
    let Some(stores) = kit.stores.as_ref() else {
        return;
    };
    let tick = gate::tick_messages(&state.transcript);
    let now = now.as_millisecond();
    write_loads(stores, &kit.gate_tools, &routed, tick, now, None);
}

/// Writes the rows of `op`: what `routed` named, and what the op loaded of
/// the skills and of `tools`, at `at_ms`. A failed write goes to the log only.
fn write_loads(
    stores: &SqliteStores,
    tools: &[(String, String)],
    routed: &Routed,
    op: &[ChatMessage],
    at_ms: i64,
    message: Option<&MessageId>,
) {
    let catalog: Vec<String> = tools.iter().map(|(name, _)| name.clone()).collect();
    let loaded = gate::loaded(op, &catalog);
    let rows = gate::loads(routed, &loaded, at_ms, message);
    for row in rows
        .iter()
        .filter(|row| row.kind == littleguy_core::gate::Kind::Skill.word())
    {
        crate::telemetry::metrics::skill_op(
            &row.name,
            crate::telemetry::Load {
                routed: row.routed,
                loaded: row.loaded,
            },
        );
    }
    if let Err(error) = stores.record_loads(&rows) {
        tracing::warn!(%error, "the load log cannot write");
    }
}
