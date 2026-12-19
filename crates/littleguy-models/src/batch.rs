//! Unattended model calls over the batch API of OpenRouter, at about half
//! the price (ADR `unhurried-turns-go-by-batch`).
//!
//! [`BatchModel`] sends each call as a batch of one request. OpenRouter
//! prices each request of a batch, so a batch of one gets the same price
//! as a large one, and no agent needs to wait for others.
//!
//! A call waits for its batch inside the bounds of the kernel
//! [`littleguy_core::batch_wait`]:
//!
//! - [`Pace`] holds the wait budget of each tick. Each wait spends from
//!   it, so a tool loop of many steps waits the budget once, not once a
//!   step.
//! - The engine bounds one call and retries it. A call waits one slice per
//!   attempt, then yields with a retryable error. The next attempt finds
//!   its batch in the [`BatchBook`] by the digest of the request, so it
//!   waits for the same batch and never sends a second one.
//! - A person who writes raises [`Pace`]. A waiting call then goes live at
//!   once, so the owner never waits for a batch.
//! - A batch that fails, a provider that refuses the batch, or a model with
//!   no batch price goes live. lg logs the reason of each failed batch with
//!   its id. Two refusals of the same kind in a row mark the model refused,
//!   as a refused submit does.
//!
//! A batch that a call leaves runs on, and OpenRouter bills it when it
//! ends: it has no cancel for most providers. So a call that gives up pays
//! about one and a half times the live price. Most batches end in minutes.

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use autumn_harvest_agent::{
    AgentError, AgentModel, BoxFuture, ChatRequest, ChatResponse, ChatRole, ErrorKind, TokenUsage,
};
use littleguy_core::batch_wait::{self, BatchBook, Booked, Next, Outcome, Status};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::Notify;

use crate::http::{error_kind, read_body};
use crate::openai::{OpenAiModel, Provider};

/// The endpoint of each batched request.
const ENDPOINT: &str = "/v1/chat/completions";

/// The poll interval for the first two minutes of a call. Most batches end
/// in that time.
const FIRST_POLL_MS: u64 = 15_000;

/// The poll interval after the first two minutes, as OpenRouter asks.
const LATER_POLL_MS: u64 = 60_000;

/// When a call moves to [`LATER_POLL_MS`].
const FIRST_POLLS_MS: u64 = 120_000;

/// The most characters of a reason that lg keeps.
const REASON_CHARS: usize = 500;

/// The longest that one question to OpenRouter takes. The HTTP client
/// bounds only the connection, so a stalled answer ends here.
const ASK_MS: u64 = 30_000;

/// The pace of the unattended calls of one agent: who waits for it, and
/// how much of the wait budget of each tick is spent.
///
/// The daemon runs one op at a time. So a tick that waits for a batch also
/// holds back a message of the owner. The daemon raises the pace for each
/// job of a person, and a waiting call goes live.
///
/// The budget belongs to a spell: the steps of one tool loop. Each step of
/// a loop ends with the same last message of the user, so [`spell`] names
/// the loop by that message and its place. A retry of a step is in the
/// same spell, also after its attempt yielded. A new tick has a new last
/// message, so its spell starts with the whole budget.
#[derive(Debug, Default)]
pub struct Pace {
    /// The jobs of a person that wait or run now.
    hurry: AtomicUsize,
    /// Wakes a waiting call when a person comes.
    come: Notify,
    /// The recent spells and what each waited, newest last.
    spells: Mutex<VecDeque<(String, Spell)>>,
}

/// The wait of one spell. Calls of one spell can wait at the same time,
/// such as the members of a council. The spell spends wall-clock time, so
/// two waits that overlap spend their overlap once.
#[derive(Debug, Default, Clone, Copy)]
struct Spell {
    /// The milliseconds of the waits that ended.
    spent: u64,
    /// The calls of the spell that wait now.
    busy: usize,
    /// When the first of the calls that wait now began.
    since: Option<tokio::time::Instant>,
}

impl Spell {
    /// The milliseconds that the spell waited, up to now.
    fn waited(&self) -> u64 {
        let open = self.since.map_or(0, |since| {
            u64::try_from(since.elapsed().as_millis()).unwrap_or(u64::MAX)
        });
        self.spent.saturating_add(open)
    }
}

/// The most spells that a pace keeps. A memory pass can run between two
/// steps of a tick, so the pace keeps a few.
const SPELLS: usize = 16;

impl Pace {
    /// A new pace, shared by the daemon and the batch model.
    #[must_use]
    pub fn shared() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// A person waits. Each waiting call goes live.
    pub fn raise(&self) {
        self.hurry.fetch_add(1, Ordering::SeqCst);
        self.come.notify_waiters();
    }

    /// A person no longer waits. A call never lowers the count below zero.
    pub fn lower(&self) {
        let _ = self
            .hurry
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1));
    }

    /// Raises the pace until the guard drops.
    #[must_use]
    pub fn hold(self: &Arc<Self>) -> Held {
        self.raise();
        Held(Arc::clone(self))
    }

    /// Whether a person waits.
    #[must_use]
    pub fn hurried(&self) -> bool {
        self.hurry.load(Ordering::SeqCst) > 0
    }

    /// What is left of `budget_ms` in the spell `spell`.
    #[must_use]
    pub fn left(&self, spell: &str, budget_ms: u64) -> u64 {
        let waited = self
            .spells
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .find(|(name, _)| name == spell)
            .map_or(0, |(_, entry)| entry.waited());
        budget_ms.saturating_sub(waited)
    }

    /// Spends `ms` of the budget of the spell `spell`.
    pub fn spend(&self, spell: &str, ms: u64) {
        self.change(spell, |entry| entry.spent = entry.spent.saturating_add(ms));
    }

    /// Changes the entry of `spell`, and adds it when it is new. A full
    /// pace drops its oldest spell that no call waits in.
    fn change(&self, spell: &str, change: impl FnOnce(&mut Spell)) {
        let mut spells = self.spells.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((_, entry)) = spells.iter_mut().find(|(name, _)| name == spell) {
            change(entry);
            return;
        }
        if spells.len() >= SPELLS
            && let Some(idle) = spells.iter().position(|(_, entry)| entry.busy == 0)
        {
            spells.remove(idle);
        }
        let mut entry = Spell::default();
        change(&mut entry);
        spells.push_back((spell.to_owned(), entry));
    }

    /// A call of `spell` begins to wait.
    fn enter(&self, spell: &str) {
        self.change(spell, |entry| {
            if entry.busy == 0 {
                entry.since = Some(tokio::time::Instant::now());
            }
            entry.busy += 1;
        });
    }

    /// A call of `spell` ends its wait. The last one to end spends the
    /// time since the first one began.
    fn leave(&self, spell: &str) {
        self.change(spell, |entry| {
            entry.busy = entry.busy.saturating_sub(1);
            if entry.busy == 0 {
                entry.spent = entry.waited();
                entry.since = None;
            }
        });
    }

    /// Waits `ms` in the spell `spell`, or less when a person comes.
    /// Returns the time it waited.
    async fn wait(&self, spell: &str, ms: u64) -> u64 {
        self.within(spell, ms, std::future::pending::<()>()).await.1
    }

    /// Runs `work` for `ms` at most in the spell `spell`, and less when a
    /// person comes. The time it takes counts against the budget of the
    /// spell. Returns the output of `work`, or `None` when the time ends
    /// or a person comes first, and the time it took.
    async fn within<T>(
        &self,
        spell: &str,
        ms: u64,
        work: impl Future<Output = T>,
    ) -> (Option<T>, u64) {
        let start = tokio::time::Instant::now();
        // The guard ends the wait also when the caller drops this future.
        let _busy = Busy::new(self, spell);
        let come = self.come.notified();
        tokio::pin!(come);
        // The future is registered before the check, so a raise between
        // the two still wakes it.
        come.as_mut().enable();
        let out = if self.hurried() {
            None
        } else {
            tokio::select! {
                out = work => Some(out),
                () = tokio::time::sleep(Duration::from_millis(ms)) => None,
                () = &mut come => None,
            }
        };
        let took = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
        (out, took)
    }
}

/// One call that waits in a spell, from its start to its drop.
struct Busy<'a> {
    pace: &'a Pace,
    spell: &'a str,
}

impl<'a> Busy<'a> {
    fn new(pace: &'a Pace, spell: &'a str) -> Self {
        pace.enter(spell);
        Self { pace, spell }
    }
}

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        self.pace.leave(self.spell);
    }
}

/// The spell of `request`: the digest of its last user message and of the
/// count of messages before it. Each step of one tool loop has the same
/// spell. See [`Pace`].
#[must_use]
pub fn spell(request: &ChatRequest) -> String {
    let last = request
        .messages
        .iter()
        .enumerate()
        .rev()
        .find(|(_, message)| message.role == ChatRole::User);
    let (at, text) = last.map_or((0, String::new()), |(at, message)| {
        (
            at,
            serde_json::to_string(&message.content).unwrap_or_default(),
        )
    });
    digest(&json!([at, text]))
}

/// A raised pace, lowered when it drops.
#[derive(Debug)]
pub struct Held(Arc<Pace>);

impl Drop for Held {
    fn drop(&mut self) {
        self.0.lower();
    }
}

/// The clock of a batch model, in epoch milliseconds. Tests set it.
pub type Clock = Arc<dyn Fn() -> i64 + Send + Sync>;

/// A model that sends each call as a batch of one request, and falls back
/// to the live call of the same model.
#[derive(Clone)]
pub struct BatchModel {
    live: OpenAiModel,
    book: Arc<dyn BatchBook>,
    pace: Arc<Pace>,
    /// The wait budget of a tick.
    budget_ms: u64,
    /// The most that one attempt waits.
    slice_ms: u64,
    /// The poll intervals: the first two minutes, then the rest.
    polls_ms: (u64, u64),
    /// The provider refused a batch of this model. Each later call goes
    /// live with no try.
    refused: Arc<AtomicBool>,
    /// The batch id and the kind of the last refusal of a batch of this
    /// model. A refusal of the same kind in another batch marks the model
    /// refused.
    last_refusal: Arc<Mutex<Option<(String, String)>>>,
    clock: Clock,
    /// The model id, so a response cache keeps batched answers apart.
    id: String,
}

impl std::fmt::Debug for BatchModel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BatchModel")
            .field("live", &self.live)
            .field("budget_ms", &self.budget_ms)
            .finish_non_exhaustive()
    }
}

/// Why a model cannot go by batch.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BatchError {
    /// Only OpenRouter has the batch API that this model speaks.
    #[error("[model] batch works with provider openrouter only")]
    Provider,
}

impl BatchModel {
    /// A batch model over `live`, with the book of its batches, the pace
    /// of the agent, and a wait budget of `minutes` per tick.
    ///
    /// # Errors
    ///
    /// Returns an error when `live` is not an OpenRouter model.
    pub fn new(
        live: OpenAiModel,
        book: Arc<dyn BatchBook>,
        pace: Arc<Pace>,
        minutes: u32,
    ) -> Result<Self, BatchError> {
        if live.provider() != Provider::OpenRouter {
            return Err(BatchError::Provider);
        }
        let id = format!("openrouter-batch:{}", live.model_name());
        if !batches_tools(live.model_name(), 2) {
            tracing::info!(
                model = live.model_name(),
                "Google refuses a batch with more than one tool, so such a call of this model goes live"
            );
        }
        Ok(Self {
            live,
            book,
            pace,
            budget_ms: u64::from(minutes.min(batch_wait::MAX_WAIT_MINUTES)) * 60_000,
            slice_ms: batch_wait::SLICE_MS,
            polls_ms: (FIRST_POLL_MS, LATER_POLL_MS),
            refused: Arc::default(),
            last_refusal: Arc::default(),
            clock: Arc::new(now_ms),
            id,
        })
    }

    /// Sets the slice of one attempt and the two poll intervals. A test
    /// seam.
    #[must_use]
    pub const fn timing(mut self, slice_ms: u64, first_poll_ms: u64, later_poll_ms: u64) -> Self {
        self.slice_ms = slice_ms;
        self.polls_ms = (first_poll_ms, later_poll_ms);
        self
    }

    /// Waits the whole budget in one call, with no slice. For a caller
    /// outside the engine, such as the council, which has no retry.
    #[must_use]
    pub const fn unsliced(mut self) -> Self {
        self.slice_ms = u64::MAX;
        self
    }

    /// Sets the clock. A test seam.
    #[must_use]
    pub fn clock(mut self, clock: impl Fn() -> i64 + Send + Sync + 'static) -> Self {
        self.clock = Arc::new(clock);
        self
    }

    /// The batch body of one request.
    fn batch_body(&self, body: &Value, key: &str) -> Value {
        json!({
            "endpoint": ENDPOINT,
            "model": self.live.model_name(),
            "requests": [{"custom_id": custom_id(key), "body": body}],
        })
    }

    /// One call: by batch when the pace allows, else live.
    async fn call(&self, request: &ChatRequest) -> Result<ChatResponse, AgentError> {
        let spell = spell(request);
        if self.refused.load(Ordering::SeqCst)
            || !batches_tools(self.live.model_name(), request.tools.len())
            || self.pace.hurried()
            || self.pace.left(&spell, self.budget_ms) == 0
        {
            return self.live.chat(request).await;
        }
        let body = self.live.body(request);
        // Each draw is its own sample, such as one member of a council, so
        // the draw is in the key and two draws never share one batch.
        let key = digest(&json!({"body": &body, "draw": request.draw}));
        let now = (self.clock)();
        let booked = match self.book.batch_of(&key)? {
            Some(booked) => booked,
            None => match self
                .pace
                .within(&spell, ASK_MS, self.submit(&body, &key))
                .await
                .0
                .unwrap_or_else(|| Err(Refusal::passing("the batch did not go out in time")))
            {
                Ok(id) => {
                    let booked = Booked {
                        batch_id: id,
                        at_ms: now,
                    };
                    self.book.book_batch(&key, &booked)?;
                    booked
                }
                Err(refusal) => {
                    if refusal.permanent {
                        tracing::warn!(model = self.live.model_name(), error = %refusal.error, "OpenRouter refused a batch of this model, so its calls go live");
                        self.refused.store(true, Ordering::SeqCst);
                    } else {
                        tracing::info!(error = %refusal.error, "a batch did not go out, so the call goes live");
                    }
                    return self.live.chat(request).await;
                }
            },
        };
        // A batch older than the largest budget is past any wait.
        let age = u64::try_from(now.saturating_sub(booked.at_ms)).unwrap_or(0);
        let max_ms = u64::from(batch_wait::MAX_WAIT_MINUTES) * 60_000;
        let mut slice_left = self.slice_ms;
        let mut waited_here = 0_u64;
        loop {
            // A poll counts against the slice and the budget, and a person
            // ends it, as a wait does.
            let bound = self
                .pace
                .left(&spell, self.budget_ms)
                .min(slice_left)
                .min(ASK_MS);
            // With no time left, the call sends no question it would drop.
            let (polled, took) = if bound == 0 {
                (None, 0)
            } else {
                self.pace
                    .within(&spell, bound, self.poll(&booked.batch_id, &key))
                    .await
            };
            waited_here = waited_here.saturating_add(took);
            slice_left = slice_left.saturating_sub(took);
            let (status, answer) = self.status(&booked.batch_id, polled);
            let poll_ms = if waited_here < FIRST_POLLS_MS {
                self.polls_ms.0
            } else {
                self.polls_ms.1
            };
            let budget = self
                .pace
                .left(&spell, self.budget_ms)
                .min(max_ms.saturating_sub(age.saturating_add(waited_here)));
            match batch_wait::next(status, self.pace.hurried(), budget, slice_left, poll_ms) {
                Next::Take => {
                    self.book.note_outcome(&key, Outcome::Taken)?;
                    return answer.ok_or_else(|| {
                        AgentError::new(ErrorKind::Decode, "a finished batch had no answer")
                    })?;
                }
                Next::Live => {
                    self.book.note_outcome(&key, Outcome::Live)?;
                    return self.live.chat(request).await;
                }
                Next::Yield => {
                    return Err(AgentError::new(
                        ErrorKind::Unavailable,
                        format!(
                            "batch {} still runs; the next attempt waits for it again",
                            booked.batch_id
                        ),
                    ));
                }
                Next::Wait(ms) => {
                    let waited = self.pace.wait(&spell, ms).await;
                    waited_here = waited_here.saturating_add(waited);
                    slice_left = slice_left.saturating_sub(waited);
                }
            }
        }
    }

    /// The status of batch `batch_id` from what one poll found, and its
    /// answer when it has one. A poll that did not end is pending.
    fn status(
        &self,
        batch_id: &str,
        polled: Option<Polled>,
    ) -> (Status, Option<Result<ChatResponse, AgentError>>) {
        match polled.unwrap_or(Polled::Pending) {
            Polled::Pending => (Status::Pending, None),
            Polled::Failed(failure) => {
                self.failed(batch_id, &failure);
                (Status::Failed, None)
            }
            Polled::Done(body) => {
                self.forget_refusal();
                (Status::Done, Some(self.live.finish(&body)))
            }
        }
    }

    /// Logs why batch `batch_id` failed. A refusal of the same kind in a
    /// second batch, next in a row, marks the model refused, so each later
    /// call goes live with no try. A retry of a call polls its booked batch
    /// again, so the same batch never counts twice.
    fn failed(&self, batch_id: &str, failure: &Failure) {
        let model = self.live.model_name();
        tracing::warn!(model, batch = batch_id, reason = %failure.reason, "a batch failed, so the call goes live");
        let Some(kind) = &failure.refusal else {
            return;
        };
        let mut last = self
            .last_refusal
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        match last.as_ref() {
            Some((seen, _)) if seen == batch_id => {}
            Some((_, seen)) if seen == kind => {
                tracing::warn!(model, reason = %kind, "OpenRouter refused two batches of this model the same way, so its calls go live");
                self.refused.store(true, Ordering::SeqCst);
            }
            _ => *last = Some((batch_id.to_owned(), kind.clone())),
        }
    }

    /// A batch answered, so an earlier refusal does not repeat.
    fn forget_refusal(&self) {
        *self
            .last_refusal
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
    }

    /// Sends a batch of one request. Returns its id, or why it did not go.
    async fn submit(&self, body: &Value, key: &str) -> Result<String, Refusal> {
        let batch = self.batch_body(body, key);
        // A submit is not repeatable: a lost answer can hide a batch that
        // OpenRouter made, and a second send would pay for it twice.
        let call = self
            .live
            .call(reqwest::Method::POST, &self.live.url("batches"))
            .map_err(|e| Refusal::passing(format!("the batch did not go out: {e}")))?
            .json(&batch);
        let response = self
            .live
            .dispatch(call, false)
            .await
            .map_err(|e| Refusal::passing(format!("the batch did not go out: {e}")))?;
        let status = response.status().as_u16();
        let text = read_body(response)
            .await
            .map_err(|e| Refusal::passing(e.to_string()))?;
        if !(200..300).contains(&status) {
            let detail: String = text.chars().take(500).collect();
            let error = format!("HTTP {status}: {detail}");
            // A model with no batch price answers 400 or 404, and a key
            // that may not batch 403. Neither passes with time.
            return Err(if refuses(u64::from(status)) {
                Refusal::permanent(error)
            } else {
                Refusal::passing(error)
            });
        }
        let value: Value = serde_json::from_str(&text)
            .map_err(|e| Refusal::passing(format!("the batch answer is not JSON: {e}")))?;
        value["id"]
            .as_str()
            .filter(|id| !id.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| Refusal::passing("the batch answer has no id"))
    }

    /// Asks OpenRouter about batch `id`. A fault of the question counts as
    /// a batch that has not ended, so the call asks again later.
    async fn poll(&self, id: &str, key: &str) -> Polled {
        let url = self.live.url(&format!("batches/{id}"));
        match self.get(&url).await {
            Ok(batch) => {
                let polled = read_batch(&batch, key);
                if matches!(polled, Polled::Pending) && batch["status"] == "completed" {
                    // A large batch keeps its results apart.
                    let url = self.live.url(&format!("batches/{id}/results"));
                    if let Ok(results) = self.get(&url).await {
                        return read_results(&results, key);
                    }
                }
                polled
            }
            Err(error) if error.kind() == ErrorKind::Provider => {
                // A batch that is gone (404, 410) never ends.
                Polled::Failed(Failure::passing(format!("the batch is gone: {error}")))
            }
            Err(error) => {
                tracing::debug!(error = %error, "a batch poll failed");
                Polled::Pending
            }
        }
    }

    /// The JSON at `url`.
    async fn get(&self, url: &str) -> Result<Value, AgentError> {
        let call = self.live.call(reqwest::Method::GET, url)?;
        let response = self
            .live
            .dispatch(call, true)
            .await
            .map_err(|e| AgentError::new(ErrorKind::Transport, format!("poll failed: {e}")))?;
        let status = response.status().as_u16();
        let text = read_body(response).await?;
        if !(200..300).contains(&status) {
            let detail: String = text.chars().take(300).collect();
            return Err(AgentError::new(
                error_kind(status),
                format!("HTTP {status}: {detail}"),
            ));
        }
        serde_json::from_str(&text)
            .map_err(|e| AgentError::new(ErrorKind::Decode, format!("not JSON: {e}")))
    }
}

/// Why a batch did not go out.
#[derive(Debug)]
struct Refusal {
    error: String,
    /// The provider refuses every batch of the model.
    permanent: bool,
}

impl Refusal {
    fn passing(error: impl Into<String>) -> Self {
        Self {
            error: error.into(),
            permanent: false,
        }
    }

    fn permanent(error: impl Into<String>) -> Self {
        Self {
            error: error.into(),
            permanent: true,
        }
    }
}

/// Whether a batch line of model `model` can carry `tools` tools.
///
/// The batch path of OpenRouter to Google files the fields of one tool
/// under another, so Google refuses every line with more than one tool.
/// It names the first tool and a field of the second: "schema at
/// `properties.b` must be a boolean or an object". It does so on
/// each endpoint, and the same body runs live (issue 231). A call of such
/// a line goes live with no batch. The other calls of the model, and the
/// models of other vendors, still go by batch.
fn batches_tools(model: &str, tools: usize) -> bool {
    tools <= 1 || !model.starts_with("google/")
}

/// Whether an HTTP status `code` refuses the request itself. A resend of
/// the same request gets the same answer.
const fn refuses(code: u64) -> bool {
    matches!(code, 400 | 403 | 404 | 422)
}

/// What one poll found.
#[derive(Debug)]
enum Polled {
    /// The batch has not ended, or its answer is not there yet.
    Pending,
    /// The batch failed, or its request failed.
    Failed(Failure),
    /// The response body of the request. It holds the answer and the cost
    /// that OpenRouter reports.
    Done(Value),
}

/// Why a batch or its request failed.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Failure {
    /// What OpenRouter or the provider said, for the log.
    reason: String,
    /// The kind of a refusal of the request itself, with no id of one
    /// batch in it. `None` when the failure can pass, such as an expired
    /// batch or a fault of the upstream vendor.
    refusal: Option<String>,
}

impl Failure {
    fn passing(reason: impl Into<String>) -> Self {
        Self {
            reason: clip(&reason.into()),
            refusal: None,
        }
    }

    fn refused(reason: impl Into<String>, kind: impl Into<String>) -> Self {
        Self {
            reason: clip(&reason.into()),
            refusal: Some(clip(&kind.into())),
        }
    }

    /// A failure of one request with the HTTP status `code`. A refusal
    /// when the code refuses the request itself.
    fn of_request(text: String, code: Option<u64>) -> Self {
        if code.is_some_and(refuses) {
            Self::refused(text.clone(), text)
        } else {
            Self::passing(text)
        }
    }
}

/// What the batch object `batch` says of the request with digest `key`.
fn read_batch(batch: &Value, key: &str) -> Polled {
    match batch["status"].as_str() {
        // A failed batch did not pass the checks of the provider, such as
        // the check of each line against its request schema.
        Some("failed") => {
            let (reason, kind) = batch_reason(batch, "failed");
            Polled::Failed(Failure::refused(reason, kind))
        }
        Some(status @ ("expired" | "cancelled" | "cancelling")) => {
            Polled::Failed(Failure::passing(batch_reason(batch, status).0))
        }
        Some("completed") => read_results(&batch["results"], key),
        _ => Polled::Pending,
    }
}

/// Why the batch object `batch` ended with `status`: the text for the log,
/// and the kind of the failure. The kind leaves out the error file, whose
/// id differs in each batch.
fn batch_reason(batch: &Value, status: &str) -> (String, String) {
    let errors = batch["errors"]
        .as_array()
        .or_else(|| batch["errors"]["data"].as_array());
    let mut said: Vec<String> = errors.into_iter().flatten().map(error_text).collect();
    if !batch["error"].is_null() {
        said.push(error_text(&batch["error"]));
    }
    let kind = if said.is_empty() {
        format!("the batch ended {status}")
    } else {
        format!("the batch ended {status}: {}", said.join("; "))
    };
    let reason = match batch["error_file_id"].as_str() {
        Some(file) if !file.is_empty() => format!("{kind} (error file {file})"),
        _ => kind.clone(),
    };
    (reason, kind)
}

/// The text of an error: a string, or an object with a code, a message, a
/// param and a line, as OpenAI and OpenRouter send them.
fn error_text(error: &Value) -> String {
    if let Some(text) = error.as_str() {
        return text.to_owned();
    }
    // OpenRouter names the kind of a row error in `type`, not `code`.
    let code = match (&error["code"], &error["type"]) {
        (Value::String(code), _) | (_, Value::String(code)) => code.clone(),
        (Value::Number(code), _) => code.to_string(),
        _ => String::new(),
    };
    let message = error["message"].as_str().unwrap_or_default();
    let mut text = match (code.is_empty(), message.is_empty()) {
        (false, false) => format!("{code}: {message}"),
        (false, true) => code,
        (true, false) => message.to_owned(),
        (true, true) => error.to_string(),
    };
    if let Some(param) = error["param"].as_str() {
        let _ = write!(text, " (param {param})");
    }
    if let Some(line) = error["line"].as_u64() {
        let _ = write!(text, " (line {line})");
    }
    text
}

/// `text`, cut to [`REASON_CHARS`].
fn clip(text: &str) -> String {
    text.chars().take(REASON_CHARS).collect()
}

/// The row of the request with digest `key` in `results`: an array of rows,
/// or a page with the rows under `data` or `results`. Rows that are not
/// there yet are pending.
fn read_results(results: &Value, key: &str) -> Polled {
    let rows = results
        .as_array()
        .or_else(|| results["data"].as_array())
        .or_else(|| results["results"].as_array());
    let id = custom_id(key);
    let Some(row) = rows
        .into_iter()
        .flatten()
        .find(|row| row["custom_id"].as_str() == Some(id.as_str()))
    else {
        return Polled::Pending;
    };
    let error = &row["error"];
    if !error.is_null() {
        let text = format!("the request failed: {}", error_text(error));
        // The provider refused the request. Its words after the first `;`
        // hold a trace that differs in each batch, so the kind ends there.
        if error["type"] == "invalid_request_error" {
            let kind = text.split(';').next().unwrap_or_default().to_owned();
            return Polled::Failed(Failure::refused(text, kind));
        }
        return Polled::Failed(Failure::of_request(text, error["code"].as_u64()));
    }
    let response = &row["response"];
    if response.is_null() {
        return Polled::Failed(Failure::passing("the request has no response"));
    }
    let body = &response["body"];
    if let Some(code) = response["status_code"].as_u64()
        && !(200..300).contains(&code)
    {
        let detail = if body["error"].is_null() {
            body.to_string()
        } else {
            error_text(&body["error"])
        };
        let text = format!("the request failed with HTTP {code}: {detail}");
        return Polled::Failed(Failure::of_request(text, Some(code)));
    }
    // An upstream fault can come back with status 200 and an error in the
    // body. It is a fault of the batch, not an answer, so the call goes
    // live and a retry does not take the same fault again.
    if body["error"].is_object() {
        let text = format!("the upstream vendor failed: {}", error_text(&body["error"]));
        return Polled::Failed(Failure::of_request(text, body["error"]["code"].as_u64()));
    }
    Polled::Done(body.clone())
}

/// The wall clock in epoch milliseconds.
fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| {
            i64::try_from(since.as_millis()).unwrap_or(i64::MAX)
        })
}

/// The digest of a request body: the key of its batch in the book.
fn digest(body: &Value) -> String {
    let hash = Sha256::digest(body.to_string().as_bytes());
    hash.iter()
        .fold(String::with_capacity(64), |mut out, byte| {
            let _ = write!(out, "{byte:02x}");
            out
        })
}

/// The custom id of the one request of a batch.
fn custom_id(key: &str) -> String {
    format!("lg-{}", &key[..key.len().min(32)])
}

impl AgentModel for BatchModel {
    fn chat<'a>(
        &'a self,
        request: &'a ChatRequest,
    ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        Box::pin(self.call(request))
    }

    fn model_id(&self) -> Option<&str> {
        Some(&self.id)
    }

    /// The cost that OpenRouter reported for the call with `usage`, by
    /// batch or live. Both keep it in the live model.
    fn cost_usd_micros(&self, usage: &TokenUsage) -> Option<u64> {
        self.live.cost_usd_micros(usage)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openai::parse_response;
    use autumn_harvest_agent::ChatMessage;

    #[test]
    fn a_finished_batch_gives_the_row_of_its_request() {
        let key = digest(&json!({"a": 1}));
        let batch = json!({
            "status": "completed",
            "results": [
                {"custom_id": "lg-other", "response": {"status_code": 200, "body": {}}, "error": null},
                {"custom_id": custom_id(&key), "response": {"status_code": 200, "body": {
                    "choices": [{"message": {"content": "hi"}, "finish_reason": "stop"}],
                    "usage": {"prompt_tokens": 3, "completion_tokens": 1}
                }}, "error": null},
            ],
        });
        let Polled::Done(body) = read_batch(&batch, &key) else {
            panic!("no answer");
        };
        assert_eq!(parse_response(&body).unwrap().usage.input_tokens, 3);
    }

    #[test]
    fn a_finished_batch_with_no_rows_yet_is_pending() {
        let batch = json!({"status": "completed", "results": null});
        assert!(matches!(read_batch(&batch, "k"), Polled::Pending));
    }

    /// The failure that `polled` holds.
    fn failure(polled: Polled) -> Failure {
        match polled {
            Polled::Failed(failure) => failure,
            other => panic!("not a failure: {other:?}"),
        }
    }

    #[test]
    fn a_failed_row_or_batch_fails() {
        let key = "k";
        let row = json!({"status": "completed", "results": [
            {"custom_id": custom_id(key), "response": null, "error": {"message": "no"}}
        ]});
        assert_eq!(
            failure(read_batch(&row, key)),
            Failure::passing("the request failed: no")
        );
        let upstream = json!({"status": "completed", "results": [
            {"custom_id": custom_id(key), "error": null, "response": {
                "status_code": 200,
                "body": {"error": {"code": 502, "message": "upstream went away"}}
            }}
        ]});
        assert_eq!(
            failure(read_batch(&upstream, key)),
            Failure::passing("the upstream vendor failed: 502: upstream went away")
        );
        for status in ["expired", "cancelled"] {
            let failed = failure(read_batch(&json!({"status": status}), key));
            assert_eq!(failed.reason, format!("the batch ended {status}"));
            assert_eq!(failed.refusal, None, "{status} can pass");
        }
        let bare = failure(read_batch(&json!({"status": "failed"}), key));
        assert_eq!(bare.reason, "the batch ended failed");
        assert_eq!(bare.refusal.as_deref(), Some("the batch ended failed"));
        for status in ["validating", "in_progress", "finalizing"] {
            assert!(matches!(
                read_batch(&json!({"status": status}), key),
                Polled::Pending
            ));
        }
    }

    #[test]
    fn a_results_page_holds_its_rows_under_data() {
        let key = "k";
        let page = json!({"data": [
            {"custom_id": custom_id(key), "response": {"status_code": 500, "body": {}}, "error": null}
        ]});
        assert_eq!(
            failure(read_results(&page, key)),
            Failure::passing("the request failed with HTTP 500: {}")
        );
    }

    #[test]
    fn a_failed_batch_keeps_what_the_provider_said() {
        // OpenAI and OpenRouter list the errors of a batch under `data`.
        let batch = json!({
            "id": "batch_9",
            "status": "failed",
            "error_file_id": "file_77",
            "errors": {"object": "list", "data": [{
                "code": "invalid_request",
                "message": "Unknown field: reasoning",
                "param": "body.reasoning",
                "line": 1
            }]},
        });
        let failed = failure(read_batch(&batch, "k"));
        let said = "the batch ended failed: invalid_request: Unknown field: reasoning \
                    (param body.reasoning) (line 1)";
        assert_eq!(failed.reason, format!("{said} (error file file_77)"));
        // The kind leaves out the error file, so two batches compare.
        assert_eq!(failed.refusal.as_deref(), Some(said));
        // A plain list and a lone `error` read the same.
        let plain =
            json!({"status": "failed", "errors": ["bad line"], "error": {"message": "and more"}});
        assert_eq!(
            failure(read_batch(&plain, "k")).reason,
            "the batch ended failed: bad line; and more"
        );
    }

    #[test]
    fn a_refused_row_is_a_refusal_and_a_fault_is_not() {
        let key = "k";
        let row = |response: Value, error: Value| {
            json!({"status": "completed", "results": [
                {"custom_id": custom_id(key), "response": response, "error": error}
            ]})
        };
        let refused = failure(read_batch(
            &row(
                json!({"status_code": 400, "body": {"error": {"code": 400, "message": "unknown field reasoning"}}}),
                Value::Null,
            ),
            key,
        ));
        let text = "the request failed with HTTP 400: 400: unknown field reasoning";
        assert_eq!(refused, Failure::refused(text, text));
        let fault = failure(read_batch(
            &row(
                json!({"status_code": 503, "body": {"error": {"message": "busy"}}}),
                Value::Null,
            ),
            key,
        ));
        assert_eq!(fault.refusal, None);
        let errored = failure(read_batch(
            &row(Value::Null, json!({"code": 422, "message": "bad schema"})),
            key,
        ));
        assert!(errored.refusal.is_some());
        let empty = failure(read_batch(&row(Value::Null, Value::Null), key));
        assert_eq!(empty, Failure::passing("the request has no response"));
    }

    // The rows of two real batches of `google/gemini-4-neon`. The traces
    // after the first `;` differ, and the refusal is the same.
    #[test]
    fn two_rows_with_one_refusal_and_two_traces_have_one_kind() {
        let row = |trace: &str| {
            json!({"status": "completed", "results": [{
                "custom_id": custom_id("k"),
                "response": null,
                "error": {
                    "type": "invalid_request_error",
                    "message": format!(
                        "Failed to parse parameters_json_schema for function 'default_api:memory': \
                         schema at additionalProperties must be a boolean or an object \
                         (qos=SHEDDABLE); RPC to BAG server failed: {trace}"
                    ),
                    "param": null
                }
            }]})
        };
        let one = failure(read_batch(
            &row("[ErrorSpacePayload] [MessageSetPayload]"),
            "k",
        ));
        let two = failure(read_batch(
            &row("[MessageSetPayload] [ErrorSpacePayload]"),
            "k",
        ));
        assert_ne!(one.reason, two.reason);
        assert_eq!(one.refusal, two.refusal);
        assert!(
            one.reason
                .contains("invalid_request_error: Failed to parse")
        );
        assert!(
            one.refusal
                .as_deref()
                .is_some_and(|kind| kind.ends_with("(qos=SHEDDABLE)")),
            "{one:?}"
        );
    }

    #[test]
    fn only_a_google_line_with_many_tools_goes_live() {
        assert!(batches_tools("google/gemini-4-neon", 0));
        assert!(batches_tools("google/gemini-4-neon", 1));
        assert!(!batches_tools("google/gemini-4-neon", 2));
        assert!(!batches_tools("google/gemini-4-neon", 29));
        assert!(batches_tools("anthropic/claude-haiku-5.5", 3));
        assert!(batches_tools("vendor/google-like", 3));
    }

    #[test]
    fn a_long_reason_is_cut() {
        let long = "x".repeat(REASON_CHARS * 2);
        let failed = failure(read_batch(
            &json!({"status": "failed", "errors": [long]}),
            "k",
        ));
        assert_eq!(failed.reason.chars().count(), REASON_CHARS);
    }

    #[test]
    fn one_body_has_one_digest() {
        let body = json!({"model": "m", "messages": []});
        assert_eq!(digest(&body), digest(&body.clone()));
        assert_ne!(
            digest(&body),
            digest(&json!({"model": "n", "messages": []}))
        );
        assert_eq!(digest(&body).len(), 64);
        assert_eq!(custom_id(&digest(&body)).len(), 35);
    }

    #[tokio::test]
    async fn a_raise_ends_a_wait_and_a_hold_lowers_at_its_drop() {
        let pace = Pace::shared();
        let waiter = Arc::clone(&pace);
        let wait = tokio::spawn(async move { waiter.wait("s", 60_000).await });
        tokio::time::sleep(Duration::from_millis(20)).await;
        let held = pace.hold();
        let spent = wait.await.unwrap();
        assert!(spent < 60_000);
        assert!(pace.hurried());
        drop(held);
        assert!(!pace.hurried());
        pace.lower();
        assert!(!pace.hurried(), "a lower below zero stays at zero");
    }

    #[tokio::test]
    async fn overlapping_waits_of_one_spell_spend_their_overlap_once() {
        let pace = Pace::shared();
        let (a, b, c) = (Arc::clone(&pace), Arc::clone(&pace), Arc::clone(&pace));
        let started = tokio::time::Instant::now();
        tokio::join!(
            a.wait("council", 300),
            b.wait("council", 300),
            c.wait("council", 300)
        );
        let wall = u64::try_from(started.elapsed().as_millis()).unwrap();
        let spent = 10_000 - pace.left("council", 10_000);
        assert!(spent >= 300, "{spent}");
        assert!(
            spent <= wall,
            "three waits spent {spent} in {wall} ms of wall clock"
        );
    }

    #[tokio::test]
    async fn a_dropped_wait_stops_spending() {
        let pace = Pace::shared();
        let waiter = Arc::clone(&pace);
        let wait = tokio::spawn(async move { waiter.wait("tick", 60_000).await });
        tokio::time::sleep(Duration::from_millis(50)).await;
        wait.abort();
        let _ = wait.await;
        let left = pace.left("tick", 10_000);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(pace.left("tick", 10_000), left);
    }

    #[test]
    fn each_spell_spends_its_own_budget() {
        let pace = Pace::shared();
        pace.spend("tick", 400);
        pace.spend("tick", 300);
        assert_eq!(pace.left("tick", 1_000), 300);
        assert_eq!(pace.left("pass", 1_000), 1_000);
        // The oldest spell goes when the pace is full.
        for n in 0..SPELLS {
            pace.spend(&n.to_string(), 1);
        }
        assert_eq!(pace.left("tick", 1_000), 1_000);
    }

    /// A book that keeps nothing.
    #[derive(Debug)]
    struct NoBook;

    impl BatchBook for NoBook {
        fn batch_of(&self, _key: &str) -> Result<Option<Booked>, AgentError> {
            Ok(None)
        }
        fn book_batch(&self, _key: &str, _booked: &Booked) -> Result<(), AgentError> {
            Ok(())
        }
        fn note_outcome(&self, _key: &str, _outcome: Outcome) -> Result<(), AgentError> {
            Ok(())
        }
    }

    /// A sink for the log lines of one test.
    #[derive(Clone, Default)]
    struct Sink(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for Sink {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    // Only this test reaches the log lines of `failed`. A scoped
    // subscriber can miss a callsite that another test thread registers
    // at the same time, so the integration tests do not check the log.
    #[test]
    fn a_failed_batch_logs_its_reason_with_its_id_and_a_repeat_refuses() {
        let live = OpenAiModel::new(Provider::OpenRouter, "sk-test", "vendor/small");
        let model = BatchModel::new(live, Arc::new(NoBook), Pace::shared(), 1).unwrap();
        let sink = Sink::default();
        let writer = sink.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::WARN)
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish();
        let failed = failure(read_batch(
            &json!({"status": "failed", "error_file_id": "file_1", "errors": [
                {"code": "invalid_request", "message": "Unknown field: reasoning"}
            ]}),
            "k",
        ));
        tracing::subscriber::with_default(subscriber, || {
            model.failed("batch_7", &failed);
            // A retry polls the same batch again. It is one refusal.
            model.failed("batch_7", &failed);
            assert!(!model.refused.load(Ordering::SeqCst));
            model.failed("batch_8", &failed);
        });
        assert!(model.refused.load(Ordering::SeqCst));
        let logs = String::from_utf8(sink.0.lock().unwrap().clone()).unwrap();
        assert!(logs.contains("WARN"), "{logs}");
        assert!(logs.contains("batch_7"), "{logs}");
        assert!(logs.contains("Unknown field: reasoning"), "{logs}");
        assert!(logs.contains("file_1"), "{logs}");
        assert!(logs.contains("refused two batches"), "{logs}");
    }

    fn turn(messages: Vec<ChatMessage>) -> ChatRequest {
        ChatRequest {
            messages,
            tools: Vec::new(),
            max_tokens: None,
            temperature: None,
            draw: None,
        }
    }

    #[test]
    fn the_steps_of_one_loop_share_a_spell_and_a_new_tick_does_not() {
        let system = ChatMessage::text(ChatRole::System, "be brief");
        let tick = ChatMessage::text(ChatRole::User, "[littleguy heartbeat] 09:00");
        let call = ChatMessage::text(ChatRole::Assistant, "calling");
        let first = turn(vec![system.clone(), tick.clone()]);
        let second = turn(vec![system.clone(), tick.clone(), call.clone()]);
        assert_eq!(spell(&first), spell(&second));
        let next = ChatMessage::text(ChatRole::User, "[littleguy heartbeat] 10:00");
        assert_ne!(
            spell(&first),
            spell(&turn(vec![system.clone(), tick.clone(), call, next]))
        );
        // The same words at another place are another tick.
        let again = turn(vec![
            system,
            tick.clone(),
            ChatMessage::text(ChatRole::Assistant, "ok"),
            tick,
        ]);
        assert_ne!(spell(&first), spell(&again));
    }
}
