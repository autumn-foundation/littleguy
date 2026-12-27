//! `read_main_chat`: a side thread reads the main chat (ADR
//! `a-littleguy-has-side-threads`).
//!
//! A thread starts with a clean conversation. When its job refers to what
//! the owner said in the main chat, it reads that part here. The main chat
//! can hold text from outside, so the tool declares it.

use std::sync::Arc;

use autumn_harvest_agent::flow::labels;
use autumn_harvest_agent::{AgentError, AgentId, ErrorKind, FnTool, Tool, ToolEffect};
use littleguy_stores::runtime_reads::RuntimeReads;
use littleguy_stores::runtime_state::StateReader;
use serde_json::{Value, json};

use crate::daemon::Conversation;
use crate::protocol::Turn;

/// The name of the tool.
pub const READ_MAIN_CHAT: &str = "read_main_chat";

/// The turns that a read gives when the call names no number.
pub const DEFAULT_TURNS: usize = 10;

/// The most turns of one read.
pub const MAX_TURNS: usize = 40;

/// The most characters of one turn.
const TURN_CHARS: usize = 4_000;

/// The conversation of the main chat, read only.
#[derive(Debug, Clone)]
pub struct MainChat {
    /// The runtime database of the main chat.
    pub runtime: Arc<RuntimeReads>,
    /// The reader of its newest state.
    pub state: Arc<StateReader<Conversation>>,
    /// The assistant.
    pub assistant: AgentId,
}

/// The turns of `turns` that a call shows: those with `find` when it is
/// set, and the newest `last` of them, oldest first.
#[must_use]
pub fn shown(turns: &[Turn], find: Option<&str>, last: usize) -> Vec<Value> {
    let words = find.map(str::to_lowercase);
    let picked: Vec<&Turn> = turns
        .iter()
        .filter(|turn| {
            words
                .as_ref()
                .is_none_or(|words| turn.text.to_lowercase().contains(words))
        })
        .collect();
    picked
        .iter()
        .skip(picked.len().saturating_sub(last))
        .map(|turn| {
            json!({
                "from": turn.from,
                "text": turn.text.chars().take(TURN_CHARS).collect::<String>(),
            })
        })
        .collect()
}

/// The `read_main_chat` tool over `main`.
#[must_use]
pub fn tool(main: &MainChat) -> Arc<dyn Tool> {
    let main = main.clone();
    FnTool::new(
        READ_MAIN_CHAT,
        format!(
            "Read your main chat with the owner, oldest turn first. Give `find` to keep only the \
             turns with those words. `last` sets how many turns, {DEFAULT_TURNS} when left out \
             and at most {MAX_TURNS}. Use it when the job of this thread refers to something \
             that was said there."
        ),
        json!({
            "type": "object",
            "properties": {
                "find": {"type": "string"},
                "last": {"type": "integer", "minimum": 1, "maximum": MAX_TURNS},
            },
        }),
        move |input| {
            let main = main.clone();
            async move {
                let find = input
                    .get("find")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|words| !words.is_empty())
                    .map(str::to_owned);
                let last = input
                    .get("last")
                    .and_then(Value::as_u64)
                    .and_then(|last| usize::try_from(last).ok())
                    .unwrap_or(DEFAULT_TURNS)
                    .clamp(1, MAX_TURNS);
                let turns = tokio::task::spawn_blocking(move || {
                    crate::daemon::main_turns(&main)
                        .map(|turns| shown(&turns, find.as_deref(), last))
                })
                .await
                .map_err(|error| AgentError::new(ErrorKind::Tool, error.to_string()))?
                .map_err(|error| AgentError::new(ErrorKind::Tool, format!("{error:#}")))?;
                Ok(json!({"turns": turns}))
            }
        },
    )
    .label(labels::UNTRUSTED_INPUT)
    .effect(ToolEffect::ReadOnly)
    .idempotent()
    .shared()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::Speaker;

    fn turn(text: &str) -> Turn {
        Turn {
            from: Speaker::Person,
            text: text.to_owned(),
        }
    }

    #[test]
    fn a_read_shows_the_newest_turns_in_order() {
        let turns = [turn("one"), turn("two"), turn("three")];
        let texts: Vec<Value> = shown(&turns, None, 2)
            .into_iter()
            .map(|turn| turn["text"].clone())
            .collect();
        assert_eq!(texts, [json!("two"), json!("three")]);
    }

    #[test]
    fn a_find_keeps_the_turns_with_the_words() {
        let turns = [turn("The Docs plan"), turn("two"), turn("docs again")];
        assert_eq!(shown(&turns, Some("docs"), 10).len(), 2);
        assert_eq!(shown(&turns, Some("nothing"), 10).len(), 0);
    }
}
