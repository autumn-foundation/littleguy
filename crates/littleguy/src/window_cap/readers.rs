//! Each reader of a transcript starts the current op at the same message.
//!
//! Clone class `op-start` (`cargo xtask clones --min-tokens 60`): the mask,
//! the task skill drop, the recap digest and the op plan each need the
//! message where the current op starts. The Claude adapter needs it too,
//! over its wire messages. A reader that puts it elsewhere hides a result
//! that the model still works from, or breaks the prompt cache.

use autumn_harvest_agent::ToolDefinition;
use proptest::prelude::*;
use serde_json::json;

use super::*;

/// One step of a transcript.
#[derive(Debug, Clone, Copy)]
enum Step {
    /// A user message: a new op, or a steer of the current one.
    Ask,
    /// A tool call with a long result that failed.
    Round,
    /// An answer with no tool call. It ends the op.
    Answer,
    /// An answer that the answer check rejected, and the note of the
    /// engine that asks again. The op goes on.
    Rejected,
}

/// The transcript of `steps`, and the index where its current op starts.
fn transcript(steps: &[Step]) -> (Vec<ChatMessage>, usize) {
    let mut messages = vec![ChatMessage::text(ChatRole::System, "You are littleguy.")];
    let mut start = 0;
    for (n, step) in steps.iter().enumerate() {
        match step {
            Step::Ask => messages.push(ChatMessage::text(ChatRole::User, format!("ask {n}"))),
            Step::Round => messages.extend(round(n)),
            Step::Answer => {
                messages.push(ChatMessage::text(ChatRole::Assistant, format!("done {n}")));
                start = messages.len();
            }
            Step::Rejected => {
                messages.push(ChatMessage::text(ChatRole::Assistant, format!("bad {n}")));
                messages.push(ChatMessage::text(
                    ChatRole::User,
                    format!("{RETRY_NOTE}\n<reason>\nno\n</reason>"),
                ));
            }
        }
    }
    (messages, start)
}

/// A call of `write_task_skill` and its failed result. Each reader that
/// changes or counts a result takes this one.
fn round(n: usize) -> [ChatMessage; 2] {
    let id = format!("c{n}");
    [
        ChatMessage {
            role: ChatRole::Assistant,
            content: vec![ContentPart::ToolCall {
                id: id.clone(),
                name: "write_task_skill".into(),
                arguments: json!({}),
            }],
        },
        ChatMessage {
            role: ChatRole::Tool,
            content: vec![ContentPart::ToolResult {
                tool_call_id: id,
                content: json!({"error": "x".repeat(400)}).to_string(),
            }],
        },
    ]
}

/// A request of `messages` that offers `update_plan`.
fn request(messages: &[ChatMessage]) -> ChatRequest {
    ChatRequest {
        messages: messages.to_vec(),
        tools: vec![ToolDefinition {
            name: "update_plan".into(),
            description: String::new(),
            input_schema: json!({"type": "object"}),
        }],
        max_tokens: None,
        temperature: None,
        draw: None,
    }
}

/// The indexes where `after` differs from `before`.
fn changed(before: &[ChatMessage], after: Option<Vec<ChatMessage>>) -> Vec<usize> {
    let after = after.unwrap_or_else(|| before.to_vec());
    (0..before.len())
        .filter(|at| before[*at] != after[*at])
        .collect()
}

fn any_step() -> impl Strategy<Value = Step> {
    prop_oneof![
        Just(Step::Ask),
        Just(Step::Round),
        Just(Step::Answer),
        Just(Step::Rejected),
    ]
}

proptest! {
    #[test]
    fn each_reader_starts_the_op_at_the_same_message(
        steps in proptest::collection::vec(any_step(), 0..14),
    ) {
        let (messages, start) = transcript(&steps);
        let results = |from: usize, to: usize| -> Vec<usize> {
            (from..to).filter(|at| messages[*at].role == ChatRole::Tool).collect()
        };
        let ended = results(0, start);
        let current = results(start, messages.len());
        let opening = (start..messages.len()).find(|at| messages[*at].role == ChatRole::User);

        prop_assert_eq!(history_end(&messages), start);
        prop_assert_eq!(&masked(&messages), &ended);
        prop_assert_eq!(op_has_results(&messages), !current.is_empty());
        prop_assert_eq!(&dropped(&messages), &ended);
        prop_assert_eq!(failures(&messages), current.len());
        let works = opening.is_some_and(|at| current.iter().any(|result| *result > at));
        prop_assert_eq!(planned(&messages), works);
        // The wire holds no system message.
        prop_assert_eq!(wire_opening(&messages), opening.map(|at| at - 1));
    }
}

/// The results that the mask hides.
fn masked(messages: &[ChatMessage]) -> Vec<usize> {
    changed(messages, crate::masking::masked(messages, 300))
}

fn op_has_results(messages: &[ChatMessage]) -> bool {
    crate::masking::op_has_results(messages)
}

/// The results that lose their task skill.
fn dropped(messages: &[ChatMessage]) -> Vec<usize> {
    changed(messages, crate::task_skill::dropped(messages))
}

/// The failed calls that the save turn counts.
fn failures(messages: &[ChatMessage]) -> usize {
    let failed = crate::recap::failures(messages);
    failed.iter().map(|failed| failed.calls).sum()
}

/// Whether the op plan sees a tool call of the current op.
fn planned(messages: &[ChatMessage]) -> bool {
    let ops = littleguy_core::PlanOps::All;
    crate::op_plan::planned(&request(messages), ops, u64::MAX).is_some()
}

/// The opening of the op in the messages that Claude reads.
fn wire_opening(messages: &[ChatMessage]) -> Option<usize> {
    use littleguy_models::claude;
    claude::opening(&claude::wire_messages(&request(messages)))
}
