//! Tests of the cut of the history to the window.

use proptest::prelude::*;
use serde_json::json;

use super::*;

fn system() -> ChatMessage {
    ChatMessage::text(ChatRole::System, "You are littleguy.")
}

fn user(text: &str) -> ChatMessage {
    ChatMessage::text(ChatRole::User, text)
}

fn answer(text: &str) -> ChatMessage {
    ChatMessage::text(ChatRole::Assistant, text)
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
            content: "a page".into(),
        }],
    }
}

/// `messages` as the model reads them under `window`.
fn sent(messages: &[ChatMessage], window: usize) -> Vec<ChatMessage> {
    start(messages, window).map_or_else(|| messages.to_vec(), |at| cut(messages, at))
}

#[test]
fn a_long_history_is_cut_at_a_user_message() {
    let messages = [
        system(),
        user("one"),
        answer("1"),
        user("two"),
        answer("2"),
        user("three"),
    ];
    let want = [system(), user("two"), answer("2"), user("three")];
    assert_eq!(sent(&messages, 2), want);
    assert_eq!(sent(&messages, 3), want, "a cut never lands on an answer");
    assert_eq!(sent(&messages, 4), messages, "the history fits");
}

#[test]
fn the_last_exchange_stays_whole_when_it_passes_the_window() {
    let messages = [
        system(),
        user("one"),
        answer("1"),
        user("two"),
        call("a"),
        result("a"),
        answer("2"),
        user("three"),
    ];
    let want = [
        system(),
        user("two"),
        call("a"),
        result("a"),
        answer("2"),
        user("three"),
    ];
    assert_eq!(sent(&messages, 1), want);
}

#[test]
fn the_current_op_is_never_cut() {
    let messages = [
        system(),
        user("one"),
        call("a"),
        result("a"),
        user("a steer"),
        call("b"),
        result("b"),
    ];
    assert_eq!(sent(&messages, 1), messages);
}

#[test]
fn a_rejected_answer_ends_no_op() {
    let retry = user(&format!("{RETRY_NOTE}\nTry again."));
    let messages = [
        system(),
        user("one"),
        answer("1"),
        user("the task"),
        answer("a bad answer"),
        retry.clone(),
        answer("a second bad answer"),
        retry,
    ];
    assert_eq!(sent(&messages, 1), messages, "one exchange of history");
    // Once the op ends, its retry note is still no place to start.
    let mut done = messages.to_vec();
    done.push(answer("good"));
    done.push(user("next"));
    let mut want = vec![system()];
    want.extend_from_slice(&done[3..]);
    assert_eq!(sent(&done, 2), want);
}

proptest! {
    /// Each op is a user message, some tool rounds and an answer.
    #[test]
    fn a_cut_keeps_the_op_the_pairs_and_the_bound(
        ops in proptest::collection::vec(0..4_usize, 0..12),
        rounds in 0..4_usize,
        window in 1..30_usize,
    ) {
        let mut messages = vec![system()];
        let mut last = 0;
        for (op, rounds) in ops.iter().enumerate() {
            messages.push(user(&format!("message {op}")));
            for round in 0..*rounds {
                let id = format!("{op}-{round}");
                messages.extend([call(&id), result(&id)]);
            }
            messages.push(answer("ok"));
            last = rounds * 2 + 2;
        }
        let opening = messages.len();
        messages.push(user("now"));
        for round in 0..rounds {
            let id = format!("now-{round}");
            messages.extend([call(&id), result(&id)]);
        }
        let current = &messages[opening..];

        let seen = sent(&messages, window);
        prop_assert!(seen.ends_with(current), "the current op is whole");
        prop_assert_eq!(&seen[0], &system());
        prop_assert_eq!(seen[1].role, ChatRole::User);
        let kept = seen.len() - current.len() - 1;
        prop_assert!(kept <= window.max(last), "{} messages of history", kept);
        // The rest is the tail of the conversation, so each pair stays.
        prop_assert!(messages.ends_with(&seen[1..]));
        // A second cut with the same window changes nothing.
        prop_assert_eq!(sent(&seen, window), seen);
    }
}
