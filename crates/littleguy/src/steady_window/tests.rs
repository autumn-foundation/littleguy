//! Tests of the steady window head, over a simulated engine window.

use std::collections::HashSet;
use std::sync::Mutex;

use autumn_harvest_agent::StopReason;
use autumn_harvest_agent::answer_check::RETRY_NOTE;
use littleguy_models::prefix::MEMORY_HEAD;
use serde_json::json;

use super::*;

/// A model that keeps each request it gets.
#[derive(Debug, Default)]
struct Seen {
    requests: Mutex<Vec<ChatRequest>>,
}

impl Seen {
    fn take(&self) -> Vec<ChatRequest> {
        std::mem::take(&mut *self.requests.lock().unwrap())
    }
}

impl AgentModel for Seen {
    fn chat<'a>(
        &'a self,
        request: &'a ChatRequest,
    ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        Box::pin(async move {
            self.requests.lock().unwrap().push(request.clone());
            Ok(ChatResponse {
                content: vec![ContentPart::Text("ok".into())],
                stop_reason: StopReason::EndTurn,
                usage: TokenUsage::default(),
            })
        })
    }

    fn model_id(&self) -> Option<&str> {
        Some("seen")
    }

    fn cost_usd_micros(&self, usage: &TokenUsage) -> Option<u64> {
        Some(u64::from(usage.input_tokens))
    }
}

/// The trim of the engine at the end of each op, ported from
/// `autumn_harvest_agent::agent::trim_window`.
fn trim_window(messages: Vec<ChatMessage>, window: usize) -> Vec<ChatMessage> {
    if messages.len() <= window {
        return messages;
    }
    if window == 0 {
        return Vec::new();
    }
    let earliest = messages.len() - window;
    let starts = |message: &ChatMessage| message.role == ChatRole::User;
    let cut = messages
        .iter()
        .enumerate()
        .skip(earliest)
        .find(|(_, message)| starts(message))
        .or_else(|| messages.iter().enumerate().rev().find(|(_, m)| starts(m)))
        .map_or(0, |(at, _)| at);
    messages.into_iter().skip(cut).collect()
}

fn call(id: &str) -> ChatMessage {
    ChatMessage {
        role: ChatRole::Assistant,
        content: vec![ContentPart::ToolCall {
            id: id.into(),
            name: "web_fetch".into(),
            arguments: json!({}),
        }],
    }
}

fn result(id: &str) -> ChatMessage {
    ChatMessage {
        role: ChatRole::Tool,
        content: vec![ContentPart::ToolResult {
            tool_call_id: id.into(),
            content: format!("page of {id}"),
        }],
    }
}

/// The input of op `n`.
fn input(n: usize) -> String {
    format!("message {n}")
}

/// The tool rounds of op `n`: a varied pattern of 0 to 5.
const fn rounds(n: usize) -> usize {
    [0, 3, 1, 5, 2, 0, 4, 1][n % 8]
}

/// What one op sent: each request of the engine, and what the model saw.
struct Op {
    /// The index of the input of the op in each request of the engine.
    opening: usize,
    /// Each request of the engine.
    engine: Vec<ChatRequest>,
    /// Each request that reached the model.
    seen: Vec<ChatRequest>,
    /// Whether the engine dropped messages before this op.
    full: bool,
}

/// An engine with one window and a system prompt.
struct Engine {
    /// The Tier 0 text of the system prompt.
    tier0: String,
    /// The stored transcript, with no system message.
    transcript: Vec<ChatMessage>,
    /// The window bound.
    window: usize,
    /// Whether a trim dropped messages yet.
    trimmed: bool,
    /// The number of ops run.
    ops: usize,
}

impl Engine {
    fn new(tier0: &str, window: usize) -> Self {
        Self {
            tier0: tier0.into(),
            transcript: Vec::new(),
            window,
            trimmed: false,
            ops: 0,
        }
    }

    /// The system prompt of op `n`: Tier 0, then a snapshot that changes
    /// at each op, as a memory edit does.
    fn system(&self, n: usize) -> ChatMessage {
        ChatMessage::text(
            ChatRole::System,
            format!("{}\n\n{MEMORY_HEAD}\nedit {n}", self.tier0),
        )
    }

    /// Runs one op through `model`, as the engine does: the system prompt,
    /// the transcript and the input, then each tool round, a steer in some
    /// ops, and the answer. The end of the op trims the window.
    async fn op(&mut self, model: &dyn AgentModel, seen: &Seen) -> Op {
        let n = self.ops;
        self.ops += 1;
        let full = self.trimmed;
        let mut messages = vec![self.system(n)];
        messages.extend(self.transcript.iter().cloned());
        let opening = messages.len();
        messages.push(ChatMessage::text(ChatRole::User, input(n)));
        let mut engine = Vec::new();
        for round in 0..rounds(n) {
            let request = request(messages.clone());
            model.chat(&request).await.unwrap();
            engine.push(request);
            let id = format!("c{n}-{round}");
            messages.push(call(&id));
            messages.push(result(&id));
            if round == 0 && n % 5 == 3 {
                messages.push(ChatMessage::text(ChatRole::User, format!("steer {n}")));
            }
        }
        let request = request(messages.clone());
        model.chat(&request).await.unwrap();
        engine.push(request);
        messages.push(ChatMessage::text(
            ChatRole::Assistant,
            format!("answer {n}"),
        ));
        let history: Vec<ChatMessage> = messages
            .into_iter()
            .filter(|message| message.role != ChatRole::System)
            .collect();
        let before = history.len();
        self.transcript = trim_window(history, self.window);
        self.trimmed |= self.transcript.len() < before;
        Op {
            opening,
            engine,
            seen: seen.take(),
            full,
        }
    }
}

fn request(messages: Vec<ChatMessage>) -> ChatRequest {
    ChatRequest {
        messages,
        tools: Vec::new(),
        max_tokens: Some(7),
        temperature: None,
        draw: None,
    }
}

/// The first message after the system messages.
fn head(request: &ChatRequest) -> ChatMessage {
    request
        .messages
        .iter()
        .find(|message| message.role != ChatRole::System)
        .cloned()
        .unwrap()
}

/// The number of times the head changes from one request to the next.
fn moves<'a>(requests: impl IntoIterator<Item = &'a ChatRequest>) -> usize {
    let heads: Vec<ChatMessage> = requests.into_iter().map(head).collect();
    heads.windows(2).filter(|pair| pair[0] != pair[1]).count()
}

/// The number of messages of history before the input of the op.
fn history(request: &ChatRequest, n: usize) -> usize {
    let opening = request
        .messages
        .iter()
        .position(|message| *message == ChatMessage::text(ChatRole::User, input(n)))
        .unwrap();
    request.messages[..opening]
        .iter()
        .filter(|message| message.role != ChatRole::System)
        .count()
}

/// Checks the shape of each request of `op`, the op `n`: the current op
/// is whole, each result has its call, and the system messages stay.
fn check_shape(op: &Op, n: usize) {
    assert_eq!(op.engine.len(), op.seen.len());
    for (engine, seen) in op.engine.iter().zip(&op.seen) {
        let current = &engine.messages[op.opening..];
        assert!(
            seen.messages.ends_with(current),
            "op {n}: the current op is cut"
        );
        let systems = |request: &ChatRequest| -> Vec<ChatMessage> {
            request
                .messages
                .iter()
                .filter(|message| message.role == ChatRole::System)
                .cloned()
                .collect()
        };
        assert_eq!(systems(seen), systems(engine), "op {n}: a system message");
        assert_eq!(seen.messages[0].role, ChatRole::System);
        assert_eq!(head(seen).role, ChatRole::User, "op {n}: a cut off a user");
        let mut calls = HashSet::new();
        for part in seen.messages.iter().flat_map(|message| &message.content) {
            match part {
                ContentPart::ToolCall { id, .. } => {
                    calls.insert(id.clone());
                }
                ContentPart::ToolResult { tool_call_id, .. } => {
                    assert!(calls.remove(tool_call_id), "op {n}: a result lost its call");
                }
                ContentPart::Text(_) => {}
            }
        }
        assert!(calls.is_empty(), "op {n}: a call lost its result");
        assert_eq!(seen.max_tokens, Some(7));
    }
}

const WINDOW: usize = 80;

fn steady(seen: &Arc<Seen>) -> Arc<dyn AgentModel> {
    wrap(
        Arc::clone(seen) as Arc<dyn AgentModel>,
        Some(u32::try_from(WINDOW).unwrap()),
    )
}

#[tokio::test]
async fn the_head_moves_in_halves_over_a_sliding_window() {
    let seen = Arc::new(Seen::default());
    let model = steady(&seen);
    let mut engine = Engine::new("You are littleguy.", WINDOW);
    let mut ops = Vec::new();
    for n in 0..60 {
        let op = engine.op(model.as_ref(), &seen).await;
        check_shape(&op, n);
        if op.full {
            for request in &op.seen {
                let kept = history(request, n);
                assert!(
                    (WINDOW / 2..=WINDOW).contains(&kept),
                    "op {n}: {kept} messages of history"
                );
            }
        }
        ops.push(op);
    }
    assert!(engine.trimmed, "the window filled");
    let baseline = moves(ops.iter().flat_map(|op| &op.engine));
    let steady = moves(ops.iter().flat_map(|op| &op.seen));
    assert!(
        baseline >= 30,
        "the engine head moves at each op: {baseline}"
    );
    assert!(
        steady >= 1,
        "the head moves when the engine drops the anchor"
    );
    assert!(
        steady * 4 <= baseline,
        "the head moved {steady} times, the engine head {baseline} times"
    );
    // Inside an op, the head never moves.
    for op in &ops {
        assert_eq!(moves(&op.seen), 0);
    }
}

#[tokio::test]
async fn the_anchor_holds_across_requests_and_snapshot_edits() {
    let seen = Arc::new(Seen::default());
    let model = steady(&seen);
    let mut engine = Engine::new("You are littleguy.", WINDOW);
    let mut heads = Vec::new();
    for n in 0..40 {
        let op = engine.op(model.as_ref(), &seen).await;
        check_shape(&op, n);
        heads.extend(op.seen.iter().map(head));
    }
    // Once cut, a head stays for several ops in a row.
    let mut runs = Vec::new();
    let mut run = 1;
    for pair in heads.windows(2) {
        if pair[0] == pair[1] {
            run += 1;
        } else {
            runs.push(run);
            run = 1;
        }
    }
    runs.push(run);
    assert!(runs.len() >= 3, "the head moved: {runs:?}");
    assert!(
        runs[1..runs.len() - 1].iter().all(|run| *run >= 3),
        "each head stays for several requests: {runs:?}"
    );
}

#[tokio::test]
async fn another_tier_0_keeps_its_own_anchor() {
    let seen = Arc::new(Seen::default());
    let model = steady(&seen);
    let mut chat = Engine::new("You are littleguy.", WINDOW);
    let mut tick = Engine::new("You are littleguy on a tick.", WINDOW);
    let (mut chats, mut ticks) = (Vec::new(), Vec::new());
    for n in 0..60 {
        let op = chat.op(model.as_ref(), &seen).await;
        check_shape(&op, n);
        chats.extend(op.seen);
        let op = tick.op(model.as_ref(), &seen).await;
        check_shape(&op, n);
        ticks.extend(op.seen);
    }
    let (chat_moves, tick_moves) = (moves(&chats), moves(&ticks));
    assert!(chat_moves <= 15, "the chat head moved {chat_moves} times");
    assert!(tick_moves <= 15, "the tick head moved {tick_moves} times");
}

#[tokio::test]
async fn a_restart_sends_the_whole_window_once_then_steadies() {
    let seen = Arc::new(Seen::default());
    let mut engine = Engine::new("You are littleguy.", WINDOW);
    let first = steady(&seen);
    for _ in 0..30 {
        engine.op(first.as_ref(), &seen).await;
    }
    // A restart: fresh state, the same engine window.
    let fresh = steady(&seen);
    let restart = engine.op(fresh.as_ref(), &seen).await;
    check_shape(&restart, 30);
    for (engine, seen) in restart.engine.iter().zip(&restart.seen) {
        assert_eq!(engine, seen, "the first op after a restart sends it all");
    }
    let mut after = Vec::new();
    for n in 31..60 {
        let op = engine.op(fresh.as_ref(), &seen).await;
        check_shape(&op, n);
        for request in &op.seen {
            let kept = history(request, n);
            assert!((WINDOW / 2..=WINDOW).contains(&kept), "op {n}: {kept}");
        }
        after.extend(op.seen);
    }
    let moved = moves(&after);
    assert!(moved <= 8, "the head moved {moved} times after the restart");
}

#[tokio::test]
async fn a_request_with_no_place_to_cut_passes_unchanged() {
    let seen = Arc::new(Seen::default());
    let model = steady(&seen);
    let one_shot = request(vec![
        ChatMessage::text(ChatRole::System, "You review."),
        ChatMessage::text(ChatRole::User, "Is it right?"),
    ]);
    model.chat(&one_shot).await.unwrap();
    model.chat_stream(&one_shot, &|_| {}).await.unwrap();
    // The only user message is inside the current op.
    let open = request(vec![
        ChatMessage::text(ChatRole::System, "You are littleguy."),
        ChatMessage::text(ChatRole::User, "Read it."),
        call("a"),
        result("a"),
    ]);
    model.chat(&open).await.unwrap();
    assert_eq!(seen.take(), [one_shot.clone(), one_shot, open]);
}

#[tokio::test]
async fn the_switch_off_returns_the_model_as_it_is() {
    let seen = Arc::new(Seen::default());
    let model = wrap(Arc::clone(&seen) as Arc<dyn AgentModel>, None);
    let mut engine = Engine::new("You are littleguy.", 8);
    for _ in 0..12 {
        let op = engine.op(model.as_ref(), &seen).await;
        assert_eq!(op.engine, op.seen);
    }
    let on = steady(&seen);
    assert_eq!(on.model_id(), Some("seen"));
    assert_eq!(
        on.cost_usd_micros(&TokenUsage {
            input_tokens: 9,
            ..TokenUsage::default()
        }),
        Some(9)
    );
}

#[test]
fn a_cut_keeps_each_system_message_in_order() {
    let messages = vec![
        ChatMessage::text(ChatRole::System, "Tier 0"),
        ChatMessage::text(ChatRole::User, "old"),
        ChatMessage::text(ChatRole::System, "a note"),
        ChatMessage::text(ChatRole::Assistant, "old answer"),
        ChatMessage::text(ChatRole::User, "new"),
        ChatMessage::text(ChatRole::System, "later"),
        ChatMessage::text(ChatRole::Assistant, "new answer"),
    ];
    let out = cut(&messages, 4);
    let roles: Vec<ChatRole> = out.iter().map(|message| message.role).collect();
    assert_eq!(
        roles,
        [
            ChatRole::System,
            ChatRole::System,
            ChatRole::User,
            ChatRole::System,
            ChatRole::Assistant
        ]
    );
    assert_eq!(out[1], messages[2]);
    assert_eq!(out[3], messages[5]);
}

#[test]
fn the_plan_follows_the_anchor_rules() {
    let user = |text: &str| ChatMessage::text(ChatRole::User, text);
    let answer = |text: &str| ChatMessage::text(ChatRole::Assistant, text);
    let messages = vec![
        ChatMessage::text(ChatRole::System, "Tier 0"),
        user("a"),
        answer("1"),
        user("b"),
        call("x"),
        result("x"),
        answer("2"),
        user("c"),
        answer("3"),
        user("now"),
    ];
    let places = candidates(&messages);
    let at: Vec<usize> = places.iter().map(|(index, _)| *index).collect();
    assert_eq!(at, [1, 3, 7], "each user message before the last answer");
    // No anchor yet: keep the first place, and cut nothing.
    assert_eq!(
        plan(&messages, 2, None),
        Plan {
            cut: None,
            store: Some(places[0].1)
        }
    );
    // A stored anchor that the window holds: cut there.
    assert_eq!(
        plan(&messages, 2, Some(places[1].1)),
        Plan {
            cut: Some(3),
            store: None
        }
    );
    // A dropped anchor: the latest place with at least `half` messages.
    let gone = digest(["gone"]);
    assert_eq!(
        plan(&messages, 2, Some(gone)),
        Plan {
            cut: Some(7),
            store: Some(places[2].1)
        }
    );
    assert_eq!(
        plan(&messages, 3, Some(gone)),
        Plan {
            cut: Some(3),
            store: Some(places[1].1)
        }
    );
    // No place keeps enough: nothing changes.
    assert_eq!(plan(&messages, 9, Some(gone)), Plan::default());
}

/// An answer that the answer check rejected ends no op, so the window head
/// never moves into the op that goes on.
#[test]
fn a_rejected_answer_gives_no_place_in_the_current_op() {
    let user = |text: &str| ChatMessage::text(ChatRole::User, text);
    let answer = |text: &str| ChatMessage::text(ChatRole::Assistant, text);
    let mut messages = vec![
        ChatMessage::text(ChatRole::System, "Tier 0"),
        user("a"),
        answer("1"),
        user("now"),
        answer("a bad answer"),
        user(&format!("{RETRY_NOTE}\nTry again.")),
    ];
    let at = |messages: &[ChatMessage]| -> Vec<usize> {
        candidates(messages).iter().map(|(at, _)| *at).collect()
    };
    assert_eq!(at(&messages), [1]);
    // Once the op ends, its retry note is still no place to cut.
    messages.push(answer("good"));
    messages.push(user("next"));
    assert_eq!(at(&messages), [1, 3]);
}

#[test]
fn a_repeated_text_never_cuts_below_half_a_window() {
    let user = |text: &str| ChatMessage::text(ChatRole::User, text);
    let answer = |text: &str| ChatMessage::text(ChatRole::Assistant, text);
    // A tick with no clock sends the same text each time. The engine
    // dropped the copy that the anchor was, and a late copy stays.
    let messages = vec![
        ChatMessage::text(ChatRole::System, "Tier 0"),
        user("a"),
        answer("1"),
        user("b"),
        answer("2"),
        user("tick"),
        answer("3"),
        user("now"),
    ];
    let tick = digest(["tick"]);
    // The late copy keeps 2 messages. Half a window is 4, so the head
    // jumps by the rule for a dropped anchor instead.
    assert_eq!(
        plan(&messages, 4, Some(tick)),
        Plan {
            cut: Some(3),
            store: Some(digest(["b"]))
        }
    );
    // A copy that keeps half a window is a fine place to cut.
    assert_eq!(
        plan(&messages, 2, Some(tick)),
        Plan {
            cut: Some(5),
            store: None
        }
    );
}

#[test]
fn a_jump_picks_a_text_that_no_earlier_place_repeats() {
    let user = |text: &str| ChatMessage::text(ChatRole::User, text);
    let answer = |text: &str| ChatMessage::text(ChatRole::Assistant, text);
    let messages = vec![
        user("ok"),
        answer("1"),
        user("b"),
        answer("2"),
        user("ok"),
        answer("3"),
        user("now"),
    ];
    // The latest place that keeps 2 is the second "ok". A stored "ok"
    // finds the first copy, so the head would move back at the next
    // request. The jump picks "b" instead, which stays put.
    let jump = plan(&messages, 2, Some(digest(["gone"])));
    assert_eq!(
        jump,
        Plan {
            cut: Some(2),
            store: Some(digest(["b"]))
        }
    );
    assert_eq!(plan(&messages, 2, jump.store).cut, Some(2));
}

#[test]
fn a_call_that_waits_for_its_result_is_no_place_to_cut() {
    let messages = vec![
        call("x"),
        ChatMessage::text(ChatRole::User, "a steer before the result"),
        result("x"),
        ChatMessage::text(ChatRole::Assistant, "done"),
    ];
    assert_eq!(candidates(&messages), []);
}

#[test]
fn the_key_leaves_out_the_snapshot() {
    let with = |text: &str| vec![ChatMessage::text(ChatRole::System, text)];
    let a = key(&with(&format!("Tier 0\n\n{MEMORY_HEAD}\none")));
    let b = key(&with(&format!("Tier 0\n\n{MEMORY_HEAD}\ntwo")));
    let c = key(&with("Another Tier 0"));
    assert_eq!(a, b);
    assert_ne!(a, c);
}
