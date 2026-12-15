//! The approval flow of the daemon.
//!
//! After each drive, [`Daemon::settle`] compares the wait of the run with
//! the open records. A record whose wait ended closes, and its answer goes
//! to the requester. A new wait claims its record, and the approver gets a
//! notice. A decision sends the engine signal, then drives the run on.
//!
//! The store keeps each answer of an approval until a send works. Each
//! tick sends the answers that are due (ADR `a-lost-answer-goes-out-again`).

use std::future::Future;
use std::sync::Arc;

use anyhow::{Context, Result};
use autumn_harvest_agent::approval::approval_call_id;
use autumn_harvest_agent::{AgentState, sqlite};
use autumn_harvest_sqlite::RunState;
use littleguy_channels::{ChannelError, Service};
use littleguy_core::SenderId;
use littleguy_core::answer_retry;
use littleguy_stores::kept_answers::KeptAnswer;
use littleguy_stores::{ApprovalRecord, SqliteStores, Verdict};
use serde_json::Value;

use super::Daemon;
use crate::approvals::{self, Choice, Requester};
use crate::chats::Chats;
use crate::protocol::{ApprovalEntry, Response};

/// The reason of a placeholder record, for a wait with no record.
const UNRECORDED: &str = "the call of this wait was not recorded";

/// The answer to a button press, sent before any slow work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PressAnswer {
    /// Replace the message, and take its buttons away.
    Update(String),
    /// Tell only the presser. The buttons stay.
    Private(String),
}

/// The signal and the call id of the approval that a run waits on, if any.
type Wait = Option<(String, String)>;

/// The wait of `run`.
fn wait_of(run: Option<&RunState>) -> Wait {
    match run {
        Some(RunState::WaitingSignal(signal)) => {
            approval_call_id(signal).map(|call| (signal.clone(), call.to_owned()))
        }
        _ => None,
    }
}

/// The sent-report key of the notice of `id`.
fn notice_key(id: i64) -> String {
    format!("approval-notice:{id}")
}

/// Keeps `answer` in `stores`, closes its approval, then sends it. A send
/// that works deletes the answer. A failed send sets its next try after
/// `now_ms`.
///
/// # Errors
///
/// Returns an error when the store fails.
async fn deliver(
    stores: &SqliteStores,
    chats: &Chats,
    answer: KeptAnswer,
    now_ms: i64,
) -> Result<()> {
    // The keep comes before the close. So a crash after the close does not
    // lose the answer.
    stores.keep_answer(&answer, now_ms)?;
    stores.close_approval(answer.approval)?;
    send_kept(stores, chats, &answer, now_ms).await
}

/// Sends the kept `answer`. A send that works deletes it. A failed send
/// sets its next try after `now_ms`, or deletes it after the last try.
///
/// # Errors
///
/// Returns an error when the store fails.
async fn send_kept(
    stores: &SqliteStores,
    chats: &Chats,
    answer: &KeptAnswer,
    now_ms: i64,
) -> Result<()> {
    let id = answer.approval;
    let Some(service) = Service::from_name(&answer.service) else {
        tracing::warn!(approval = id, "a kept answer names no chat service");
        stores.drop_answer(id)?;
        return Ok(());
    };
    let error = match chats.send(service, &answer.channel, &answer.text).await {
        Ok(()) => {
            stores.drop_answer(id)?;
            return Ok(());
        }
        Err(error) => error,
    };
    let failed = answer.failed.saturating_add(1);
    if let Some(next_ms) = answer_retry::next_try_ms(now_ms, failed) {
        // The client is not there yet after a start. It is no fault.
        if matches!(error, ChannelError::Off(_)) {
            tracing::debug!(%error, approval = id, failed, "the answer of a request waits");
        } else {
            tracing::warn!(%error, approval = id, failed, "the answer of a request did not go out");
        }
        stores.answer_failed(id, failed, next_ms)?;
    } else {
        tracing::warn!(%error, approval = id, failed, "the answer of a request did not go out, and the tries stop");
        stores.drop_answer(id)?;
    }
    Ok(())
}

/// Closes `record`, whose wait ended, and sends its answer to a chat
/// requester. `lg approve` reads the answer of a CLI requester itself.
/// `state` reads the assistant, and `chats` sends the answer.
async fn finish(
    stores: &SqliteStores,
    record: &ApprovalRecord,
    state: impl Future<Output = autumn_harvest_sqlite::SqliteResult<Option<AgentState>>>,
    chats: &Chats,
    now_ms: i64,
) -> Result<()> {
    let outcome = match record.verdict {
        Some(Verdict::Approved) => "approved",
        Some(Verdict::Denied) => "denied",
        None => "timed out",
    };
    tracing::info!(approval = record.id, outcome, "a request ended");
    let Some(Requester::Chat(service, channel)) = Requester::decode(record.requester.as_deref())
    else {
        stores.close_approval(record.id)?;
        return Ok(());
    };
    let state = state.await?;
    let answer = match super::answer_of(
        state.as_ref().and_then(|state| state.last_stop),
        state
            .as_ref()
            .and_then(|state| state.last_answer.as_deref())
            .unwrap_or_default(),
    ) {
        Response::Reply { text, .. } => text,
        Response::NoAnswer { reason } => {
            format!("Request #{} ended without an answer: {reason}.", record.id)
        }
        _ => format!("Request #{} ended without an answer.", record.id),
    };
    let answer = KeptAnswer {
        approval: record.id,
        service: service.name().to_owned(),
        channel,
        text: answer,
        failed: 0,
    };
    deliver(stores, chats, answer, now_ms).await
}

/// Sends the notice of `record` to `approver`. Returns whether the notice
/// is done: sent, or not needed because nobody gets one.
async fn notify(approver: Option<SenderId>, chats: &Chats, record: &ApprovalRecord) -> bool {
    let Some(approver) = approver else {
        tracing::info!(
            approval = record.id,
            "a request waits: run `lg approvals`, then `lg approve` or `lg deny`"
        );
        return true;
    };
    // The chat client arrives after the open. A later settle tries again.
    let sent = chats
        .dm(
            &approver,
            &approvals::notice(record),
            &approvals::buttons(record.id),
        )
        .await;
    match sent {
        Ok(()) => true,
        // The client is not there yet. The next settle tries again.
        Err(ChannelError::Off(_)) => false,
        Err(error) => {
            tracing::warn!(%error, approval = record.id, "the approval notice did not go out");
            false
        }
    }
}

impl Daemon {
    /// The store of the calls that wait, or the error text for a daemon
    /// where no call can wait.
    fn approval_store(&self) -> Result<Arc<SqliteStores>, String> {
        self.approvals
            .clone()
            .ok_or_else(|| String::from(NO_APPROVALS))
    }

    /// Matches the open records to the wait of `run`.
    ///
    /// Each open record that the run no longer waits on closes, and its
    /// answer goes to its requester. A new wait claims its record for
    /// `requester`. With `approve = "auto"`, the reviewer decides it first,
    /// and the run goes on until a call waits for the owner. The approver
    /// gets a notice once. Returns the request that the run waits on.
    ///
    /// # Errors
    ///
    /// Returns an error when the store or the runtime fails.
    pub(super) async fn settle(
        &mut self,
        run: Option<&RunState>,
        requester: Option<&Requester>,
    ) -> Result<Option<i64>> {
        let Some(stores) = self.approvals.clone() else {
            return Ok(None);
        };
        let mut wait = wait_of(run);
        loop {
            let Some(record) = self.claim(&stores, wait.take(), requester).await? else {
                // No op waits, so no op is in flight.
                self.op_words = None;
                return Ok(None);
            };
            let id = record.id;
            if let Some(next) = self.reviewed(&record).await? {
                wait = next;
                continue;
            }
            // The reviewer may have noted why the owner decides.
            let record = stores.approval(id)?.unwrap_or(record);
            let approver = self.approver.clone();
            let chats = Arc::clone(&self.chats);
            if !stores.was_sent(&notice_key(id))? && notify(approver, &chats, &record).await {
                stores.mark_sent(&notice_key(id))?;
            }
            self.waiting = Some(id);
            return Ok(Some(id));
        }
    }

    /// With `approve = "auto"`, lets the reviewer decide `record`, and drives
    /// the run on. Returns the wait after the drive, or `None` when the
    /// owner decides.
    ///
    /// # Errors
    ///
    /// Returns an error when the store or the runtime fails.
    #[cfg(feature = "auto-approve")]
    async fn reviewed(&mut self, record: &ApprovalRecord) -> Result<Option<Wait>> {
        let Some(choice) = self.review(record).await? else {
            return Ok(None);
        };
        match self.decide(record.id, &choice)? {
            Ok(_) => {
                let id = self.routing.assistant().clone();
                let run = self.drive_op(&id).await?;
                Ok(Some(wait_of(run.as_ref())))
            }
            Err(text) => {
                tracing::warn!(
                    approval = record.id,
                    text,
                    "the reviewer's decision did not go through"
                );
                Ok(None)
            }
        }
    }

    /// Without the reviewer, the owner decides each call.
    #[cfg(not(feature = "auto-approve"))]
    #[expect(
        clippy::needless_pass_by_ref_mut,
        clippy::unused_self,
        reason = "it stands in for the reviewer of the auto-approve feature"
    )]
    fn reviewed(&mut self, _record: &ApprovalRecord) -> std::future::Ready<Result<Option<Wait>>> {
        std::future::ready(Ok(None))
    }

    /// Closes each open record that `wait` does not name, and claims the
    /// record of `wait` for `requester`. Returns the claimed record.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    async fn claim(
        &mut self,
        stores: &Arc<SqliteStores>,
        wait: Wait,
        requester: Option<&Requester>,
    ) -> Result<Option<ApprovalRecord>> {
        for record in stores.open_approvals()? {
            let ended = wait.as_ref().map(|(signal, _)| signal) != record.signal.as_ref();
            if ended {
                let state = sqlite::state(&self.rt, self.routing.assistant());
                let chats = Arc::clone(&self.chats);
                let now_ms = (self.clock)().as_millisecond();
                // The state query is a large future, so it lives on the heap.
                Box::pin(finish(stores, &record, state, &chats, now_ms)).await?;
            }
        }
        let Some((signal, call)) = wait else {
            self.waiting = None;
            return Ok(None);
        };
        let requester = requester.map(Requester::encode);
        let claim =
            if let Some(claim) = stores.claim_approval(&signal, &call, requester.as_deref())? {
                claim
            } else {
                // The policy always records first. A lost record still needs
                // an answer, and it can only be denied.
                stores.record_approval(&call, "unknown", &Value::Null, UNRECORDED)?;
                stores
                    .claim_approval(&signal, &call, requester.as_deref())?
                    .context("the approval record did not save")?
            };
        Ok(Some(claim.record))
    }

    /// Sends `choice` on request `id` to the run. Returns the record, or
    /// the text for the person when the request does not wait.
    ///
    /// # Errors
    ///
    /// Returns an error when the store or the runtime fails.
    pub(super) fn decide(
        &mut self,
        id: i64,
        choice: &Choice,
    ) -> Result<Result<ApprovalRecord, String>> {
        let stores = match self.approval_store() {
            Ok(stores) => stores,
            Err(text) => return Ok(Err(text)),
        };
        let Some(record) = stores.approval(id)? else {
            return Ok(Err(format!("no request #{id}")));
        };
        let Some(signal) = record.signal.clone().filter(|_| !record.closed) else {
            return Ok(Err(format!("request #{id} does not wait")));
        };
        if record.verdict.is_some() {
            return Ok(Err(format!("request #{id} is decided already")));
        }
        let payload = match approvals::payload(&record, choice) {
            Ok(payload) => payload,
            Err(text) => return Ok(Err(text)),
        };
        let exec = sqlite::current_run(&self.rt, self.routing.assistant())?
            .context("the assistant has no running run")?;
        sqlite::decide(&mut self.rt, exec, &signal, &payload)?;
        let verdict = match choice {
            Choice::Approve => Verdict::Approved,
            Choice::Deny(_) => Verdict::Denied,
        };
        stores.set_verdict(id, verdict)?;
        tracing::info!(approval = id, ?verdict, "a request was decided");
        Ok(Ok(record))
    }

    /// Drives the run on after a decision on `record`. A CLI requester gets
    /// the answer. A new wait gets its number.
    ///
    /// # Errors
    ///
    /// Returns an error when the runtime or the store fails.
    pub(super) async fn resume(&mut self, record: &ApprovalRecord) -> Result<Response> {
        // After a restart, the rest of an op keeps the mark of outside text
        // and the colleague rule.
        self.know_marks().await?;
        let id = self.routing.assistant().clone();
        let run = self.drive_op(&id).await?;
        // A tick that ran in this drive can bring news. Keep it before an
        // early return.
        if let Some(state) = sqlite::state(&self.rt, &id).await? {
            super::keep_news(&self.kit, &state.transcript);
        }
        let requester = Requester::decode(record.requester.as_deref());
        if let Some(next) = self.settle(run.as_ref(), requester.as_ref()).await? {
            return Ok(Response::Waiting { approval: next });
        }
        // The message op that waited has ended, so its loads count now
        // (ADR `a-gate-picks-the-context`).
        #[cfg(feature = "gate")]
        if let Some((routed, asked)) = self.kit.gate_waiting.take() {
            let state = sqlite::state(&self.rt, &id).await?;
            self.record_loads(&routed, state.as_ref(), &asked);
        }
        if requester != Some(Requester::Cli) {
            return Ok(Response::Decided {
                approval: record.id,
            });
        }
        // The op ran over two drives, so its usage is not known here.
        let state = sqlite::state(&self.rt, &id).await?;
        #[cfg(feature = "aletheia")]
        if let Some(state) = &state {
            self.keep_research(&state.transcript);
        }
        Ok(super::answer_of(
            state.as_ref().and_then(|s| s.last_stop),
            state
                .as_ref()
                .and_then(|s| s.last_answer.as_deref())
                .unwrap_or_default(),
        ))
    }

    /// `lg approve` and `lg deny`: decide, then drive the run on.
    pub(super) async fn decide_and_resume(&mut self, id: i64, choice: Choice) -> Result<Response> {
        match self.decide(id, &choice)? {
            Ok(record) => self.resume(&record).await,
            Err(message) => Ok(Response::Error { message }),
        }
    }

    /// Handles one button press by `user`. Only the approver may decide.
    /// Returns the answer for the chat, and the record to drive on after it.
    pub(super) fn press(
        &mut self,
        user: &SenderId,
        custom_id: &str,
    ) -> (PressAnswer, Option<ApprovalRecord>) {
        let Some((choice, id)) = approvals::parse_custom_id(custom_id) else {
            return (
                PressAnswer::Private(String::from("This button is not one of mine.")),
                None,
            );
        };
        if self.approver.as_ref() != Some(user) {
            tracing::warn!(%user, approval = id, "a stranger pressed an approval button");
            return (
                PressAnswer::Private(String::from("Only the approver can decide this request.")),
                None,
            );
        }
        match self.decide(id, &choice) {
            Ok(Ok(record)) => {
                let done = match choice {
                    Choice::Approve => format!("Approved request #{id}. It runs now."),
                    Choice::Deny(_) => format!("Denied request #{id}."),
                };
                (PressAnswer::Update(done), Some(record))
            }
            Ok(Err(text)) => (PressAnswer::Update(text), None),
            Err(error) => {
                tracing::error!(error = %format!("{error:#}"), "a button decision failed");
                (
                    PressAnswer::Private(format!("The decision did not go through: {error:#}")),
                    None,
                )
            }
        }
    }

    /// Drives the run on after a press. The approver gets the answer of a
    /// CLI requester, because no `lg approve` waits for it.
    pub(super) async fn resume_after_press(
        &mut self,
        record: &ApprovalRecord,
        service: Service,
        channel: &str,
    ) {
        match self.resume(record).await {
            Ok(Response::Reply { text, .. } | Response::NoAnswer { reason: text }) => {
                // `resume` answers only a CLI requester, so the approval
                // has one kept answer at most.
                let answer = KeptAnswer {
                    approval: record.id,
                    service: service.name().to_owned(),
                    channel: channel.to_owned(),
                    text,
                    failed: 0,
                };
                let now_ms = (self.clock)().as_millisecond();
                let kept = self
                    .approval_store()
                    .map_err(anyhow::Error::msg)
                    .and_then(|stores| {
                        stores.keep_answer(&answer, now_ms)?;
                        Ok(stores)
                    });
                let chats = Arc::clone(&self.chats);
                match kept {
                    Ok(stores) => {
                        if let Err(error) = send_kept(&stores, &chats, &answer, now_ms).await {
                            tracing::error!(error = %format!("{error:#}"), "a kept answer did not save");
                        }
                    }
                    Err(error) => {
                        // A plain send is the last chance of an answer that
                        // the store does not keep.
                        tracing::error!(error = %format!("{error:#}"), "the answer of a request was not kept");
                        if let Err(error) = chats.send(service, channel, &answer.text).await {
                            tracing::warn!(%error, "the answer of a request did not go out");
                        }
                    }
                }
            }
            Ok(_) => {}
            Err(error) => {
                tracing::error!(error = %format!("{error:#}"), "driving after a decision failed");
            }
        }
    }

    /// Sends each kept answer that is due. A failed send logs, and its
    /// answer waits for its next try.
    pub(super) async fn send_kept_answers(&mut self) {
        let Some(stores) = self.approvals.clone() else {
            return;
        };
        let chats = Arc::clone(&self.chats);
        let now_ms = (self.clock)().as_millisecond();
        let due = match stores.due_answers(now_ms) {
            Ok(due) => due,
            Err(error) => {
                tracing::error!(%error, "the kept answers could not be read");
                return;
            }
        };
        for answer in due {
            if let Err(error) = send_kept(&stores, &chats, &answer, now_ms).await {
                tracing::error!(error = %format!("{error:#}"), "a kept answer did not save");
            }
        }
    }

    /// The time of the next try of a kept answer, in epoch milliseconds.
    pub(super) fn next_answer_ms(&self) -> Option<i64> {
        self.approvals
            .as_ref()?
            .next_answer_ms()
            .unwrap_or_else(|error| {
                tracing::warn!(%error, "the next try of a kept answer could not be read");
                None
            })
    }

    /// Runs the held chat messages, one at a time, until a request waits
    /// again.
    pub(super) async fn release_held(&mut self) {
        // zerg holds the relayed messages, and brings them once it hears.
        #[cfg(feature = "chat-relay")]
        if self.waiting.is_none() && std::mem::take(&mut self.relay_held) {
            self.chats.release_relay();
        }
        while self.waiting.is_none() {
            let Some((service, message)) = self.held.pop_front() else {
                return;
            };
            let outgoing = match self.chat(service, &message).await {
                Ok(Some(outgoing)) => outgoing,
                Ok(None) => continue,
                Err(error) => {
                    tracing::error!(error = %format!("{error:#}"), "a held message failed");
                    continue;
                }
            };
            let chats = Arc::clone(&self.chats);
            if let Err(error) = chats
                .send(service, &outgoing.channel_id, &outgoing.text)
                .await
            {
                // The cursor stays, so the next reconnect reads it again.
                tracing::warn!(%error, "a held reply did not go out");
                continue;
            }
            if let Some(sender) = outgoing.track
                && let Err(error) =
                    self.delivered(&sender, &outgoing.channel_id, &outgoing.message_id)
            {
                tracing::error!(error = %format!("{error:#}"), "the delivery cursor did not save");
            }
        }
    }
}

/// Why nothing can wait for approval in a daemon with no store for it.
const NO_APPROVALS: &str = "no call waits for approval in this daemon: it has no [sandbox] \
     section, and its tools cannot complete a flow rule";

/// The open records of `stores`, for `lg approvals` and the pages.
pub(super) fn approval_list(stores: Option<&SqliteStores>) -> Result<Response> {
    let Some(stores) = stores else {
        // A listing with nothing that can wait is off, not broken.
        return Ok(Response::Off {
            message: String::from(NO_APPROVALS),
        });
    };
    let entries = stores
        .open_approvals()?
        .into_iter()
        .filter(|record| record.verdict.is_none())
        .map(|record| {
            let text = approvals::describe(&record);
            // A call that the reviewer left to the owner says why.
            let text = match record.reason.split_once(approvals::REVIEW_UNSURE) {
                Some((_, why)) => format!("The reviewer is unsure: {why}\n{text}"),
                None => text,
            };
            ApprovalEntry {
                id: record.id,
                tool: record.tool,
                text,
            }
        })
        .collect();
    Ok(Response::Approvals { entries })
}
