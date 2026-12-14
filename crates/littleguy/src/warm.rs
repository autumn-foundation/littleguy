//! A leader warms the cache for its wave (ADR `a-leader-warms-the-cache`).
//!
//! A `sweep` call with `concurrency` over 1 starts its source runs in waves.
//! The runs of a wave send the same tools and the same system prompt at the
//! same time. The provider can read a cache entry only after the first
//! response starts. So each run of a wave pays a cache write for the same
//! prefix.
//!
//! This wrapper lets the first call of a wave go alone. The other first
//! calls with the same prefix wait until the leader returns, or until the
//! wait runs out. They then read the prefix from the cache. A prefix that
//! a call warmed a short time ago passes at once. The wrapper changes only
//! when a call starts. It never changes a request.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use autumn_harvest_agent::{
    AgentError, AgentModel, BoxFuture, ChatRequest, ChatResponse, ChatRole, ContentPart, TokenUsage,
};
use littleguy_core::ResearchConfig;
use sha2::{Digest as _, Sha256};
use tokio::sync::Notify;
use tokio::time::Instant;

/// How long a warmed prefix passes at once: the five minutes of the
/// shortest provider cache, less a margin of 30 seconds. A longer cache
/// only makes a wave wait once more than it must.
const FRESH: Duration = Duration::from_secs(270);

/// The smallest prefix that waits, in bytes of the tools and the system
/// text. The current Claude models cache no prefix under 512 tokens, about
/// 2048 bytes. Older models and other providers need more. So a smaller
/// prefix gains nothing from a wait.
const MIN_PREFIX_BYTES: usize = 2048;

/// The most prefixes that the wrapper tracks at one time.
const SLOTS: usize = 64;

/// A SHA-256 digest.
type Digest = [u8; 32];

/// The state of one prefix.
#[derive(Debug)]
enum Slot {
    /// A leader is in flight. The followers wait for its signal.
    Leading(Arc<Notify>),
    /// A call with this prefix returned at this time.
    Warm(Instant),
}

/// What one call does.
#[derive(Debug)]
enum Turn {
    /// It goes at once.
    Pass,
    /// It goes at once and signals the followers when it returns.
    Lead(Arc<Notify>),
    /// It waits for the signal of the leader.
    Follow(Arc<Notify>),
}

/// The longest wait of a follower under `section`, or `None` when no call
/// waits. A wave has more than one run only with a `concurrency` over 1,
/// and the owner turns the wait off with `warm_first = false`.
#[must_use]
pub const fn wait_of(section: &ResearchConfig) -> Option<Duration> {
    if section.warm_first && section.concurrency.get() > 1 {
        Some(section.warm_wait)
    } else {
        None
    }
}

/// `model` with the first calls of a wave behind one leader. A follower
/// waits at most `wait`.
#[must_use]
pub fn wrap(model: Arc<dyn AgentModel>, wait: Duration) -> Arc<dyn AgentModel> {
    Arc::new(Warm {
        inner: model,
        wait,
        slots: Mutex::new(HashMap::new()),
    })
}

/// The key of the prefix of `request`, or `None` when the call never
/// waits.
///
/// Only the first call of a draw waits: it has a draw, tools and no answer
/// yet. A call of the main loop has no draw, and a later call of a draw
/// has an answer. Both go at once. A prefix under [`MIN_PREFIX_BYTES`]
/// goes at once too. The key is the digest of the tools as JSON and of
/// each leading system text, each with its length first.
fn key(request: &ChatRequest) -> Option<Digest> {
    if request.draw.is_none()
        || request.tools.is_empty()
        || request
            .messages
            .iter()
            .any(|message| message.role == ChatRole::Assistant)
    {
        return None;
    }
    let tools = serde_json::to_vec(&request.tools).ok()?;
    let system: Vec<&str> = request
        .messages
        .iter()
        .take_while(|message| message.role == ChatRole::System)
        .flat_map(|message| &message.content)
        .filter_map(|part| match part {
            ContentPart::Text(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    let size = tools.len() + system.iter().map(|text| text.len()).sum::<usize>();
    if size < MIN_PREFIX_BYTES {
        return None;
    }
    let mut hash = Sha256::new();
    hash.update((tools.len() as u64).to_le_bytes());
    hash.update(&tools);
    for text in system {
        hash.update((text.len() as u64).to_le_bytes());
        hash.update(text.as_bytes());
    }
    Some(hash.finalize().into())
}

/// A model whose first calls of a wave go behind one leader.
#[derive(Debug)]
struct Warm {
    /// The model that answers.
    inner: Arc<dyn AgentModel>,
    /// The longest wait of a follower.
    wait: Duration,
    /// The state of each prefix.
    slots: Mutex<HashMap<Digest, Slot>>,
}

impl Warm {
    /// What the call with the prefix `key` does. A call that finds no
    /// fresh prefix and no leader becomes the leader.
    fn turn(&self, key: Digest) -> Turn {
        let mut slots = self.slots.lock().unwrap_or_else(PoisonError::into_inner);
        let now = Instant::now();
        match slots.get(&key) {
            Some(Slot::Warm(at)) if now.duration_since(*at) < FRESH => return Turn::Pass,
            Some(Slot::Leading(notify)) => return Turn::Follow(Arc::clone(notify)),
            _ => {}
        }
        slots.retain(|_, slot| match slot {
            Slot::Leading(_) => true,
            Slot::Warm(at) => now.duration_since(*at) < FRESH,
        });
        if !slots.contains_key(&key) && slots.len() >= SLOTS {
            // Too many prefixes at once: this one goes untracked.
            return Turn::Pass;
        }
        let notify = Arc::new(Notify::new());
        slots.insert(key, Slot::Leading(Arc::clone(&notify)));
        drop(slots);
        Turn::Lead(notify)
    }

    /// Whether `notify` still belongs to the leader of `key`.
    fn leading(&self, key: &Digest, notify: &Arc<Notify>) -> bool {
        let slots = self.slots.lock().unwrap_or_else(PoisonError::into_inner);
        matches!(slots.get(key), Some(Slot::Leading(current)) if Arc::ptr_eq(current, notify))
    }

    /// Marks `key` warm now, unless a leader holds it.
    fn warmed(&self, key: Digest) {
        let mut slots = self.slots.lock().unwrap_or_else(PoisonError::into_inner);
        if matches!(slots.get(&key), Some(Slot::Leading(_))) {
            return;
        }
        if slots.contains_key(&key) || slots.len() < SLOTS {
            slots.insert(key, Slot::Warm(Instant::now()));
        }
    }

    /// Waits for the leader of `key` to return, `self.wait` at most.
    async fn follow(&self, key: &Digest, notify: &Arc<Notify>) {
        let notified = notify.notified();
        tokio::pin!(notified);
        // The follower listens before it looks, so a leader that returns
        // in between still wakes it.
        notified.as_mut().enable();
        if !self.leading(key, notify) {
            return;
        }
        if tokio::time::timeout(self.wait, notified).await.is_err() {
            tracing::debug!(
                wait = ?self.wait,
                "the first call of the wave is still out: the next call goes"
            );
        }
    }

    /// Runs `call` for `request` at its turn.
    async fn run<'a>(
        &'a self,
        request: &ChatRequest,
        call: impl FnOnce() -> BoxFuture<'a, Result<ChatResponse, AgentError>>,
    ) -> Result<ChatResponse, AgentError> {
        let Some(key) = key(request) else {
            return call().await;
        };
        match self.turn(key) {
            Turn::Lead(notify) => {
                // The guard signals the followers on each way out, a
                // dropped call included.
                let mut lead = Lead {
                    warm: self,
                    key,
                    notify,
                    ok: false,
                };
                let answer = call().await;
                lead.ok = answer.is_ok();
                drop(lead);
                answer
            }
            Turn::Follow(notify) => {
                self.follow(&key, &notify).await;
                self.after(key, call().await)
            }
            Turn::Pass => self.after(key, call().await),
        }
    }

    /// `answer`, with `key` warm when the call succeeded.
    fn after(
        &self,
        key: Digest,
        answer: Result<ChatResponse, AgentError>,
    ) -> Result<ChatResponse, AgentError> {
        if answer.is_ok() {
            self.warmed(key);
        }
        answer
    }
}

/// The leader of one prefix. When it drops, the prefix is warm after a
/// success and free after a failure, and each follower goes.
struct Lead<'a> {
    /// The wrapper that holds the slot.
    warm: &'a Warm,
    /// The prefix.
    key: Digest,
    /// The signal to the followers.
    notify: Arc<Notify>,
    /// Whether the call succeeded.
    ok: bool,
}

impl Drop for Lead<'_> {
    fn drop(&mut self) {
        {
            let mut slots = self
                .warm
                .slots
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let ours = matches!(
                slots.get(&self.key),
                Some(Slot::Leading(current)) if Arc::ptr_eq(current, &self.notify)
            );
            if ours {
                if self.ok {
                    slots.insert(self.key, Slot::Warm(Instant::now()));
                } else {
                    slots.remove(&self.key);
                }
            }
        }
        self.notify.notify_waiters();
    }
}

// Clone class `model-wrapper-forwards`: this impl passes `model_id`,
// `cost_usd_micros` and `chat_stream` on to the inner model, as each
// wrapper of the daemon stack does. The engine gives each a default, so a
// left-out one still compiles. The test `daemon::tests::stack` fails when
// a wrapper of the stack drops one.
impl AgentModel for Warm {
    fn chat<'a>(
        &'a self,
        request: &'a ChatRequest,
    ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        Box::pin(self.run(request, move || self.inner.chat(request)))
    }

    fn model_id(&self) -> Option<&str> {
        self.inner.model_id()
    }

    fn cost_usd_micros(&self, usage: &TokenUsage) -> Option<u64> {
        self.inner.cost_usd_micros(usage)
    }

    fn chat_stream<'a>(
        &'a self,
        request: &'a ChatRequest,
        on_delta: &'a (dyn Fn(&str) + Send + Sync),
    ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        Box::pin(self.run(request, move || self.inner.chat_stream(request, on_delta)))
    }
}

#[cfg(test)]
mod tests {
    use autumn_harvest_agent::{ChatMessage, DrawId, ErrorKind, StopReason, ToolDefinition};

    use super::*;

    /// A model that answers after `delay`, and keeps when each call
    /// started and what it got.
    #[derive(Debug)]
    struct Slow {
        /// The time each delay counts from.
        start: Instant,
        /// How long each call takes.
        delay: Duration,
        /// Whether the first call fails.
        fail_first: bool,
        /// The start of each call, from `start`, and its request.
        calls: Mutex<Vec<(Duration, ChatRequest)>>,
    }

    impl Slow {
        fn new(delay: Duration) -> Arc<Self> {
            Arc::new(Self {
                start: Instant::now(),
                delay,
                fail_first: false,
                calls: Mutex::new(Vec::new()),
            })
        }

        fn failing(delay: Duration) -> Arc<Self> {
            Arc::new(Self {
                start: Instant::now(),
                delay,
                fail_first: true,
                calls: Mutex::new(Vec::new()),
            })
        }

        /// The start of each call, in seconds from `start`.
        fn starts(&self) -> Vec<u64> {
            self.calls
                .lock()
                .unwrap()
                .iter()
                .map(|(at, _)| at.as_secs())
                .collect()
        }

        fn requests(&self) -> Vec<ChatRequest> {
            self.calls
                .lock()
                .unwrap()
                .iter()
                .map(|(_, request)| request.clone())
                .collect()
        }

        async fn answer(&self, request: &ChatRequest) -> Result<ChatResponse, AgentError> {
            let first = {
                let mut calls = self.calls.lock().unwrap();
                calls.push((self.start.elapsed(), request.clone()));
                calls.len() == 1
            };
            tokio::time::sleep(self.delay).await;
            if first && self.fail_first {
                return Err(AgentError::new(ErrorKind::Unavailable, "overloaded"));
            }
            Ok(ChatResponse {
                content: vec![ContentPart::Text(String::from("ok"))],
                stop_reason: StopReason::EndTurn,
                usage: TokenUsage::new(1, 1),
            })
        }
    }

    impl AgentModel for Slow {
        fn chat<'a>(
            &'a self,
            request: &'a ChatRequest,
        ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
            Box::pin(self.answer(request))
        }

        fn model_id(&self) -> Option<&str> {
            Some("slow")
        }

        fn cost_usd_micros(&self, usage: &TokenUsage) -> Option<u64> {
            Some(u64::from(usage.input_tokens))
        }
    }

    const WAIT: Duration = Duration::from_secs(120);
    const DELAY: Duration = Duration::from_secs(10);

    fn tool(description: &str) -> ToolDefinition {
        ToolDefinition {
            name: String::from("fetch"),
            description: description.to_owned(),
            input_schema: serde_json::json!({"type": "object"}),
        }
    }

    /// The first call of a draw with `system` and a tool of `size` bytes
    /// of description.
    fn first(system: &str, size: usize, source: &str) -> ChatRequest {
        ChatRequest {
            messages: vec![
                ChatMessage::text(ChatRole::System, system),
                ChatMessage::text(ChatRole::User, format!("Read {source}.")),
            ],
            tools: vec![tool(&"d".repeat(size))],
            max_tokens: Some(512),
            temperature: None,
            draw: Some(DrawId::new(1)),
        }
    }

    fn big(source: &str) -> ChatRequest {
        first("You read one source.", 4096, source)
    }

    fn wrapped(slow: &Arc<Slow>, wait: Duration) -> Arc<dyn AgentModel> {
        wrap(Arc::clone(slow) as Arc<dyn AgentModel>, wait)
    }

    #[tokio::test(start_paused = true)]
    async fn the_followers_start_after_the_leader_ends() {
        let slow = Slow::new(DELAY);
        let model = wrapped(&slow, WAIT);
        let (a, b, c) = (big("a"), big("b"), big("c"));
        let (ra, rb, rc) = tokio::join!(model.chat(&a), model.chat(&b), model.chat(&c));
        assert!(ra.is_ok() && rb.is_ok() && rc.is_ok());
        assert_eq!(slow.starts(), vec![0, 10, 10]);
        // The wrapper changes no request. The followers go in any order.
        let sent = slow.requests();
        assert_eq!(sent.len(), 3);
        assert!(sent[0] == a, "the leader goes first");
        assert!(sent.contains(&b) && sent.contains(&c), "a request changed");
    }

    #[tokio::test(start_paused = true)]
    async fn a_warm_prefix_passes_at_once_until_it_goes_cold() {
        let slow = Slow::new(DELAY);
        let model = wrapped(&slow, WAIT);
        model.chat(&big("a")).await.unwrap();
        tokio::time::sleep(Duration::from_secs(60)).await;
        let (b, c) = (big("b"), big("c"));
        let (rb, rc) = tokio::join!(model.chat(&b), model.chat(&c));
        assert!(rb.is_ok() && rc.is_ok());
        assert_eq!(slow.starts(), vec![0, 70, 70], "a warm prefix waits");
        // The last success was at 80 s. Past the fresh time, a wave waits
        // for a leader again.
        tokio::time::sleep(FRESH).await;
        let (d, e) = (big("d"), big("e"));
        let (rd, re) = tokio::join!(model.chat(&d), model.chat(&e));
        assert!(rd.is_ok() && re.is_ok());
        assert_eq!(slow.starts()[3..], [350, 360]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_failed_leader_releases_its_followers() {
        let slow = Slow::failing(DELAY);
        let model = wrapped(&slow, WAIT);
        let (a, b, c) = (big("a"), big("b"), big("c"));
        let (ra, rb, rc) = tokio::join!(model.chat(&a), model.chat(&b), model.chat(&c));
        assert!(ra.is_err(), "the leader fails");
        assert!(rb.is_ok() && rc.is_ok(), "each follower answers");
        assert_eq!(slow.starts(), vec![0, 10, 10]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_failed_leader_leaves_the_prefix_cold() {
        let slow = Slow::failing(DELAY);
        let model = wrapped(&slow, WAIT);
        assert!(model.chat(&big("a")).await.is_err());
        let (b, c) = (big("b"), big("c"));
        let (rb, rc) = tokio::join!(model.chat(&b), model.chat(&c));
        assert!(rb.is_ok() && rc.is_ok());
        assert_eq!(slow.starts(), vec![0, 10, 20], "a new leader goes first");
    }

    #[tokio::test(start_paused = true)]
    async fn a_dropped_leader_releases_its_followers() {
        let slow = Slow::new(Duration::from_secs(100));
        let model = wrapped(&slow, WAIT);
        let (a, b) = (big("a"), big("b"));
        let (ra, rb) = tokio::join!(
            tokio::time::timeout(Duration::from_secs(3), model.chat(&a)),
            model.chat(&b)
        );
        assert!(ra.is_err(), "the leader is dropped");
        assert!(rb.is_ok());
        assert_eq!(slow.starts(), vec![0, 3]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_follower_goes_after_the_wait() {
        let slow = Slow::new(Duration::from_secs(60));
        let model = wrapped(&slow, Duration::from_secs(5));
        let (a, b) = (big("a"), big("b"));
        let (ra, rb) = tokio::join!(model.chat(&a), model.chat(&b));
        assert!(ra.is_ok() && rb.is_ok());
        assert_eq!(slow.starts(), vec![0, 5]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_call_of_the_main_loop_never_waits() {
        let slow = Slow::new(DELAY);
        let model = wrapped(&slow, WAIT);
        let leader = big("a");
        let mut answered = big("b");
        answered
            .messages
            .push(ChatMessage::text(ChatRole::Assistant, "I read b."));
        answered
            .messages
            .push(ChatMessage::text(ChatRole::User, "And c?"));
        let mut chat = big("d");
        chat.draw = None;
        let mut no_tools = big("e");
        no_tools.tools.clear();
        no_tools.messages[0] = ChatMessage::text(ChatRole::System, "s".repeat(4096));
        let (ra, rb, rd, re) = tokio::join!(
            model.chat(&leader),
            model.chat(&answered),
            model.chat(&chat),
            model.chat(&no_tools)
        );
        assert!(ra.is_ok() && rb.is_ok() && rd.is_ok() && re.is_ok());
        assert_eq!(slow.starts(), vec![0, 0, 0, 0]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_small_prefix_never_waits() {
        let slow = Slow::new(DELAY);
        let model = wrapped(&slow, WAIT);
        let (a, b) = (first("Short.", 100, "a"), first("Short.", 100, "b"));
        let (ra, rb) = tokio::join!(model.chat(&a), model.chat(&b));
        assert!(ra.is_ok() && rb.is_ok());
        assert_eq!(slow.starts(), vec![0, 0]);
    }

    #[tokio::test(start_paused = true)]
    async fn different_prefixes_do_not_share_a_slot() {
        let slow = Slow::new(DELAY);
        let model = wrapped(&slow, WAIT);
        let one = first("You read one source.", 4096, "a");
        let other = first("You read another source.", 4096, "b");
        let mut tools = first("You read one source.", 4096, "c");
        tools.tools[0].name = String::from("read_file");
        let same = first("You read one source.", 4096, "d");
        let (r1, r2, r3, r4) = tokio::join!(
            model.chat(&one),
            model.chat(&other),
            model.chat(&tools),
            model.chat(&same)
        );
        assert!(r1.is_ok() && r2.is_ok() && r3.is_ok() && r4.is_ok());
        assert_eq!(
            slow.starts(),
            vec![0, 0, 0, 10],
            "only the same prefix waits"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_stream_waits_too_and_the_wrapper_keeps_the_model() {
        let slow = Slow::new(DELAY);
        let model = wrapped(&slow, WAIT);
        assert_eq!(model.model_id(), Some("slow"));
        assert_eq!(model.cost_usd_micros(&TokenUsage::new(7, 1)), Some(7));
        let (a, b) = (big("a"), big("b"));
        let (ra, rb) = tokio::join!(
            model.chat_stream(&a, &|_| {}),
            model.chat_stream(&b, &|_| {})
        );
        assert!(ra.is_ok() && rb.is_ok());
        assert_eq!(slow.starts(), vec![0, 10]);
    }

    fn section(text: &str) -> ResearchConfig {
        littleguy_core::Config::parse(&format!("owner = \"mark\"\n[research]\n{text}"))
            .unwrap()
            .research
            .unwrap()
    }

    #[test]
    fn a_wave_of_more_than_one_run_waits_unless_the_owner_turns_it_off() {
        assert_eq!(
            wait_of(&section("concurrency = 8")),
            Some(Duration::from_secs(120))
        );
        assert_eq!(
            wait_of(&section("concurrency = 8\nwarm_wait_secs = 30")),
            Some(Duration::from_secs(30))
        );
        assert_eq!(
            wait_of(&section("concurrency = 8\nwarm_first = false")),
            None
        );
        assert_eq!(wait_of(&section("")), None, "one run at a time");
    }

    #[test]
    fn the_key_covers_the_tools_and_the_system_text_alone() {
        let a = big("a");
        let b = big("b");
        assert_eq!(key(&a), key(&b), "the user message is not in the key");
        assert!(key(&a).is_some());
        let mut other = big("a");
        other.messages[0] = ChatMessage::text(ChatRole::System, "You read two sources.");
        assert_ne!(key(&a), key(&other));
    }
}
