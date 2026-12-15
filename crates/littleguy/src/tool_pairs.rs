//! Each tool call of a window, with the result that answers it.
//!
//! A provider can use one call id again (issues #139, #149, #260). So a map
//! from a call id over a window names the wrong call. Here a result answers
//! a call of its own round: the calls of the last assistant message before
//! it. [`littleguy_core::call_answer::answered_by`] picks the call.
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
    /// The index in `calls` of the call at each place.
    call_at: HashMap<Place, usize>,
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
                        pairs.call_at.insert((index, slot), pairs.calls.len());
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
    #[must_use]
    pub fn answered(&self, place: Place) -> Option<&Call<'a>> {
        self.answer_at.get(&place).map(|&at| &self.calls[at])
    }

    /// The call at `place`.
    #[must_use]
    pub fn call(&self, place: Place) -> Option<&Call<'a>> {
        self.call_at.get(&place).map(|&at| &self.calls[at])
    }

    /// Each call, in window order.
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
            pairs.call((3, 0)).map(|call| call.result),
            Some(Some("two"))
        );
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

    /// A window of rounds: each round is an assistant message with calls
    /// from a small set of ids, then one tool message with a result for
    /// each call, in call order.
    fn rounds() -> impl Strategy<Value = Vec<Vec<u8>>> {
        prop::collection::vec(prop::collection::vec(0u8..3, 1..4), 0..6)
    }

    proptest! {
        #[test]
        fn each_call_gets_the_result_of_its_own_place(rounds in rounds()) {
            let mut window = Vec::new();
            let mut want = Vec::new();
            for (round, ids) in rounds.iter().enumerate() {
                let ids: Vec<String> = ids.iter().map(|id| format!("call_{id}")).collect();
                let names: Vec<&str> = ids.iter().map(String::as_str).collect();
                window.push(calls(&names));
                let texts: Vec<String> =
                    (0..ids.len()).map(|slot| format!("{round}.{slot}")).collect();
                let answered: Vec<(&str, &str)> = names
                    .iter()
                    .copied()
                    .zip(texts.iter().map(String::as_str))
                    .collect();
                window.push(results(&answered));
                want.extend(texts);
            }
            let pairs = Pairs::of(&window);
            let got: Vec<Option<&str>> = answers(&pairs);
            let want: Vec<Option<&str>> = want.iter().map(|text| Some(text.as_str())).collect();
            prop_assert_eq!(got, want);
        }
    }
}
