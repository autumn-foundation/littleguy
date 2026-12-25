//! The answers to camel reply routes (ADR 0054).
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
use autumn_harvest_agent::{AgentState, AgentStatus};
use littleguy_core::{Config, Inbound};
use littleguy_stores::camel_replies::KeptReply;
use tokio::sync::mpsc;

use super::reload::Kit;
use super::{Daemon, Job, Sent, answer_in, message_text, run_id};
use crate::camel::{Ask, Asker, CAMEL_CHANNEL};
use crate::protocol::Response;

/// The reply when the assistant failed in a way that the caller cannot
/// fix. The log holds the cause.
const FAILED: &str = "the assistant failed: see the daemon log";

/// An asker that sends each [`Ask`] to the job loop of `jobs`. It holds no
/// sender, so the loop can end.
pub(super) fn asker(jobs: mpsc::WeakSender<Sent>) -> Asker {
    Asker::new(move |ask| {
        let jobs = jobs.clone();
        Box::pin(async move {
            match jobs.upgrade() {
                Some(tx) => tx.send(Sent::from(Job::Ask(ask))).await.is_ok(),
                None => false,
            }
        })
    })
}

/// Holds again the newest runs that the store holds, so an op that ran at a
/// crash stays read-only after the start. With no reply route and no memory
/// file, no op can have run, so it opens no store.
///
/// # Errors
///
/// Returns an error when the store fails.
pub(super) fn hold_again(kit: &mut Kit, config: &Config) -> Result<()> {
    let replies = config.camel.iter().any(|route| route.reply.is_some());
    let kept =
        kit.stores.is_some() || (kit.tenant.is_none() && crate::memory::path_for(&kit.db).exists());
    if !replies && !kept {
        return Ok(());
    }
    let newest = kit
        .stores()?
        .held_camel_runs(u32::try_from(crate::guard::MAX_HELD_RUNS)?)?;
    for run_id in newest.iter().rev() {
        kit.presence.held.hold(run_id);
    }
    Ok(())
}

impl Daemon {
    /// Answers one ask of a reply route. The answer goes to its caller. An
    /// ask whose caller left runs no op: a redelivery runs it later.
    pub(super) async fn ask(&mut self, ask: Ask) {
        if ask.reply.is_closed() {
            tracing::info!(message = %ask.inbound.message_id, "a camel caller left before its op");
            return;
        }
        let answer = match self.camel_reply(&ask.inbound, ask.actions).await {
            Ok(answer) => answer,
            Err(error) => {
                tracing::error!(error = %format!("{error:#}"), "a camel reply failed");
                Err(String::from(FAILED))
            }
        };
        // A caller that timed out gets no answer. The store keeps the reply.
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
        // A paused assistant holds the op and runs it later, in a run that
        // nobody can know now.
        if let Some(state) = self.state().await?
            && !matches!(state.status, AgentStatus::Open)
        {
            return Ok(Err(String::from(
                "the assistant does not take work now: send the message again later",
            )));
        }
        let response = self.handle_op(inbound, "", !actions).await;
        // The learn mode ends with the op, also when the op failed.
        self.kit.presence.held.learn(false);
        let now = (self.clock)().as_millisecond();
        for run in self.kit.presence.held.take_learned() {
            stores.record_camel_run(key, &run, true, now)?;
        }
        let kept = match response? {
            Response::Reply { text, .. } => KeptReply { ok: true, text },
            Response::NoAnswer { reason } => KeptReply {
                ok: false,
                text: reason,
            },
            Response::Duplicate { .. } => answer_again(
                self.state().await?,
                stores.camel_run_of(key)?.as_deref(),
                inbound,
            ),
            Response::Waiting { approval, .. } | Response::Busy { approval, .. } => {
                // The answer comes after the decision. A redelivery then
                // gets it.
                return Ok(Err(format!(
                    "the assistant waits for a decision on request {approval}: send the message again later"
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

    /// Prepares the op of `inbound` before its send. Camel text comes from
    /// outside, so it marks untrusted input. Before a camel op, it records
    /// the run that the op is to take, and returns it. With no state, that
    /// run is not known. With `held`, the run may only read, and so may each
    /// run that calls a tool in the op.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub(super) fn hold_op(
        &mut self,
        inbound: &Inbound,
        held: bool,
        before: Option<&AgentState>,
    ) -> Result<Option<String>> {
        if inbound.channel.as_str() != CAMEL_CHANNEL {
            return Ok(None);
        }
        self.kit.untrusted.see();
        if held {
            // A tick that falls due before the op takes the next run. The
            // learn mode holds the run of the op also then.
            self.kit.presence.held.learn(true);
        }
        let Some(state) = before else {
            return Ok(None);
        };
        let run = run_id(state, state.segments);
        // The store first: a crash after this line keeps the hold.
        let now = (self.clock)().as_millisecond();
        self.kit
            .stores()?
            .record_camel_run(inbound.message_id.as_str(), &run, held, now)?;
        if held {
            self.kit.presence.held.hold(&run);
        }
        Ok(Some(run))
    }

    /// Frees `run`, which no op took.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    pub(super) fn release_run(&mut self, run: &str) -> Result<()> {
        self.kit.presence.held.release(run);
        self.kit.stores()?.release_camel_run(run)?;
        Ok(())
    }
}

/// The answer of an op that ran before, but whose reply is not kept: a
/// failure or a crash came between the op and the keep. `run` is the run
/// that the op took. The transcript in `state` holds the answer while that
/// run is the last run. After a later run, nobody can tell which answer is
/// the answer of the op.
fn answer_again(state: Option<AgentState>, run: Option<&str>, inbound: &Inbound) -> KeptReply {
    let found = state.and_then(|state| {
        let last = state
            .segments
            .checked_sub(1)
            .map(|segment| run_id(&state, segment));
        let asked = state
            .transcript
            .iter()
            .rev()
            .find(|message| crate::engine_note::opens_turn(message))
            .is_some_and(|message| message_text(message) == inbound.text.trim());
        (run.is_some() && last.as_deref() == run && asked)
            .then(|| answer_in(&state.transcript, &inbound.text))
    });
    match found {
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

#[cfg(test)]
mod tests {
    use autumn_harvest_agent::{ChatMessage, ChatRole};
    use littleguy_core::{ChannelId, MessageId, SenderId};

    use super::*;

    /// The note of an undo is not the message of a later op (issue #657).
    #[test]
    fn an_undo_in_the_op_keeps_the_answer_for_a_redelivery() {
        let inbound = Inbound {
            channel: ChannelId::new(CAMEL_CHANNEL).unwrap(),
            sender: SenderId::new("ask").unwrap(),
            message_id: MessageId::new("m-1").unwrap(),
            text: String::from("note it"),
        };
        let mut state = AgentState::default();
        state.segments = 1;
        state.transcript = vec![
            ChatMessage::text(ChatRole::User, "note it"),
            crate::engine_note::tests::note(),
            ChatMessage::text(ChatRole::Assistant, "Done."),
        ];
        let run = run_id(&state, 0);
        let reply = answer_again(Some(state), Some(&run), &inbound);
        assert_eq!((reply.ok, reply.text.as_str()), (true, "Done."));
    }
}
