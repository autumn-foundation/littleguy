//! The answers to camel reply routes (ADR 0052).
//!
//! A reply route sends each message to the job loop as an [`Ask`]. The
//! daemon runs it as it runs a chat message, through [`Daemon::handle`].
//! The message id is the idempotency key of the op. The daemon keeps the
//! reply in `memory.db` by that id, so a redelivery gets the same reply and
//! runs no op.
//!
//! No person is there when a route asks. So the run of the op may only
//! read, unless the route sets `actions = true`. The daemon holds the run
//! id before the op runs, and keeps it in the store, so a crash in the op
//! keeps the rule.

use anyhow::Result;
use autumn_harvest_agent::AgentState;
use littleguy_core::{Config, Inbound, MessageId};
use littleguy_stores::camel_replies::KeptReply;
use tokio::sync::mpsc;

use super::reload::Kit;
use super::{Daemon, Job, answer_in, run_id};
use crate::camel::{Ask, Asker};
use crate::protocol::Response;

/// The reply when the assistant failed in a way that the caller cannot
/// fix. The log holds the cause.
const FAILED: &str = "the assistant failed: see the daemon log";

/// An asker that sends each [`Ask`] to the job loop of `jobs`. It holds no
/// sender, so the loop can end.
pub(super) fn asker(jobs: mpsc::WeakSender<Job>) -> Asker {
    Asker::new(move |ask| {
        let jobs = jobs.clone();
        Box::pin(async move {
            match jobs.upgrade() {
                Some(tx) => tx.send(Job::Ask(ask)).await.is_ok(),
                None => false,
            }
        })
    })
}

/// Holds again the newest runs that the store holds, so a reply op that
/// ran at a crash stays read-only after the start.
///
/// # Errors
///
/// Returns an error when the store fails.
pub(super) fn hold_again(kit: &mut Kit, config: &Config) -> Result<()> {
    if !crate::camel::any_reply(&config.camel) {
        return Ok(());
    }
    let newest = kit
        .stores()?
        .held_camel_runs(u32::try_from(crate::guard::MAX_HELD_RUNS)?)?;
    for run_id in newest.iter().rev() {
        kit.held.hold(run_id);
    }
    Ok(())
}

impl Daemon {
    /// Answers one ask of a reply route. The answer goes to its caller.
    pub(super) async fn ask(&mut self, ask: Ask) {
        let answer = match self.camel_reply(&ask.inbound, ask.actions).await {
            Ok(answer) => answer,
            Err(error) => {
                tracing::error!(error = %format!("{error:#}"), "a camel reply failed");
                Err(String::from(FAILED))
            }
        };
        // A caller that timed out gets no answer. The reply is kept.
        let _ = ask.reply.send(answer);
    }

    /// The reply to `inbound`: the kept reply, or the answer of its op.
    /// With `actions` false, the run of the op may only read.
    ///
    /// # Errors
    ///
    /// Returns an error when the store or the runtime fails.
    pub async fn camel_reply(
        &mut self,
        inbound: &Inbound,
        actions: bool,
    ) -> Result<Result<String, String>> {
        let stores = self.kit.stores()?;
        let key = inbound.message_id.as_str();
        if let Some(kept) = stores.camel_reply(key)? {
            return Ok(outcome(kept));
        }
        let response = self.handle_op(inbound, "", !actions).await;
        // The learn mode ends with the op, also when the op failed.
        self.kit.held.learn(false);
        let now = (self.clock)().as_millisecond();
        for run in self.kit.held.take_learned() {
            stores.hold_camel_run(key, &run, now)?;
        }
        let kept = match response? {
            Response::Reply { text, .. } => KeptReply { ok: true, text },
            Response::Waiting { approval } => KeptReply {
                ok: true,
                text: crate::approvals::waiting_text(approval),
            },
            Response::NoAnswer { reason } => KeptReply {
                ok: false,
                text: reason,
            },
            Response::Duplicate { .. } => answer_again(self.state().await?, inbound),
            Response::Busy { approval } => {
                return Ok(Err(format!(
                    "the assistant waits for a decision on request {approval}: send it again later"
                )));
            }
            Response::Dropped => {
                return Ok(Err(format!("the routing table drops {}", inbound.sender)));
            }
            other => {
                tracing::warn!(response = ?other, "a camel reply route got no answer");
                return Ok(Err(String::from(FAILED)));
            }
        };
        stores.keep_camel_reply(key, &kept, now)?;
        Ok(outcome(kept))
    }

    /// Holds the run of the next op read-only. `before` is the state before
    /// the op. With no state, the run id is not known, so each run that
    /// calls a tool in the op is held.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub(super) fn hold_next_run(
        &mut self,
        before: Option<&AgentState>,
        message_id: &MessageId,
    ) -> Result<()> {
        let Some(state) = before else {
            self.kit.held.learn(true);
            return Ok(());
        };
        let run = run_id(state, state.segments);
        // The store first: a crash after this line keeps the hold.
        let now = (self.clock)().as_millisecond();
        self.kit
            .stores()?
            .hold_camel_run(message_id.as_str(), &run, now)?;
        self.kit.held.hold(&run);
        Ok(())
    }
}

/// The answer of an op that ran before, but whose reply is not kept: a
/// crash came between the op and the keep. The transcript in `state` holds
/// it.
fn answer_again(state: Option<AgentState>, inbound: &Inbound) -> KeptReply {
    match state.map(|state| answer_in(&state.transcript, &inbound.text)) {
        Some(Response::Reply { text, .. }) => KeptReply { ok: true, text },
        _ => KeptReply {
            ok: false,
            text: String::from("the op ran before, and its answer is gone"),
        },
    }
}

/// The answer that a kept reply gives its caller.
fn outcome(kept: KeptReply) -> Result<String, String> {
    if kept.ok {
        Ok(kept.text)
    } else {
        Err(kept.text)
    }
}
