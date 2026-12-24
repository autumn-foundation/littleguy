//! Old tool results leave each model call of the assistant (ADR
//! `old-tool-results-are-masked`).
//!
//! The window of a durable assistant keeps every tool result of every
//! earlier message until a context reset. A page that the assistant fetched
//! three messages ago still costs its full size in each later call, and a
//! long window recalls worse. A model wrapper replaces each large result
//! with a short placeholder once the model answered the message that called
//! it.
//!
//! The mask moves only when a message ends. An op is one message: the model
//! calls tools in rounds, and it answers with no tool call at the end. So
//! the last answer with no tool call is the boundary. Each result before it
//! belongs to a message that ended. Inside an op, no new answer comes, so
//! each request of the op masks the same results, and the provider cache
//! holds. A steer of the owner adds a user message but no answer, so it
//! does not move the mask either.
//!
//! A long op is the exception (ADR `the-window-of-the-model-bounds-the-op`).
//! A coding op or a tick can run hundreds of tool rounds in one message, and
//! nothing in it would be hidden until the context reset. So at a soft mark
//! of the request cap, the mask also moves inside the op. It hides each
//! large result of the op before the recent rounds, and then holds still
//! until a later request reaches the mark again. arXiv 2609.20804 finds
//! that eliding at a soft mark before a summary at a hard mark costs least.
//!
//! The soft mask depends only on the prefix of the window. Each crossing of
//! the mark is found by a walk from the start of the op, and the rounds
//! after it do not change it. An op only adds rounds, so each later request
//! finds the same crossings and hides the same results. The cache misses
//! once for each crossing, not for each request.
//!
//! A call has a cost too: a note or a file that the assistant wrote is an
//! argument of its call (issue #261). So the mask of an ended message also
//! hides each long string in the arguments of its calls. The soft mask
//! leaves the arguments, because the model still works from them.
//!
//! The wrapper changes only what the provider sees. The engine keeps each
//! result in its history, its transcript and its replay. A skill body and
//! the restored progress notes stay, because the model needs them for the
//! rest of the window.

use std::sync::Arc;

use autumn_harvest_agent::{
    AgentError, AgentModel, BoxFuture, ChatMessage, ChatRequest, ChatResponse, ChatRole,
    ContentPart, TokenUsage,
};

use serde_json::Value;

use crate::tool_pairs::Pairs;

/// The tools whose results always stay in full. A skill body is standing
/// know-how for the whole window. The restored notes are the memory of a
/// context reset.
const KEPT_TOOLS: [&str; 2] = [
    autumn_harvest_agent::skill::LOAD_SKILL_TOOL,
    autumn_harvest_agent::context_reset::SAVE_PROGRESS_TOOL,
];

/// The placeholder of a result of `chars` characters from the tool `name`.
fn placeholder(name: Option<&str>, chars: usize) -> String {
    // A tool name comes from the model. Only a plain name goes into the
    // text, so the placeholder cannot carry other words.
    let tool = name
        .filter(|name| crate::tool_name::is_plain(name))
        .map_or_else(|| String::from("a tool"), |name| format!("`{name}`"));
    format!(
        "[littleguy hid this result of {tool} from an earlier message to save room: \
         {chars} characters. Call the tool again if you need it.]"
    )
}

/// The placeholder of a result of `chars` characters from the tool `name`,
/// hidden inside the op at the soft mark.
fn op_placeholder(name: Option<&str>, chars: usize) -> String {
    let tool = name
        .filter(|name| crate::tool_name::is_plain(name))
        .map_or_else(|| String::from("a tool"), |name| format!("`{name}`"));
    format!(
        "[littleguy hid this result of {tool} from earlier in this task to save room: \
         {chars} characters. Call the tool again if you need it.]"
    )
}

/// The start of the placeholder of an argument.
const ARGUMENT_START: &str = "[littleguy hid this text from an earlier call to save room: ";

/// The end of the placeholder of an argument, after the size.
const ARGUMENT_END: &str = " characters. The call had the full text.]";

/// The placeholder of a string of `chars` characters in the arguments of a
/// call.
fn argument_placeholder(chars: usize) -> String {
    format!("{ARGUMENT_START}{chars}{ARGUMENT_END}")
}

/// Whether `text` is the placeholder of an argument and nothing else. A
/// text that only quotes one, such as this source file, is not.
fn is_argument_placeholder(text: &str) -> bool {
    text.trim()
        .strip_prefix(ARGUMENT_START)
        .and_then(|rest| rest.strip_suffix(ARGUMENT_END))
        .is_some_and(|chars| !chars.is_empty() && chars.bytes().all(|b| b.is_ascii_digit()))
}

/// Whether a string in `arguments` is the placeholder of an argument. The
/// model copied it from an earlier call, and the text that it stands for is
/// not there.
#[must_use]
pub fn copies_placeholder(arguments: &Value) -> bool {
    match arguments {
        Value::String(text) => is_argument_placeholder(text),
        Value::Array(items) => items.iter().any(copies_placeholder),
        Value::Object(fields) => fields.values().any(copies_placeholder),
        Value::Null | Value::Bool(_) | Value::Number(_) => false,
    }
}

/// `arguments` with each string of more than `over` characters replaced by
/// a placeholder, or `None` when no string is that long. The keys and the
/// shape stay.
fn hidden_arguments(arguments: &Value, over: usize) -> Option<Value> {
    match arguments {
        Value::String(text) => {
            let chars = text.chars().count();
            (chars > over).then(|| Value::String(argument_placeholder(chars)))
        }
        Value::Array(items) => {
            let mut out: Option<Vec<Value>> = None;
            for (index, item) in items.iter().enumerate() {
                if let Some(item) = hidden_arguments(item, over) {
                    out.get_or_insert_with(|| items.clone())[index] = item;
                }
            }
            out.map(Value::Array)
        }
        Value::Object(fields) => {
            let mut out = None;
            for (key, field) in fields {
                if let Some(field) = hidden_arguments(field, over) {
                    out.get_or_insert_with(|| fields.clone())
                        .insert(key.clone(), field);
                }
            }
            out.map(Value::Object)
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => None,
    }
}

/// The assistant message `message` with the long strings in the arguments
/// of its calls hidden, or `None` when nothing changes. A call of a kept
/// tool stays as it is.
fn hidden_calls(message: &ChatMessage, over: usize) -> Option<ChatMessage> {
    if message.role != ChatRole::Assistant {
        return None;
    }
    let mut out: Option<ChatMessage> = None;
    for (slot, part) in message.content.iter().enumerate() {
        let ContentPart::ToolCall {
            id,
            name,
            arguments,
        } = part
        else {
            continue;
        };
        if KEPT_TOOLS.contains(&name.as_str()) {
            continue;
        }
        if let Some(arguments) = hidden_arguments(arguments, over) {
            out.get_or_insert_with(|| message.clone()).content[slot] = ContentPart::ToolCall {
                id: id.clone(),
                name: name.clone(),
                arguments,
            };
        }
    }
    out
}

/// The soft mark of a long op (ADR `the-window-of-the-model-bounds-the-op`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Soft {
    /// The bytes of a request at which the mask moves inside the op.
    pub mark: u64,
    /// The bytes that the recent rounds may keep in full. The last two
    /// rounds stay in full even when they are larger.
    pub recent: u64,
}

impl Soft {
    /// The soft mark at `percent` of the request cap `cap`, with 30% of the
    /// cap for the recent rounds. `None` when `cap` is 0.
    #[must_use]
    pub fn of(cap: u64, percent: u8) -> Option<Self> {
        (cap > 0).then(|| Self {
            mark: littleguy_core::compaction::due_bytes(cap, percent),
            recent: cap / 100 * RECENT_PERCENT + cap % 100 * RECENT_PERCENT / 100,
        })
    }
}

/// The share of the request cap, in percent, that the recent rounds keep
/// in full. The paper keeps 30% of the window and at least two turns.
pub const RECENT_PERCENT: u64 = 30;

/// The fewest tool rounds that stay in full at a crossing.
pub const RECENT_ROUNDS: usize = 2;

/// The bytes of `value` as JSON, as the engine measures a request.
fn bytes<T: serde::Serialize + ?Sized>(value: &T) -> u64 {
    autumn_harvest_agent::bounds::json_len(value)
}

/// The message at `index` with each result of more than `over` characters
/// replaced by `hide`, or `None` when no result changes. `pairs` names the
/// call of each result.
fn hidden(
    index: usize,
    message: &ChatMessage,
    pairs: &Pairs<'_>,
    over: usize,
    hide: fn(Option<&str>, usize) -> String,
) -> Option<ChatMessage> {
    if message.role != ChatRole::Tool {
        return None;
    }
    let mut out: Option<ChatMessage> = None;
    for (slot, part) in message.content.iter().enumerate() {
        let ContentPart::ToolResult {
            tool_call_id,
            content,
        } = part
        else {
            continue;
        };
        let name = pairs.answered((index, slot)).map(|call| call.name);
        if name.is_some_and(|name| KEPT_TOOLS.contains(&name)) {
            continue;
        }
        let chars = content.chars().count();
        if chars <= over {
            continue;
        }
        let copy = out.get_or_insert_with(|| message.clone());
        copy.content[slot] = ContentPart::ToolResult {
            tool_call_id: tool_call_id.clone(),
            content: hide(name, chars),
        };
    }
    out
}

/// Whether the current op of `messages` holds a tool message. The op
/// starts after the last answer. Only a tool message crosses the soft
/// mark, so without one [`soft_masked`] changes nothing. The check costs a
/// walk of the roles, where the sizes cost an encode of the request.
#[must_use]
pub fn op_has_results(messages: &[ChatMessage]) -> bool {
    let start = boundary(messages).map_or(0, |end| end + 1);
    messages[start..]
        .iter()
        .any(|message| message.role == ChatRole::Tool)
}

/// `messages` with the large results of the current op hidden at each
/// crossing of the soft mark, or `None` when no result changes.
///
/// `extra` is the bytes of the request outside its messages, such as the
/// tools. The op starts after the last answer. The walk adds each message
/// of the op to the size of the request. When a tool message takes the
/// size to the mark, the walk keeps the last [`RECENT_ROUNDS`] tool
/// messages in full, and more while they fit in `soft.recent` bytes. It
/// hides each large result of the op before them, and goes on with the
/// smaller size. A crossing depends only on the messages up to it.
#[must_use]
pub fn soft_masked(
    messages: &[ChatMessage],
    over: usize,
    extra: u64,
    soft: Soft,
) -> Option<Vec<ChatMessage>> {
    if !op_has_results(messages) {
        return None;
    }
    soft_walk(messages, over, extra, soft)
}

/// The walk of [`soft_masked`] over each message of the op. It encodes each
/// message to count the size of the request.
fn soft_walk(
    messages: &[ChatMessage],
    over: usize,
    extra: u64,
    soft: Soft,
) -> Option<Vec<ChatMessage>> {
    let start = boundary(messages).map_or(0, |end| end + 1);
    let pairs = Pairs::of(messages);
    let mut size = extra.saturating_add(messages[..start].iter().map(bytes).sum::<u64>());
    // The size of each op message as it is sent now.
    let mut sent: Vec<u64> = Vec::with_capacity(messages.len() - start);
    let mut out: Option<Vec<ChatMessage>> = None;
    // The op messages before this index are hidden.
    let mut cut = start;
    for index in start..messages.len() {
        let len = bytes(&messages[index]);
        sent.push(len);
        size = size.saturating_add(len);
        if messages[index].role != ChatRole::Tool || size < soft.mark {
            continue;
        }
        let keep_from =
            recent_start(&messages[cut..=index], &sent[cut - start..], soft.recent) + cut;
        for at in cut..keep_from {
            let Some(message) = hidden(at, &messages[at], &pairs, over, op_placeholder) else {
                continue;
            };
            let now = bytes(&message);
            size = size.saturating_sub(sent[at - start]).saturating_add(now);
            sent[at - start] = now;
            out.get_or_insert_with(|| messages.to_vec())[at] = message;
        }
        cut = cut.max(keep_from);
    }
    out
}

/// The index in `messages` of the first message that a crossing keeps in
/// full: the start of the last [`RECENT_ROUNDS`] tool messages, and of more
/// while their bytes in `sent` fit in `recent`.
fn recent_start(messages: &[ChatMessage], sent: &[u64], recent: u64) -> usize {
    let mut kept = 0usize;
    let mut used = 0u64;
    let mut start = messages.len();
    for at in (0..messages.len()).rev() {
        if messages[at].role != ChatRole::Tool {
            continue;
        }
        used = used.saturating_add(sent[at]);
        if kept >= RECENT_ROUNDS && used > recent {
            break;
        }
        kept += 1;
        start = at;
    }
    start
}

/// The index of the last assistant message with no tool call: the answer
/// that ended the last finished message.
fn boundary(messages: &[ChatMessage]) -> Option<usize> {
    messages.iter().rposition(|message| {
        message.role == ChatRole::Assistant
            && !message
                .content
                .iter()
                .any(|part| matches!(part, ContentPart::ToolCall { .. }))
    })
}

/// `messages` with each tool result of more than `over` characters before
/// the last answer replaced by a placeholder, and each string of that size
/// in the arguments of a call. `None` when nothing changes.
///
/// Only those texts change. Each message keeps its place, its role and its
/// call id, so the API still pairs each call with its result.
#[must_use]
pub fn masked(messages: &[ChatMessage], over: usize) -> Option<Vec<ChatMessage>> {
    let end = boundary(messages)?;
    let pairs = Pairs::of(&messages[..end]);
    let mut out: Option<Vec<ChatMessage>> = None;
    for (index, message) in messages[..end].iter().enumerate() {
        let masked = hidden(index, message, &pairs, over, placeholder)
            .or_else(|| hidden_calls(message, over));
        if let Some(message) = masked {
            out.get_or_insert_with(|| messages.to_vec())[index] = message;
        }
    }
    out
}

/// `model` with old tool results masked over `over` characters, and with
/// the results of a long op masked at `soft`. With `over` of `None`,
/// masking is off and the model is returned as it is.
#[must_use]
pub fn wrap(
    model: Arc<dyn AgentModel>,
    over: Option<usize>,
    soft: Option<Soft>,
) -> Arc<dyn AgentModel> {
    match over {
        None => model,
        Some(over) => Arc::new(Masked {
            inner: model,
            over,
            soft,
        }),
    }
}

/// A model that masks old tool results in each request.
#[derive(Debug)]
struct Masked {
    /// The model that answers.
    inner: Arc<dyn AgentModel>,
    /// The size in characters over which a result is masked.
    over: usize,
    /// The soft mark of a long op, when it is on.
    soft: Option<Soft>,
}

impl Masked {
    /// `request` with old results masked, or `None` when nothing changes.
    fn masked(&self, request: &ChatRequest) -> Option<ChatRequest> {
        let ended = masked(&request.messages, self.over);
        let base = ended.as_deref().unwrap_or(&request.messages);
        // The bytes of the tools cost an encode of each schema. Only an op
        // with a tool message can cross the mark, so only it pays them.
        let long = self
            .soft
            .filter(|_| op_has_results(base))
            .and_then(|soft| soft_masked(base, self.over, bytes(&request.tools), soft));
        long.or(ended)
            .map(|messages| crate::request_parts::with_messages(request, messages))
    }
}

// Clone class `model-wrapper-forwards`: this impl passes `model_id`,
// `cost_usd_micros` and `chat_stream` on to the inner model, as each
// wrapper of the daemon stack does. The engine gives each a default, so a
// left-out one still compiles. The test `daemon::tests::stack` fails when
// a wrapper of the stack drops one.
impl AgentModel for Masked {
    fn chat<'a>(
        &'a self,
        request: &'a ChatRequest,
    ) -> BoxFuture<'a, Result<ChatResponse, AgentError>> {
        Box::pin(async move {
            match self.masked(request) {
                Some(request) => self.inner.chat(&request).await,
                None => self.inner.chat(request).await,
            }
        })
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
        Box::pin(async move {
            match self.masked(request) {
                Some(request) => self.inner.chat_stream(&request, on_delta).await,
                None => self.inner.chat_stream(request, on_delta).await,
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use autumn_harvest_agent::StopReason;
    use serde_json::json;

    use super::*;

    fn call(id: &str, name: &str) -> ChatMessage {
        ChatMessage {
            role: ChatRole::Assistant,
            content: vec![ContentPart::ToolCall {
                id: id.into(),
                name: name.into(),
                arguments: json!({}),
            }],
        }
    }

    fn call_with(id: &str, name: &str, arguments: Value) -> ChatMessage {
        ChatMessage {
            role: ChatRole::Assistant,
            content: vec![ContentPart::ToolCall {
                id: id.into(),
                name: name.into(),
                arguments,
            }],
        }
    }

    fn arguments_of(message: &ChatMessage) -> &Value {
        match &message.content[0] {
            ContentPart::ToolCall { arguments, .. } => arguments,
            other => panic!("not a call: {other:?}"),
        }
    }

    fn result(id: &str, content: &str) -> ChatMessage {
        ChatMessage {
            role: ChatRole::Tool,
            content: vec![ContentPart::ToolResult {
                tool_call_id: id.into(),
                content: content.into(),
            }],
        }
    }

    fn text_of_result(message: &ChatMessage) -> &str {
        match &message.content[0] {
            ContentPart::ToolResult { content, .. } => content,
            other => panic!("not a result: {other:?}"),
        }
    }

    /// Two messages: the first ended with an answer, the second is in its
    /// tool rounds.
    fn two_messages(page: &str) -> Vec<ChatMessage> {
        vec![
            ChatMessage::text(ChatRole::System, "You are littleguy."),
            ChatMessage::text(ChatRole::User, "Read the page."),
            call("c1", "web_fetch"),
            result("c1", page),
            ChatMessage::text(ChatRole::Assistant, "It says hello."),
            ChatMessage::text(ChatRole::User, "Read it again."),
            call("c2", "web_fetch"),
            result("c2", page),
        ]
    }

    #[test]
    fn a_large_result_of_an_ended_message_becomes_a_placeholder() {
        let page = "x".repeat(2000);
        let out = masked(&two_messages(&page), 1000).unwrap();
        assert_eq!(
            text_of_result(&out[3]),
            "[littleguy hid this result of `web_fetch` from an earlier message to save room: \
             2000 characters. Call the tool again if you need it.]"
        );
        assert_eq!(
            text_of_result(&out[7]),
            page,
            "the current message keeps it"
        );
        assert_eq!(out.len(), 8);
        let mut kept = out;
        kept[3] = two_messages(&page)[3].clone();
        assert_eq!(kept, two_messages(&page), "only that result changes");
    }

    /// Issue #261: a note that the assistant wrote cost its size in each
    /// later call.
    #[test]
    fn a_long_argument_of_an_ended_message_becomes_a_placeholder() {
        let body = "é".repeat(3000);
        let write = json!({"action": "write", "name": "trip", "text": body, "tags": ["a", body]});
        let window = vec![
            ChatMessage::text(ChatRole::User, "Keep this."),
            call_with("c1", "note", write.clone()),
            result("c1", "saved"),
            ChatMessage::text(ChatRole::Assistant, "Kept."),
            ChatMessage::text(ChatRole::User, "And this."),
            call_with("c2", "note", write.clone()),
            result("c2", "saved"),
        ];
        let out = masked(&window, 1000).expect("the first write is hidden");
        let hidden = "[littleguy hid this text from an earlier call to save room: \
                      3000 characters. The call had the full text.]";
        assert_eq!(
            arguments_of(&out[1]),
            &json!({"action": "write", "name": "trip", "text": hidden, "tags": ["a", hidden]}),
            "the short fields and the shape stay"
        );
        assert_eq!(
            arguments_of(&out[5]),
            &write,
            "the current message keeps it"
        );
        assert_eq!(out[2..], window[2..], "nothing else changes");
        assert!(masked(&window, 3000).is_none(), "3000 is not over 3000");
    }

    #[test]
    fn the_arguments_of_a_kept_tool_and_of_the_current_op_stay() {
        let notes = json!({"notes": "x".repeat(3000)});
        let kept = vec![
            call_with("n1", "save_progress", notes),
            result("n1", "saved"),
            ChatMessage::text(ChatRole::Assistant, "Done."),
        ];
        assert!(masked(&kept, 1000).is_none());
        // The soft mask hides results only.
        let write = json!({"path": "a.rs", "content": "x".repeat(3000)});
        let mut op = vec![ChatMessage::text(ChatRole::User, "Work.")];
        for _ in 0..4 {
            op.push(call_with("w", "write_file", write.clone()));
            op.push(result("w", &"y".repeat(2000)));
        }
        let out = soft_masked(&op, 1000, 0, Soft { mark: 1, recent: 0 }).unwrap();
        assert_ne!(out[2], op[2], "the old result is hidden");
        assert_eq!(arguments_of(&out[1]), &write);
    }

    #[test]
    fn only_a_whole_placeholder_is_a_copy() {
        let copy = argument_placeholder(3000);
        assert!(copies_placeholder(&json!({"text": copy})));
        assert!(copies_placeholder(
            &json!({"edits": [{"new": format!(" {copy}\n")}]})
        ));
        assert!(!copies_placeholder(
            &json!({"text": format!("It said {copy}")})
        ));
        assert!(!copies_placeholder(
            &json!({"text": "plain", "n": 3, "on": true})
        ));
        let no_size = format!("{ARGUMENT_START}{ARGUMENT_END}");
        assert!(!copies_placeholder(&json!({"text": no_size})));
    }

    #[test]
    fn a_small_result_and_a_window_with_no_answer_stay() {
        assert!(masked(&two_messages("short"), 1000).is_none());
        assert!(masked(&two_messages(&"x".repeat(1000)), 1000).is_none());
        let mut open = two_messages(&"x".repeat(5000));
        open.truncate(4);
        assert!(masked(&open, 10).is_none(), "no message has ended");
    }

    #[test]
    fn the_mask_moves_only_when_a_message_ends() {
        let page = "x".repeat(2000);
        let mut window = two_messages(&page);
        let first = masked(&window, 1000).unwrap();
        // Another tool round and a steer of the owner.
        window.push(call("c3", "web_fetch"));
        window.push(result("c3", &page));
        window.push(ChatMessage::text(ChatRole::User, "Also the footer."));
        let second = masked(&window, 1000).unwrap();
        assert_eq!(
            first[..],
            second[..first.len()],
            "the prefix stays the same"
        );
        assert_eq!(text_of_result(&second[7]), page);
        // The answer ends the message. The next request masks its results.
        window.push(ChatMessage::text(ChatRole::Assistant, "Done."));
        let third = masked(&window, 1000).unwrap();
        assert_ne!(text_of_result(&third[7]), page);
        assert_ne!(text_of_result(&third[9]), page);
    }

    #[test]
    fn a_skill_body_and_restored_notes_stay_in_full() {
        let body = "x".repeat(5000);
        let window = vec![
            call("s1", "load_skill"),
            result("s1", &body),
            call("n1", "save_progress"),
            result("n1", &body),
            ChatMessage::text(ChatRole::Assistant, "Done."),
        ];
        assert!(masked(&window, 10).is_none());
    }

    /// Two ended messages that use one call id: first `first`, then `second`.
    fn a_reused_id(first: &str, second: &str, body: &str) -> Vec<ChatMessage> {
        vec![
            ChatMessage::text(ChatRole::User, "One."),
            call("call_0", first),
            result("call_0", body),
            ChatMessage::text(ChatRole::Assistant, "Done."),
            ChatMessage::text(ChatRole::User, "Two."),
            call("call_0", second),
            result("call_0", "07:11"),
            ChatMessage::text(ChatRole::Assistant, "07:11."),
            ChatMessage::text(ChatRole::User, "Thanks."),
        ]
    }

    #[test]
    fn a_reused_call_id_keeps_the_skill_body() {
        // Issue #260: a later call with the same id named the result.
        let body = "x".repeat(2000);
        let window = a_reused_id(autumn_harvest_agent::skill::LOAD_SKILL_TOOL, "now", &body);
        let out = masked(&window, 1000).unwrap_or_else(|| window.clone());
        assert_eq!(text_of_result(&out[2]), body, "a skill body stays in full");
    }

    #[test]
    fn a_reused_call_id_names_the_tool_of_its_own_call() {
        let window = a_reused_id(
            "web_fetch",
            autumn_harvest_agent::skill::LOAD_SKILL_TOOL,
            &"x".repeat(2000),
        );
        let out = masked(&window, 1000).expect("the page is hidden");
        assert!(
            text_of_result(&out[2]).starts_with("[littleguy hid this result of `web_fetch` "),
            "{}",
            text_of_result(&out[2])
        );
    }

    #[test]
    fn a_reused_call_id_in_a_long_op_keeps_the_skill_body() {
        let body = "x".repeat(2000);
        let mut window = vec![
            ChatMessage::text(ChatRole::User, "Work."),
            call("call_0", autumn_harvest_agent::skill::LOAD_SKILL_TOOL),
            result("call_0", &body),
        ];
        for _ in 0..4 {
            window.push(call("call_0", "web_fetch"));
            window.push(result("call_0", &"y".repeat(2000)));
        }
        let soft = Soft { mark: 1, recent: 0 };
        let out = soft_masked(&window, 1000, 0, soft).expect("the old pages are hidden");
        assert_eq!(text_of_result(&out[2]), body, "a skill body stays in full");
        assert!(text_of_result(&out[4]).contains("`web_fetch`"));
    }

    #[test]
    fn a_result_with_no_call_or_an_odd_tool_name_says_a_tool() {
        let window = vec![
            call("c1", "name with words"),
            result("c1", &"x".repeat(50)),
            result("orphan", &"y".repeat(50)),
            ChatMessage::text(ChatRole::Assistant, "Done."),
        ];
        let out = masked(&window, 10).unwrap();
        for index in [1, 2] {
            assert!(
                text_of_result(&out[index]).starts_with("[littleguy hid this result of a tool ")
            );
        }
    }

    #[test]
    fn many_results_in_one_message_each_get_their_own_placeholder() {
        let window = vec![
            ChatMessage {
                role: ChatRole::Assistant,
                content: vec![
                    ContentPart::ToolCall {
                        id: "a".into(),
                        name: "read_file".into(),
                        arguments: json!({}),
                    },
                    ContentPart::ToolCall {
                        id: "b".into(),
                        name: "load_skill".into(),
                        arguments: json!({}),
                    },
                ],
            },
            ChatMessage {
                role: ChatRole::Tool,
                content: vec![
                    ContentPart::ToolResult {
                        tool_call_id: "a".into(),
                        content: "é".repeat(30),
                    },
                    ContentPart::ToolResult {
                        tool_call_id: "b".into(),
                        content: "s".repeat(30),
                    },
                ],
            },
            ChatMessage::text(ChatRole::Assistant, "Done."),
        ];
        let out = masked(&window, 20).unwrap();
        let ContentPart::ToolResult { content, .. } = &out[1].content[0] else {
            panic!("not a result");
        };
        assert!(content.contains("`read_file`") && content.contains(" 30 characters"));
        assert_eq!(out[1].content[1], window[1].content[1]);
    }

    /// An op with `rounds` fetch rounds of `size` characters each, after a
    /// message that ended.
    fn long_op(rounds: usize, size: usize) -> Vec<ChatMessage> {
        let mut window = vec![
            ChatMessage::text(ChatRole::System, "You are littleguy."),
            ChatMessage::text(ChatRole::User, "Hi."),
            ChatMessage::text(ChatRole::Assistant, "Hello."),
            ChatMessage::text(ChatRole::User, "Fix the build."),
        ];
        for round in 0..rounds {
            let id = format!("r{round}");
            window.push(call(&id, "project_read"));
            window.push(result(&id, &"x".repeat(size)));
        }
        window
    }

    fn hidden_rounds(out: &[ChatMessage]) -> Vec<usize> {
        out.iter()
            .enumerate()
            .filter(|(_, message)| message.role == ChatRole::Tool)
            .filter(|(_, message)| text_of_result(message).starts_with("[littleguy hid"))
            .map(|(index, _)| index)
            .collect()
    }

    fn total(messages: &[ChatMessage]) -> u64 {
        messages.iter().map(bytes).sum()
    }

    #[test]
    fn under_the_soft_mark_nothing_in_the_op_moves() {
        let window = long_op(5, 2_000);
        let soft = Soft {
            mark: total(&window) + 1,
            recent: 0,
        };
        assert!(soft_masked(&window, 1_000, 0, soft).is_none());
    }

    #[test]
    fn at_the_soft_mark_the_op_hides_all_but_the_recent_rounds() {
        let window = long_op(6, 2_000);
        let soft = Soft {
            mark: total(&window),
            recent: 0,
        };
        let out = soft_masked(&window, 1_000, 0, soft).unwrap();
        // Rounds 0 to 3 are hidden. The last two rounds stay in full.
        assert_eq!(hidden_rounds(&out), [5, 7, 9, 11]);
        assert_eq!(text_of_result(&out[13]), "x".repeat(2_000));
        assert_eq!(text_of_result(&out[15]), "x".repeat(2_000));
        assert!(
            text_of_result(&out[5]).contains("from earlier in this task"),
            "{}",
            text_of_result(&out[5])
        );
        assert!(total(&out) < soft.mark, "the request is smaller again");
    }

    #[test]
    fn the_recent_budget_keeps_more_rounds_in_full() {
        let window = long_op(6, 2_000);
        let soft = Soft {
            mark: total(&window),
            recent: 9_000,
        };
        let out = soft_masked(&window, 1_000, 0, soft).unwrap();
        // About 2 000 bytes a round: four rounds fit in 9 000 bytes.
        assert_eq!(hidden_rounds(&out), [5, 7]);
    }

    #[test]
    fn the_soft_mask_holds_still_between_crossings() {
        // The mark falls inside the op. Each later round adds to the
        // window, and the hidden prefix stays the same until the next
        // crossing.
        let first = long_op(6, 2_000);
        let soft = Soft {
            mark: total(&first),
            recent: 0,
        };
        let at_mark = soft_masked(&first, 1_000, 0, soft).unwrap();
        let next = long_op(7, 2_000);
        let later = soft_masked(&next, 1_000, 0, soft).unwrap();
        assert_eq!(
            at_mark[..first.len()],
            later[..first.len()],
            "the cache prefix stays"
        );
        assert_eq!(text_of_result(&later[17]), "x".repeat(2_000));
    }

    #[test]
    fn the_soft_mask_keeps_a_skill_and_small_results() {
        let mut window = long_op(0, 0);
        window.push(call("s", "load_skill"));
        window.push(result("s", &"s".repeat(5_000)));
        window.push(call("t", "now"));
        window.push(result("t", "12:00"));
        for round in 0..3 {
            let id = format!("r{round}");
            window.push(call(&id, "project_read"));
            window.push(result(&id, &"x".repeat(2_000)));
        }
        let soft = Soft {
            mark: total(&window),
            recent: 0,
        };
        let out = soft_masked(&window, 1_000, 0, soft).unwrap();
        assert_eq!(hidden_rounds(&out), [9]);
        assert_eq!(out[5], window[5], "the skill body stays");
        assert_eq!(out[7], window[7], "a small result stays");
    }

    #[test]
    fn the_soft_mark_counts_the_tools_and_the_ended_messages() {
        let window = long_op(4, 2_000);
        let mark = total(&window);
        let soft = Soft { mark, recent: 0 };
        assert!(
            soft_masked(
                &window,
                1_000,
                0,
                Soft {
                    mark: mark + 1,
                    recent: 0
                }
            )
            .is_none()
        );
        assert!(
            soft_masked(
                &window,
                1_000,
                1,
                Soft {
                    mark: mark + 1,
                    recent: 0
                }
            )
            .is_some()
        );
        assert!(soft_masked(&window, 1_000, 0, soft).is_some());
    }

    #[test]
    fn the_soft_mark_is_a_share_of_the_cap() {
        let soft = Soft::of(600_000, 60).unwrap();
        assert_eq!(soft.mark, 360_000);
        assert_eq!(soft.recent, 180_000);
        assert_eq!(Soft::of(0, 60), None);
    }

    #[tokio::test]
    async fn the_wrapper_masks_a_long_op_and_an_ended_message() {
        let seen = Arc::new(Seen::default());
        let page = "x".repeat(2_000);
        let mut window = two_messages(&page);
        for round in 0..4 {
            let id = format!("r{round}");
            window.push(call(&id, "project_read"));
            window.push(result(&id, &page));
        }
        let soft = Soft { mark: 1, recent: 0 };
        let model = wrap(
            Arc::clone(&seen) as Arc<dyn AgentModel>,
            Some(1_000),
            Some(soft),
        );
        model.chat(&request(window.clone())).await.unwrap();
        let got = seen.requests.lock().unwrap()[0].messages.clone();
        assert!(text_of_result(&got[3]).contains("from an earlier message"));
        assert!(text_of_result(&got[7]).contains("from earlier in this task"));
        assert!(text_of_result(&got[9]).contains("from earlier in this task"));
        assert_eq!(text_of_result(&got[13]), page, "the recent rounds stay");
        assert_eq!(text_of_result(&got[15]), page);
    }

    /// A model that keeps each request it gets.
    #[derive(Debug, Default)]
    struct Seen {
        requests: Mutex<Vec<ChatRequest>>,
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

    #[tokio::test]
    async fn the_wrapper_masks_what_the_model_sees_and_keeps_the_rest() {
        let seen = Arc::new(Seen::default());
        let model = wrap(Arc::clone(&seen) as Arc<dyn AgentModel>, Some(1000), None);
        let page = "x".repeat(2000);
        let sent = request(two_messages(&page));
        model.chat(&sent).await.unwrap();
        model.chat_stream(&sent, &|_| {}).await.unwrap();
        let requests = seen.requests.lock().unwrap().clone();
        assert_eq!(requests.len(), 2);
        for got in &requests {
            assert_ne!(text_of_result(&got.messages[3]), page);
            assert_eq!(got.max_tokens, Some(7));
        }
        assert_eq!(
            text_of_result(&sent.messages[3]),
            page,
            "the engine keeps it"
        );
    }

    #[tokio::test]
    async fn masking_off_returns_the_model_as_it_is() {
        let seen = Arc::new(Seen::default());
        let model = wrap(Arc::clone(&seen) as Arc<dyn AgentModel>, None, None);
        let page = "x".repeat(2000);
        model.chat(&request(two_messages(&page))).await.unwrap();
        let requests = seen.requests.lock().unwrap().clone();
        assert_eq!(text_of_result(&requests[0].messages[3]), page);
    }

    /// One message of a random window.
    fn any_message() -> impl proptest::strategy::Strategy<Value = ChatMessage> {
        use proptest::prelude::*;
        let ids = prop::sample::select(vec!["a", "b", "c"]);
        let names = prop::sample::select(vec!["web_fetch", "load_skill", "save_progress"]);
        prop_oneof![
            (ids.clone(), names, 0..40usize).prop_map(|(id, name, size)| call_with(
                id,
                name,
                json!({"text": "x".repeat(size), "n": 1})
            )),
            (ids, 0..40usize).prop_map(|(id, size)| result(id, &"x".repeat(size))),
            Just(ChatMessage::text(ChatRole::Assistant, "answer")),
            Just(ChatMessage::text(ChatRole::User, "ask")),
        ]
    }

    proptest::proptest! {
        /// Masking keeps the shape of the window, changes only large
        /// results and arguments before the last answer, and does nothing a
        /// second time.
        #[test]
        fn masking_keeps_the_shape_and_is_stable(
            window in proptest::collection::vec(any_message(), 0..16),
            over in 0..30usize,
        ) {
            let Some(out) = masked(&window, over) else {
                return Ok(());
            };
            proptest::prop_assert_eq!(out.len(), window.len());
            let end = boundary(&window).unwrap();
            proptest::prop_assert_eq!(&out[end..], &window[end..]);
            for (got, was) in out.iter().zip(&window) {
                proptest::prop_assert_eq!(got.role, was.role);
                proptest::prop_assert_eq!(got.content.len(), was.content.len());
                for (part, before) in got.content.iter().zip(&was.content) {
                    if part != before {
                        let text = match before {
                            ContentPart::ToolResult { content, .. } => content.as_str(),
                            ContentPart::ToolCall { arguments, .. } => {
                                arguments["text"].as_str().unwrap_or_default()
                            }
                            other @ ContentPart::Text(_) => {
                                return Err(proptest::test_runner::TestCaseError::fail(format!(
                                    "a changed part: {other:?}"
                                )));
                            }
                        };
                        proptest::prop_assert!(text.chars().count() > over);
                    }
                }
            }
            // A placeholder is over `over` only when it is masked again.
            let again = masked(&out, over.max(200));
            proptest::prop_assert!(again.is_none());
        }

        /// The check of the roles gives the walk's answer: an op without
        /// a tool message changes nothing, whatever the size of the rest.
        #[test]
        fn the_check_of_the_roles_gives_the_answer_of_the_walk(
            window in proptest::collection::vec(any_message(), 0..16),
            over in 0..30usize,
            extra in proptest::prop_oneof![0..2_000u64, proptest::strategy::Just(u64::MAX)],
            mark in 0..2_000u64,
            recent in 0..400u64,
        ) {
            let soft = Soft { mark, recent };
            let walked = soft_walk(&window, over, extra, soft);
            if !op_has_results(&window) {
                proptest::prop_assert!(walked.is_none());
            }
            proptest::prop_assert_eq!(soft_masked(&window, over, extra, soft), walked);
        }

        /// The soft mask keeps the shape of the window and never touches
        /// an ended message. When more rounds follow, each result that it
        /// hid stays hidden with the same text, so the cache prefix holds
        /// up to the next crossing.
        #[test]
        fn the_soft_mask_keeps_the_shape_and_its_prefix(
            window in proptest::collection::vec(any_message(), 0..16),
            more in proptest::collection::vec(any_message(), 0..6),
            over in 0..30usize,
            mark in 0..2_000u64,
            recent in 0..400u64,
        ) {
            let soft = Soft { mark, recent };
            let start = boundary(&window).map_or(0, |end| end + 1);
            let out = soft_masked(&window, over, 0, soft).unwrap_or_else(|| window.clone());
            proptest::prop_assert_eq!(out.len(), window.len());
            proptest::prop_assert_eq!(&out[..start], &window[..start]);
            for (got, was) in out.iter().zip(&window) {
                proptest::prop_assert_eq!(got.role, was.role);
                proptest::prop_assert_eq!(got.content.len(), was.content.len());
            }
            // More rounds with no answer keep the same hidden prefix.
            let no_answer: Vec<ChatMessage> = more
                .into_iter()
                .filter(|message| message.role != ChatRole::Assistant)
                .collect();
            let mut longer = window.clone();
            longer.extend(no_answer);
            if boundary(&longer) == boundary(&window) {
                let later = soft_masked(&longer, over, 0, soft).unwrap_or_else(|| longer.clone());
                for index in 0..window.len() {
                    if out[index] != window[index] {
                        proptest::prop_assert_eq!(&later[index], &out[index]);
                    }
                }
            }
        }
    }
}
