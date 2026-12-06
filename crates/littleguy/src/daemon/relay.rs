//! The chat relay side of the daemon: Discord and Slack through zerg (ADR
//! `chat-through-zerg`). Feature `chat-relay`.
//!
//! zerg holds the bot. It calls the relay hooks, and a [`RelayInbox`] turns
//! each call into a job. Each reply goes out through the relay client in
//! [`Chats`]. No task runs here, because zerg brings every message.

use std::sync::Arc;

use littleguy_channels::{DmMessage, RelayApi, Service};
use tokio::sync::mpsc;

use super::{Daemon, Handle, Job, Press, decide_press, deliver, gate};
use crate::chats::Chats;

/// Gives the chat clients of `daemon` the relay `api`.
pub(super) fn start(daemon: &Daemon, api: RelayApi) {
    daemon.chats.set_relay(api);
}

/// The answer to a relayed button press, for zerg to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RelayAnswer {
    /// Replace the pressed message, and take its buttons away.
    Update(String),
    /// Tell only the presser. The buttons stay.
    Private(String),
}

/// The way in for the relay hooks.
///
/// Each method runs one item to its end, so a hook holds the Sprite awake
/// until the reply went out.
#[derive(Debug, Clone)]
pub struct RelayInbox {
    chats: Arc<Chats>,
    jobs: mpsc::Sender<Job>,
}

impl RelayInbox {
    /// Runs one message on `service`, and sends its reply through the
    /// relay. Its message id is the key of its op, so a retry from zerg
    /// runs nothing new.
    pub async fn message(&self, service: Service, message: DmMessage) {
        deliver(&self.chats, &self.jobs, service, message).await;
    }

    /// Decides one button press on `service`. `None` means the daemon
    /// stopped.
    pub async fn press(
        &self,
        service: Service,
        user_id: String,
        custom_id: String,
        channel_id: String,
    ) -> Option<RelayAnswer> {
        let press = Press {
            service,
            user_id,
            custom_id,
            channel_id,
        };
        decide_press(&self.jobs, press)
            .await
            .map(|answer| match answer {
                gate::PressAnswer::Update(text) => RelayAnswer::Update(text),
                gate::PressAnswer::Private(text) => RelayAnswer::Private(text),
            })
    }
}

impl Daemon {
    /// The inbox of the relay hooks, through the job loop of `handle`.
    #[must_use]
    pub fn relay_inbox(&self, handle: &Handle) -> RelayInbox {
        RelayInbox {
            chats: Arc::clone(&self.chats),
            jobs: handle.tx.clone(),
        }
    }
}
