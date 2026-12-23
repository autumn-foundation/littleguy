//! The delivery of heartbeat news to a chat (ADR
//! `heartbeat-news-reaches-a-chat`).
//!
//! `[heartbeat] deliver` names a user of Discord or Slack. A tick that has
//! news then writes its answer to that user as a direct message. The
//! answer stays in the transcript too, so the web chat shows it and counts
//! it as unread. [`crate::notices`] decides which answers come here.

use std::sync::Arc;

use autumn_harvest_agent::{AgentError, Report};
use littleguy_core::{Config, SenderId};
use littleguy_stores::SqliteStores;

use crate::brief::dm_once;
use crate::chats::Chats;

/// Sends the news of each heartbeat to one chat user, once.
pub struct HeartbeatChat {
    stores: Arc<SqliteStores>,
    chats: Arc<Chats>,
    to: SenderId,
}

impl std::fmt::Debug for HeartbeatChat {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HeartbeatChat")
            .field("to", &self.to)
            .finish_non_exhaustive()
    }
}

impl HeartbeatChat {
    /// The delivery that `[heartbeat] deliver` of `config` names. `None`
    /// keeps the news in the web chat alone. `stores` keeps the key of each
    /// report that went out.
    #[must_use]
    pub fn of(
        config: &Config,
        stores: Option<&Arc<SqliteStores>>,
        chats: &Arc<Chats>,
    ) -> Option<Arc<Self>> {
        let to = config.heartbeat.as_ref()?.deliver.chat()?.clone();
        Some(Arc::new(Self {
            stores: Arc::clone(stores?),
            chats: Arc::clone(chats),
            to,
        }))
    }

    /// Sends `report`, unless it went out before.
    ///
    /// # Errors
    ///
    /// Returns an error when the chat does not take it, so the engine tries
    /// again, or when the store fails.
    pub async fn send(&self, report: &Report) -> Result<(), AgentError> {
        let key = report.key();
        if self.stores.was_sent(&key)? {
            return Ok(());
        }
        tracing::info!(
            chars = report.text.chars().count(),
            "a heartbeat has news for a chat"
        );
        dm_once(&self.stores, &self.chats, &self.to, &key, &report.text).await
    }
}
