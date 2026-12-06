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
//!   no batch price goes live.
//!
//! A batch that a call leaves runs on, and OpenRouter bills it when it
//! ends: it has no cancel for most providers. So a call that gives up pays
//! about one and a half times the live price. Most batches end in minutes.

use std::collections::VecDeque;
use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use autumn_harvest_agent::{
    AgentError, AgentModel, BoxFuture, ChatRequest, ChatResponse, ChatRole, ErrorKind,
};
use littleguy_core::batch_wait::{self, BatchBook, Booked, Next, Outcome, Status};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::Notify;

use crate::http::{error_kind, read_body};
use crate::openai::{OpenAiModel, Provider, parse_response};

/// The endpoint of each batched request.
const ENDPOINT: &str = "/v1/chat/completions";

/// The poll interval for the first two minutes of a call. Most batches end
/// in that time.
const FIRST_POLL_MS: u64 = 15_000;

/// The poll interval after the first two minutes, as OpenRouter asks.
const LATER_POLL_MS: u64 = 60_000;

/// When a call moves to [`LATER_POLL_MS`].
const FIRST_POLLS_MS: u64 = 120_000;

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
        Ok(Self {
            live,
            book,
            pace,
            budget_ms: u64::from(minutes.min(batch_wait::MAX_WAIT_MINUTES)) * 60_000,
            slice_ms: batch_wait::SLICE_MS,
            polls_ms: (FIRST_POLL_MS, LATER_POLL_MS),
            refused: Arc::default(),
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
            let (status, answer) = match polled.unwrap_or(Polled::Pending) {
                Polled::Pending => (Status::Pending, None),
                Polled::Failed => (Status::Failed, None),
                Polled::Done(answer) => (Status::Done, Some(answer)),
            };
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

    /// Sends a batch of one request. Returns its id, or why it did not go.
    async fn submit(&self, body: &Value, key: &str) -> Result<String, Refusal> {
        let batch = self.batch_body(body, key);
        let response = self
            .live
            .call(reqwest::Method::POST, &self.live.url("batches"))
            .json(&batch)
            .send()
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
            return Err(if matches!(status, 400 | 403 | 404 | 422) {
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
                tracing::info!(error = %error, "a batch is gone");
                Polled::Failed
            }
            Err(error) => {
                tracing::debug!(error = %error, "a batch poll failed");
                Polled::Pending
            }
        }
    }

    /// The JSON at `url`.
    async fn get(&self, url: &str) -> Result<Value, AgentError> {
        let response = self
            .live
            .call(reqwest::Method::GET, url)
            .send()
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

/// What one poll found.
#[derive(Debug)]
enum Polled {
    /// The batch has not ended, or its answer is not there yet.
    Pending,
    /// The batch failed, or its request failed.
    Failed,
    /// The answer of the request, or why it does not parse.
    Done(Result<ChatResponse, AgentError>),
}

/// What the batch object `batch` says of the request with digest `key`.
fn read_batch(batch: &Value, key: &str) -> Polled {
    match batch["status"].as_str() {
        Some("failed" | "expired" | "cancelled" | "cancelling") => Polled::Failed,
        Some("completed") => read_results(&batch["results"], key),
        _ => Polled::Pending,
    }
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
    if !row["error"].is_null() || row["response"].is_null() {
        return Polled::Failed;
    }
    let response = &row["response"];
    if let Some(code) = response["status_code"].as_u64()
        && !(200..300).contains(&code)
    {
        return Polled::Failed;
    }
    // An upstream fault can come back with status 200 and an error in the
    // body. It is a fault of the batch, not an answer, so the call goes
    // live and a retry does not take the same fault again.
    if response["body"]["error"].is_object() {
        return Polled::Failed;
    }
    Polled::Done(parse_response(&response["body"]))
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
            use std::fmt::Write as _;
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
}

#[cfg(test)]
mod tests {
    use super::*;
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
        let Polled::Done(Ok(answer)) = read_batch(&batch, &key) else {
            panic!("no answer");
        };
        assert_eq!(answer.usage.input_tokens, 3);
    }

    #[test]
    fn a_finished_batch_with_no_rows_yet_is_pending() {
        let batch = json!({"status": "completed", "results": null});
        assert!(matches!(read_batch(&batch, "k"), Polled::Pending));
    }

    #[test]
    fn a_failed_row_or_batch_fails() {
        let key = "k";
        let row = json!({"status": "completed", "results": [
            {"custom_id": custom_id(key), "response": null, "error": {"message": "no"}}
        ]});
        assert!(matches!(read_batch(&row, key), Polled::Failed));
        let upstream = json!({"status": "completed", "results": [
            {"custom_id": custom_id(key), "error": null, "response": {
                "status_code": 200,
                "body": {"error": {"code": 502, "message": "upstream went away"}}
            }}
        ]});
        assert!(matches!(read_batch(&upstream, key), Polled::Failed));
        for status in ["failed", "expired", "cancelled"] {
            assert!(matches!(
                read_batch(&json!({"status": status}), key),
                Polled::Failed
            ));
        }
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
        assert!(matches!(read_results(&page, key), Polled::Failed));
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
