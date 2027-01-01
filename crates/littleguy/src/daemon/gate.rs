//! The approval flow of the daemon.
//!
//! The engine sends a notice before a call waits, and the delivery keeps it
//! as a record (`crate::notices`). After each drive, [`Daemon::settle`]
//! compares the wait of the run with the open records. A record whose wait
//! ended closes, and its answer goes to the requester. The record of a new
//! wait takes the requester, and the approver gets a direct message. A
//! decision sends the engine signal, then drives the run on.
//!
//! The store keeps each chat answer of an approval until a send works.
//! Each tick sends the answers that are due (ADR
//! `a-lost-answer-goes-out-again`).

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
use littleguy_stores::{ApprovalRecord, Notice, SqliteStores, Verdict};
use serde_json::Value;

use super::{Daemon, whose};
use crate::approvals::{self, Choice, Press, Requester};
use crate::chats::Chats;
use crate::protocol::{ApprovalEntry, ConnectNeed, Response};

/// The reason of a placeholder record, for a wait with no engine notice.
/// The engine sends none for an old history, for a notice over its cap, or
/// when the delivery fails.
const UNRECORDED: &str = "the engine sent no notice for this wait";

/// The answer to a button press, sent before any slow work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PressAnswer {
    /// Replace the message, and take its buttons away.
    Update(String),
    /// Tell only the presser. The buttons stay.
    Private(String),
}

/// The signal of the request that a run waits on, if any: an approval, or
/// a connect (ADR `a-call-waits-for-a-connect`).
type Wait = Option<String>;

/// A request that the run of the assistant waits on now.
pub(super) struct Waiting {
    /// The store of the requests.
    pub(super) stores: Arc<SqliteStores>,
    /// The record of the request.
    pub(super) record: ApprovalRecord,
    /// The signal that ends the wait.
    pub(super) signal: String,
    /// The run that waits.
    pub(super) exec: autumn_harvest::ExecutionId,
}

/// Whether only the owner can decide `record`, because it holds a question
/// that the reviewer of `approve = "auto"` cannot judge.
#[cfg(feature = "reversibility")]
fn owner_decides(record: &ApprovalRecord) -> bool {
    crate::undo_steps::owner_decides(&record.reason)
}

/// A build without reversibility never asks such a question.
#[cfg(not(feature = "reversibility"))]
const fn owner_decides(_record: &ApprovalRecord) -> bool {
    false
}

/// The wait of `run`. Only an approval and a connect count.
fn wait_of(run: Option<&RunState>) -> Wait {
    match run {
        Some(RunState::WaitingSignal(signal))
            if approval_call_id(signal).is_some() || approvals::is_connect_signal(signal) =>
        {
            Some(signal.clone())
        }
        _ => None,
    }
}

/// The channel prefix of a kept answer to a user rather than to a
/// channel. Each try opens the direct message channel of the user.
const USER_CHANNEL: &str = "user:";

/// Sends `answer` on `service` to its channel, or to the user that a
/// [`USER_CHANNEL`] channel names. A later try sends only the parts that did
/// not go out.
async fn send_answer(
    chats: &Chats,
    service: Service,
    answer: &KeptAnswer,
) -> Result<(), ChannelError> {
    let key = format!("answer:{}", answer.approval);
    let text = &answer.text;
    match answer.channel.strip_prefix(USER_CHANNEL) {
        Some(id) => chats.send_to_user(&key, service, id, text).await,
        None => chats.send_once(&key, service, &answer.channel, text).await,
    }
}

/// The sent-report key of the notice of `id`.
fn notice_key(id: i64, approver: Option<&SenderId>) -> String {
    let recipient = approver.map_or("", SenderId::as_str);
    format!("approval-notice:{id}:{recipient}")
}

/// Keeps `answer` in `stores`, closes its approval, then sends it on
/// `service` as its first try at `now_ms`.
///
/// # Errors
///
/// Returns an error when the store fails.
async fn deliver(
    stores: &SqliteStores,
    chats: &Chats,
    service: Service,
    answer: KeptAnswer,
    now_ms: i64,
) -> Result<()> {
    let answer = KeptAnswer { tries: 1, ..answer };
    // The row holds the next try before the send. So a failed write after
    // the send does not repeat the send at each tick.
    let next_ms = answer_retry::next_try_ms(now_ms, 1).unwrap_or(now_ms);
    // The keep comes before the close. So a crash after the close does not
    // lose the answer.
    stores.keep_answer(&answer, next_ms)?;
    stores.close_approval(answer.approval)?;
    send_once(stores, chats, service, &answer).await?;
    Ok(())
}

/// Sends the kept `answer` on `service` again at `now_ms`, as one more
/// try. Returns whether the chat refused the send.
///
/// # Errors
///
/// Returns an error when the store fails.
async fn send_kept(
    stores: &SqliteStores,
    chats: &Chats,
    service: Service,
    answer: &KeptAnswer,
    now_ms: i64,
) -> Result<bool> {
    let tries = answer.tries.saturating_add(1);
    let answer = KeptAnswer {
        tries,
        ..answer.clone()
    };
    if let Some(next_ms) = answer_retry::next_try_ms(now_ms, tries) {
        // The row holds the next try before the send, as in `deliver`.
        stores.set_answer_try(answer.approval, tries, next_ms)?;
        return send_once(stores, chats, service, &answer).await;
    }
    // This is the last try. The row goes before the send, so this send
    // occurs one time only.
    stores.drop_answer(answer.approval)?;
    let sent = send_answer(chats, service, &answer).await;
    if let Err(error) = &sent {
        tracing::warn!(%error, approval = answer.approval, tries, "the answer of a request did not go out, and the tries stop");
    }
    Ok(sent.is_err())
}

/// Sends `answer` on `service`. Its row holds its next try. A send that
/// works deletes the row. Returns whether the chat refused the send.
///
/// # Errors
///
/// Returns an error when the store fails.
async fn send_once(
    stores: &SqliteStores,
    chats: &Chats,
    service: Service,
    answer: &KeptAnswer,
) -> Result<bool> {
    let id = answer.approval;
    let tries = answer.tries;
    match send_answer(chats, service, answer).await {
        Ok(()) => {
            stores.drop_answer(id)?;
            Ok(false)
        }
        // After a start, the chat client can be off for a short time. This
        // is not a fault.
        Err(error @ ChannelError::Off(_)) => {
            tracing::debug!(%error, approval = id, tries, "the chat client is off, so the answer of a request waits for its next try");
            Ok(true)
        }
        Err(error) => {
            tracing::warn!(%error, approval = id, tries, "the answer of a request did not go out, and waits for its next try");
            Ok(true)
        }
    }
}

/// Closes `record`, whose wait ended, and sends its answer to a chat
/// requester. `lg approve` reads the answer of a CLI requester itself.
/// `state` reads the assistant, `waited` tells which answer belongs to the
/// request, and `chats` sends the answer.
async fn finish(
    stores: &SqliteStores,
    record: &ApprovalRecord,
    waited: Option<&whose::Waited>,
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
    // A state that does not read gives the answer below. The approval
    // still closes, so a broken state does not stop each later tick.
    let state = state.await.unwrap_or_else(|error| {
        tracing::warn!(%error, approval = record.id, "the state of a request did not read");
        None
    });
    let answer = state
        .as_ref()
        .map(|state| whose::of_request(record, waited, state));
    let answer = match answer {
        Some(Response::Reply { text, .. }) => text,
        Some(Response::NoAnswer { reason }) => {
            format!("Request #{} ended without an answer: {reason}.", record.id)
        }
        _ => format!("Request #{} ended without an answer.", record.id),
    };
    let answer = KeptAnswer {
        approval: record.id,
        service: service.name().to_owned(),
        channel,
        text: answer,
        tries: 0,
    };
    deliver(stores, chats, service, answer, now_ms).await
}

/// Sends the notice of `record` to `approver`. A connect request carries
/// `link`, a fresh connect link, when the daemon made one. An approval
/// carries what `extras` offers. The notice of a side thread starts with
/// `asker`, which names it. Returns whether the notice is done: sent,
/// or not needed because nobody gets one.
async fn notify(
    approver: Option<SenderId>,
    chats: &Chats,
    record: &ApprovalRecord,
    link: Option<&str>,
    extras: &approvals::Extras,
    asker: Option<&str>,
) -> bool {
    let connect = approvals::is_connect(record);
    let Some(approver) = approver else {
        if connect {
            tracing::info!(
                approval = record.id,
                integration = approvals::connect_integration(record).unwrap_or_default(),
                "a call waits for a connect: run `lg connect`, or `lg deny` to go on without it"
            );
        } else {
            tracing::info!(
                approval = record.id,
                "a request waits: run `lg approvals`, then `lg approve` or `lg deny`"
            );
        }
        return true;
    };
    let (text, buttons) = if connect {
        (
            approvals::connect_notice(record, link),
            approvals::connect_buttons(record.id).to_vec(),
        )
    } else {
        (
            approvals::notice(record, extras),
            approvals::buttons_for(record, extras),
        )
    };
    let text = match asker {
        Some(asker) => format!("{asker}:\n{text}"),
        None => text,
    };
    // The chat client arrives after the open. A later settle tries again.
    let sent = chats.dm(&approver, &text, &buttons).await;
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

/// A fresh connect link for the connect request `record`, for its notice.
/// A link that `connections` cannot make leaves the notice with
/// `lg connect`.
#[cfg(feature = "oauth")]
async fn connect_link(
    connections: Option<&crate::oauth::Connections>,
    record: &ApprovalRecord,
) -> Option<String> {
    let integration = approvals::connect_integration(record)?;
    match connections?.connect(integration).await {
        Ok(link) => Some(link),
        Err(error) => {
            tracing::warn!(error = %format!("{error:#}"), approval = record.id, "no connect link for the notice");
            None
        }
    }
}

/// Keeps `text`, the answer of the CLI request `record`, for `approver`,
/// and sends it as its first try at `now_ms`. A failed send goes out again
/// at a later tick, as the answer after a press does. With no approver,
/// `lg history` shows the answer.
#[cfg(any(feature = "google", feature = "api", feature = "thread-connects"))]
async fn tell_approver(
    approver: Option<SenderId>,
    stores: &SqliteStores,
    chats: &Chats,
    record: &ApprovalRecord,
    text: &str,
    now_ms: i64,
) {
    let Some((service, id)) = approver
        .as_ref()
        .and_then(|approver| Service::split_sender(approver.as_str()))
    else {
        tracing::info!(
            approval = record.id,
            "a connect ended a request of `lg chat`: `lg history` shows the answer"
        );
        return;
    };
    let answer = KeptAnswer {
        approval: record.id,
        service: service.name().to_owned(),
        channel: format!("{USER_CHANNEL}{id}"),
        text: text.to_owned(),
        tries: 0,
    };
    if let Err(error) = deliver(stores, chats, service, answer, now_ms).await {
        tracing::error!(error = %format!("{error:#}"), approval = record.id, "the store failed on the answer after a connect");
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
    /// answer goes to its requester. The record of a new wait takes
    /// `requester`. With `approve = "auto"`, the reviewer decides it first,
    /// and the run goes on until a call waits for the owner. The approver
    /// gets one direct message. Returns the request that the run waits on.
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
                if matches!(self.workspace_check, super::WorkspaceCheck::AfterApproval) {
                    let state = Box::pin(sqlite::state(&self.rt, self.assistant())).await?;
                    Box::pin(self.check_workspace(state.as_ref())).await;
                }
                return Ok(None);
            };
            let id = record.id;
            // A wait that this process saw before has its goal already.
            if self.waiting != Some(id) {
                self.keep_goal(&stores, id).await?;
            }
            // Only the owner can connect an account, and the reviewer
            // cannot approve a call that a person can only deny.
            let connect = approvals::is_connect(&record);
            if !connect
                && !approvals::deny_only(&record)
                && !owner_decides(&record)
                && let Some(next) = self.reviewed(&record).await?
            {
                wait = next;
                continue;
            }
            // The reviewer may have noted why the owner decides.
            let record = stores.approval(id)?.unwrap_or(record);
            let key = notice_key(id, self.approver.now().as_ref());
            #[cfg(feature = "thread-notices")]
            {
                self.checked_notice = Some(key.clone());
            }
            if !stores.was_sent(&key)? {
                #[cfg(feature = "oauth")]
                let link = if connect {
                    connect_link(self.connections.as_ref(), &record).await
                } else {
                    None
                };
                #[cfg(not(feature = "oauth"))]
                let link: Option<String> = None;
                #[cfg(feature = "thread-notices")]
                let asker = self.asker();
                #[cfg(not(feature = "thread-notices"))]
                let asker: Option<String> = None;
                let extras = self.extras(&stores, &record);
                // A reload can change the recipient while we make the link.
                let approver = self.approver.now();
                let current = notice_key(id, approver.as_ref());
                let chats = Arc::clone(&self.chats);
                let (link, asker) = (link.as_deref(), asker.as_deref());
                #[cfg(feature = "thread-notices")]
                {
                    self.checked_notice = Some(current.clone());
                }
                if (current == key || !stores.was_sent(&current)?)
                    && notify(approver, &chats, &record, link, &extras, asker).await
                {
                    stores.mark_sent(&current)?;
                }
            }
            self.waiting = Some(id);
            return Ok(Some(id));
        }
    }

    /// Keeps the goal of the run that waits on the record `id`, so a restart
    /// does not lose it (ADR `a-provider-call-says-why`).
    ///
    /// # Errors
    ///
    /// Returns an error when the store or the runtime fails.
    #[expect(
        clippy::needless_pass_by_ref_mut,
        reason = "the job loop future must be Send, and the daemon is not Sync"
    )]
    async fn keep_goal(&mut self, stores: &SqliteStores, id: i64) -> Result<()> {
        // The state query is a large future, so it lives on the heap.
        let state = Box::pin(sqlite::state(&self.rt, self.routing.assistant())).await?;
        let goal = state.and_then(|state| {
            let run = super::run_id(&state, state.segments);
            self.kit.presence.goals.of(&run)
        });
        if let Some(goal) = goal {
            stores.keep_approval_goal(id, &goal)?;
        }
        Ok(())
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

    /// Closes each open record that is not the record of `wait` in the
    /// current run, and gives the record of `wait` to `requester`. Returns
    /// that record.
    ///
    /// # Errors
    ///
    /// Returns an error when the store or the runtime fails.
    async fn claim(
        &mut self,
        stores: &Arc<SqliteStores>,
        wait: Wait,
        requester: Option<&Requester>,
    ) -> Result<Option<ApprovalRecord>> {
        let run = sqlite::current_run(&self.rt, self.routing.assistant())?
            .map(|exec| exec.to_string())
            .unwrap_or_default();
        for record in stores.unclosed_approvals()? {
            let of_run = record.execution.as_ref().is_none_or(|exec| *exec == run);
            if !(of_run && wait.is_some() && wait == record.signal) {
                // An op ends its run (ADR 0035). So while the same run waits
                // again, the op goes on, and it has no answer yet.
                if of_run && wait.is_some() {
                    stores.close_approval(record.id)?;
                    continue;
                }
                #[cfg(feature = "reversibility")]
                if let Some(previous) = &record.execution
                    && !of_run
                {
                    self.carry_answers(stores, previous, &run)?;
                }
                if let Some(Requester::Chat(service, channel)) =
                    Requester::decode(record.requester.as_deref())
                    && !self.may_answer(service, &channel)
                {
                    tracing::info!(
                        approval = record.id,
                        "the requester lost its access, so it gets no answer"
                    );
                    stores.close_approval(record.id)?;
                    continue;
                }
                let state = sqlite::state(&self.rt, self.routing.assistant());
                let waited = self.waited.clone();
                let chats = Arc::clone(&self.chats);
                let now_ms = (self.clock)().as_millisecond();
                // The state query is a large future, so it lives on the heap.
                Box::pin(finish(
                    stores,
                    &record,
                    waited.as_ref(),
                    state,
                    &chats,
                    now_ms,
                ))
                .await?;
            }
        }
        let Some(signal) = wait else {
            self.waiting = None;
            return Ok(None);
        };
        if approvals::is_connect_signal(&signal) {
            self.record_connect(stores, &signal, &run)?;
        }
        let requester = requester.map(Requester::encode);
        if let Some(record) = stores.claim_wait(&signal, &run, requester.as_deref())? {
            self.note_wait(record.id).await;
            return Ok(Some(record));
        }
        // A wait with no notice still needs an answer, and it can only be
        // denied. A run waits on a signal once, so the run and the signal
        // make a key of their own.
        stores.record_notice(&Notice {
            key: &format!("unrecorded:{run}:{signal}"),
            execution: &run,
            signal: &signal,
            tool: "unknown",
            arguments: &Value::Null,
            truncated: false,
            reason: UNRECORDED,
        })?;
        let record = stores
            .claim_wait(&signal, &run, requester.as_deref())?
            .context("the approval record did not save")?;
        self.note_wait(record.id).await;
        Ok(Some(record))
    }

    /// Notes where the assistant stands while its op waits on request `id`,
    /// once for each request. A state that does not read leaves no note, and
    /// then the transcript gives the answer.
    async fn note_wait(&mut self, id: i64) {
        if self
            .waited
            .as_ref()
            .is_some_and(|waited| waited.approval == id)
        {
            return;
        }
        let state = sqlite::state(&self.rt, self.routing.assistant());
        self.waited = match Box::pin(state).await {
            Ok(state) => Some(whose::Waited {
                approval: id,
                before: state
                    .as_ref()
                    .filter(|state| state.segments > 0)
                    .map(whose::Mark::of),
            }),
            Err(error) => {
                tracing::warn!(%error, approval = id, "the state before a request did not read");
                None
            }
        };
    }

    /// Records the connect wait on `signal` of the run `run`, unless a
    /// record holds it already. The record names the tool, the integration
    /// and the reason from the notice of the wait. The request of the wait
    /// holds no link, so the record holds none either.
    ///
    /// # Errors
    ///
    /// Returns an error when the store or the runtime fails.
    fn record_connect(&self, stores: &SqliteStores, signal: &str, run: &str) -> Result<()> {
        let held = stores.open_approvals()?.iter().any(|record| {
            record.signal.as_deref() == Some(signal)
                && record.execution.as_deref().is_none_or(|exec| exec == run)
        });
        if held {
            return Ok(());
        }
        let notice = match sqlite::current_run(&self.rt, self.routing.assistant())? {
            Some(exec) => sqlite::pending_authorizations(&self.rt, exec)?
                .into_iter()
                .find(|wait| wait.signal == signal)
                .and_then(|wait| wait.notice),
            None => None,
        };
        let (tool, arguments, reason) = match notice {
            Some(notice) => (
                notice.tool,
                approvals::connect_arguments(&notice.request.integration),
                notice
                    .request
                    .reason
                    .unwrap_or_else(|| String::from(approvals::CONNECT_REASON)),
            ),
            // A notice over the input cap names nothing. The owner can
            // still answer the wait.
            None => (
                String::from("unknown"),
                Value::Null,
                String::from(approvals::CONNECT_REASON),
            ),
        };
        stores.record_notice(&Notice {
            key: &approvals::connect_key(run, signal),
            execution: run,
            signal,
            tool: &tool,
            arguments: &arguments,
            truncated: false,
            reason: &reason,
        })?;
        Ok(())
    }

    /// The connect request that the run waits on, if it waits on one that
    /// is not decided.
    #[cfg(any(feature = "google", feature = "api", feature = "thread-connects"))]
    pub(super) fn waiting_connect(&self) -> Option<ApprovalRecord> {
        let id = self.waiting?;
        let record = self.approvals.as_ref()?.approval(id).ok()??;
        (approvals::is_connect(&record) && record.verdict.is_none() && !record.closed)
            .then_some(record)
    }

    /// Answers `Connected` to the connect request that the run waits on,
    /// once the owner has a connection of its integration, and drives the
    /// run on. A store that does not read leaves the wait for the next
    /// tick.
    #[cfg(any(feature = "google", feature = "api"))]
    pub(super) async fn answer_connect(&mut self) {
        let Some(record) = self.waiting_connect() else {
            return;
        };
        let Some(integration) = approvals::connect_integration(&record) else {
            return;
        };
        let Some(connections) = self.connections.as_ref() else {
            return;
        };
        match connections.has_connection(integration).await {
            Ok(true) => {}
            Ok(false) => return,
            Err(error) => {
                tracing::warn!(error = %format!("{error:#}"), approval = record.id, "the connections did not read");
                return;
            }
        }
        tracing::info!(
            approval = record.id,
            integration,
            "the owner connected, so the call goes on"
        );
        // No `lg approve` waits for the answer of a CLI requester, so the
        // approver gets it, as after a press.
        if let Some(text) = self.go_on_connected(&record).await {
            self.tell_connected(&record, &text).await;
        }
    }

    /// Answers `Connected` to the connect request `record`, and drives the
    /// run on. Returns the answer of a CLI requester.
    #[cfg(any(feature = "google", feature = "api", feature = "thread-connects"))]
    pub(super) async fn go_on_connected(&mut self, record: &ApprovalRecord) -> Option<String> {
        match self.decide(record.id, &Choice::Approve) {
            Ok(Ok(record)) => self.resume_pressed(&record).await,
            Ok(Err(text)) => {
                tracing::warn!(
                    approval = record.id,
                    text,
                    "the connect answer did not go through"
                );
                None
            }
            Err(error) => {
                tracing::error!(error = %format!("{error:#}"), "the connect answer failed");
                None
            }
        }
    }

    /// Gives the approver `text`, the answer after the connect request
    /// `record`.
    #[cfg(any(feature = "google", feature = "api", feature = "thread-connects"))]
    #[expect(
        clippy::needless_pass_by_ref_mut,
        reason = "the job loop future must be Send, and the daemon is not Sync"
    )]
    pub(super) async fn tell_connected(&mut self, record: &ApprovalRecord, text: &str) {
        let Some(stores) = self.approvals.clone() else {
            return;
        };
        let approver = self.approver.now();
        let chats = Arc::clone(&self.chats);
        let now_ms = (self.clock)().as_millisecond();
        tell_approver(approver, &stores, &chats, record, text, now_ms).await;
    }

    /// A build with no tool that can ask has no connect to answer.
    #[cfg(not(any(feature = "google", feature = "api")))]
    #[expect(
        clippy::unused_async,
        clippy::needless_pass_by_ref_mut,
        reason = "it stands in for the check of the api and google features"
    )]
    pub(super) async fn answer_connect(&mut self) {}

    /// The answer to a requester whose op waits on request `id`.
    pub(super) fn waiting_response(&self, id: i64) -> Response {
        Response::Waiting {
            approval: id,
            connect: self.connect_need(id),
        }
    }

    /// The answer to a requester while the assistant waits on request `id`.
    pub(super) fn busy_response(&self, id: i64) -> Response {
        Response::Busy {
            approval: id,
            connect: self.connect_need(id),
        }
    }

    /// The account that request `id` waits for, if it is a connect request.
    /// A record that does not read counts as an approval.
    fn connect_need(&self, id: i64) -> Option<ConnectNeed> {
        let record = self.approvals.as_ref()?.approval(id).ok()??;
        approvals::connect_need(&record)
    }

    /// The text that tells the requester of request `id` to wait.
    pub(super) fn waiting_text(&self, id: i64) -> String {
        self.approvals
            .as_ref()
            .and_then(|stores| stores.approval(id).ok().flatten())
            .filter(approvals::is_connect)
            .map_or_else(
                || approvals::waiting_text(id),
                |record| approvals::connect_waiting_text(&record),
            )
    }

    /// Request `id`, when the run of the assistant waits on it now, or the
    /// text for the person when it does not.
    ///
    /// # Errors
    ///
    /// Returns an error when the store or the runtime fails.
    pub(super) fn waiting_request(&self, id: i64) -> Result<Result<Waiting, String>> {
        let stores = match self.approval_store() {
            Ok(stores) => stores,
            Err(text) => return Ok(Err(text)),
        };
        let Some(record) = stores.approval(id)? else {
            return Ok(Err(format!("no request #{id}")));
        };
        if let Some(over) = why_over(&record) {
            return Ok(Err(over));
        }
        let Some(signal) = record.signal.clone() else {
            return Ok(Err(format!("request #{id} does not wait")));
        };
        let exec = sqlite::current_run(&self.rt, self.routing.assistant())?
            .context("the assistant has no running run")?;
        // A record of an earlier run must not answer the wait of this run.
        if record
            .execution
            .as_ref()
            .is_some_and(|run| *run != exec.to_string())
        {
            return Ok(Err(format!("request #{id} does not wait")));
        }
        Ok(Ok(Waiting {
            stores,
            record,
            signal,
            exec,
        }))
    }

    /// What the owner can do on `record` beside the decision (ADR
    /// `the-owner-undoes-a-step`). A history that does not read offers
    /// nothing, so it never stops the notice.
    #[cfg(feature = "reversibility")]
    fn extras(&self, stores: &SqliteStores, record: &ApprovalRecord) -> approvals::Extras {
        super::reversibility::extras(&self.kit.config, stores, record, |exec| {
            Ok(self.rt.load_history(exec)?)
        })
    }

    /// A build without reversibility offers only the decision.
    #[cfg(not(feature = "reversibility"))]
    #[expect(
        clippy::unused_self,
        reason = "the build with reversibility reads the history of the run"
    )]
    fn extras(&self, _stores: &SqliteStores, _record: &ApprovalRecord) -> approvals::Extras {
        approvals::Extras::default()
    }

    /// Undo needs the feature `reversibility`.
    #[cfg(not(feature = "reversibility"))]
    #[expect(
        clippy::unused_self,
        clippy::unnecessary_wraps,
        clippy::needless_pass_by_ref_mut,
        reason = "it stands in for the undo of the reversibility feature"
    )]
    pub(super) fn undo(
        &mut self,
        _id: Option<i64>,
        _call: &str,
        _by: &str,
    ) -> Result<Result<String, String>> {
        Ok(Err(crate::features::missing("undo", "reversibility")))
    }

    /// An unknown outcome needs the feature `reversibility`.
    #[cfg(not(feature = "reversibility"))]
    #[expect(
        clippy::unused_self,
        clippy::unnecessary_wraps,
        clippy::needless_pass_by_ref_mut,
        reason = "it stands in for the answer of the reversibility feature"
    )]
    pub(super) fn reconcile(
        &mut self,
        _id: i64,
        _happened: crate::protocol::Happened,
        _by: &str,
    ) -> Result<Result<String, String>> {
        Ok(Err(crate::features::missing(
            "an unknown outcome",
            "reversibility",
        )))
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
        let Waiting {
            stores,
            record,
            signal,
            exec,
        } = match self.waiting_request(id)? {
            Ok(waiting) => waiting,
            Err(text) => return Ok(Err(text)),
        };
        if approvals::is_connect(&record) {
            sqlite::authorize(
                &mut self.rt,
                exec,
                &signal,
                &approvals::connect_answer(choice),
            )?;
        } else {
            let payload = match approvals::payload(&record, choice) {
                Ok(payload) => payload,
                Err(text) => return Ok(Err(text)),
            };
            sqlite::decide(&mut self.rt, exec, &signal, &payload)?;
        }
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
        if let Some(state) = sqlite::state(&self.rt, &id).await? {
            self.watch_the_waiting_run(&state);
            // After a restart, the approved call still says what its run
            // is for (ADR `a-provider-call-says-why`).
            if let Some(stores) = &self.approvals
                && let Some(goal) = stores.approval_goal(record.id)?
            {
                let run = super::run_id(&state, state.segments);
                self.kit.presence.goals.restore(&run, goal);
            }
        }
        // The op still waits here, so the note holds after a restart too.
        Box::pin(self.note_wait(record.id)).await;
        let run = self.drive_op(&id).await?;
        // A tick that ran in this drive can bring news. Keep it before an
        // early return.
        if let Some(state) = sqlite::state(&self.rt, &id).await? {
            super::keep_news(&self.kit, &state.transcript);
        }
        let requester = Requester::decode(record.requester.as_deref());
        if let Some(next) = self.settle(run.as_ref(), requester.as_ref()).await? {
            return Ok(self.waiting_response(next));
        }
        // The message op that waited has ended, so its loads count now
        // (ADR `a-gate-picks-the-context`).
        #[cfg(feature = "gate")]
        if let Some((routed, message, asked)) = self.kit.gate_waiting.take() {
            let state = sqlite::state(&self.rt, &id).await?;
            self.record_loads(&routed, state.as_ref(), (&message, &asked));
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
        Ok(state.map_or_else(
            || super::answer_of(None, ""),
            |state| whose::of_request(record, self.waited.as_ref(), &state),
        ))
    }

    /// Notes that a person watches the run that waits, because the owner has
    /// just answered it. It can be a heartbeat, and after a restart no
    /// policy asked about it yet. Without the note, its approved write would
    /// go through the read grant (ADR `calls-through-a-grant`). The policy
    /// notes the run again at its next call.
    fn watch_the_waiting_run(&self, state: &autumn_harvest_agent::AgentState) {
        let run = super::run_id(state, state.segments);
        let held = self.kit.presence.held.holds(&run);
        self.kit.presence.watched.note(&run, !held);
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
        let Some(press) = Press::parse(custom_id) else {
            return (
                PressAnswer::Private(String::from("This button is not one of mine.")),
                None,
            );
        };
        if !self.approver.is(user) {
            tracing::warn!(%user, approval = press.id(), "a stranger pressed an approval button");
            return (not_the_approver(), None);
        }
        let (choice, id) = match press {
            Press::Decide(choice, id) => (choice, id),
            // The request still waits for its decision, so its buttons stay.
            Press::Undo { id, call } => {
                return (private(self.undo(Some(id), &call, user.as_str())), None);
            }
            Press::Happened { id, happened } => {
                return (private(self.reconcile(id, happened, user.as_str())), None);
            }
        };
        match self.decide(id, &choice) {
            Ok(Ok(record)) => {
                let done = match choice {
                    Choice::Approve if approvals::is_connect(&record) => {
                        format!("Request #{id} goes on. The call checks the connection again.")
                    }
                    Choice::Deny(_) if approvals::is_connect(&record) => {
                        format!("Skipped request #{id}. I go on without the account.")
                    }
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
        if let Some(text) = self.resume_pressed(record).await {
            self.tell_presser(record, service, channel, text).await;
        }
    }

    /// Drives the run on after a press. Returns the answer of a CLI
    /// requester, which no `lg approve` waits for.
    pub(super) async fn resume_pressed(&mut self, record: &ApprovalRecord) -> Option<String> {
        match self.resume(record).await {
            Ok(Response::Reply { text, .. } | Response::NoAnswer { reason: text }) => Some(text),
            Ok(_) => None,
            Err(error) => {
                tracing::error!(error = %format!("{error:#}"), "driving after a decision failed");
                None
            }
        }
    }

    /// Sends `text`, the answer of the CLI request `record`, to the chat
    /// `channel` of the press. `resume` answers only a CLI requester, so the
    /// approval has one kept answer at most.
    #[expect(
        clippy::needless_pass_by_ref_mut,
        reason = "the job loop future must be Send, and the daemon is not Sync"
    )]
    pub(super) async fn tell_presser(
        &mut self,
        record: &ApprovalRecord,
        service: Service,
        channel: &str,
        text: String,
    ) {
        let answer = KeptAnswer {
            approval: record.id,
            service: service.name().to_owned(),
            channel: channel.to_owned(),
            text,
            tries: 0,
        };
        let now_ms = (self.clock)().as_millisecond();
        let chats = Arc::clone(&self.chats);
        let kept = match self.approval_store() {
            Ok(stores) => deliver(&stores, &chats, service, answer.clone(), now_ms).await,
            Err(text) => Err(anyhow::Error::msg(text)),
        };
        if let Err(error) = kept {
            tracing::error!(error = %format!("{error:#}"), "the store failed on the answer of a request");
            // A plain send is the last chance of an answer that the store
            // does not keep.
            if let Err(error) = send_answer(&chats, service, &answer).await {
                tracing::warn!(%error, "the answer of a request did not go out");
            }
        }
    }

    /// The key of the pending notice that did not go out, if any.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails.
    #[cfg(feature = "thread-notices")]
    pub(super) fn unsent_notice(&self) -> Result<Option<String>> {
        let (Some(id), Some(stores)) = (self.waiting, &self.approvals) else {
            return Ok(None);
        };
        let key = notice_key(id, self.approver.now().as_ref());
        Ok((!stores.was_sent(&key)?).then_some(key))
    }

    /// Sends each kept answer that is due. The daemon logs a failed send,
    /// and the answer waits for its next try. The future holds no borrow
    /// of the daemon.
    pub(super) fn send_kept_answers(&self) -> impl Future<Output = ()> + Send + use<> {
        let stores = self.approvals.clone();
        let chats = Arc::clone(&self.chats);
        let now_ms = (self.clock)().as_millisecond();
        // The reads come before the future, which holds no borrow. Each
        // answer comes with whether its chat may still get it.
        let due: Vec<(KeptAnswer, bool)> = stores
            .as_ref()
            .map_or_else(|| Ok(Vec::new()), |stores| stores.due_answers(now_ms))
            .unwrap_or_else(|error| {
                tracing::error!(%error, "the kept answers did not read");
                Vec::new()
            })
            .into_iter()
            .map(|answer| {
                let may = Service::from_name(&answer.service)
                    .is_none_or(|service| self.may_answer(service, &answer.channel));
                (answer, may)
            })
            .collect();
        async move {
            let Some(stores) = stores else {
                return;
            };
            for (answer, may) in due {
                if !may {
                    tracing::info!(
                        approval = answer.approval,
                        "the requester lost its access, so its kept answer goes"
                    );
                    if let Err(error) = stores.drop_answer(answer.approval) {
                        tracing::error!(%error, "the store failed on a kept answer");
                    }
                    continue;
                }
                let Some(service) = Service::from_name(&answer.service) else {
                    tracing::warn!(
                        approval = answer.approval,
                        "a kept answer names no chat service"
                    );
                    if let Err(error) = stores.drop_answer(answer.approval) {
                        tracing::error!(%error, "the store failed on a kept answer");
                    }
                    continue;
                };
                match send_kept(&stores, &chats, service, &answer, now_ms).await {
                    // A chat that refuses one send refuses the next sends
                    // too. So the rest wait, and the job loop does not wait
                    // for each timeout.
                    Ok(true) => return,
                    Ok(false) => {}
                    Err(error) => {
                        tracing::error!(error = %format!("{error:#}"), "the store failed on a kept answer");
                        return;
                    }
                }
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
        // An answer that did not go out belongs to older work, so it goes
        // before the held messages.
        self.send_kept_answers().await;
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
                .send_once(
                    &outgoing.key(service),
                    service,
                    &outgoing.channel_id,
                    &outgoing.text,
                )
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

/// Why no one can decide `record` any more. `None` while it waits.
pub(super) fn why_over(record: &ApprovalRecord) -> Option<String> {
    let id = record.id;
    if record.closed || record.signal.is_none() {
        return Some(format!("request #{id} does not wait"));
    }
    record
        .verdict
        .is_some()
        .then(|| format!("request #{id} is decided already"))
}

/// The answer to a press of a person who is not the approver.
pub(super) fn not_the_approver() -> PressAnswer {
    PressAnswer::Private(String::from("Only the approver can decide this request."))
}

/// The private answer to a press that decides nothing yet.
fn private(noted: Result<Result<String, String>>) -> PressAnswer {
    PressAnswer::Private(match noted {
        Ok(Ok(text) | Err(text)) => text,
        Err(error) => {
            tracing::error!(error = %format!("{error:#}"), "a button request failed");
            format!("It did not go through: {error:#}")
        }
    })
}

/// Why nothing can wait for approval in a daemon with no store for it.
const NO_APPROVALS: &str = "no call waits for approval in this daemon: it has no [sandbox] \
     section, its tools cannot complete a flow rule, and [reversibility] is not enforce";

/// The open records of `stores`, for `lg approvals` and the pages.
/// `extras` finds what the owner can do on each one beside the decision.
pub(super) fn approval_list(
    stores: Option<&SqliteStores>,
    extras: impl Fn(&SqliteStores, &ApprovalRecord) -> approvals::Extras,
) -> Result<Response> {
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
            let approvals::Extras {
                undo,
                undo_asked,
                approval_ends_undo,
                happened,
            } = extras(stores, &record);
            let connect = approvals::connect_need(&record);
            ApprovalEntry {
                id: record.id,
                subthread: None,
                tool: record.tool,
                text,
                undo,
                undo_asked,
                approval_ends_undo,
                happened,
                connect,
            }
        })
        .collect();
    Ok(Response::Approvals { entries })
}
