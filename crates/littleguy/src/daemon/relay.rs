//! The chat relay side of the daemon: Discord and Slack through zerg (ADR
//! `chat-through-zerg`). Feature `chat-relay`.
//!
//! zerg holds the bot. It calls the relay hooks, and a [`RelayInbox`] turns
//! each call into a job. Each reply goes out through the relay client in
//! [`Chats`]. No task runs here, because zerg brings every message.

use std::sync::Arc;

use littleguy_channels::{DmMessage, RelayApi, Service};
use tokio::sync::{mpsc, oneshot};

use super::{
    ChatFailure, Daemon, Handle, HookStatus, Job, Press, Sent, decide_press, gate, try_deliver,
};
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
    jobs: mpsc::Sender<Sent>,
}

impl RelayInbox {
    /// Runs one message on `service`, and sends its reply through the
    /// relay. Its message id is the key of its op, so a retry from zerg
    /// runs nothing new and sends the last answer.
    ///
    /// # Errors
    ///
    /// Returns [`ChatFailure::Held`] while a request waits: zerg keeps the
    /// message, and lg calls the release of the relay once the wait ends.
    /// Returns [`ChatFailure::Failed`] when the run or the send failed, so
    /// zerg tries again.
    pub async fn message(&self, service: Service, message: DmMessage) -> Result<(), ChatFailure> {
        try_deliver(&self.chats, &self.jobs, service, message, true).await
    }

    /// Decides one button press on `service`. Returns the answer and the
    /// status after the press. `None` means the daemon stopped.
    pub async fn press(
        &self,
        service: Service,
        user_id: String,
        custom_id: String,
        channel_id: String,
    ) -> Option<(RelayAnswer, HookStatus)> {
        let press = Press {
            service,
            user_id,
            custom_id,
            channel_id,
        };
        let answer = decide_press(&self.jobs, press).await?;
        // The job loop runs one job at a time. So the status comes after
        // the press job resumed the approved run and sent its replies. The
        // hook stays open until then, which keeps the Sprite awake for the
        // resumed work.
        let status = self.status().await?;
        let answer = match answer {
            gate::PressAnswer::Update(text) => RelayAnswer::Update(text),
            gate::PressAnswer::Private(text) => RelayAnswer::Private(text),
        };
        Some((answer, status))
    }

    /// The next wake and the waiting counts, after the jobs that wait now.
    /// zerg wakes the Sprite at the next wake, such as the next try of a
    /// kept answer. `None` means the daemon stopped.
    pub async fn status(&self) -> Option<HookStatus> {
        let (reply, status) = oneshot::channel();
        self.jobs
            .send(Sent::from(Job::Status { reply }))
            .await
            .ok()?;
        status.await.ok()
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
