//! The delivery of the morning brief.
//!
//! The wake plan ([`crate::wake`]) aims the engine timer at each brief
//! slot. A tick is unattended and read-only, as every engine heartbeat is.
//! It reads the notes of the assistant. An answer of `HEARTBEAT_OK` is
//! silent: the engine keeps it out of the transcript and delivers nothing.
//!
//! Any other answer goes to [`BriefDelivery`] through the recorded
//! `agent_deliver` activity. The delivery sends it as a direct message to
//! `brief.to`, on Discord or Slack, and keeps the report key in
//! `memory.db`. The engine delivers at least once, so the key check makes
//! one DM per brief.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use autumn_harvest_agent::{AgentError, BoxFuture, Delivery, ErrorKind, Report, ReportSource};
use littleguy_channels::ChannelError;
use littleguy_core::{BriefConfig, SenderId};
use littleguy_stores::SqliteStores;

use crate::chats::Chats;

/// Sends each brief as a direct message to the owner, once.
///
/// It ignores every report that is not a heartbeat, because the channels
/// send those answers themselves. It also ignores a heartbeat tick that
/// was not a brief: the wake plan says which one it armed, and a heartbeat
/// speaks in the web chat.
pub struct BriefDelivery {
    stores: Arc<SqliteStores>,
    chats: Arc<Chats>,
    to: Option<SenderId>,
    brief_armed: Arc<AtomicBool>,
}

impl std::fmt::Debug for BriefDelivery {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BriefDelivery")
            .field("to", &self.to)
            .finish_non_exhaustive()
    }
}

impl BriefDelivery {
    /// A delivery to `config.to`. The chat client arrives later in
    /// `chats`, when its channel starts. `brief_armed` is the flag of the
    /// wake plan.
    #[must_use]
    pub fn new(
        config: &BriefConfig,
        stores: Arc<SqliteStores>,
        chats: Arc<Chats>,
        brief_armed: Arc<AtomicBool>,
    ) -> Self {
        Self {
            stores,
            chats,
            to: config.to.clone(),
            brief_armed,
        }
    }

    async fn send(&self, report: &Report) -> Result<(), AgentError> {
        let key = report.key();
        if self.stores.was_sent(&key)? {
            return Ok(());
        }
        tracing::info!(
            chars = report.text.chars().count(),
            "a morning brief is ready"
        );
        // The count goes in with no text, so the brief never quotes
        // outside text (ADR `outside-text-is-held-apart`).
        let held = self.stores.held_count().unwrap_or_else(|error| {
            tracing::warn!(%error, "the brief counts no held memory");
            0
        });
        let text = with_held(&report.text, held);
        tracing::debug!(%text, "the morning brief");
        if let Some(user) = &self.to {
            match self.chats.dm(user, &text, &[]).await {
                Ok(()) => {}
                Err(ChannelError::Off(service)) => {
                    tracing::warn!(%service, "the brief names a user of a service that is off");
                }
                Err(error) => return Err(transport(&error)),
            }
        }
        self.stores.mark_sent(&key)
    }
}

impl Delivery for BriefDelivery {
    fn deliver<'a>(&'a self, report: &'a Report) -> BoxFuture<'a, Result<(), AgentError>> {
        Box::pin(async move {
            if report.source != ReportSource::Heartbeat || !self.brief_armed.load(Ordering::SeqCst)
            {
                return Ok(());
            }
            self.send(report).await
        })
    }
}

/// `text` with a line that counts the `held` memory writes that wait for
/// the owner, when any wait.
fn with_held(text: &str, held: u32) -> String {
    match held {
        0 => text.to_owned(),
        1 => format!("{text}\n\n1 memory entry waits for you: `lg memory held`."),
        n => format!("{text}\n\n{n} memory entries wait for you: `lg memory held`."),
    }
}

/// A failed chat call can pass, so the engine retries it.
fn transport(error: &ChannelError) -> AgentError {
    AgentError::new(
        ErrorKind::Transport,
        format!("the brief did not reach its chat: {error}"),
    )
}

#[cfg(test)]
mod tests {
    use super::with_held;

    #[test]
    fn the_brief_counts_the_held_writes_with_no_text() {
        assert_eq!(with_held("good morning", 0), "good morning");
        assert!(
            with_held("good morning", 1)
                .ends_with("1 memory entry waits for you: `lg memory held`.")
        );
        assert!(with_held("good morning", 3).contains("\n\n3 memory entries wait for you"));
    }
}
