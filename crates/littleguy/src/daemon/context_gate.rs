//! The context gate before each message op, and the load log after it
//! (ADR `a-gate-picks-the-context`).

use autumn_harvest_agent::AgentState;
use littleguy_core::MessageId;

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
            named = ?routed.named.iter().filter_map(|&at| routed.scored.get(at)).map(|(piece, p)| (piece.name.as_str(), *p)).collect::<Vec<_>>(),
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
        let catalog: Vec<String> = self
            .kit
            .gate_tools
            .iter()
            .map(|(name, _)| name.clone())
            .collect();
        let loaded = gate::loaded(gate::op_messages(&state.transcript, asked), &catalog);
        let rows = gate::loads(routed, &loaded, (self.clock)().as_millisecond(), message);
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
}
