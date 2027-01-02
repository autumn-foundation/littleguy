//! A side thread asks the approver on a chat service (ADR
//! `a-side-thread-asks-in-the-chat`).
//!
//! The daemon of the thread sends the notice through the chat clients of
//! the main chat. A press of a button goes to the loop of the thread that
//! asked, beside the loop of the main chat. A thread at rest has no loop,
//! so the host keeps the time of the next try of a notice that did not go
//! out.

use std::sync::{Arc, PoisonError};

use anyhow::Result;
use littleguy_core::subthread::Event;
use littleguy_core::{SubthreadId, answer_retry};
use littleguy_stores::SqliteStores;
use littleguy_stores::subthreads::Subthread;
use tracing::Instrument as _;

use super::super::reads::Reads;
use super::super::{Daemon, Job, Press, Sent, chat_sender, gate};
use super::{Threads, now_ms};
use crate::approvals;

/// The tries of the notice of one request that did not go out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Tries {
    /// The sent-report key includes both request and recipient.
    key: String,
    /// The failed sends that count.
    failed: u32,
    /// When the next try is due. `None` after the last one.
    next_ms: Option<i64>,
}

impl Tries {
    /// The tries after one more failed send of the notice with `key` at
    /// `now_ms`. `last` is what the host kept before it.
    fn after(last: Option<Self>, key: String, now_ms: i64) -> Self {
        let last = last.filter(|last| last.key == key);
        let before = last.as_ref().map_or(0, |last| last.failed);
        let due_ms = last.as_ref().and_then(|last| last.next_ms);
        let failed = answer_retry::failed_after(before, due_ms, now_ms);
        match last {
            Some(last) if last.failed == failed => last,
            _ => Self {
                key,
                failed,
                next_ms: answer_retry::next_try_ms(now_ms, failed),
            },
        }
    }
}

/// What a message to the approver calls `thread`. The name can hold text
/// from outside. Shown as code, it makes no link and calls no one.
fn called(thread: &Subthread) -> String {
    let id = thread.id;
    let name = thread
        .title
        .as_deref()
        .map(|title| title.replace('`', "'"))
        .filter(|title| !title.trim().is_empty());
    name.map_or_else(
        || format!("Side thread {id}"),
        |name| format!("Side thread {id} `{name}`"),
    )
}

/// Hands the press of a button to the side thread that asked, beside the
/// caller. Gives back a press of the main chat and each other job.
pub(in crate::daemon) fn beside(reads: &Reads, sent: Sent) -> Option<Sent> {
    let Job::Press { press, .. } = &sent.job else {
        return Some(sent);
    };
    let asked = reads
        .threads()
        .zip(approvals::Press::parse(&press.custom_id))
        .and_then(|(threads, press)| {
            let id = threads.asked(press.id())?;
            Some((Arc::clone(threads), id, press.id()))
        });
    let Some((threads, id, approval)) = asked else {
        return Some(sent);
    };
    let span = crate::telemetry::job_span(&sent.from, sent.job.kind());
    crate::sprite_task::spawn(
        async move { threads.press(id, approval, sent).await }.instrument(span),
    );
    None
}

impl Threads {
    /// The thread that asked for `approval`. `None` for the main chat, and
    /// when the store cannot say.
    fn asked(&self, approval: i64) -> Option<SubthreadId> {
        self.asked_by(approval).unwrap_or_else(|error| {
            tracing::warn!(approval, error = %format!("{error:#}"), "the asker of a request was not read");
            None
        })
    }

    /// Gives the press `sent` on the request `approval` to the loop of the
    /// thread `id`.
    async fn press(self: Arc<Self>, id: SubthreadId, approval: i64, sent: Sent) {
        let Sent { job, from, at } = sent;
        let Job::Press { press, reply } = job else {
            return;
        };
        let entered = match self.answered(id, approval, &press) {
            Ok(Some(answer)) => {
                let _ = reply.send(answer);
                return;
            }
            Ok(None) => self.enter(id).await,
            Err(error) => Err(error),
        };
        match entered {
            Ok(handle) => {
                let job = Job::Press { press, reply };
                if handle.tx.send(Sent { job, from, at }).await.is_err() {
                    tracing::warn!(%id, approval, "a side thread closed before a press");
                }
                // The loop runs one job at a time, so the status comes after
                // the turn. The handle lives until then, so the loop can keep
                // the thread open for the owner.
                let _ = handle.status().await;
            }
            Err(error) => {
                tracing::error!(%id, approval, error = %format!("{error:#}"), "a press did not reach its side thread");
                let _ = reply.send(gate::PressAnswer::Private(format!(
                    "The decision did not go through: {error:#}"
                )));
            }
        }
    }

    /// The answer to a press that needs no daemon of the thread `id`: the
    /// presser is not the approver of now, or the request `approval` is
    /// over. `None` when the thread must answer.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    fn answered(
        &self,
        id: SubthreadId,
        approval: i64,
        press: &Press,
    ) -> Result<Option<gate::PressAnswer>> {
        let (seed, _, stores) = self.known(id)?;
        let user = chat_sender(press.service, &press.user_id).ok();
        if user.is_none() || seed.view.config.approvals.approver != user {
            tracing::warn!(%id, approval, "a stranger pressed an approval button");
            return Ok(Some(gate::not_the_approver()));
        }
        let record = stores.for_subthread(id).approval(approval)?;
        Ok(record
            .as_ref()
            .and_then(gate::why_over)
            .map(gate::PressAnswer::Update))
    }

    /// Runs one press on the daemon of the thread `id`. The answer goes to
    /// the approver, unless the turn owes the main chat a report.
    pub(super) async fn run_press(
        &self,
        daemon: &mut Daemon,
        stores: &SqliteStores,
        id: SubthreadId,
        press: Press,
        reply: tokio::sync::oneshot::Sender<gate::PressAnswer>,
    ) {
        if let Err(error) = daemon.know_marks().await {
            tracing::error!(error = %format!("{error:#}"), "the marks were not read");
        }
        // The answer goes first: the chat waits three seconds for it.
        let (answer, decided) = daemon.take_press(&press);
        let _ = reply.send(answer);
        let Some(record) = decided else {
            return;
        };
        if let Err(error) = stores.move_subthread(id, Event::Start, now_ms()) {
            tracing::warn!(%id, %error, "the phase of a side thread did not change");
        }
        let owes = stores
            .turn_of(id)
            .inspect_err(
                |error| tracing::warn!(%id, %error, "the turn of a side thread was not read"),
            )
            .is_ok_and(|turn| turn.is_some_and(|turn| turn.owes));
        if let Some(text) = daemon.resume_pressed(&record).await
            && !owes
        {
            let text = daemon.signed(text);
            daemon
                .tell_presser(&record, press.service, &press.channel_id, text)
                .await;
        }
        self.settle(daemon, stores, id).await;
    }

    /// Keeps the next try of the notice of the thread `id` while it did not
    /// go out.
    pub(super) fn mind_notice(&self, daemon: &mut Daemon, id: SubthreadId) {
        let checked = daemon.checked_notice.take();
        let unsent = daemon.unsent_notice().unwrap_or_else(|error| {
            tracing::warn!(%id, error = %format!("{error:#}"), "the notice of a side thread was not read");
            None
        });
        let mut notices = self.notices.lock().unwrap_or_else(PoisonError::into_inner);
        match unsent {
            Some(key) => {
                // A reload during delivery is not a failure for the new recipient.
                let tries = if checked.as_ref().is_some_and(|old| old != &key) {
                    Tries {
                        key,
                        failed: 0,
                        next_ms: Some(now_ms()),
                    }
                } else {
                    Tries::after(notices.remove(&id), key, now_ms())
                };
                notices.insert(id, tries);
            }
            None => {
                notices.remove(&id);
            }
        }
    }

    /// When the notice of the thread `id` goes out again.
    pub(super) fn notice_due(&self, id: SubthreadId) -> Option<i64> {
        let notices = self.notices.lock().unwrap_or_else(PoisonError::into_inner);
        notices.get(&id)?.next_ms
    }

    /// Waits until the turn that the press `custom_id` started rests.
    /// Returns whether a side thread asked for that request.
    #[cfg(feature = "chat-relay")]
    pub(in crate::daemon) async fn rested(&self, custom_id: &str) -> bool {
        let Some(id) = approvals::Press::parse(custom_id).and_then(|press| self.asked(press.id()))
        else {
            return false;
        };
        let slot = {
            let slots = self.slots.lock().unwrap_or_else(PoisonError::into_inner);
            slots.get(&id).cloned()
        };
        let Some(slot) = slot else {
            return true;
        };
        let mut running = slot.lock().await;
        let Some(now) = running.as_mut() else {
            return true;
        };
        if let Some(jobs) = now.jobs.upgrade() {
            drop(running);
            // The loop runs one job at a time, so this one comes after the
            // press.
            let (reply, status) = tokio::sync::oneshot::channel();
            if jobs.send(Sent::from(Job::Status { reply })).await.is_ok() {
                let _ = status.await;
            }
            return true;
        }
        // No one holds the queue, so the loop ends after its turn. The slot
        // keeps the task until then: a caller that goes leaves it there.
        let _ = (&mut now.task).await;
        *running = None;
        true
    }
}

impl Daemon {
    /// `text`, an answer to the approver, under the name of the thread that
    /// gives it.
    pub(super) fn signed(&self, text: String) -> String {
        match self.asker() {
            Some(asker) => format!("{asker}:\n{text}"),
            None => text,
        }
    }

    /// What a message to the approver calls this conversation. `None` for
    /// the main chat.
    pub(in crate::daemon) fn asker(&self) -> Option<String> {
        let seat = self.kit.seat.as_ref()?;
        match seat.stores.subthread(seat.id) {
            Ok(Some(thread)) => Some(called(&thread)),
            Ok(None) => Some(format!("Side thread {}", seat.id)),
            Err(error) => {
                tracing::warn!(id = %seat.id, %error, "the name of a side thread was not read");
                Some(format!("Side thread {}", seat.id))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use littleguy_core::subthread::Phase;
    use littleguy_stores::subthreads::Opener;

    use super::*;

    fn thread(title: Option<&str>) -> Subthread {
        Subthread {
            id: SubthreadId::new(3).unwrap(),
            title: title.map(str::to_owned),
            opener: Opener::Owner,
            phase: Phase::Waiting,
            last_turn_failed: false,
            queued: 0,
            unanswered: 0,
            early_stop: None,
            project: None,
            model: None,
            created_ms: 0,
            active_ms: 0,
        }
    }

    #[test]
    fn the_name_of_a_thread_stays_code() {
        assert_eq!(called(&thread(Some("Docs"))), "Side thread #3 `Docs`");
        assert_eq!(called(&thread(None)), "Side thread #3");
        assert_eq!(called(&thread(Some(" "))), "Side thread #3");
        let sly = called(&thread(Some("a` @everyone `b")));
        assert_eq!(sly, "Side thread #3 `a' @everyone 'b`");
    }

    #[test]
    fn the_tries_of_a_notice_wait_longer_and_end() {
        let first = Tries::after(None, "7:42".into(), 1_000);
        assert_eq!((first.failed, first.next_ms), (1, Some(6_000)));
        // The second send of one drive changes nothing.
        assert_eq!(
            Tries::after(Some(first.clone()), "7:42".into(), 1_001),
            first
        );
        let second = Tries::after(Some(first), "7:42".into(), 6_000);
        assert_eq!((second.failed, second.next_ms), (2, Some(16_000)));
        // Another request starts again.
        assert_eq!(
            Tries::after(Some(second.clone()), "8:42".into(), 1_000).failed,
            1
        );
        let mut last = second;
        while let Some(due) = last.next_ms {
            last = Tries::after(Some(last), "7:42".into(), due);
        }
        assert_eq!(last.failed, answer_retry::MAX_FAILED);
        assert_eq!(
            Tries::after(Some(last.clone()), "7:42".into(), i64::MAX),
            last
        );
        // A new recipient gets a fresh retry budget for the same request.
        let fresh = Tries::after(Some(last), "7:44".into(), 1_000);
        assert_eq!((fresh.failed, fresh.next_ms), (1, Some(6_000)));
    }
}
