//! A full memory block makes room, end to end (ADR `memory-makes-room`).
//!
//! The `memory` block is nearly full. A pass refuses its fact. The daemon
//! plans one clean-up tick. A scripted model merges one entry and removes
//! another. The next pass keeps its fact, and the record holds each entry
//! that left the block, with its flow labels.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};

use autumn_harvest_agent::memory::{EditKey, MemoryOp, MemoryScope, MemoryStore};
use autumn_harvest_agent::{
    AgentError, BoxFuture, ChatRequest, ChatResponse, ChatRole, ContentPart, StopReason, TokenUsage,
};

use littleguy_core::conflict::without_date;

use super::*;

/// The size of the `memory` block in this test.
const SIZE: usize = 200;

/// The first entry. It carries the label [`MAIL`].
const CAT: &str =
    "Mark has a cat. Her name is Ada. She is grey and she sleeps on the desk all day.";

/// The second entry. It carries the label [`CALENDAR`].
const DOG: &str = "Mark has a dog. His name is Bo. He is brown and he walks with Mark at seven.";

/// The entry that merges both.
const PETS: &str = "Mark has a cat, Ada, and a dog, Bo.";

const MAIL: &str = "from-mail";
const CALENDAR: &str = "from-calendar";

/// A model that cleans up when a tick asks it to. Every other call goes
/// to [`MemoryModel`].
#[derive(Debug, Default)]
struct Tidy {
    inner: MemoryModel,
    /// The block that the clean-up edits. Empty is `memory`.
    block: &'static str,
    /// Whether the clean-up only answers, and edits nothing.
    idle: bool,
    /// The calls of the clean-up tick.
    tidies: AtomicU64,
    /// The prompt of the clean-up tick.
    prompt: Mutex<String>,
}

impl Tidy {
    /// The step of the clean-up in `request`: the count of model turns
    /// after its prompt. `None` when no clean-up asks.
    fn step(&self, request: &ChatRequest) -> Option<usize> {
        let at = request.messages.iter().rposition(|message| {
            message.role == ChatRole::User
                && MemoryModel::text(message).contains("Your memory needs room.")
        })?;
        *self.prompt.lock().unwrap_or_else(PoisonError::into_inner) =
            MemoryModel::text(&request.messages[at]);
        Some(
            request.messages[at..]
                .iter()
                .filter(|message| message.role == ChatRole::Assistant)
                .count(),
        )
    }
}

/// A call of the `memory` tool.
fn edit(id: &str, arguments: serde_json::Value) -> ContentPart {
    ContentPart::ToolCall {
        id: id.to_owned(),
        name: String::from("memory"),
        arguments,
    }
}

impl AgentModel for Tidy {
    fn chat<'a>(
        &'a self,
        request: &'a ChatRequest,
    ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        let Some(step) = self.step(request) else {
            return self.inner.chat(request);
        };
        self.tidies.fetch_add(1, Ordering::SeqCst);
        let block = if self.block.is_empty() {
            "memory"
        } else {
            self.block
        };
        let content = match step {
            0 if !self.idle => edit(
                "tidy-1",
                serde_json::json!({
                    "action": "replace", "block": block, "old": "Her name is Ada", "text": PETS,
                }),
            ),
            1 if !self.idle => edit(
                "tidy-2",
                serde_json::json!({"action": "remove", "block": block, "old": "His name is Bo"}),
            ),
            _ => ContentPart::Text(String::from("HEARTBEAT_OK")),
        };
        let stop_reason = if matches!(content, ContentPart::ToolCall { .. }) {
            StopReason::ToolUse
        } else {
            StopReason::EndTurn
        };
        Box::pin(std::future::ready(Ok(ChatResponse {
            content: vec![content],
            stop_reason,
            usage: TokenUsage::new(1, 1),
        })))
    }
}

/// The `memory` block of the assistant.
async fn block(stores: &SqliteStores) -> autumn_harvest_agent::memory::MemoryBlock {
    named(stores, "memory").await
}

/// The block `label` of the assistant, with the date of each entry left
/// out (ADR `a-fact-ends-what-it-makes-false`).
async fn named(stores: &SqliteStores, label: &str) -> autumn_harvest_agent::memory::MemoryBlock {
    let scope = MemoryScope::new("agent:assistant/mark");
    let mut block = MemoryStore::load(stores, &scope)
        .await
        .unwrap()
        .into_iter()
        .find(|block| block.label == label)
        .unwrap();
    block.entries = block
        .entries
        .iter()
        .map(|entry| without_date(entry))
        .collect();
    block.labels = block
        .labels
        .into_iter()
        .map(|(entry, labels)| (without_date(&entry), labels))
        .collect();
    block
}

/// Adds [`CAT`] and [`DOG`] to the block `label`, with no flow labels.
async fn fill(stores: &SqliteStores, label: &str) {
    let scope = MemoryScope::new("agent:assistant/mark");
    for (n, entry) in [CAT, DOG].into_iter().enumerate() {
        let add = MemoryOp::Add {
            block: label.to_owned(),
            text: entry.to_owned(),
        };
        stores
            .apply(&scope, add, &EditKey::new(format!("fill-{label}-{n}")))
            .await
            .unwrap();
    }
}

/// A daemon on `config` and `model`, at `now` on a hand clock.
fn daemon_at(
    dir: &std::path::Path,
    config: &Config,
    model: &Arc<Tidy>,
    now: &str,
) -> (Daemon, HandClock) {
    let clock = HandClock::at(now);
    let hand = clock.clone();
    let daemon = Daemon::open(
        &dir.join("lg.db"),
        config,
        Arc::clone(model) as Arc<dyn AgentModel>,
        UID,
        false,
    )
    .unwrap()
    .with_clock(move || hand.now());
    (daemon, clock)
}

/// Fires the nightly pass now, as 03:00 would.
async fn pass(daemon: &mut Daemon) {
    daemon
        .rt
        .trigger_schedule(
            autumn_harvest_agent::consolidate_all::CONSOLIDATE_ALL_WORKFLOW_NAME,
            false,
            None,
        )
        .unwrap();
    daemon.rt.run_until_idle().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_full_block_and_a_refused_pass_lead_to_a_clean_up_that_frees_room() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(Tidy::default());
    let clock = HandClock::at("2026-11-14T03:00:00Z");
    let hand = clock.clone();
    let mut sized = config();
    sized.memory.memory_chars = SIZE;
    let mut daemon = Daemon::open(
        &dir.path().join("lg.db"),
        &sized,
        Arc::clone(&model) as Arc<dyn AgentModel>,
        UID,
        false,
    )
    .unwrap()
    .with_clock(move || hand.now());
    let stores = Arc::clone(daemon.kit.stores.as_ref().unwrap());
    let scope = MemoryScope::new("agent:assistant/mark");
    for (n, (entry, label)) in [(CAT, MAIL), (DOG, CALENDAR)].into_iter().enumerate() {
        let add = MemoryOp::Add {
            block: String::from("memory"),
            text: entry.to_owned(),
        };
        let labels = BTreeSet::from([label.to_owned()]);
        stores
            .apply_labelled(&scope, add, &EditKey::new(format!("fill-{n}")), &labels)
            .await
            .unwrap();
    }
    let full = block(&stores).await;
    assert!(
        full.used_chars() * 100 < SIZE * 90,
        "under 90%: the refusal asks"
    );

    // A conversation, then a pass whose fact does not fit.
    daemon
        .handle_request(UID, request("r-1", "I like tea"))
        .await;
    pass(&mut daemon).await;
    assert!(
        !block(&stores)
            .await
            .entries
            .iter()
            .any(|e| e.contains("tea")),
        "the store refused the fact"
    );

    // The tick plans one clean-up at the engine minimum.
    daemon.tick().await.unwrap();
    assert_eq!(armed(&daemon), Some(utc("2026-11-14T03:01:00Z")));
    clock.set("2026-11-14T03:01:01Z");
    tick_until(&mut daemon, || model.tidies.load(Ordering::SeqCst) >= 3).await;
    assert_eq!(
        model.tidies.load(Ordering::SeqCst),
        3,
        "replace, remove, answer"
    );
    let prompt = model.prompt.lock().unwrap().clone();
    assert!(
        prompt.contains("- Block \"memory\" holds 156 of 200 characters (78%). A pass refused"),
        "{prompt}"
    );
    assert!(
        prompt.contains("A note keeps no flow labels"),
        "a labelled entry moves into no note: {prompt}"
    );

    // The clean-up freed room, and the merged entry keeps both labels.
    let tidy = block(&stores).await;
    assert_eq!(tidy.entries, vec![String::from(PETS)]);
    let labels = tidy.labels.get(PETS).cloned().unwrap_or_default();
    assert!(
        labels.contains(MAIL) && labels.contains(CALENDAR),
        "{labels:?}"
    );

    // Each entry that left has a record, with its labels.
    let left = stores.memory_left(10).unwrap();
    assert_eq!(left.len(), 2, "{left:?}");
    let cat = left.iter().find(|left| left.entry == CAT).unwrap();
    let replaced_by = cat.replaced_by.as_deref().map(without_date);
    assert_eq!(replaced_by.as_deref(), Some(PETS));
    assert_eq!(cat.labels, vec![String::from(MAIL)]);
    let dog = left.iter().find(|left| left.entry == DOG).unwrap();
    assert_eq!(dog.replaced_by, None);
    assert_eq!(dog.labels, vec![String::from(CALENDAR)]);

    // The next pass reads the waiting episode, and its fact fits.
    pass(&mut daemon).await;
    let after = block(&stores).await;
    assert!(
        after.entries.iter().any(|entry| entry.contains("tea")),
        "{:?}",
        after.entries
    );
    for entry in [CAT, DOG, PETS] {
        assert!(
            after.entries.iter().any(|kept| kept == entry)
                || left.iter().any(|left| left.entry == entry),
            "{entry} left with no record"
        );
    }

    // The clean-up ran once for this state.
    let calls = model.tidies.load(Ordering::SeqCst);
    for minute in 3..6 {
        clock.set(&format!("2026-11-14T03:0{minute}:30Z"));
        daemon.tick().await.unwrap();
    }
    assert_eq!(model.tidies.load(Ordering::SeqCst), calls);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_block_at_ninety_percent_makes_room_with_no_pass() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(Tidy::default());
    let clock = HandClock::at("2026-11-14T12:00:00Z");
    let hand = clock.clone();
    let mut sized = config();
    sized.memory.memory_chars = 170;
    let mut daemon = Daemon::open(
        &dir.path().join("lg.db"),
        &sized,
        Arc::clone(&model) as Arc<dyn AgentModel>,
        UID,
        false,
    )
    .unwrap()
    .with_clock(move || hand.now());
    let stores = Arc::clone(daemon.kit.stores.as_ref().unwrap());
    let scope = MemoryScope::new("agent:assistant/mark");
    for (n, entry) in [CAT, DOG].into_iter().enumerate() {
        let add = MemoryOp::Add {
            block: String::from("memory"),
            text: entry.to_owned(),
        };
        stores
            .apply(&scope, add, &EditKey::new(format!("fill-{n}")))
            .await
            .unwrap();
    }
    daemon.tick().await.unwrap();
    assert_eq!(armed(&daemon), Some(utc("2026-11-14T12:01:00Z")));
    clock.set("2026-11-14T12:01:01Z");
    tick_until(&mut daemon, || model.tidies.load(Ordering::SeqCst) >= 3).await;
    let prompt = model.prompt.lock().unwrap().clone();
    assert!(prompt.contains("(91%). It is nearly full."), "{prompt}");
    assert!(prompt.contains("note tool"), "no label: detail may move");
    assert!(prompt.contains("HEARTBEAT_OK"));
    assert_eq!(block(&stores).await.entries, vec![String::from(PETS)]);
    assert_eq!(stores.memory_left(10).unwrap().len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_owner_can_turn_the_clean_up_off() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(Tidy::default());
    let clock = HandClock::at("2026-11-14T12:00:00Z");
    let hand = clock.clone();
    let mut sized = config();
    sized.memory.memory_chars = 170;
    sized.memory.cleanup = false;
    let mut daemon = Daemon::open(
        &dir.path().join("lg.db"),
        &sized,
        Arc::clone(&model) as Arc<dyn AgentModel>,
        UID,
        false,
    )
    .unwrap()
    .with_clock(move || hand.now());
    let stores = Arc::clone(daemon.kit.stores.as_ref().unwrap());
    let scope = MemoryScope::new("agent:assistant/mark");
    for (n, entry) in [CAT, DOG].into_iter().enumerate() {
        let add = MemoryOp::Add {
            block: String::from("memory"),
            text: entry.to_owned(),
        };
        stores
            .apply(&scope, add, &EditKey::new(format!("fill-{n}")))
            .await
            .unwrap();
    }
    for minute in 0..4 {
        clock.set(&format!("2026-11-14T12:0{minute}:30Z"));
        daemon.tick().await.unwrap();
    }
    assert_eq!(model.tidies.load(Ordering::SeqCst), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_pass_keeps_the_clean_up_that_waits() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(Tidy {
        block: "user",
        ..Tidy::default()
    });
    let mut sized = config();
    sized.memory.user_chars = 170;
    let (mut daemon, clock) = daemon_at(dir.path(), &sized, &model, "2026-11-14T12:00:00Z");
    let stores = Arc::clone(daemon.kit.stores.as_ref().unwrap());
    fill(&stores, "user").await;
    daemon.tick().await.unwrap();
    assert_eq!(armed(&daemon), Some(utc("2026-11-14T12:01:00Z")));

    // Before the clean-up runs, a pass learns a fact that fits, and a look
    // notices it.
    daemon
        .handle_request(UID, request("r-1", "I like tea"))
        .await;
    pass(&mut daemon).await;
    daemon.passes_seen = None;
    daemon.notice_passes().await.unwrap();
    let (_, planned) = daemon
        .wake
        .as_ref()
        .and_then(Wake::pending_reflection)
        .unwrap();
    assert!(planned.contains(crate::wake::REFLECT_PROMPT), "{planned}");
    assert!(planned.contains("Your memory needs room."), "{planned}");
    daemon.arm_wake().await.unwrap();
    // The engine takes the new arm before the old one is due.
    daemon.rt.run_until_idle().await.unwrap();

    // One tick reflects on the pass and cleans up.
    clock.set("2026-11-14T12:01:01Z");
    tick_until(&mut daemon, || model.tidies.load(Ordering::SeqCst) >= 3).await;
    let prompt = model.prompt.lock().unwrap().clone();
    assert!(prompt.contains(crate::wake::REFLECT_PROMPT), "{prompt}");
    assert!(
        prompt.contains("- Block \"user\" holds 156 of 170"),
        "{prompt}"
    );
    assert_eq!(
        named(&stores, "user").await.entries,
        vec![String::from(PETS)]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_clean_up_that_waits_survives_a_reload() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(Tidy::default());
    let mut sized = config();
    sized.memory.memory_chars = 170;
    let (mut daemon, clock) = daemon_at(dir.path(), &sized, &model, "2026-11-14T12:00:00Z");
    let stores = Arc::clone(daemon.kit.stores.as_ref().unwrap());
    fill(&stores, "memory").await;
    daemon.tick().await.unwrap();
    assert_eq!(armed(&daemon), Some(utc("2026-11-14T12:01:00Z")));

    // A new plan comes while the clean-up is armed.
    let mut briefed = sized.clone();
    briefed.brief = Some(littleguy_core::BriefConfig {
        schedule: String::from("0 7 * * *"),
        timezone: String::from("UTC"),
        prompt: String::from("the day ahead"),
        to: None,
    });
    daemon.reload(briefed).unwrap();
    daemon.tick().await.unwrap();
    assert_eq!(armed(&daemon), Some(utc("2026-11-14T12:01:00Z")));
    clock.set("2026-11-14T12:01:01Z");
    tick_until(&mut daemon, || model.tidies.load(Ordering::SeqCst) >= 3).await;
    assert_eq!(block(&stores).await.entries, vec![String::from(PETS)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_clean_up_that_frees_no_room_waits_for_the_next_refused_pass() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(Tidy {
        idle: true,
        ..Tidy::default()
    });
    let mut sized = config();
    sized.memory.memory_chars = 170;
    let (mut daemon, clock) = daemon_at(dir.path(), &sized, &model, "2026-11-14T12:00:00Z");
    let stores = Arc::clone(daemon.kit.stores.as_ref().unwrap());
    fill(&stores, "memory").await;
    daemon
        .handle_request(UID, request("r-1", "I like tea"))
        .await;
    pass(&mut daemon).await;
    daemon.tick().await.unwrap();
    clock.set("2026-11-14T12:01:01Z");
    tick_until(&mut daemon, || model.tidies.load(Ordering::SeqCst) >= 1).await;
    assert_eq!(model.tidies.load(Ordering::SeqCst), 1);

    // The block is still full, but no pass refused a fact since.
    for minute in 2..7 {
        clock.set(&format!("2026-11-14T12:0{minute}:30Z"));
        daemon.tick().await.unwrap();
    }
    assert_eq!(model.tidies.load(Ordering::SeqCst), 1, "no second clean-up");

    // The next refused pass asks again.
    daemon
        .handle_request(UID, request("r-2", "I like milk"))
        .await;
    pass(&mut daemon).await;
    clock.set("2026-11-14T12:08:00Z");
    daemon.tick().await.unwrap();
    clock.set("2026-11-14T12:09:01Z");
    tick_until(&mut daemon, || model.tidies.load(Ordering::SeqCst) >= 2).await;
    assert_eq!(model.tidies.load(Ordering::SeqCst), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_before_the_clean_up_plans_it_again() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(Tidy::default());
    let mut sized = config();
    sized.memory.memory_chars = 170;
    {
        let (mut daemon, _clock) = daemon_at(dir.path(), &sized, &model, "2026-11-14T12:00:00Z");
        let stores = Arc::clone(daemon.kit.stores.as_ref().unwrap());
        fill(&stores, "memory").await;
        daemon.tick().await.unwrap();
        assert_eq!(armed(&daemon), Some(utc("2026-11-14T12:01:00Z")));
    }

    // The daemon stops before the tick, and starts again.
    let (mut daemon, clock) = daemon_at(dir.path(), &sized, &model, "2026-11-14T12:00:30Z");
    let stores = Arc::clone(daemon.kit.stores.as_ref().unwrap());
    daemon.tick().await.unwrap();
    clock.set("2026-11-14T12:01:31Z");
    tick_until(&mut daemon, || model.tidies.load(Ordering::SeqCst) >= 3).await;
    assert_eq!(block(&stores).await.entries, vec![String::from(PETS)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_after_the_clean_up_plans_no_second_one() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(Tidy {
        idle: true,
        ..Tidy::default()
    });
    let mut sized = config();
    sized.memory.memory_chars = 170;
    {
        let (mut daemon, clock) = daemon_at(dir.path(), &sized, &model, "2026-11-14T12:00:00Z");
        let stores = Arc::clone(daemon.kit.stores.as_ref().unwrap());
        fill(&stores, "memory").await;
        daemon.tick().await.unwrap();
        // A later look, as after a reload, holds the next look back while
        // the tick runs.
        daemon.passes_seen = Some(utc("2026-11-14T12:00:30Z"));
        clock.set("2026-11-14T12:01:01Z");
        tick_until(&mut daemon, || model.tidies.load(Ordering::SeqCst) >= 1).await;
        assert_eq!(model.tidies.load(Ordering::SeqCst), 1);
    }

    // The daemon stops right after the tick, before the next look.
    let (mut daemon, clock) = daemon_at(dir.path(), &sized, &model, "2026-11-14T12:01:10Z");
    for minute in 1..6 {
        clock.set(&format!("2026-11-14T12:0{minute}:30Z"));
        daemon.tick().await.unwrap();
    }
    assert_eq!(model.tidies.load(Ordering::SeqCst), 1, "no second clean-up");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_smaller_size_from_the_owner_brings_the_block_under_it() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(Tidy::default());
    let mut sized = config();
    sized.memory.memory_chars = SIZE;
    let (mut daemon, clock) = daemon_at(dir.path(), &sized, &model, "2026-11-14T12:00:00Z");
    let stores = Arc::clone(daemon.kit.stores.as_ref().unwrap());
    fill(&stores, "memory").await;

    // The owner sets a size below what the block holds. The store keeps
    // each entry, so the block keeps a larger size for now.
    let mut smaller = sized.clone();
    smaller.memory.memory_chars = 100;
    daemon.reload(smaller).unwrap();
    assert_eq!(block(&stores).await.limit_chars, 156);

    daemon.tick().await.unwrap();
    assert_eq!(armed(&daemon), Some(utc("2026-11-14T12:01:00Z")));
    clock.set("2026-11-14T12:01:01Z");
    tick_until(&mut daemon, || model.tidies.load(Ordering::SeqCst) >= 3).await;
    let prompt = model.prompt.lock().unwrap().clone();
    assert!(
        prompt.contains(
            "- Block \"memory\" holds 156 of 100 characters (156%). The owner set a smaller \
             size. Bring it to 70 characters or less."
        ),
        "{prompt}"
    );
    assert_eq!(block(&stores).await.entries, vec![String::from(PETS)]);
    assert_eq!(stores.memory_left(10).unwrap().len(), 2);

    // A look after the clean-up shrinks the block to the size of the owner.
    clock.set("2026-11-14T12:02:30Z");
    daemon.tick().await.unwrap();
    assert_eq!(block(&stores).await.limit_chars, 100);
    assert_eq!(model.tidies.load(Ordering::SeqCst), 3, "no second clean-up");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_smaller_size_after_an_idle_clean_up_asks_again() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(Tidy {
        idle: true,
        ..Tidy::default()
    });
    let mut sized = config();
    sized.memory.memory_chars = 170;
    let (mut daemon, clock) = daemon_at(dir.path(), &sized, &model, "2026-11-14T12:00:00Z");
    let stores = Arc::clone(daemon.kit.stores.as_ref().unwrap());
    fill(&stores, "memory").await;
    daemon.tick().await.unwrap();
    clock.set("2026-11-14T12:01:01Z");
    tick_until(&mut daemon, || model.tidies.load(Ordering::SeqCst) >= 1).await;

    // The block is the same, but the owner sets a smaller size.
    let mut smaller = sized.clone();
    smaller.memory.memory_chars = 160;
    daemon.reload(smaller).unwrap();
    for minute in 2..7 {
        clock.set(&format!("2026-11-14T12:0{minute}:30Z"));
        daemon.tick().await.unwrap();
    }
    assert_eq!(model.tidies.load(Ordering::SeqCst), 2, "one more clean-up");
    let prompt = model.prompt.lock().unwrap().clone();
    assert!(prompt.contains("holds 156 of 160 characters"), "{prompt}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_size_below_the_entries_after_an_idle_clean_up_asks_again() {
    // Issue 229: the owner shrinks the block below what it holds, as with
    // `memory_chars` 300 to 100 at 277 used.
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(Tidy {
        idle: true,
        ..Tidy::default()
    });
    let mut sized = config();
    sized.memory.memory_chars = 170;
    let (mut daemon, clock) = daemon_at(dir.path(), &sized, &model, "2026-11-14T12:00:00Z");
    let stores = Arc::clone(daemon.kit.stores.as_ref().unwrap());
    fill(&stores, "memory").await;
    daemon.tick().await.unwrap();
    clock.set("2026-11-14T12:01:01Z");
    tick_until(&mut daemon, || model.tidies.load(Ordering::SeqCst) >= 1).await;

    let mut smaller = sized.clone();
    smaller.memory.memory_chars = 100;
    daemon.reload(smaller).unwrap();
    assert_eq!(block(&stores).await.limit_chars, 156, "no entry drops");
    for minute in 2..7 {
        clock.set(&format!("2026-11-14T12:0{minute}:30Z"));
        daemon.tick().await.unwrap();
    }
    assert_eq!(model.tidies.load(Ordering::SeqCst), 2, "one more clean-up");
    let prompt = model.prompt.lock().unwrap().clone();
    assert!(
        prompt.contains("holds 156 of 100 characters (156%). The owner set a smaller size."),
        "{prompt}"
    );

    // The second clean-up also frees nothing. No third one follows.
    for minute in 7..13 {
        clock.set(&format!("2026-11-14T12:{minute:02}:30Z"));
        daemon.tick().await.unwrap();
    }
    assert_eq!(model.tidies.load(Ordering::SeqCst), 2, "no third clean-up");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_shared_tick_survives_a_reload_while_it_waits() {
    // Issue 229: a reflection and a clean-up share one tick, and a reload
    // comes before the tick runs.
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(Tidy {
        block: "user",
        ..Tidy::default()
    });
    let mut sized = config();
    sized.memory.user_chars = 170;
    let (mut daemon, clock) = daemon_at(dir.path(), &sized, &model, "2026-11-14T12:00:00Z");
    let stores = Arc::clone(daemon.kit.stores.as_ref().unwrap());
    fill(&stores, "user").await;
    daemon.tick().await.unwrap();
    daemon
        .handle_request(UID, request("r-1", "I like tea"))
        .await;
    pass(&mut daemon).await;
    daemon.passes_seen = None;
    daemon.notice_passes().await.unwrap();
    daemon.arm_wake().await.unwrap();
    daemon.rt.run_until_idle().await.unwrap();

    let mut briefed = sized.clone();
    briefed.brief = Some(littleguy_core::BriefConfig {
        schedule: String::from("0 7 * * *"),
        timezone: String::from("UTC"),
        prompt: String::from("the day ahead"),
        to: None,
    });
    // The reload keeps the shared plan. The next arm books it again.
    daemon.reload(briefed).unwrap();
    let (_, planned) = daemon
        .wake
        .as_ref()
        .and_then(Wake::pending_reflection)
        .unwrap();
    assert!(planned.contains(crate::wake::REFLECT_PROMPT), "{planned}");
    assert!(planned.contains("Your memory needs room."), "{planned}");
    daemon.tick().await.unwrap();

    clock.set("2026-11-14T12:01:01Z");
    tick_until(&mut daemon, || model.tidies.load(Ordering::SeqCst) >= 3).await;
    let prompt = model.prompt.lock().unwrap().clone();
    assert!(prompt.contains(crate::wake::REFLECT_PROMPT), "{prompt}");
    assert_eq!(
        named(&stores, "user").await.entries,
        vec![String::from(PETS)]
    );
    for minute in 2..5 {
        clock.set(&format!("2026-11-14T12:0{minute}:30Z"));
        daemon.tick().await.unwrap();
    }
    assert_eq!(model.tidies.load(Ordering::SeqCst), 3, "one clean-up");
}

/// Ticks past the look and the wake of three minutes from `minute`.
#[cfg(feature = "held-memory")]
async fn three_minutes(daemon: &mut Daemon, clock: &HandClock, minute: u32) {
    for minute in minute..minute + 3 {
        clock.set(&format!("2026-11-14T12:{minute:02}:30Z"));
        daemon.tick().await.unwrap();
    }
}

#[cfg(feature = "held-memory")]
#[tokio::test(flavor = "multi_thread")]
async fn a_clean_up_waits_while_its_held_edits_wait_for_the_owner() {
    use littleguy_stores::held::HeldState;

    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(Tidy::default());
    let mut sized = config();
    sized.memory.memory_chars = 170;
    let (mut daemon, clock) = daemon_at(dir.path(), &sized, &model, "2026-11-14T12:00:00Z");
    let stores = Arc::clone(daemon.kit.stores.as_ref().unwrap());
    fill(&stores, "memory").await;
    daemon.tick().await.unwrap();
    // The conversation read a page, so each edit of the clean-up is held.
    daemon.kit.untrusted.see();
    clock.set("2026-11-14T12:01:01Z");
    tick_until(&mut daemon, || model.tidies.load(Ordering::SeqCst) >= 3).await;
    let held = stores.held_waiting().unwrap();
    assert_eq!(held.len(), 2, "the replace and the remove wait: {held:?}");
    assert_eq!(block(&stores).await.entries.len(), 2);

    // A new entry is a new state of the full block. A second clean-up would
    // ask for the same room, and its edits would wait too.
    let scope = MemoryScope::new("agent:assistant/mark");
    let add = MemoryOp::Add {
        block: String::from("memory"),
        text: String::from("Tea."),
    };
    stores
        .apply(&scope, add, &EditKey::new("new-state"))
        .await
        .unwrap();
    three_minutes(&mut daemon, &clock, 3).await;
    assert_eq!(model.tidies.load(Ordering::SeqCst), 3, "no second clean-up");
    assert_eq!(stores.held_waiting().unwrap(), held);

    // The owner decided one edit. The other still waits.
    stores
        .decide_held(held[0].id, HeldState::Dropped, 1)
        .unwrap();
    three_minutes(&mut daemon, &clock, 6).await;
    assert_eq!(model.tidies.load(Ordering::SeqCst), 3, "one edit waits");

    // With no edit left to decide, the block makes room again.
    stores
        .decide_held(held[1].id, HeldState::Dropped, 1)
        .unwrap();
    three_minutes(&mut daemon, &clock, 9).await;
    assert!(model.tidies.load(Ordering::SeqCst) > 3, "a new clean-up");
}

/// A build without the held list cannot decide or expire an edit that an
/// earlier build held, so that edit stops no clean-up.
#[cfg(not(feature = "held-memory"))]
#[tokio::test(flavor = "multi_thread")]
async fn an_old_held_edit_stops_no_clean_up_without_the_held_list() {
    use littleguy_stores::held::{HeldEdit, HeldSource, NewHeld};

    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(Tidy::default());
    let mut sized = config();
    sized.memory.memory_chars = 170;
    let (mut daemon, clock) = daemon_at(dir.path(), &sized, &model, "2026-11-14T12:00:00Z");
    let stores = Arc::clone(daemon.kit.stores.as_ref().unwrap());
    fill(&stores, "memory").await;
    stores
        .hold(&NewHeld {
            scope: String::from("agent:assistant/mark"),
            block: String::from("memory"),
            edit: HeldEdit::Remove {
                old: String::from(CAT),
            },
            labels: Vec::new(),
            source: HeldSource::Tool,
            key: String::from("old"),
            at_ms: 0,
        })
        .unwrap();
    daemon.tick().await.unwrap();
    clock.set("2026-11-14T12:01:01Z");
    tick_until(&mut daemon, || model.tidies.load(Ordering::SeqCst) >= 3).await;
}
