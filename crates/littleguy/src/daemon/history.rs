//! The past conversations of the assistant, for the owner (ADR 0039).
//!
//! The runtime database keeps each op until the purge of its run, so the
//! history needs no store of its own (`littleguy_stores::conversations`).
//! The web and the CLI see only their own turns: the ops whose key starts
//! with [`crate::client::MESSAGE_ID_PREFIX`]. A Slack or Discord message
//! shares the transcript, but it is no turn here.
//!
//! The turns of an op come from the state snapshot after it: the
//! transcript from the user message of the op to its end. That holds each
//! text of the assistant and each tool call with its result, as the live
//! chat had them. An op that adds more messages than the window keeps
//! loses its start, and then only the answer shows.

use anyhow::{Context, Result};
use autumn_harvest_agent::{AgentId, AgentState, ChatMessage, ChatRole, ContentPart};
use littleguy_core::Config;
use littleguy_stores::conversations::{self, Agent, PastOp};
use littleguy_stores::runtime_reads::RuntimeReads;

use crate::protocol::{ConversationEntry, PastCall, PastTurn, Response, Speaker};

/// The agent of the history: the assistant, and the turns of the web and
/// the CLI.
pub(super) fn agent(id: &AgentId) -> Agent<'_> {
    Agent {
        workflow: autumn_harvest_agent::AGENT_WORKFLOW_NAME,
        id: id.as_str(),
        key_prefix: crate::client::MESSAGE_ID_PREFIX,
        snapshot: autumn_harvest::entity::ENTITY_STATE_SIDE_EFFECT,
    }
}

/// The past conversations of `assistant` in the runtime database `db`.
///
/// # Errors
///
/// Returns an error when the file cannot be read.
pub(super) fn listing(config: &Config, db: &RuntimeReads, assistant: &AgentId) -> Result<Response> {
    let found = conversations::conversations(db, agent(assistant))?;
    Ok(Response::Conversations {
        entries: found
            .conversations
            .into_iter()
            .map(|found| ConversationEntry {
                id: found.id,
                started_ms: found.started_ms,
                last_ms: found.last_ms,
                turns: found.turns,
                // The person wrote the text, not the clock line (ADR 0065).
                first_text: crate::clock::unstamped(&found.first_text).to_owned(),
                live: found.live,
            })
            .collect(),
        keep_days: config.runs.keep_days,
        partial: found.partial,
        owner: Some(config.owner.as_str().to_owned()),
    })
}

/// Whether the conversation that goes on holds a message of the editor
/// thread `session`. The bridge keys each message by the session id, and a
/// reopened thread adds a stamp after it, so the prefix finds both.
///
/// # Errors
///
/// Returns an error when the file cannot be read.
#[cfg(feature = "acp-load")]
pub(super) fn editor_thread(
    db: &RuntimeReads,
    assistant: &AgentId,
    session: &str,
) -> Result<Response> {
    let prefix = format!("{}{session}-", littleguy_acp::bridge::MESSAGE_ID_PREFIX);
    let thread = Agent {
        key_prefix: &prefix,
        ..agent(assistant)
    };
    Ok(Response::EditorThread {
        joined: conversations::joined(db, thread)?,
    })
}

/// The turns of conversation `id`.
///
/// # Errors
///
/// Returns an error when the file cannot be read or a snapshot does not
/// decode.
pub(super) fn conversation(db: &RuntimeReads, assistant: &AgentId, id: i64) -> Result<Response> {
    let Some(ops) = conversations::conversation(db, agent(assistant), id)? else {
        return Ok(Response::Error {
            message: format!("no past conversation has the id {id}"),
        });
    };
    let mut turns = Vec::new();
    for op in ops {
        turns.extend(op_turns(&op)?);
    }
    Ok(Response::Conversation { id, turns })
}

/// The turns of the owner that hold `words`, newest first, each with a
/// snippet around the first hit (ADR `the-owner-finds-a-past-conversation`).
///
/// The phrase looks only at what the person wrote, never at the clock
/// line before it (ADR 0065). So `monday` finds no turn by its clock line.
///
/// # Errors
///
/// Returns an error when the file cannot be read.
#[cfg(feature = "history-find")]
pub(super) fn find(db: &RuntimeReads, assistant: &AgentId, words: &str) -> Result<Response> {
    use littleguy_core::find::{self, Hit, MAX_HITS, MAX_PHRASE_CHARS};
    let Some(phrase) = find::phrase(words) else {
        return Ok(Response::Error {
            message: String::from("say what to find: the words are empty"),
        });
    };
    if phrase.chars().count() > MAX_PHRASE_CHARS {
        return Ok(Response::Error {
            message: format!("a phrase to find holds at most {MAX_PHRASE_CHARS} characters"),
        });
    }
    let found = conversations::find::find(
        db,
        agent(assistant),
        find::probe(&phrase),
        MAX_HITS,
        |text| find::snippet(crate::clock::unstamped(text), &phrase),
    )?;
    let hits = found
        .hits
        .into_iter()
        .map(|(place, snippet)| Hit {
            conversation: place.conversation,
            seq: place.seq,
            at_ms: place.at_ms,
            live: place.live,
            snippet,
        })
        .collect();
    Ok(Response::FoundPast {
        phrase,
        hits,
        more: found.more,
    })
}

/// The prefix of the op keys of a chat from zerg. The history leaves those
/// turns out (ADR `a-named-message-is-a-turn`). The coach and the look for
/// real cases read them.
#[cfg(any(feature = "coach", feature = "session-cases"))]
const ZERG_PREFIX: &str = "zerg-";

/// Whether the owner wrote the message with the id `key`: on the web, in
/// the CLI or in zerg.
#[cfg(feature = "session-cases")]
pub(super) fn is_owner_key(key: &str) -> bool {
    [crate::client::MESSAGE_ID_PREFIX, ZERG_PREFIX]
        .iter()
        .any(|prefix| key.starts_with(prefix))
}

/// The words of the owner in the message `text`, without the clock line.
/// `None` for an empty message and for one of a colleague, which comes
/// through the same door in a frame.
#[cfg(any(feature = "coach", feature = "session-cases"))]
pub(super) fn owner_text(text: &str) -> Option<String> {
    let text = crate::clock::unstamped(text).trim();
    (!text.is_empty() && !littleguy_core::colleague::is_framed(text)).then(|| text.to_owned())
}

/// One message of the owner in the runtime database.
#[cfg(any(feature = "coach", feature = "session-cases"))]
pub(super) struct OwnerTurn {
    /// The place of its op.
    pub(super) seq: i64,
    /// When it came, in Unix milliseconds.
    #[cfg(feature = "coach")]
    pub(super) at_ms: i64,
    /// Its text, without the clock line.
    pub(super) text: String,
}

/// The last `most` messages that the owner wrote on the web, in the CLI
/// and in zerg, oldest first.
///
/// # Errors
///
/// Returns an error when the file cannot be read.
#[cfg(any(feature = "coach", feature = "session-cases"))]
pub(super) fn owner_turns(
    db: &RuntimeReads,
    assistant: &AgentId,
    most: usize,
) -> Result<Vec<OwnerTurn>> {
    let mut said = Vec::new();
    for key_prefix in [crate::client::MESSAGE_ID_PREFIX, ZERG_PREFIX] {
        let turns = Agent {
            key_prefix,
            ..agent(assistant)
        };
        let found = conversations::find::find(db, turns, "", most, owner_text)?;
        said.extend(found.hits.into_iter().map(|(place, text)| OwnerTurn {
            seq: place.seq,
            #[cfg(feature = "coach")]
            at_ms: place.at_ms,
            text,
        }));
    }
    said.sort_unstable_by_key(|turn| turn.seq);
    let old = said.len().saturating_sub(most);
    Ok(said.split_off(old))
}

/// The last messages of the owner, oldest first, as the coach reads them.
///
/// # Errors
///
/// Returns an error when the file cannot be read.
#[cfg(feature = "coach")]
pub(super) fn said(
    db: &RuntimeReads,
    assistant: &AgentId,
) -> Result<Vec<littleguy_core::coach::repeats::Message>> {
    use littleguy_core::coach::repeats::{MAX_READ, Message, clipped};
    Ok(owner_turns(db, assistant, MAX_READ)?
        .into_iter()
        .map(|turn| Message {
            at_ms: turn.at_ms,
            text: clipped(&turn.text),
        })
        .collect())
}

/// The turns of one op, for a reader.
pub(super) fn op_turns(op: &PastOp) -> Result<Vec<PastTurn>> {
    Ok(op_history(op)?.0)
}

/// The turns of one op, and whether they hold each tool call of it. The
/// window of the transcript can drop the start of a long op.
pub(super) fn op_history(op: &PastOp) -> Result<(Vec<PastTurn>, bool)> {
    // The person wrote the text, not the clock line (ADR 0065).
    let said = crate::clock::unstamped(&op.text).trim();
    let mut turns = vec![PastTurn {
        from: Speaker::Person,
        text: said.to_owned(),
        calls: Vec::new(),
        failed: false,
    }];
    let Some(after) = op.after.as_deref() else {
        return Ok((turns, false));
    };
    let state: AgentState = serde_json::from_str(after).context("decoding a state snapshot")?;
    // A failed op keeps the state before it, so its message is not in the
    // transcript. An earlier turn can hold the same words.
    if op
        .failures_before
        .is_some_and(|before| state.failures > before)
    {
        turns.push(PastTurn {
            from: Speaker::Assistant,
            text: state
                .last_error
                .unwrap_or_else(|| String::from("this message failed")),
            calls: Vec::new(),
            failed: true,
        });
        return Ok((turns, false));
    }
    let start = state.transcript.iter().rposition(|message| {
        message.role == ChatRole::User && super::message_text(message) == said
    });
    match start {
        Some(start) => turns.extend(answer_turns(&state.transcript[start + 1..])),
        // The window dropped the start of the op. The answer stays.
        None => turns.extend(state.last_answer.map(|text| PastTurn {
            from: Speaker::Assistant,
            text,
            calls: Vec::new(),
            failed: false,
        })),
    }
    Ok((turns, start.is_some()))
}

/// The turns of the assistant in `messages`: its text and its tool calls,
/// each call with its result.
fn answer_turns(messages: &[ChatMessage]) -> Vec<PastTurn> {
    let pairs = crate::tool_pairs::Pairs::of(messages);
    // The pairs hold the tool calls of the assistant messages in order.
    let mut paired = pairs.calls().iter();
    messages
        .iter()
        .filter(|message| message.role == ChatRole::Assistant)
        .filter_map(|message| {
            let count = message
                .content
                .iter()
                .filter(|part| matches!(part, ContentPart::ToolCall { .. }))
                .count();
            let calls: Vec<PastCall> = paired
                .by_ref()
                .take(count)
                .map(|call| PastCall {
                    tool: call.name.to_owned(),
                    arguments: serde_json::to_string_pretty(call.arguments)
                        .unwrap_or_else(|_| call.arguments.to_string()),
                    result: call.result.map(str::to_owned),
                })
                .collect();
            let text = super::message_text(message);
            (!text.is_empty() || !calls.is_empty()).then_some(PastTurn {
                from: Speaker::Assistant,
                text,
                calls,
                failed: false,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn answers_keep_literal_daemon_headers() {
        let clock = "[littleguy clock] example";
        let context = "[littleguy context] demo\nbody";
        let turns = answer_turns(&[
            ChatMessage::text(ChatRole::Assistant, clock),
            ChatMessage::text(ChatRole::Assistant, context),
        ]);
        assert_eq!(turns.len(), 2);
        assert_eq!(turns[0].text, clock);
        assert_eq!(turns[1].text, context);
    }

    #[test]
    fn a_turn_folds_each_call_with_its_result() {
        let messages = vec![
            ChatMessage {
                role: ChatRole::Assistant,
                content: vec![
                    ContentPart::Text(String::from("let me look")),
                    ContentPart::ToolCall {
                        id: String::from("c1"),
                        name: String::from("web_fetch"),
                        arguments: json!({"url": "https://x.org"}),
                    },
                ],
            },
            ChatMessage {
                role: ChatRole::Tool,
                content: vec![ContentPart::ToolResult {
                    tool_call_id: String::from("c1"),
                    content: String::from("a page"),
                }],
            },
            ChatMessage::text(ChatRole::Assistant, "it says hi"),
        ];
        let turns = answer_turns(&messages);
        assert_eq!(turns.len(), 2);
        assert_eq!(turns[0].text, "let me look");
        assert_eq!(turns[0].calls[0].tool, "web_fetch");
        assert_eq!(turns[0].calls[0].result.as_deref(), Some("a page"));
        assert_eq!(turns[1].text, "it says hi");
        assert_eq!(turns[1].calls, Vec::new());
    }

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

    fn result(id: &str, content: &str) -> ChatMessage {
        ChatMessage {
            role: ChatRole::Tool,
            content: vec![ContentPart::ToolResult {
                tool_call_id: id.into(),
                content: content.into(),
            }],
        }
    }

    #[test]
    fn a_reused_call_id_shows_each_call_with_its_own_result() {
        let messages = vec![
            call("call_0", "web_fetch"),
            result("call_0", "a page"),
            call("call_0", "now"),
            result("call_0", "07:11"),
            ChatMessage::text(ChatRole::Assistant, "done"),
        ];
        let turns = answer_turns(&messages);
        assert_eq!(turns[0].calls[0].result.as_deref(), Some("a page"));
        assert_eq!(turns[1].calls[0].result.as_deref(), Some("07:11"));
    }

    #[test]
    fn two_calls_with_one_id_in_one_message_each_show_their_result() {
        let both = ChatMessage {
            role: ChatRole::Assistant,
            content: vec![
                ContentPart::ToolCall {
                    id: String::from("call_0"),
                    name: String::from("web_fetch"),
                    arguments: json!({"url": "https://a.org"}),
                },
                ContentPart::ToolCall {
                    id: String::from("call_0"),
                    name: String::from("now"),
                    arguments: json!({}),
                },
            ],
        };
        let answered = ChatMessage {
            role: ChatRole::Tool,
            content: vec![
                ContentPart::ToolResult {
                    tool_call_id: String::from("call_0"),
                    content: String::from("a page"),
                },
                ContentPart::ToolResult {
                    tool_call_id: String::from("call_0"),
                    content: String::from("07:11"),
                },
            ],
        };
        let turns = answer_turns(&[both, answered, ChatMessage::text(ChatRole::Assistant, "ok")]);
        let shown: Vec<(&str, Option<&str>)> = turns[0]
            .calls
            .iter()
            .map(|call| (call.tool.as_str(), call.result.as_deref()))
            .collect();
        assert_eq!(
            shown,
            [("web_fetch", Some("a page")), ("now", Some("07:11"))]
        );
        assert!(turns[0].calls[0].arguments.contains("https://a.org"));
    }
}
