//! Each tool call of a window, with the result that answers it.
//!
//! A provider can use one call id again (issues #139, #149, #260). So a map
//! from a call id over a window can name the wrong call. Here a result
//! answers a call of its own round: the calls of the last assistant message
//! before it. [`littleguy_core::call_answer::answered_by`] picks the call
//! (ADR `a-result-answers-a-call-of-its-round`).
//!
//! The call of a result depends only on the messages up to it. So a later
//! round never changes an earlier pair, and a cached prefix stays the same.

use std::collections::HashMap;

use autumn_harvest_agent::{ChatMessage, ChatRole, ContentPart};
use littleguy_core::call_answer::answered_by;
use serde_json::Value;

/// A place in a window: the index of a message and of a part in it.
pub type Place = (usize, usize);

/// One tool call of an assistant message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Call<'a> {
    /// The provider id of the call.
    pub id: &'a str,
    /// The tool name.
    pub name: &'a str,
    /// The arguments of the call.
    pub arguments: &'a Value,
    /// The result of the call, when the window holds it.
    pub result: Option<&'a str>,
}

/// The tool calls of a window, and the call of each result.
#[derive(Debug, Default)]
pub struct Pairs<'a> {
    /// Each call, in window order.
    calls: Vec<Call<'a>>,
    /// The index in `calls` of the call that the result at each place
    /// answers.
    answer_at: HashMap<Place, usize>,
}

impl<'a> Pairs<'a> {
    /// The pairs of `messages`.
    ///
    /// An assistant message starts a round and closes the round before it.
    /// A result with no open call of its id in the round answers nothing.
    #[must_use]
    pub fn of(messages: &'a [ChatMessage]) -> Self {
        let mut pairs = Self::default();
        // The index in `calls` of each call of the current round.
        let mut round: Vec<usize> = Vec::new();
        for (index, message) in messages.iter().enumerate() {
            if message.role == ChatRole::Assistant {
                round.clear();
            }
            for (slot, part) in message.content.iter().enumerate() {
                match part {
                    ContentPart::ToolCall {
                        id,
                        name,
                        arguments,
                    } if message.role == ChatRole::Assistant => {
                        round.push(pairs.calls.len());
                        pairs.calls.push(Call {
                            id,
                            name,
                            arguments,
                            result: None,
                        });
                    }
                    ContentPart::ToolResult {
                        tool_call_id,
                        content,
                    } => {
                        let calls = &pairs.calls;
                        let same: Vec<bool> = round
                            .iter()
                            .map(|&at| calls[at].id == tool_call_id)
                            .collect();
                        let taken: Vec<bool> =
                            round.iter().map(|&at| calls[at].result.is_some()).collect();
                        let Some(&at) = round.get(answered_by(&same, &taken, 0)) else {
                            continue;
                        };
                        pairs.calls[at].result = Some(content);
                        pairs.answer_at.insert((index, slot), at);
                    }
                    _ => {}
                }
            }
        }
        pairs
    }

    /// The call that the result at `place` answers.
    #[cfg_attr(
        all(
            not(test),
            not(any(feature = "masking", feature = "compaction", feature = "skills"))
        ),
        expect(
            dead_code,
            reason = "only masking, the recap and the skill drop use it"
        )
    )]
    #[must_use]
    pub fn answered(&self, place: Place) -> Option<&Call<'a>> {
        self.answer_at.get(&place).map(|&at| &self.calls[at])
    }

    /// Each call, in window order: the order of the tool calls of the
    /// assistant messages.
    #[cfg_attr(
        all(
            not(test),
            not(any(feature = "aletheia", feature = "history", feature = "trajectory"))
        ),
        expect(
            dead_code,
            reason = "only the harvest, the history and the export use it"
        )
    )]
    #[must_use]
    pub fn calls(&self) -> &[Call<'a>] {
        &self.calls
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;
    use serde_json::json;

    use super::*;

    fn calls(ids: &[&str]) -> ChatMessage {
        ChatMessage {
            role: ChatRole::Assistant,
            content: ids
                .iter()
                .map(|id| ContentPart::ToolCall {
                    id: (*id).into(),
                    name: format!("tool_{id}"),
                    arguments: json!({}),
                })
                .collect(),
        }
    }

    fn results(ids: &[(&str, &str)]) -> ChatMessage {
        ChatMessage {
            role: ChatRole::Tool,
            content: ids
                .iter()
                .map(|(id, content)| ContentPart::ToolResult {
                    tool_call_id: (*id).into(),
                    content: (*content).into(),
                })
                .collect(),
        }
    }

    fn answers<'a>(pairs: &Pairs<'a>) -> Vec<Option<&'a str>> {
        pairs.calls().iter().map(|call| call.result).collect()
    }

    #[test]
    fn a_reused_id_in_a_later_round_pairs_with_its_own_result() {
        let window = vec![
            calls(&["call_0"]),
            results(&[("call_0", "one")]),
            ChatMessage::text(ChatRole::User, "a steer"),
            calls(&["call_0"]),
            results(&[("call_0", "two")]),
        ];
        let pairs = Pairs::of(&window);
        assert_eq!(answers(&pairs), [Some("one"), Some("two")]);
        assert_eq!(
            pairs.answered((1, 0)).map(|call| call.result),
            Some(Some("one"))
        );
        assert_eq!(
            pairs.answered((4, 0)).map(|call| call.name),
            Some("tool_call_0")
        );
        assert_eq!(pairs.calls()[1].arguments, &json!({}));
    }

    #[test]
    fn a_reused_id_in_one_round_pairs_in_call_order() {
        let window = vec![
            calls(&["a", "a", "b"]),
            results(&[("a", "1"), ("b", "3")]),
            results(&[("a", "2")]),
        ];
        assert_eq!(
            answers(&Pairs::of(&window)),
            [Some("1"), Some("2"), Some("3")]
        );
    }

    #[test]
    fn a_result_with_no_open_call_answers_nothing() {
        let window = vec![
            results(&[("x", "orphan")]),
            calls(&["a"]),
            ChatMessage::text(ChatRole::Assistant, "an answer"),
            results(&[("a", "late")]),
        ];
        let pairs = Pairs::of(&window);
        assert_eq!(answers(&pairs), [None]);
        assert!(pairs.answered((0, 0)).is_none());
        assert!(pairs.answered((3, 0)).is_none());
    }

    #[test]
    fn a_steer_between_the_calls_and_the_results_keeps_the_round_open() {
        let window = vec![
            calls(&["a"]),
            ChatMessage::text(ChatRole::User, "a steer"),
            results(&[("a", "1")]),
        ];
        assert_eq!(answers(&Pairs::of(&window)), [Some("1")]);
    }

    /// One message of a generated window.
    #[derive(Debug, Clone)]
    enum Step {
        /// An assistant message with calls of these ids.
        Calls(Vec<u8>),
        /// A tool message with results of these ids.
        Results(Vec<u8>),
        /// A user message.
        User,
        /// An answer with no call.
        Answer,
    }

    fn step() -> impl Strategy<Value = Step> {
        let ids = || prop::collection::vec(0u8..3, 0..4);
        prop_oneof![
            ids().prop_map(Step::Calls),
            ids().prop_map(Step::Results),
            Just(Step::User),
            Just(Step::Answer),
        ]
    }

    fn message(step: &Step, at: usize) -> ChatMessage {
        let name = |id: &u8| format!("call_{id}");
        match step {
            Step::Calls(ids) => {
                let ids: Vec<String> = ids.iter().map(name).collect();
                calls(&ids.iter().map(String::as_str).collect::<Vec<_>>())
            }
            Step::Results(ids) => {
                let parts: Vec<(String, String)> = ids
                    .iter()
                    .enumerate()
                    .map(|(slot, id)| (name(id), format!("{at}.{slot}")))
                    .collect();
                results(
                    &parts
                        .iter()
                        .map(|(id, text)| (id.as_str(), text.as_str()))
                        .collect::<Vec<_>>(),
                )
            }
            Step::User => ChatMessage::text(ChatRole::User, "a steer"),
            Step::Answer => ChatMessage::text(ChatRole::Assistant, "an answer"),
        }
    }

    /// The result of each call by a plain walk: for each result, look back
    /// to the last assistant message, and take its first call with the id
    /// and no result.
    fn reference(steps: &[Step]) -> Vec<Option<String>> {
        let mut calls: Vec<(usize, u8, Option<String>)> = Vec::new();
        for (at, step) in steps.iter().enumerate() {
            match step {
                Step::Calls(ids) => calls.extend(ids.iter().map(|id| (at, *id, None))),
                Step::Results(ids) => {
                    let last = steps[..at]
                        .iter()
                        .rposition(|step| matches!(step, Step::Calls(_) | Step::Answer));
                    for (slot, id) in ids.iter().enumerate() {
                        let open = calls.iter_mut().find(|(from, call, result)| {
                            Some(*from) == last && call == id && result.is_none()
                        });
                        if let Some(open) = open {
                            open.2 = Some(format!("{at}.{slot}"));
                        }
                    }
                }
                Step::User | Step::Answer => {}
            }
        }
        calls.into_iter().map(|(_, _, result)| result).collect()
    }

    proptest! {
        #[test]
        fn pairs_match_a_plain_walk(steps in prop::collection::vec(step(), 0..12)) {
            let window: Vec<ChatMessage> =
                steps.iter().enumerate().map(|(at, step)| message(step, at)).collect();
            let pairs = Pairs::of(&window);
            let got: Vec<Option<String>> = answers(&pairs)
                .into_iter()
                .map(|result| result.map(str::to_owned))
                .collect();
            prop_assert_eq!(got, reference(&steps));
            // `answered` agrees with `calls`.
            for (at, message) in window.iter().enumerate() {
                for slot in 0..message.content.len() {
                    if let Some(call) = pairs.answered((at, slot)) {
                        let ContentPart::ToolResult { content, tool_call_id } =
                            &message.content[slot]
                        else {
                            panic!("only a result answers a call");
                        };
                        prop_assert_eq!(call.result, Some(content.as_str()));
                        prop_assert_eq!(call.id, tool_call_id.as_str());
                    }
                }
            }
        }
    }
}
