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
    /// The way to the side threads, whose requests a press can decide.
    #[cfg(feature = "thread-notices")]
    handle: Handle,
}

impl RelayInbox {
    /// The inbox that answers through `chats`, on the job loop of `handle`.
    #[must_use]
    pub(super) fn new(chats: Arc<Chats>, handle: &Handle) -> Self {
        Self {
            chats,
            jobs: handle.tx.clone(),
            #[cfg(feature = "thread-notices")]
            handle: handle.clone(),
        }
    }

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
        #[cfg(feature = "thread-notices")]
        let custom_id = press.custom_id.clone();
        let answer = decide_press(&self.jobs, press).await?;
        // The job loop runs one job at a time. So the status comes after
        // the press job resumed the approved run and sent its replies. The
        // hook stays open until then, which keeps the Sprite awake for the
        // resumed work.
        // A side thread runs beside that loop, so the hook waits for its
        // turn here (ADR `a-side-thread-asks-in-the-chat`).
        #[cfg(feature = "thread-notices")]
        let beside = self.after_thread(&answer, &custom_id).await;
        #[cfg(not(feature = "thread-notices"))]
        let beside = None;
        let status = match beside {
            Some(status) => status,
            None => self.status().await?,
        };
        let answer = match answer {
            gate::PressAnswer::Update(text) => RelayAnswer::Update(text),
            gate::PressAnswer::Private(text) => RelayAnswer::Private(text),
        };
        Some((answer, status))
    }

    /// The status after the turn that a press on the request of a side
    /// thread started. `None` when the main chat asked, or when the press
    /// told only the presser something and started nothing.
    #[cfg(feature = "thread-notices")]
    async fn after_thread(&self, answer: &gate::PressAnswer, press: &str) -> Option<HookStatus> {
        if matches!(answer, gate::PressAnswer::Private(_)) {
            return None;
        }
        let threads = Arc::clone(self.handle.reads.as_ref()?.threads()?);
        if threads.rested(press).await {
            Some(self.handle.status_beside().await)
        } else {
            None
        }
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
        RelayInbox::new(Arc::clone(&self.chats), handle)
    }
}
